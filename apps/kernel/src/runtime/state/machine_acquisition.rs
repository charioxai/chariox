//! One owner decision before an agent can start charged work, unless the owner allowed it without
//! asking within limits (`without_asking`).
use super::*;
use crate::durable_state::acquire_choices::AcquireOption;
use crate::local::{
    ControlPlaneRequest, MachineAcquisitionChoice, MachineAcquisitionEstimate,
    MachineAcquisitionRequest, MachineAcquisitionResult, MachineAllocationCapability,
};
use crate::runtime::command::KernelCommand;
use crate::session::{MachineApprovalReceipt, MachineApprovalReceiptState, RuntimeInteraction};
use sha2::Digest;

/// Every machine acquisition decision's id starts with this; the rest is derived from the request.
const ACQUISITION_DECISION_PREFIX: &str = "machine-acquisition-";

/// How long the owner has to decide before the request is not sent.
const ACQUISITION_DECISION_SECONDS: u64 = 300;
/// The request identities whose approved request has been sent (see `Approval::Replay`).
const ACQUISITION_SENT_PREFIX: &str = "machine-use-";
const ACQUISITION_SENT_EVENT: &str = "compute.acquisition_sent";

/// A machine acquisition decision is the one kernel operation an agent may answer for the person: the
/// holder above the requester (`agent answer`) or an agent of the same owner in another Room
/// (`agent answer --room`). The requester and its own sub-agents never may: see
/// `refuse_self_approval`.
pub(crate) fn is_machine_acquisition_decision(id: &str) -> bool {
    id.starts_with(ACQUISITION_DECISION_PREFIX)
}

impl KernelRuntimeOwnedState {
    /// The capability revision the first send of this request identity went out at, if one did.
    fn first_acquisition_send(
        &self,
        identity: &str,
        owner: &str,
    ) -> Result<Option<String>, DaemonError> {
        Ok(self
            .durable_state_store
            .load_subject_events_by_kind_after(identity, ACQUISITION_SENT_EVENT, 0, 200)?
            .into_iter()
            .find(|event| event.payload["owner"] == owner)
            .and_then(|event| event.payload["revision"].as_str().map(str::to_owned)))
    }

    /// The one durable first use of an approved request: the first journal entry for the identity
    /// wins, and every later try reads it. It is written before the request is posted, so a post
    /// never exists without it: an approved request that has been sent may hold a charged allocation
    /// whose response was lost, and only it, replayed, can find that allocation again.
    fn spend_acquisition_send(
        &self,
        identity: &str,
        owner: &str,
        revision: &str,
    ) -> Result<String, DaemonError> {
        if let Some(first) = self.first_acquisition_send(identity, owner)? {
            return Ok(first);
        }
        self.durable_state_store.append_event(
            ACQUISITION_SENT_EVENT,
            Some(identity.to_owned()),
            serde_json::json!({"owner":owner,"revision":revision}),
        )?;
        self.first_acquisition_send(identity, owner)?
            .ok_or_else(|| {
                acquisition_error(
                    "acquisition_unavailable",
                    "The approval could not be recorded. Retry this request_id",
                )
            })
    }

    /// A machine acquisition needs an OK from outside the subtree that asked for it, so an agent cannot
    /// approve its own request or have a sub-agent do it. Checked by the answering agent's
    /// authenticated identity at the kernel, never by what the answer claims.
    pub(super) fn refuse_self_approval(
        &self,
        interaction: &RuntimeInteraction,
        answering: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        let Some(requester) = interaction
            .related_agent_id()
            .filter(|_| is_machine_acquisition_decision(interaction.id()))
        else {
            return Ok(());
        };
        // The whole agent tree, not the answering agent's Room: a sub-agent spawned into another
        // Room keeps its spawner as its parent, so the requester can sit in a different Room.
        let agents = self.agent_store.list_agents();
        let own_subtree = answering.id() == requester
            || crate::agent::authority_limit::ancestors(answering, &agents)
                .iter()
                .any(|ancestor| ancestor.id() == requester);
        if own_subtree {
            return Err(crate::runtime::room_tool_admission::denied(
                "An agent cannot approve a machine acquisition it or its sub-agents asked for; another agent or the person must answer it",
            ));
        }
        Ok(())
    }
}

pub(crate) use without_asking::AcquisitionHold;

/// How an acquisition was allowed to go ahead.
#[derive(Debug)]
pub(crate) enum Approval {
    /// The person asked, the owner approved it, or the owner's /sudo covers it.
    Owner,
    /// Within the owner's limits for acquiring without asking, or a retry of a request admitted
    /// before; the service's answer settles it (`settle_acquisition`).
    WithoutAsking(without_asking::AcquisitionHold),
    /// The owner approved this request and it has been sent, so a try at another quote (the rate
    /// or the offer changed, the response was lost) is not a new request: it goes again with the
    /// capability revision it was approved at. The service answers an accepted request with its
    /// allocation and refuses one it never accepted as stale, so nothing is allocated at terms
    /// nobody approved, and the owner is not asked again for a machine that may already be charged.
    Replay { capability_revision: String },
}

