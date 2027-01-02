// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11 A10: an urgent inbox event steers a busy leased
//! agent's running worker turn, as it steers a local agent's provider turn.
use super::agent_inbox_delivery::InboxDeliveryOutcome;
use super::*;
use crate::durable_state::agent_lifecycle::{AttemptOutcome, Operation, Outcome};

pub(super) enum LeasedSteerOutcome {
    Finished(InboxDeliveryOutcome),
    RetryFront,
}

impl KernelRuntimeState {
    /// Steers `prompt` into `active`, the leased agent's running home turn.
    /// A steer that provably never reached that turn returns the event to the
    /// inbox for the agent's next turn; an unknown outcome stays uncertain until
    /// the worker's exact receipt settles it, so the event is never run twice.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn steer_leased_inbox_event(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        through: u64,
        active: &crate::session::PromptQueueItem,
        prompt: crate::session::PromptQueueItem,
        work: Option<String>,
        shown: &[u64],
    ) -> Result<LeasedSteerOutcome, DaemonError> {
        let agent_record = self.owned.agent_store.get_agent(agent)?;
        let is_antigravity = crate::provider::canonical_provider_family(agent_record.provider())
            == Some("antigravity");
        let binding = agent_record.remote_execution().cloned();
        let steerable =
            binding.and_then(|binding| {
                // Antigravity hooks write positive claim receipts starting at peer protocol 501.
                // Older workers do not project claimed steers back home, so deferring mid-turn steers
                // ensures the event is neither lost nor delivered twice.
                if is_antigravity && binding.relay_peer_protocol_version.is_none_or(|version| {
                    version < crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION_STEER_CLAIMS
                }) {
                    return None;
                }
                let run = crate::provider::projected_leased_provider_run_id(
                    &binding.leased_agent_id,
                    binding.active_worker_provider_run_id.as_deref()?,
                );
                (active.status() == crate::session::PromptStatus::Running && !active.is_external())
                    .then_some((binding, run))
            });
        let Some((binding, run)) = steerable else {
            // As for a local turn that cannot take a steer: the event waits
            // for the agent's next turn.
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::Defer {
                    room: room.into(),
                    agent: agent.into(),
                    sequence,
                    now: crate::session::unix_epoch_ms(),
                })?;
            return Ok(LeasedSteerOutcome::Finished(InboxDeliveryOutcome::Settled));
        };
        let target = Some(active.id().to_string());
        let waiting = self.owned.waiting_tasks(room, agent);
        #[cfg(any(test, feature = "test-support"))]
        self.in_flight_inbox_deliveries
            .pause_before_attempt(sequence)
            .await;
        let flight = self.inbox_delivery_flights.enter(std::iter::once(sequence));
        let Outcome::Attempt(attempt_outcome) =
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::TryAttempt {
                    room: room.into(),
                    agent: agent.into(),
                    sequence,
                    prompt: prompt.id().into(),
                    target: target.clone(),
                    run: Some(run.clone()),
                    now: crate::session::unix_epoch_ms(),
                    work,
                    through,
                })?
        else {
            unreachable!()
        };
        let attempt = match attempt_outcome {
            AttemptOutcome::Admitted(attempt) => attempt,
            AttemptOutcome::AlreadyAdmitted(current) => {
                drop(flight);
                let outcome = self
                    .finish_contended_delivery(current.sequence, &current.state)
                    .await?;
                return Ok(LeasedSteerOutcome::Finished(outcome));
            }
            AttemptOutcome::EarlierMustSettle { in_flight: true } => {
                drop(flight);
                self.schedule_agent_lifecycle_sweep();
                return Ok(LeasedSteerOutcome::Finished(
                    InboxDeliveryOutcome::HandedOff,
                ));
            }
            AttemptOutcome::EarlierMustSettle { in_flight: false } => {
                drop(flight);
                return Ok(LeasedSteerOutcome::RetryFront);
            }
            AttemptOutcome::ContinuationPending => {
                drop(flight);
                return Ok(LeasedSteerOutcome::Finished(InboxDeliveryOutcome::Settled));
            }
        };
        if attempt.state == "blocked" {
            return Ok(LeasedSteerOutcome::Finished(InboxDeliveryOutcome::Settled));
        }
        if !is_antigravity {
            self.owned.record_woken_waits(&waiting, &attempt);
            self.mark_prompt_events_shown(room, agent, shown)?;
        }
        let wrote = prompt
            .a_guest_wrote()
            .then(|| {
                let guest = crate::session::PromptWriter::Guest;
                self.note_someone_writes(room, agent, Ok((guest, Some(active.id()))))
            })
            .flatten();
        let result = self
            .steer_remote_agent_message_for_turn(
                room,
                &prompt,
                Some(active.id()),
                Some(&binding),
                false,
            )
            .await;
        let receipt = leased_steer_receipt(&result);
        if receipt == "rejected" {
            self.note_it_did_not_arrive(room, agent, wrote);
        }
        if receipt == "accepted" {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::BindSubmission {
                    room: room.into(),
                    agent: agent.into(),
                    sequence,
                    prompt: prompt.id().into(),
                    target,
                    run,
                    submit_epoch: 0,
                    before_send: false,
                    now: crate::session::unix_epoch_ms(),
                })?;
        }
        if let Err(error) = &result {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "leased inbox steer did not reach the running worker turn",
                serde_json::json!({
                    "session_id": room,
                    "agent_id": agent,
                    "sequence": sequence,
                    "receipt": receipt,
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            );
        }
        self.record_agent_delivery_receipt(room, agent, sequence, receipt)?;
        if receipt == "uncertain" {
            self.spawn_leased_inbox_steer_reconciliation(
                room.to_string(),
                agent.to_string(),
                prompt.id().to_string(),
            );
        }
        drop(flight);
        Ok(LeasedSteerOutcome::Finished(if receipt == "uncertain" {
            InboxDeliveryOutcome::HandedOff
        } else {
            InboxDeliveryOutcome::Settled
        }))
    }

    /// Asks the worker for the exact receipt of an uncertain steer until it
    /// answers. The worker keys its receipts by steer id, so the query never
    /// applies the steer again; one it never received is answered as rejected.
    pub fn spawn_leased_inbox_steer_reconciliation(
        &self,
        room: String,
        agent: String,
        steer_id: String,
    ) {
        let key = (room.clone(), agent.clone(), steer_id.clone());
        if !self
            .owned
            .remote_steer_receipt_reconciliations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone())
        {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let target = state
                .owned
                .durable_state_store
                .agent_event_for_prompt(&room, &agent, &steer_id)
                .ok()
                .flatten()
                .and_then(|event| event.target_prompt_id);
            let answered = super::held_remote_steer::ask_until_settled(
                "inbox steer",
                serde_json::json!({
                    "session_id": room,
                    "agent_id": agent,
                    "steer_id": steer_id,
                }),
                || state.leased_inbox_steer_turn_runs(&room, &agent, target.as_deref()),
                || async {
                    state
                        .reconcile_leased_inbox_steer_once(&room, &agent, &steer_id)
                        .await
                        .map(|outcome| matches!(outcome, LeasedInboxSteerReconciliation::Settled))
                },
            )
            .await;
            if !answered {
                let mut pause = std::time::Duration::from_secs(1);
                while let Err(error) = state
                    .end_unconfirmed_leased_inbox_steer(&room, &agent, &steer_id, None)
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.agent_lifecycle",
                        "an unanswered leased inbox steer could not be ended yet; it is tried again",
                        serde_json::json!({
                            "session_id": room,
                            "agent_id": agent,
                            "steer_id": steer_id,
                            "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                        }),
                    );
                    if state.owned.session_store.get_session(&room).is_err()
                        || state.owned.agent_store.get_agent(&agent).is_err()
                    {
                        break;
                    }
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(std::time::Duration::from_secs(30));
                }
            }
            state
                .owned
                .remote_steer_receipt_reconciliations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
        });
    }

    /// Whether the agent still runs the turn `target`, which an unconfirmed event was steered into.
    fn leased_inbox_steer_turn_runs(&self, room: &str, agent: &str, target: Option<&str>) -> bool {
        self.owned
            .session_store
            .get_session(room)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent)
            })
            .is_some_and(|active| Some(active.id()) == target)
    }

    /// Nobody can say whether the worker's lost turn had the event: it ends as an interrupted
    /// delivery does after a restart. A message is not sent again and its sender hears of it.
    async fn end_unconfirmed_leased_inbox_steer(
        &self,
        room: &str,
        agent: &str,
        steer_id: &str,
        detail: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.settle_interrupted_inbox_delivery_after_restart_with_reason(
            room, agent, steer_id, detail,
        )
        .await?;
        self.schedule_agent_lifecycle_sweep();
        Ok(())
    }

    async fn reconcile_leased_inbox_steer_once(
        &self,
        room: &str,
        agent: &str,
        steer_id: &str,
    ) -> Result<LeasedInboxSteerReconciliation, DaemonError> {
        let Some(event) = self
            .owned
            .durable_state_store
            .agent_event_for_prompt(room, agent, steer_id)?
            .filter(|event| matches!(event.state.as_str(), "uncertain" | "blocked"))
        else {
            return Ok(LeasedInboxSteerReconciliation::Settled);
        };
        let (Some(target), Some(run)) = (
            event.target_prompt_id.clone(),
            event.provider_run_id.clone(),
        ) else {
            return Ok(LeasedInboxSteerReconciliation::Settled);
        };
        let binding = self
            .owned
            .agent_store
            .get_agent(agent)?
            .remote_execution()
            .cloned();
        // The projected run names the leased agent, and so the lease, that took the steer.
        let Some((binding, worker_run)) = binding.and_then(|binding| {
            let worker_run = crate::provider::worker_provider_run_id_from_projected_leased_id(
                &binding.leased_agent_id,
                &run,
            )?;
            Some((binding, worker_run))
        }) else {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "the lease that took an uncertain inbox steer is gone; nobody can say whether it arrived",
                serde_json::json!({"session_id": room, "agent_id": agent, "steer_id": steer_id, "sequence": event.sequence}),
            );
            self.end_unconfirmed_leased_inbox_steer(room, agent, steer_id, None)
                .await?;
            return Ok(LeasedInboxSteerReconciliation::Settled);
        };
        let Some(receipt) =
            super::remote_prompt_worker_submission_runtime::query_remote_queued_steer_receipt(
                self,
                agent,
                steer_id,
                &binding.worker_kernel_id,
                &binding.worker_machine_id,
                &binding.leased_agent_id,
                &target,
                &worker_run,
                &binding.execution_lease_id,
            )
            .await?
        else {
            return Ok(LeasedInboxSteerReconciliation::Pending);
        };
        if receipt.worker_provider_run_id != worker_run
            || receipt.target_home_prompt_id.as_deref() != Some(target.as_str())
            || receipt.execution_lease_id.as_deref() != Some(binding.execution_lease_id.as_str())
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased inbox steer",
                message: format!(
                    "worker receipt for steer `{steer_id}` did not match its run, target and lease"
                ),
            });
        }
        let receipt = match receipt.phase {
            crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerAccepted => {
                self.owned
                    .durable_state_store
                    .agent_lifecycle(Operation::BindSubmission {
                        room: room.into(),
                        agent: agent.into(),
                        sequence: event.sequence,
                        prompt: steer_id.into(),
                        target: Some(target),
                        run,
                        submit_epoch: 0,
                        before_send: false,
                        now: crate::session::unix_epoch_ms(),
                    })?;
                "accepted"
            }
            crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerRejected => "rejected",
            crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
                crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
            ) => {
                let reason = format!(
                    "Worker kernel {} restarted while starting this turn, so it may have partly run.",
                    binding.worker_kernel_id
                );
                self.end_unconfirmed_leased_inbox_steer(room, agent, steer_id, Some(&reason))
                    .await?;
                return Ok(LeasedInboxSteerReconciliation::Settled);
            }
            _ => return Ok(LeasedInboxSteerReconciliation::Pending),
        };
        self.record_agent_delivery_receipt(room, agent, event.sequence, receipt)?;
        self.schedule_agent_lifecycle_sweep();
        Ok(LeasedInboxSteerReconciliation::Settled)
    }
}

