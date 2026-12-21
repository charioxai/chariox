//! Local status lookup for a caller's machine acquisition `request_id` without contacting the
//! connected machine service.
use super::*;
use crate::durable_state::acquire_choices::AcquireChoiceState;
use crate::durable_state::FINISHED_RETENTION_MS;
use crate::local::{MachineAcquisitionRequestState, MachineAcquisitionRequestStatus};

/// Durable event kind recording the latest owner card outcome for a `service_request_id`.
pub(super) const ACQUISITION_OUTCOME_EVENT: &str = "compute.acquisition_outcome";

/// Shared identity hash under which an approved acquisition's first send to the service is logged.
pub(super) fn acquisition_send_identity(
    room: &str,
    agent: Option<&str>,
    service_request_id: &str,
) -> String {
    format!(
        "{ACQUISITION_SENT_PREFIX}{:x}",
        sha2::Sha256::digest(
            format!(
                "{room}\0{}\0{service_request_id}",
                agent.unwrap_or_default()
            )
            .as_bytes()
        )
    )
}

/// Persists the owner's decision (or card expiry) for `service_request_id` so subsequent local
/// `machines.status { request_id }` queries can distinguish approved, denied, and timed-out tries.
pub(super) fn record_acquisition_outcome(
    state: &KernelRuntimeState,
    service_request_id: &str,
    owner: &str,
    status: &str,
    card_id: &str,
) {
    if let Err(error) = state.owned.durable_state_store.append_event(
        ACQUISITION_OUTCOME_EVENT,
        Some(service_request_id.to_owned()),
        serde_json::json!({
            "owner": owner,
            "status": status,
            "card_id": card_id,
            "at_ms": crate::session::unix_epoch_ms(),
        }),
    ) {
        tracing::warn!(%error, "could not record machine acquisition outcome");
    }
}

struct OpenAcquisitionCard {
    interaction_id: String,
    registration_id: Option<String>,
    expires_at_ms: Option<u64>,
}

impl KernelRuntimeState {
    /// Reads the local status of one `request_id` scoped to `key` (the calling agent or owner)
    /// without sending any request to the connected machine service.
    pub(super) fn machine_request_status(
        &self,
        key: &str,
        request_id: &str,
        caller: Option<&AgentCaller>,
    ) -> Result<MachineAcquisitionRequestStatus, DaemonError> {
        if request_id.trim().is_empty() {
            return Err(acquisition_error(
                "invalid_request",
                "request_id cannot be empty",
            ));
        }
        let now_ms = crate::session::unix_epoch_ms();
        let daemon_id = self.owned.config_projection.snapshot().daemon_id;
        let service_request_id = choice::service_request_id(&daemon_id, key, request_id);
        let choice = self
            .owned
            .durable_state_store
            .acquire_choice(key, request_id, now_ms)?;
        let class_id = choice
            .as_ref()
            .and_then(|row| row.option.class_id().map(str::to_owned));
        let region = choice
            .as_ref()
            .and_then(|row| row.option.region().map(str::to_owned));
        let build = |status: MachineAcquisitionRequestState, message: String| {
            MachineAcquisitionRequestStatus {
                request_id: request_id.to_owned(),
                status,
                message,
                allocation_ref: None,
                class_id: class_id.clone(),
                region: region.clone(),
                interaction_id: None,
                registration_id: None,
                expires_at_ms: None,
            }
        };

        if let Some(AcquireChoiceState::Accepted { allocation_ref }) =
            choice.as_ref().map(|row| &row.state)
        {
            let mut result = build(
                MachineAcquisitionRequestState::Allocated,
                "The service accepted this request. Call status with allocation_ref to read the machine's current state.".into(),
            );
            result.allocation_ref = Some(allocation_ref.clone());
            return Ok(result);
        }

        if choice.as_ref().is_some_and(|row| row.closed) {
            return Ok(build(
                MachineAcquisitionRequestState::Closed,
                "The service closed this request without an allocation. Use a new request_id to try again.".into(),
            ));
        }

        if let Some(caller) = caller {
            if let Some(open) =
                self.open_acquisition_card(caller, &service_request_id, request_id, now_ms)
            {
                let mut result = build(
                    MachineAcquisitionRequestState::WaitingForOwner,
                    format!(
                        "Waiting for the owner to decide on card {}. Retry acquire with the same request_id once decided.",
                        open.interaction_id
                    ),
                );
                result.interaction_id = Some(open.interaction_id);
                result.registration_id = open.registration_id;
                result.expires_at_ms = open.expires_at_ms;
                return Ok(result);
            }

            if choice.is_some() {
                let identity = acquisition_send_identity(
                    &caller.room,
                    caller.agent.as_deref(),
                    &service_request_id,
                );
                if self
                    .owned
                    .first_acquisition_send(&identity, &caller.owner)?
                    .is_some()
                {
                    return Ok(build(
                        MachineAcquisitionRequestState::Pending,
                        "The approved request was sent to the service and has no confirmed allocation yet. Retry acquire with the same request_id to recover any accepted allocation.".into(),
                    ));
                }

                if let Some(outcome) =
                    self.latest_acquisition_outcome(&service_request_id, &caller.owner, now_ms)?
                {
                    return Ok(match outcome.as_str() {
                        "approved" => build(
                            MachineAcquisitionRequestState::Approved,
                            "The owner approved this request. Call acquire again with the same request_id to acquire it.".into(),
                        ),
                        "denied" => build(
                            MachineAcquisitionRequestState::Denied,
                            "The owner denied this request, so nothing was allocated or charged.".into(),
                        ),
                        _ => build(
                            MachineAcquisitionRequestState::TimedOut,
                            "The owner's card closed without a decision; nothing was allocated or charged. Retry acquire with the same request_id when the owner can answer.".into(),
                        ),
                    });
                }
            }
        }

        if choice.is_some() {
            return Ok(build(
                MachineAcquisitionRequestState::Pending,
                "This kernel recorded the request and has no confirmed allocation yet. Retry acquire with the same request_id.".into(),
            ));
        }

        Ok(build(
            MachineAcquisitionRequestState::Unknown,
            "This kernel has no active or recent record for this request_id from your caller. If an acquire reply was lost, retry acquire with the same request_id.".into(),
        ))
    }