/// Names the accounts that stayed behind: another Claude account may have come along.
fn omitted_claude_note(labels: &[String]) -> String {
    let names = labels
        .iter()
        .map(|label| format!("\"{label}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Not brought to this machine: {names}. A Claude account comes along only with a setup token, not with a normal sign-in. Create a one-year Claude setup token in Provider Accounts on your computer, or start a Claude agent on this machine to raise the setup-token card."
    )
}

impl KernelRuntimeState {
    /// With no account limits to bound the owner's own (the tests that predate them).
    #[cfg(test)]
    pub(crate) async fn approve_machine_acquisition(
        &self,
        command: &KernelCommand,
        request: &ControlPlaneRequest,
        capability: Option<&MachineAllocationCapability>,
    ) -> Result<Approval, DaemonError> {
        self.approve_machine_acquisition_within(
            command,
            request,
            capability,
            &limits::AccountBound::None,
        )
        .await
    }

    /// `bound` is what the account's limits say now: the owner's no-ask limits never exceed them.
    pub(crate) async fn approve_machine_acquisition_within(
        &self,
        command: &KernelCommand,
        request: &ControlPlaneRequest,
        capability: Option<&MachineAllocationCapability>,
        bound: &limits::AccountBound,
    ) -> Result<Approval, DaemonError> {
        let Some(subject) = self.acquisition_subject(command, request)? else {
            return Ok(Approval::Owner);
        };
        let AcquisitionSubject {
            room,
            owner,
            agent,
            request_id,
            id,
            identity,
        } = subject;
        let agent = agent.as_deref();
        let request_id = &request_id;
        // The one machine acquisition toggle decides (row 405): no /sudo shortcut around its single card.
        if self
            .owned
            .durable_state_store
            .load_subject_events_by_kind(&id, "compute.acquisition_approved", 1)?
            .iter()
            .any(|event| event.payload["owner"] == owner.as_str())
        {
            return self.send_approved(&identity, &owner, request);
        }
        // An approved request that was sent keeps its approval whatever the quote says now: the
        // owner is not asked again for a machine that may already be charged under it.
        if let Some(first) = self.owned.first_acquisition_send(&identity, &owner)? {
            return Ok(Approval::Replay {
                capability_revision: first,
            });
        }
        // Asking again while the owner's card is open shows no second card.
        if let Some(waiting) = self.open_owner_wait(&room, &id) {
            return Err(acquisition_error(
                super::owner_wait::WAITING_FOR_OWNER,
                &waiting,
            ));
        }
        let outside_limits = match self.admit_without_asking(
            &room,
            agent.unwrap_or_default(),
            request,
            capability,
            bound,
        )? {
            without_asking::Admission::Within(hold) => return Ok(Approval::WithoutAsking(hold)),
            without_asking::Admission::Off => None,
            without_asking::Admission::Outside(reason) => Some(reason),
        };
        // A machine the account has no room for is refused before the person is asked: their yes would only be refused
        // after the card, and a request the service refused is closed. The service still decides; this is its own count. A retry of a request already sent or admitted never gets here: it replays.
        if let (ControlPlaneRequest::Acquire { .. }, Some(machines)) =
            (request, capability.and_then(|c| c.account_machines))
        {
            if machines.in_use >= machines.allowed {
                return Err(acquisition_error(
                    "account_machine_limit",
                    &format!(
                        "The account allows {} and {} in use, so this was not asked of the person. Release one, or raise the limit: chariox machine limits --machines N (a raise goes to the person)",
                        limits::plural_machines(machines.allowed),
                        machines.in_use
                    ),
                ));
            }
        }
        let description = match (request, capability) {
            (
                ControlPlaneRequest::AcquireJob {
                    needs, timeout_s, ..
                },
                Some(capability),
            ) => {
                let class = super::job_compute::select_job_class(capability, needs)?;
                let minutes = timeout_s.saturating_add(59) / 60;
                format!("Run this job on a VM ({}, {} CPUs, {} MiB) at {} {} per minute? The command limit is {minutes} minutes; charges continue through startup and until deletion.", class.class_id, class.vcpu, class.usable_memory_mib, money(class.rate_per_minute.amount_micros), class.rate_per_minute.currency)
            }
            (
                ControlPlaneRequest::Acquire {
                    class_id: Some(class_id),
                    region,
                    ..
                },
                Some(capability),
            ) => {
                // The service validates the choice; the card names what it lists, or the bare request.
                match capability.offers.iter().find(|option| {
                    &option.class_id == class_id
                        && region.as_ref().is_none_or(|region| &option.region == region)
                }) {
                    Some(option) => format!(
                        "Acquire {} in {} ({} CPUs, {} GB) at {} {} per minute? The total depends on how long you keep it.",
                        option.class_id, option.region, option.vcpu, option.ram_gb,
                        money(option.rate_per_minute.amount_micros), option.rate_per_minute.currency
                    ),
                    None => format!(
                        "Acquire {class_id}{} at the connected service's quoted rate?",
                        region.as_ref().map(|region| format!(" in {region}")).unwrap_or_default()
                    ),
                }
            }
            (_, Some(capability)) => capability
                .offer
                .as_ref()
                .map(|offer| {
                    if let Some(rate) = &offer.rate_per_minute {
                        return format!(
                            "Acquire {} ({} CPUs, {} GB) at {} {} per minute? The total depends on how long you keep it.",
                            offer.machine_type, offer.vcpu, offer.ram_gb,
                            money(rate.amount_micros), rate.currency
                        );
                    }
                    format!(
                        "Acquire {} ({} CPUs, {} GB) for {} {} per {:?}?",
                        offer.machine_type,
                        offer.vcpu,
                        offer.ram_gb,
                        offer.terms.amount,
                        offer.terms.currency,
                        offer.terms.period
                    )
                })
                .unwrap_or_else(|| {
                    "Acquire a machine at the connected service's quoted rate?".into()
                }),
            _ => {
                return Err(acquisition_error(
                    "capacity_unavailable",
                    "The connected service has no machine offer, so this try was not sent",
                ))
            }
        };
        let description = match request {
            ControlPlaneRequest::Acquire { logins, .. } => {
                format!("{description} {}", self.logins_sentence(logins))
            }
            _ => description,
        };
        let description = match outside_limits {
            Some(reason) => format!("{description} Asked because {reason}."),
            None => description,
        };
        // The owner tells the Room's agents apart by name, and decides on what the machine is for (row 257).
        let title = machine_request_title(
            agent.map(|agent| {
                self.owned
                    .agent_store
                    .get_agent(agent)
                    .ok()
                    .map(|known| known.alias().unwrap_or(known.agent_ref()).to_owned())
                    .or_else(|| {
                        self.owned
                            .session_store
                            .get_session(&room)
                            .ok()
                            .and_then(|session| session.agent_display_name(agent))
                    })
                    .unwrap_or_else(|| agent.to_owned())
            }),
            self.owned.pending_machine_acquires.purpose(request_id),
        );
        let timeout_s = match request {
            ControlPlaneRequest::Acquire { timeout_s, .. } => *timeout_s,
            _ => None,
        };
        if let Err(error) = self.change_machine_receipts(&room, |session| {
            session.withdraw_expired_machine_approval(&id)
        }) {
            tracing::warn!(%error, "could not clear expired machine approval receipt");
        }
        // Each card attempt gets a fresh interaction id (while kernel_operation_id stays `id`)
        // so retrying the same request_id after a timed-out card raises a new card rather than
        // colliding with the closed card's id, holder occurrence, or drop-cleanup.
        let card_id = format!("{id}-{:016x}", rand::random::<u64>());
        let super::runtime_interaction_owned_state::InteractionRequest(kind, mut interaction) =
            super::runtime_interaction_owned_state::InteractionRequest::machine_acquisition(
                &card_id,
                &id,
                &title,
                description,
                capability.and_then(|capability| capability.account_machines),
                capability.and_then(|capability| capability.account_spend.as_ref()),
                timeout_s,
            );
        let receipt_message = format!("{title} — {}", interaction.message());
        if let Some(agent) = agent {
            interaction = interaction.with_related_agent_id(agent.into());
        }
        if room.is_empty() {
            interaction = interaction.with_timeout_sec(ACQUISITION_DECISION_SECONDS);
        }
        let receiver = match self
            .create_kernel_operation_interaction(kind, &room, &owner, interaction)
            .await
        {
            Ok(receiver) => receiver,
            Err(error) => {
                if let Some(waiting) = self.open_owner_wait(&room, &id) {
                    return Err(acquisition_error(
                        super::owner_wait::WAITING_FOR_OWNER,
                        &waiting,
                    ));
                }
                return Err(error);
            }
        };
        self.owned
            .pending_machine_acquires
            .record_card(request_id, &card_id);
        let wait = super::owner_wait::OwnerWait {
            room: room.clone(),
            agent: agent.map(str::to_owned),
            card_id: card_id.clone(),
            label: "Machine acquisition".into(),
            lifetime: Duration::from_secs(ACQUISITION_DECISION_SECONDS),
            // A job's own acquisition is no provider tool call: it waits for the whole card.
            in_call: matches!(request, ControlPlaneRequest::Acquire { .. })
                .then_some(super::owner_wait::IN_CALL),
        };
        let waited = self
            .wait_for_owner(wait, receiver, {
                let (id, card_id, owner, agent, room, service_request_id) = (
                    id.clone(),
                    card_id.clone(),
                    owner.clone(),
                    agent.map(str::to_owned),
                    room.clone(),
                    request_id.clone(),
                );
                let receipt_message = receipt_message.clone();
                move |state, answer| {
                    settle_acquisition(
                        state,
                        AcquisitionCard {
                            room: &room,
                            approval_id: &id,
                            card_id: &card_id,
                            owner: &owner,
                            service_request_id: &service_request_id,
                        },
                        agent,
                        receipt_message,
                        answer,
                    )
                }
            })
            .await?;
        match waited {
            super::owner_wait::Waited::Waiting(message) => {
                return Err(acquisition_error(
                    super::owner_wait::WAITING_FOR_OWNER,
                    &message,
                ));
            }
            super::owner_wait::Waited::Ended(outcome) => match outcome.status {
                "approved" => {}
                "denied" => {
                    return Err(acquisition_error("acquisition_denied", &outcome.message));
                }
                "failed" => {
                    return Err(acquisition_error(
                        "acquisition_unavailable",
                        &outcome.message,
                    ));
                }
                _ => {
                    return Err(acquisition_error(
                        "acquisition_unanswered",
                        &outcome.message,
                    ));
                }
            },
        }
        // The card is gone; the receipt keeps the approved request visible until the service answers.
        self.save_machine_receipt(
            &room,
            MachineApprovalReceipt {
                id,
                shown_in_agent_id: agent.map(str::to_owned),
                message: receipt_message,
                state: MachineApprovalReceiptState::Approving,
                expires_at_ms: None,
            },
        );
        self.send_approved(&identity, &owner, request)
    }

    /// The approved request goes out: its first use is recorded before it is posted, and a request
    /// already sent goes again at the revision it was sent at.
    fn send_approved(
        &self,
        identity: &str,
        owner: &str,
        request: &ControlPlaneRequest,
    ) -> Result<Approval, DaemonError> {
        let revision = request.capability_revision().ok_or_else(|| {
            acquisition_error(
                "invalid_request",
                "This request carries no capability revision",
            )
        })?;
        let first = self
            .owned
            .spend_acquisition_send(identity, owner, revision)?;
        Ok(if first == revision {
            Approval::Owner
        } else {
            Approval::Replay {
                capability_revision: first,
            }
        })
    }

    /// The agent behind a request (the Room it acts in and the owner it acts for), or `None` when the
    /// kernel owner asks themselves. An agent acting for the owner through an access grant has no Room.
    pub(crate) fn agent_caller(
        &self,
        command: &KernelCommand,
    ) -> Result<Option<AgentCaller>, DaemonError> {
        let agent_request = command.external_grant_id().is_some()
            || command.reach_caller_id().is_some()
            || command.caller.metaagent_id.is_some()
            || command.caller.connection_class
                == Some(crate::local::KernelConnectionClass::KernelAgent);
        if !agent_request {
            return Ok(None);
        }
        let reach = command
            .reach_caller_id()
            .and_then(|id| self.reach_for_id(&id));
        let agent = reach
            .as_ref()
            .map(|r| r.agent_id.as_str())
            .or(command.agent_id.as_deref())
            .or(command.caller.metaagent_id.as_deref());
        let agent_room = agent
            .and_then(|agent| self.owned.agent_store.get_agent(agent).ok())
            .map(|a| a.session_id().to_owned())
            .or_else(|| command.session_id.clone());
        // An agent acting for the owner through an access grant has no Room: its decision is one of
        // the owner's cards outside any Room, answered like an App's host offer.
        let (room, owner) = match agent_room {
            Some(room) => {
                let owner = self
                    .owned
                    .session_store
                    .get_session(&room)?
                    .owner_user_id()
                    .to_owned();
                (room, owner)
            }
            None if command.external_grant_id().is_some() => {
                (String::new(), self.kernel_owner_user_id())
            }
            None => {
                return Err(acquisition_error(
                    "approval_required",
                    "An agent allocation needs an active Room for the owner's approval; request it from your Room",
                ));
            }
        };
        Ok(Some(AgentCaller {
            room,
            owner,
            agent: agent.map(str::to_owned),
        }))
    }

    /// Who asks for what: the Room and agent, the id of the owner's card, and the identity under
    /// which its approved request is first sent. None when no owner decision applies.
    fn acquisition_subject(
        &self,
        command: &KernelCommand,
        request: &ControlPlaneRequest,
    ) -> Result<Option<AcquisitionSubject>, DaemonError> {
        let (ControlPlaneRequest::Acquire { request_id, .. }
        | ControlPlaneRequest::AcquireJob { request_id, .. }) = request
        else {
            return Ok(None);
        };
        let Some(AgentCaller { room, owner, agent }) = self.agent_caller(command)? else {
            return Ok(None);
        };
        let agent = agent.as_deref();
        let digest = crate::runtime::command::KernelCommand::from_local_request(
            request_id,
            None,
            None,
            &LocalDaemonRequest::ControlPlane(request.clone()),
        )
        .durable_request_fingerprint();
        let hash = format!(
            "{:x}",
            sha2::Sha256::digest(format!("{digest}:{}", agent.unwrap_or_default()).as_bytes())
        );
        let id = match self.owned.pending_machine_acquires.card_tag(request_id) {
            Some(tag) => format!("{ACQUISITION_DECISION_PREFIX}{tag}-{hash}"),
            None => format!("{ACQUISITION_DECISION_PREFIX}{hash}"),
        };
        let identity = request_status::acquisition_send_identity(&room, agent, request_id);
        Ok(Some(AcquisitionSubject {
            room,
            owner,
            agent: agent.map(str::to_owned),
            request_id: request_id.clone(),
            id,
            identity,
        }))
    }

    /// The service has answered (or failed to) the request the owner approved: its receipt closes.
    pub(crate) fn machine_approval_sent(
        &self,
        command: &KernelCommand,
        request: &ControlPlaneRequest,
    ) {
        let Ok(Some(subject)) = self.acquisition_subject(command, request) else {
            return;
        };
        if let Err(error) = self.change_machine_receipts(&subject.room, |session| {
            session.mark_machine_approval_sent(&subject.id)
        }) {
            tracing::warn!(%error, "could not close the machine approval receipt");
        }
    }

    /// Holds the approved request's "Approving" receipt until the try ends. Dropped before the
    /// post (a failed recheck, a cancelled caller) it withdraws the receipt; after the post began
    /// it settles it as sent, however the await ends.
    pub(crate) fn machine_approval_guard(
        &self,
        command: &KernelCommand,
        request: &ControlPlaneRequest,
    ) -> Option<MachineApprovalGuard> {
        let subject = self.acquisition_subject(command, request).ok().flatten()?;
        Some(MachineApprovalGuard {
            state: self.clone(),
            room: subject.room,
            id: subject.id,
            posting: false,
        })
    }

    /// A restart ended every try that was waiting on the service: no "Approving" line outlives it.
    pub(crate) fn withdraw_interrupted_machine_approvals(&self) {
        for session in self.owned.session_store.list_all_sessions() {
            if session
                .machine_approval_receipts()
                .iter()
                .any(|receipt| receipt.state == MachineApprovalReceiptState::Approving)
            {
                let room = session.id().to_string();
                if let Err(error) = self.change_machine_receipts(&room, |session| {
                    session.withdraw_machine_approval(None)
                }) {
                    tracing::warn!(%error, "could not withdraw an interrupted machine approval");
                }
            }
        }
    }

    fn save_machine_receipt(&self, room: &str, receipt: MachineApprovalReceipt) {
        if let Err(error) = self.change_machine_receipts(room, |session| {
            session.upsert_machine_approval_receipt(receipt);
            true
        }) {
            tracing::warn!(%error, "could not save the machine approval receipt");
        }
    }

    fn change_machine_receipts(
        &self,
        room: &str,
        change: impl FnOnce(&mut crate::session::RuntimeSession) -> bool,
    ) -> Result<(), DaemonError> {
        if room.is_empty() {
            // A grant's decision has no Room to show a receipt in.
            return Ok(());
        }
        let mut sessions = self.owned.session_store.write();
        let mut session = sessions.get_session(room)?;
        if change(&mut session) {
            sessions.restore_session(session);
            drop(sessions);
            self.owned.session_snapshot(room)?;
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(room);
        }
        Ok(())
    }
}

pub(crate) struct MachineApprovalGuard {
    state: KernelRuntimeState,
    room: String,
    id: String,
    posting: bool,
}

impl MachineApprovalGuard {
    /// The request is about to go to the service.
    pub(crate) fn posting(&mut self) {
        self.posting = true;
    }
}

impl Drop for MachineApprovalGuard {
    fn drop(&mut self) {
        let (id, posting) = (self.id.clone(), self.posting);
        if let Err(error) = self.state.change_machine_receipts(&self.room, |session| {
            if posting {
                session.mark_machine_approval_sent(&id)
            } else {
                session.withdraw_machine_approval(Some(&id))
            }
        }) {
            tracing::warn!(%error, "could not settle the machine approval receipt");
        }
    }
}

/// The agent a request comes from (see `agent_caller`).
pub(crate) struct AgentCaller {
    pub(crate) room: String,
    pub(crate) owner: String,
    pub(crate) agent: Option<String>,
}

/// Who asks for what (see `acquisition_subject`).
struct AcquisitionSubject {
    room: String,
    owner: String,
    agent: Option<String>,
    request_id: String,
    id: String,
    identity: String,
}
/// The card's title: who asks, and the purpose it gave, as one sentence the card's message follows.
fn machine_request_title(agent: Option<String>, purpose: Option<String>) -> String {
    let who = agent.unwrap_or_else(|| "An agent".into());
    match purpose {
        Some(purpose) => {
            let end = if purpose.ends_with(['.', '?', '!']) {
                ""
            } else {
                "."
            };
            format!("{who} asks for a machine. Purpose: {purpose}{end}")
        }
        None => format!("{who} asks for a machine and gave no purpose."),
    }
}

struct AcquisitionCard<'a> {
    room: &'a str,
    approval_id: &'a str,
    card_id: &'a str,
    owner: &'a str,
    service_request_id: &'a str,
}