enum LeasedInboxSteerReconciliation {
    Settled,
    Pending,
}

/// The steer's exact receipt. Only a refusal the home made before sending, or
/// one the worker made before it prepared the steer, proves the turn never
/// received it; any other failure may follow the worker's acceptance.
fn leased_steer_receipt(result: &Result<Option<String>, DaemonError>) -> &'static str {
    match result {
        Ok(Some(_)) => "accepted",
        Ok(None) => "rejected",
        Err(error) if leased_steer_refused_before_sending(error) => "rejected",
        Err(_) => "uncertain",
    }
}

fn leased_steer_refused_before_sending(error: &DaemonError) -> bool {
    match error {
        DaemonError::LocalTransport { operation, .. } => {
            matches!(*operation, "steer notification" | "steer agent message")
                || super::remote_prompt_worker_submission_runtime::remote_prompt_error_is_definitely_pre_send_after_transport_start(error)
        }
        DaemonError::InvalidProviderRunState { .. }
        | DaemonError::NoActiveProviderRun { .. }
        | DaemonError::NoActivePrompt { .. } => true,
        DaemonError::RelayTransport { code, .. } => {
            code == "no_active_provider_run"
                || super::remote_prompt_worker_submission_runtime::remote_prompt_error_is_known_pre_admission_rejection(error)
                || super::remote_prompt_worker_submission_runtime::remote_prompt_error_is_definitely_pre_send_after_transport_start(error)
        }
        _ => false,
    }
}