    fn open_acquisition_card(
        &self,
        caller: &AgentCaller,
        service_request_id: &str,
        request_id: &str,
        now_ms: u64,
    ) -> Option<OpenAcquisitionCard> {
        let room = caller.room.as_str();
        let agent = caller.agent.as_deref();
        self.owned.reclaim_expired_kernel_decisions();
        let now = std::time::Instant::now();
        let recorded = self
            .owned
            .pending_machine_acquires
            .card_id(service_request_id);
        let prefix = format!(
            "{ACQUISITION_DECISION_PREFIX}{}-",
            pending::request_card_tag(request_id)
        );
        let owner_matches = |entry: &PendingInteraction| {
            entry
                .kernel_operation_owner
                .as_deref()
                .is_some_and(|recorded_owner| {
                    self.owned
                        .kernel_decision_owner_matches(&caller.owner, recorded_owner)
                })
        };
        let pending = self.owned.pending_kernel_decisions();
        let matched = pending
            .iter()
            .find(|(id, entry)| {
                recorded.as_deref() == Some(id.as_str())
                    && entry.session_id == room
                    && owner_matches(entry)
                    && entry.decision_still_waits(now)
            })
            .or_else(|| {
                pending.iter().find(|(id, entry)| {
                    id.starts_with(&prefix)
                        && entry.session_id == room
                        && owner_matches(entry)
                        && entry.decision_still_waits(now)
                        && self
                            .owned
                            .kernel_operation_card(id, entry, &|session_id| {
                                self.owned.session_store.get_session(session_id).ok()
                            })
                            .as_ref()
                            .is_some_and(|card| card.related_agent_id() == agent)
                })
            })?;
        let (card_id, entry) = matched;
        let wake = self
            .owned
            .durable_state_store
            .agent_wakes(Some(room), None)
            .ok()
            .and_then(|wakes| {
                wakes.into_iter().find(|wake| {
                    wake.kind == super::owner_wait::KIND
                        && matches!(wake.state.as_str(), "starting" | "running")
                        && wake.detail["interaction_id"] == *card_id
                })
            });
        let registration_id = wake.as_ref().map(|wake| wake.registration_id.clone());
        let expires_at_ms = wake.and_then(|wake| wake.next_due_ms).or_else(|| {
            entry.kernel_operation_deadline.map(|deadline| {
                now_ms.saturating_add(deadline.saturating_duration_since(now).as_millis() as u64)
            })
        });
        Some(OpenAcquisitionCard {
            interaction_id: card_id.clone(),
            registration_id,
            expires_at_ms,
        })
    }

    fn latest_acquisition_outcome(
        &self,
        service_request_id: &str,
        owner: &str,
        now_ms: u64,
    ) -> Result<Option<String>, DaemonError> {
        let events = self.owned.durable_state_store.load_subject_events_by_kind(
            service_request_id,
            ACQUISITION_OUTCOME_EVENT,
            20,
        )?;
        Ok(events
            .into_iter()
            .filter(|event| {
                event.payload["owner"] == owner
                    && event.payload["at_ms"]
                        .as_u64()
                        .is_none_or(|at_ms| now_ms.saturating_sub(at_ms) < FINISHED_RETENTION_MS)
            })
            .last()
            .and_then(|event| event.payload["status"].as_str().map(str::to_owned)))
    }
}