/// Only an explicit Approve allows the acquisition, only an explicit Deny denies it, and a card
/// that closed any other way is `timed_out`: nothing was decided. The approval is recorded here,
/// so a retry with the same request_id finds it whether the agent waited in the call or not.
fn settle_acquisition(
    state: &KernelRuntimeState,
    card: AcquisitionCard<'_>,
    agent: Option<String>,
    receipt_message: String,
    answer: super::owner_wait::OwnerAnswer,
) -> super::owner_wait::OwnerOutcome {
    let AcquisitionCard {
        room,
        approval_id,
        card_id,
        owner,
        service_request_id,
    } = card;
    state
        .owned
        .pending_machine_acquires
        .clear_card(service_request_id, card_id);
    use super::owner_wait::{OwnerAnswer, OwnerOutcome};
    match answer {
        OwnerAnswer::Chose(choice) if choice == "approve" => {
            match state.owned.durable_state_store.append_event(
                "compute.acquisition_approved",
                Some(approval_id.to_owned()),
                serde_json::json!({"owner":owner,"approved_at_ms":crate::session::unix_epoch_ms()}),
            ) {
                Ok(_) => {
                    request_status::record_acquisition_outcome(
                        state,
                        service_request_id,
                        owner,
                        "approved",
                        card_id,
                    );
                    OwnerOutcome {
                        status: "approved",
                        message: "The owner approved this machine. Call chariox.machines.acquire again with the same request_id to acquire it".into(),
                    }
                }
                Err(error) => OwnerOutcome {
                    status: "failed",
                    message: format!("The owner approved, but the kernel could not record it, so nothing was sent: {error}. Ask again with the same request_id"),
                },
            }
        }
        OwnerAnswer::Chose(_) => {
            request_status::record_acquisition_outcome(
                state,
                service_request_id,
                owner,
                "denied",
                card_id,
            );
            OwnerOutcome {
                status: "denied",
                message: "The owner denied this request, so it was not sent to the service; nothing was allocated or charged".into(),
            }
        }
        OwnerAnswer::Unanswered { why, expired } => {
            let already_approved = state
                .owned
                .durable_state_store
                .load_subject_events_by_kind(approval_id, "compute.acquisition_approved", 1)
                .ok()
                .is_some_and(|events| events.iter().any(|event| event.payload["owner"] == owner));
            if !already_approved {
                request_status::record_acquisition_outcome(
                    state,
                    service_request_id,
                    owner,
                    "timed_out",
                    card_id,
                );
            }
            if expired
                && !already_approved
                && state
                    .owned
                    .open_kernel_operation_card_id(room, approval_id)
                    .is_none()
            {
                // The card is gone and no newer retry card is open: the receipt says when it ran out.
                if let Err(error) = state.change_machine_receipts(room, |session| {
                    if session.machine_approval_receipts().iter().any(|receipt| {
                        receipt.id == approval_id
                            && matches!(
                                receipt.state,
                                MachineApprovalReceiptState::Approving
                                    | MachineApprovalReceiptState::Sent
                            )
                    }) {
                        return false;
                    }
                    session.upsert_machine_approval_receipt(MachineApprovalReceipt {
                        id: approval_id.to_owned(),
                        shown_in_agent_id: agent,
                        message: receipt_message,
                        state: MachineApprovalReceiptState::Expired,
                        expires_at_ms: Some(crate::session::unix_epoch_ms()),
                    });
                    true
                }) {
                    tracing::warn!(%error, "could not save the expired machine approval receipt");
                }
            }
            OwnerOutcome {
                status: "timed_out",
                message: format!("The owner's card {card_id} for this request closed without a decision: {why}. It was not sent to the service and nothing was allocated or charged; retry with the same request_id when the owner can answer."),
            }
        }
    }
}
/// The account's limits, when the connected service has them: `None` otherwise.
async fn read_account_limits<P, F>(
    capability: &MachineAllocationCapability,
    plane: &P,
) -> Result<Option<limits::AccountLimits>, DaemonError>
where
    P: Fn(ControlPlaneRequest, String) -> F,
    F: std::future::Future<Output = Result<crate::local::ControlPlaneResponse, DaemonError>>,
{
    if !capability.actions.iter().any(|action| action == "limits") {
        return Ok(None);
    }
    let response = plane(ControlPlaneRequest::Limits {}, "machines:limits".into()).await?;
    limits::AccountLimits::from_response(&response)
        .map(Some)
        .ok_or_else(|| {
            acquisition_error("invalid_response", "The service returned no account limits")
        })
}
pub(super) fn money(amount_micros: u64) -> String {
    format!("{:.6}", amount_micros as f64 / 1_000_000.0)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
/// The service does not know the allocation: say so and where a valid one comes from.
fn unknown_allocation(error: DaemonError, allocation_ref: &str) -> DaemonError {
    if crate::runtime::cloud_api_client::cloud_error_code(&error) == Some("not_found") {
        return acquisition_error(
            "not_found",
            &format!(
                "No machine {allocation_ref} belongs to this account; use the allocation_ref an acquire returned"
            ),
        );
    }
    error
}
pub(super) fn acquisition_error(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

pub(crate) fn machine_tool_specs() -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
    use crate::transport::runtime_tools::RuntimeToolSpec;
    let schema = |properties, required| serde_json::json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    [
        ("chariox.machines.options", "Machines you can acquire: class_id, region, size, rate, architecture, and stock. Filter by query (class, region, architecture, or note), region, architecture, min_vcpu, min_ram_gb, and max_rate_per_minute_micros.", schema(serde_json::json!({"query":{"type":"string"},"region":{"type":"string"},"architecture":{"type":"string"},"min_vcpu":{"type":"integer","minimum":1},"min_ram_gb":{"type":"integer","minimum":1},"max_rate_per_minute_micros":{"type":"integer","minimum":0}}),serde_json::json!([]))),
        ("chariox.machines.acquire", "Acquire a machine to run work elsewhere. Pass class_id (and region when the class is offered in several) from chariox.machines.options; nothing is picked for you. One out of stock is refused with those in stock. The kernel asks the owner first unless they let agents acquire without asking: then any size goes ahead with no card while the day's cost stays within their daily budget (the Room records class, rate and cost); otherwise the card says why. Unanswered after 60 s it returns waiting_for_owner and the answer (approved, denied, timed_out) reaches your inbox: call again with the same request_id. Returns allocation_ref; poll status until access is available, then reach the kernel with Room commands. timeout_s is the hard stop; release when done. Reuse request_id to retry after a lost response, timeout or refusal: it keeps the first try's option and returns the accepted allocation. Use a new one only when a refusal says the service closed the old one. Say in purpose, in one line, what it is for. No login is copied unless logins names it (provider, account_profile); the owner sees which.", schema(serde_json::json!({"request_id":{"type":"string"},"class_id":{"type":"string"},"region":{"type":"string"},"timeout_s":{"type":"integer","minimum":1},"purpose":{"type":"string"},"logins":{"type":"array","items":{"type":"object","properties":{"provider":{"type":"string"},"account_profile":{"type":"string"}},"required":["provider","account_profile"],"additionalProperties":false}}}),serde_json::json!([]))),
        ("chariox.machines.status", "Read an allocation by allocation_ref (state, verified target kernel, build toolchain), read a local acquire request by request_id without calling the service, or pass neither to list the owner's live allocations (ref, class, region, state, created, hard stop). Charges continue until deletion is confirmed.", schema(serde_json::json!({"allocation_ref":{"type":"string"},"request_id":{"type":"string"}}),serde_json::json!([]))),
        ("chariox.machines.release", "Delete an acquired machine when its work is finished. Returns the allocation state; poll status until deleted to confirm the allocation has ended.", schema(serde_json::json!({"allocation_ref":{"type":"string"}}),serde_json::json!(["allocation_ref"]))),
    ].into_iter().map(|(name,description,input_schema)|RuntimeToolSpec{name:name.into(),description:description.into(),input_schema}).collect()
}

/// The account's limits tools: listed only while the kernel has a connected account, like enrolling.
pub(crate) fn limits_tool_specs() -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
    use crate::transport::runtime_tools::RuntimeToolSpec;
    let schema = |properties, required| serde_json::json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    [
        ("chariox.machines.limits", "Read the account's machine limits (machines at once, spend per day) and the owner's daily budget for acquiring unasked.", schema(serde_json::json!({}),serde_json::json!([]))),
        ("chariox.machines.set_limits", "Change account limits or the no_ask daily budget. Lowers apply; raises require the person’s /sudo naming the scope and exact bounds. A refusal gives the owner step. Spend is in millionths. no_ask has no machine count: only spend_per_day_micros.", schema(serde_json::json!({"scope":{"type":"string","enum":["account","no_ask"]},"machines_at_once":{"type":"integer","minimum":1},"spend_per_day_micros":{"type":"integer","minimum":0}}),serde_json::json!([]))),
    ].into_iter().map(|(name,description,input_schema)|RuntimeToolSpec{name:name.into(),description:description.into(),input_schema}).collect()
}
impl KernelRuntimeState {
    pub(crate) async fn machine_tool(
        &self,
        token: &str,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Args {
            request_id: Option<String>,
            allocation_ref: Option<String>,
            class_id: Option<String>,
            region: Option<String>,
            timeout_s: Option<u64>,
            purpose: Option<String>,
            logins: Option<Vec<crate::local::MachineLogin>>,
            scope: Option<crate::local::LimitScope>,
            machines_at_once: Option<u32>,
            spend_per_day_micros: Option<u64>,
            query: Option<String>,
            architecture: Option<String>,
            min_vcpu: Option<u32>,
            min_ram_gb: Option<u32>,
            max_rate_per_minute_micros: Option<u64>,
        }
        let args: Args = serde_json::from_value(args).map_err(|_| {
            acquisition_error(
                "invalid_request",
                "Use request_id, class_id, region, timeout_s, purpose and logins (provider and account_profile each) for acquire, allocation_ref or request_id for status, allocation_ref for release, scope, machines_at_once and spend_per_day_micros for set_limits, query, region, architecture, min_vcpu, min_ram_gb and max_rate_per_minute_micros for options, and no arguments for limits",
            )
        })?;
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(token);
        let [run] = runs.as_slice() else {
            return Err(acquisition_error(
                "not_allowed",
                "Machine tools need one active agent",
            ));
        };
        let reach = self
            .reach_for_id(&format!("{}{}", super::reach::REACH_PREFIX, run.id()))
            .ok_or_else(|| {
                acquisition_error(
                    "not_allowed",
                    "Only a running agent of the kernel owner may acquire machines",
                )
            })?;
        let allocation_ref = || {
            args.allocation_ref
                .clone()
                .ok_or_else(|| acquisition_error("invalid_request", "allocation_ref is required"))
        };
        let request = match tool {
            "chariox.machines.options" => MachineAcquisitionRequest::Options {
                query: args.query.clone(),
                region: args.region.clone(),
                architecture: args.architecture.clone(),
                min_vcpu: args.min_vcpu,
                min_ram_gb: args.min_ram_gb,
                max_rate_per_minute_micros: args.max_rate_per_minute_micros,
            },
            "chariox.machines.acquire" => MachineAcquisitionRequest::Acquire {
                request_id: args.request_id.clone(),
                class_id: args.class_id.clone(),
                region: args.region.clone(),
                timeout_s: args.timeout_s,
                purpose: args.purpose.clone(),
                logins: args.logins.clone(),
            },
            "chariox.machines.status" => MachineAcquisitionRequest::Status {
                allocation_ref: args.allocation_ref.clone(),
                request_id: args.request_id.clone(),
            },
            "chariox.machines.release" => MachineAcquisitionRequest::Release {
                allocation_ref: allocation_ref()?,
            },
            "chariox.machines.limits" => MachineAcquisitionRequest::Limits {},
            "chariox.machines.set_limits" => MachineAcquisitionRequest::SetLimits {
                scope: args.scope.unwrap_or_default(),
                machines_at_once: args.machines_at_once,
                spend_per_day_micros: args.spend_per_day_micros,
            },
            _ => {
                return Err(acquisition_error(
                    "invalid_request",
                    "Unknown machine action",
                ));
            }
        };
        let origin = &reach.origin();
        let caller = self
            .owned
            .agent_store
            .get_agent(&reach.agent_id)
            .ok()
            .map(|agent| AgentCaller {
                room: agent.session_id().to_owned(),
                owner: reach.owner_user_id.clone(),
                agent: Some(reach.agent_id.clone()),
            });
        let mut resolved_request_id = args.request_id.clone();
        let result = match self
            .machine_acquire_with_id(
                &reach.agent_id,
                request,
                caller,
                Some(&mut resolved_request_id),
                |request, command_id| async move {
                    self.job_control_plane(origin, &request, &command_id).await
                },
            )
            .await
        {
            Ok(result) => result,
            // Not a refusal: the owner's card is open and the answer arrives as an event.
            Err(DaemonError::MachineRequest { code, message })
                if code == super::owner_wait::WAITING_FOR_OWNER =>
            {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "status": code, "request_id": resolved_request_id, "message": message,
                    }),
                });
            }
            Err(error) => return Err(error),
        };
        // A ready machine's status also tells the agent which build toolchain its target has installed.
        let ready_target = match &result {
            MachineAcquisitionResult::Machine(crate::local::ControlPlaneResponse::Machine {
                state,
                kernel_target,
                ..
            }) if tool == "chariox.machines.status" && state == "ready" => kernel_target.clone(),
            _ => None,
        };
        let mut payload = serde_json::to_value(result)
            .map_err(|e| acquisition_error("invalid_response", &e.to_string()))?;
        if tool == "chariox.machines.acquire" {
            let owner = self.provider_account_authority_owner_user_id(&reach.owner_user_id);
            if let Ok(omitted) =
                crate::runtime::provider_account_portability::omitted_claude_accounts(
                    self.provider_account_profile_registry(),
                    &owner,
                )
            {
                if !omitted.is_empty() {
                    let labels: Vec<String> = omitted
                        .iter()
                        .map(|profile| {
                            if profile.label.is_empty() {
                                profile.profile_id.clone()
                            } else {
                                profile.label.clone()
                            }
                        })
                        .collect();
                    payload["omitted_claude_accounts"] = serde_json::json!(labels);
                    payload["claude_login_note"] = serde_json::json!(omitted_claude_note(&labels));
                }
            }
        }
        if let Some(target) = ready_target {
            payload["build_toolchain"] = self
                .target_build_toolchain(&target.kernel_id, &origin.harness)
                .await;
        }
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }

    /// Options, acquire, status and release for any caller: `key` names who asked (an agent, or the
    /// owner) for the request-id rows, and `plane` sends one request to the connected service
    /// under that caller's authority (and its owner card). The owner CLI, an agent acting through
    /// a grant and a Room agent all acquire through here.
    pub(crate) async fn machine_acquire<P, F>(
        &self,
        key: &str,
        request: MachineAcquisitionRequest,
        caller: Option<AgentCaller>,
        plane: P,
    ) -> Result<MachineAcquisitionResult, DaemonError>
    where
        P: Fn(ControlPlaneRequest, String) -> F,
        F: std::future::Future<Output = Result<crate::local::ControlPlaneResponse, DaemonError>>,
    {
        self.machine_acquire_with_id(key, request, caller, None, plane)
            .await
    }

    async fn machine_acquire_with_id<P, F>(
        &self,
        key: &str,
        request: MachineAcquisitionRequest,
        caller: Option<AgentCaller>,
        resolved_request_id: Option<&mut Option<String>>,
        plane: P,
    ) -> Result<MachineAcquisitionResult, DaemonError>
    where
        P: Fn(ControlPlaneRequest, String) -> F,
        F: std::future::Future<Output = Result<crate::local::ControlPlaneResponse, DaemonError>>,
    {
        // Local request-id lookup and mutually exclusive status inputs resolve without calling
        // the connected machine service.
        match &request {
            MachineAcquisitionRequest::Status {
                allocation_ref: Some(_),
                request_id: Some(_),
            } => {
                return Err(acquisition_error(
                    "invalid_request",
                    "Pass allocation_ref, request_id, or neither for machine status, not both",
                ));
            }
            MachineAcquisitionRequest::Status {
                allocation_ref: None,
                request_id: Some(request_id),
            } => {
                return Ok(MachineAcquisitionResult::RequestStatus(
                    self.machine_request_status(key, request_id, caller.as_ref())?,
                ));
            }
            _ => {}
        }
        let caps = plane(
            ControlPlaneRequest::Capabilities {},
            "machines:capabilities".into(),
        )
        .await?;
        let crate::local::ControlPlaneResponse::Capabilities {
            machine_allocation: Some(capability),
        } = caps
        else {
            return Err(acquisition_error(
                "capacity_unavailable",
                "This kernel has no connected machine service",
            ));
        };
        match request {
            MachineAcquisitionRequest::Options {
                query,
                region,
                architecture,
                min_vcpu,
                min_ram_gb,
                max_rate_per_minute_micros,
            } => Ok(MachineAcquisitionResult::Options {
                options: choice::matching_options(
                    capability.offers,
                    &choice::OptionFilter {
                        query,
                        region,
                        architecture,
                        min_vcpu,
                        min_ram_gb,
                        max_rate_per_minute_micros,
                    },
                ),
                default: capability.offer,
                account_machines: capability.account_machines,
                account_spend: capability.account_spend,
            }),
            MachineAcquisitionRequest::Limits {} => {
                let account = read_account_limits(&capability, &plane).await?;
                Ok(MachineAcquisitionResult::Limits {
                    limits: self.limits_reading(account.as_ref()),
                })
            }
            MachineAcquisitionRequest::SetLimits {
                scope,
                machines_at_once,
                spend_per_day_micros,
            } => {
                if machines_at_once.is_none() && spend_per_day_micros.is_none() {
                    return Err(acquisition_error(
                        "invalid_request",
                        "Name machines_at_once or spend_per_day_micros to change",
                    ));
                }
                if machines_at_once.is_some() && scope == crate::local::LimitScope::NoAsk {
                    return Err(acquisition_error(
                        "invalid_request",
                        "Acquiring without asking has no machine count: its one limit is the daily budget, spend_per_day_micros. machines_at_once belongs to scope account",
                    ));
                }
                let mut account = read_account_limits(&capability, &plane).await?;
                match scope {
                    crate::local::LimitScope::Account => {
                        let current = account.clone().ok_or_else(limits::no_account_limits)?;
                        let to = crate::local::AccountLimitValues {
                            machines_at_once: machines_at_once
                                .unwrap_or(current.values.machines_at_once),
                            spend_per_day_micros: spend_per_day_micros
                                .unwrap_or(current.values.spend_per_day_micros),
                        };
                        if to != current.values {
                            let response = plane(
                                ControlPlaneRequest::SetLimits {
                                    expected_version: current.version,
                                    machines_at_once: to.machines_at_once,
                                    spend_per_day_micros: to.spend_per_day_micros,
                                    approval: None,
                                },
                                "machines:set_limits".into(),
                            )
                            .await?;
                            account =
                                Some(limits::AccountLimits::from_response(&response).ok_or_else(
                                    || {
                                        acquisition_error(
                                            "invalid_response",
                                            "The service returned no account limits",
                                        )
                                    },
                                )?);
                        }
                    }
                    crate::local::LimitScope::NoAsk => {
                        if let Some(budget) = spend_per_day_micros {
                            self.change_no_ask_budget(caller, budget, account.as_ref())
                                .await?;
                        }
                    }
                }
                Ok(MachineAcquisitionResult::Limits {
                    limits: self.limits_reading(account.as_ref()),
                })
            }
            MachineAcquisitionRequest::Acquire {
                request_id,
                class_id,
                region,
                timeout_s,
                purpose,
                logins,
            } => {
                let daemon_id = self.owned.config_projection.snapshot().daemon_id;
                let (request_id, service_request_id, _anonymous_guard) = match request_id {
                    Some(request_id) => {
                        let service_request_id =
                            choice::service_request_id(&daemon_id, key, &request_id);
                        (request_id, service_request_id, None)
                    }
                    None => {
                        let preview =
                            choice::acquire_choice(&capability, class_id.clone(), region.clone())?;
                        if let Some(ref caller) = caller {
                            let anon_key = pending::AnonymousAcquireKey {
                                key: key.to_owned(),
                                room: caller.room.clone(),
                                owner: caller.owner.clone(),
                                agent: caller.agent.clone(),
                                raw_class_id: class_id.clone(),
                                raw_region: region.clone(),
                                option_class_id: preview.class_id().map(str::to_owned),
                                option_region: preview.region().map(str::to_owned),
                                timeout_s,
                                purpose: pending::normalize_purpose(purpose.as_deref()),
                                logins: logins.clone(),
                            };
                            let join_in_flight = !self.no_ask_enabled();
                            let (request_id, service_request_id, guard) = self
                                .owned
                                .pending_machine_acquires
                                .acquire_or_join_anonymous(
                                    self.clone(),
                                    anon_key,
                                    &daemon_id,
                                    join_in_flight,
                                );
                            (request_id, service_request_id, Some(guard))
                        } else {
                            let tag =
                                pending::anonymous_card_tag(class_id.as_deref(), region.as_deref());
                            let request_id =
                                format!("machine-{tag}-{:032x}", rand::random::<u128>());
                            let service_request_id =
                                choice::service_request_id(&daemon_id, key, &request_id);
                            (request_id, service_request_id, None)
                        }
                    }
                };
                if let Some(slot) = resolved_request_id {
                    *slot = Some(request_id.clone());
                }
                let (option, logins) =
                    self.acquire_option(key, &request_id, &capability, class_id, region, logins)?;
                let _card_tag = self
                    .owned
                    .pending_machine_acquires
                    .hold_card_tag(&service_request_id, pending::request_card_tag(&request_id));
                let _purpose = self
                    .owned
                    .pending_machine_acquires
                    .hold_purpose(&service_request_id, purpose.as_deref());
                let allocation = match plane(
                    ControlPlaneRequest::Acquire {
                        capability_revision: capability.revision.clone(),
                        request_id: service_request_id.clone(),
                        class_id: option.class_id().map(str::to_owned),
                        region: option.region().map(str::to_owned),
                        timeout_s,
                        logins: logins.clone(),
                    },
                    format!("machine:{service_request_id}:acquire"),
                )
                .await
                {
                    Ok(result) => result,
                    // The owner's card is open: the option stays as it is and the answer comes later.
                    Err(DaemonError::MachineRequest { code, message })
                        if code == super::owner_wait::WAITING_FOR_OWNER =>
                    {
                        return Err(DaemonError::MachineRequest { code, message });
                    }
                    Err(error) => {
                        self.close_acquire_option(key, &request_id, &option, &error)?;
                        // The caller retries with its own request_id, not the service's derived one.
                        let error = without_asking::name_agent_request(
                            error,
                            &service_request_id,
                            &request_id,
                        );
                        return Err(choice::acquire_refusal(
                            error,
                            &capability,
                            &option,
                            &request_id,
                        ));
                    }
                };
                let crate::local::ControlPlaneResponse::Machine { allocation_ref, .. } =
                    &allocation
                else {
                    return Err(acquisition_error(
                        "invalid_response",
                        "The service returned no allocation",
                    ));
                };
                self.accept_acquire_option(key, &request_id, &option, &logins, allocation_ref)?;
                // The service decides whether the choice can be acquired, and replays a retry of one it accepted.
                let chosen = match option {
                    AcquireOption::Named { class_id, region } => MachineAcquisitionChoice::Option {
                        option: capability.offers.into_iter().find(|option| {
                            option.class_id == class_id
                                && region
                                    .as_ref()
                                    .is_none_or(|region| &option.region == region)
                        }),
                    },
                    AcquireOption::ServiceDefault => MachineAcquisitionChoice::ServiceDefault {
                        offer: capability.offer,
                    },
                };
                Ok(MachineAcquisitionResult::Acquired {
                    allocation,
                    chosen,
                    estimate: MachineAcquisitionEstimate::unknown(),
                    logins,
                })
            }
            MachineAcquisitionRequest::Status {
                allocation_ref: None,
                request_id: None,
            } => {
                let crate::local::ControlPlaneResponse::Machines { machines, .. } =
                    plane(ControlPlaneRequest::List {}, "machines:list".into()).await?
                else {
                    return Err(acquisition_error(
                        "invalid_response",
                        "The service returned no allocation list",
                    ));
                };
                Ok(MachineAcquisitionResult::Machine(
                    crate::local::ControlPlaneResponse::Machines {
                        machines: machines
                            .into_iter()
                            .filter(|m| m.state != "deleted")
                            .collect(),
                        saved_states: Vec::new(),
                    },
                ))
            }
            MachineAcquisitionRequest::Status {
                allocation_ref: Some(allocation_ref),
                request_id: None,
            } => Ok(MachineAcquisitionResult::Machine(
                plane(
                    ControlPlaneRequest::Get {
                        allocation_ref: allocation_ref.clone(),
                    },
                    "machines:status".into(),
                )
                .await
                .map_err(|error| unknown_allocation(error, &allocation_ref))?,
            )),
            MachineAcquisitionRequest::Status {
                request_id: Some(_),
                ..
            } => unreachable!("handled before contacting the machine service"),
            MachineAcquisitionRequest::Release { allocation_ref } => {
                let current = plane(
                    ControlPlaneRequest::Get {
                        allocation_ref: allocation_ref.clone(),
                    },
                    "machines:release:get".into(),
                )
                .await
                .map_err(|error| unknown_allocation(error, &allocation_ref))?;
                let crate::local::ControlPlaneResponse::Machine { revision, .. } = current else {
                    return Err(acquisition_error(
                        "invalid_response",
                        "The service returned another allocation",
                    ));
                };
                let mut answer = plane(
                    ControlPlaneRequest::Release {
                        allocation_ref: allocation_ref.clone(),
                        capability_revision: capability.revision,
                        request_id: format!("release:{allocation_ref}"),
                        expected_revision: revision,
                    },
                    "machines:release".into(),
                )
                .await?;
                // The service may take a moment to start deleting; its answer is the truth, so a
                // machine that still shows another state afterwards was not released.
                for _ in 0..RELEASE_POLLS {
                    if release_started(&answer) {
                        break;
                    }
                    tokio::time::sleep(RELEASE_POLL_INTERVAL).await;
                    answer = plane(
                        ControlPlaneRequest::Get {
                            allocation_ref: allocation_ref.clone(),
                        },
                        "machines:release:get".into(),
                    )
                    .await?;
                }
                if let crate::local::ControlPlaneResponse::Machine {
                    state,
                    available_actions,
                    ..
                } = &answer
                {
                    if !release_started(&answer) {
                        let actions = if available_actions.is_empty() {
                            "no available actions".to_owned()
                        } else {
                            format!("available actions {}", available_actions.join(", "))
                        };
                        return Err(acquisition_error(
                            "release_not_started",
                            &format!(
                                "The service did not start deleting {allocation_ref}: it still shows the machine as {state} with {actions}. Check it with: chariox machine status {allocation_ref}; release it again later, and if it stays so report this allocation_ref to the service operator"
                            ),
                        ));
                    }
                }
                Ok(MachineAcquisitionResult::Machine(answer))
            }
        }
    }
}

/// How long a release is followed for the service to start deleting: a fraction of the local
/// request's own limit, so the caller always gets this answer rather than a timeout.
const RELEASE_POLLS: u32 = 8;
const RELEASE_POLL_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(10)
} else {
    Duration::from_secs(1)
};

/// The service has taken the release: the machine is deleting or already gone.
fn release_started(answer: &crate::local::ControlPlaneResponse) -> bool {
    matches!(
        answer,
        crate::local::ControlPlaneResponse::Machine { state, .. }
            if state == "deleting" || state == "deleted"
    )
}

#[cfg(test)]
mod acquire_tests;
mod build_toolchain;
mod choice;
pub(crate) mod limits;
#[cfg(test)]
mod limits_tests;
pub(crate) mod logins;
pub(in crate::runtime::state) mod pending;
mod request_status;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(in crate::runtime::state) mod tool_tests;
pub(crate) mod without_asking;
#[cfg(test)]
mod without_asking_tests;
