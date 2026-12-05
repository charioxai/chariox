use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::session::{DurablePromptPrivateState, PromptQueueItem, RuntimeSession};

pub(crate) const DURABLE_PROMPT_STATE_EVENT_KIND: &str = "session.prompt_state.updated";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DurablePromptStateEventPayload {
    pub(crate) session_id: String,
    pub(crate) agent_id: String,
    pub(crate) active_prompt: Option<PromptQueueItem>,
    pub(crate) queued_prompts: VecDeque<PromptQueueItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) private_states: Vec<DurablePromptPrivateState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_prompt_sent_at_ms: Option<u64>,
    #[serde(default)]
    pub(crate) last_activity_at_ms: u64,
    /// The turn this state took off the Room whose settlement is not published yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ended_turn: Option<EndedTurnSettlement>,
    /// A leased turn's ending this state commits, together with its prompt's removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) remote_settlement:
        Option<crate::durable_state::remote_prompt_settlements::RemotePromptSettlement>,
    /// The agent state this commit leaves, when it changes it: replay applies it in this
    /// event's place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent_state: Option<crate::agent::AgentState>,
    /// The leased agent's worker run this commit leaves, when it changes it: replay applies it
    /// in this event's place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worker_run: Option<CommittedWorkerRun>,
}

/// A turn taken off the Room and what its settlement publishes: its outcome (failed with
/// `failure`, else cancelled) and its completion. The append that removes the turn carries it, so
/// a failure or a restart after that commit settles the turn from here instead of losing it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EndedTurnSettlement {
    pub(crate) prompt: PromptQueueItem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failure: Option<crate::provider::TurnOutcome>,
    /// The provider thread the turn failed on, when that failure retires it. The settlement
    /// clears it from the agent before it publishes, so the agent's next turn starts a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failed_thread: Option<FailedProviderThread>,
    /// How the turn's provider run ended, when a provider failure ended the turn: its settlement
    /// keeps that evidence (a leased worker's home reads it from the completion).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider_termination: Option<crate::provider::ProviderRunTermination>,
    /// What the turn's end does to the workflow step it ran, written with the removal so the
    /// step's end is never lost between two writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) workflow_step: Option<EndedWorkflowStep>,
}

/// How a turn's end ends the workflow step it ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub(crate) enum EndedWorkflowStep {
    /// A person's Stop owns the turn: the step stops.
    Stopped,
    /// The step fails with `reason`.
    Failed { reason: String },
}

/// A provider thread a turn's settlement retires: the agent's resume state still naming it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FailedProviderThread {
    pub(crate) provider: String,
    pub(crate) provider_session_id: String,
}

/// A held ended turn in a durable checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HeldEndedTurn {
    pub(crate) session_id: String,
    pub(crate) agent_id: String,
    pub(crate) ended_turn: EndedTurnSettlement,
}

/// The worker run a prompt commit leaves on a leased agent's binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CommittedWorkerRun {
    /// The worker accepted the turn on this run.
    Bound(String),
    /// The turn ended or never started on the worker.
    Unbound,
}

/// The agent fields a prompt commit owns: the agent's state and its leased worker run. Each
/// commit records the ones it changes in its own prompt-state event and replay restores them in
/// log order; a whole-agent record (alias, settings, hide) never restores them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CommittedAgentFields {
    pub(crate) state: Option<crate::agent::AgentState>,
    pub(crate) worker_run: Option<CommittedWorkerRun>,
}

impl CommittedAgentFields {
    pub(crate) fn is_empty(&self) -> bool {
        self.state.is_none() && self.worker_run.is_none()
    }
}

impl DurablePromptStateEventPayload {
    pub(crate) fn decode(payload: &str) -> Result<Self, serde_json::Error> {
        let mut state: Self = serde_json::from_str(payload)?;
        state.restore_private_states();
        Ok(state)
    }

    /// The agent's stored prompt state: the Room's turns and the ended turn `prompts` holds until
    /// its settlement is published. Every other prompt-state append is built here, so no writer
    /// drops a held settlement and replay clears one only from a state written after its
    /// publication. A turn's removal builds its own (`TurnRemoval::payload`).
    pub(crate) fn capture(
        session: &RuntimeSession,
        agent_id: &str,
        prompts: &crate::runtime::prompt_state::PromptStateOwner,
    ) -> Self {
        Self::capture_parts(
            session,
            agent_id,
            session.active_prompt_for_agent(agent_id).cloned(),
            session
                .queued_prompts_for_agent(agent_id)
                .cloned()
                .unwrap_or_default(),
            prompts.stored_ended_turn(session.id(), agent_id),
        )
    }

    pub(crate) fn capture_from_session(session: &RuntimeSession, agent_id: &str) -> Self {
        Self::capture_parts(
            session,
            agent_id,
            session.active_prompt_for_agent(agent_id).cloned(),
            session
                .queued_prompts_for_agent(agent_id)
                .cloned()
                .unwrap_or_default(),
            None,
        )
    }

    pub(crate) fn capture_parts(
        session: &RuntimeSession,
        agent_id: &str,
        active_prompt: Option<PromptQueueItem>,
        queued_prompts: VecDeque<PromptQueueItem>,
        ended_turn: Option<EndedTurnSettlement>,
    ) -> Self {
        let private_states = active_prompt
            .iter()
            .chain(queued_prompts.iter())
            .filter_map(|prompt| DurablePromptPrivateState::from_prompt(session.id(), prompt))
            .collect();
        Self {
            session_id: session.id().to_string(),
            last_activity_at_ms: session.last_activity_at_ms(),
            agent_id: agent_id.to_string(),
            active_prompt,
            queued_prompts,
            private_states,
            last_prompt_sent_at_ms: session
                .agents()
                .iter()
                .find(|agent| agent.id() == agent_id)
                .and_then(|agent| agent.last_prompt_sent_at_ms()),
            ended_turn,
            remote_settlement: None,
            agent_state: None,
            worker_run: None,
        }
    }

    /// The agent fields this event's commit left.
    pub(crate) fn committed_agent_fields(&self) -> CommittedAgentFields {
        CommittedAgentFields {
            state: self.agent_state,
            worker_run: self.worker_run.clone(),
        }
    }

    fn leaving(mut self, agent: CommittedAgentFields) -> Self {
        self.agent_state = agent.state;
        self.worker_run = agent.worker_run;
        self
    }

    pub(crate) fn restore_private_states(&mut self) {
        for prompt in self
            .active_prompt
            .iter_mut()
            .chain(self.queued_prompts.iter_mut())
        {
            let Some(private) = self
                .private_states
                .iter()
                .find(|private| private.prompt_id == prompt.id())
            else {
                continue;
            };
            prompt.restore_durable_private_state(private);
        }
    }
}

pub(crate) fn append_durable_prompt_state_event(
    store: &DurableKernelStateStore,
    prompts: &crate::runtime::prompt_state::PromptStateOwner,
    session: &RuntimeSession,
    agent_id: &str,
) -> Result<(), DaemonError> {
    append_prompt_state_payload(
        store,
        DurablePromptStateEventPayload::capture(session, agent_id, prompts),
    )
}

/// The prompt state of `agent_id` and the agent fields its commit leaves, in one append.
pub(crate) fn append_durable_prompt_state_event_leaving_agent(
    store: &DurableKernelStateStore,
    session: &RuntimeSession,
    agent_id: &str,
    agent: CommittedAgentFields,
) -> Result<(), DaemonError> {
    #[cfg(test)]
    let leaves_idle = agent.state == Some(crate::agent::AgentState::Idle);
    let payload =
        DurablePromptStateEventPayload::capture_from_session(session, agent_id).leaving(agent);
    append_prompt_state_payload(store, payload)?;
    #[cfg(test)]
    if leaves_idle {
        idle_commit_hook::run(agent_id);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod idle_commit_hook {
    //! A test runs one step right after the next prompt-state commit that leaves an agent Idle.
    use std::sync::Mutex;

    type Hook = (String, Box<dyn FnOnce() + Send>);
    static HOOKS: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

    pub(crate) fn after_next(agent_id: &str, step: impl FnOnce() + Send + 'static) {
        HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((agent_id.to_string(), Box::new(step)));
    }

    pub(super) fn run(agent_id: &str) {
        let step = {
            let mut hooks = HOOKS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hooks
                .iter()
                .position(|(hooked, _)| hooked == agent_id)
                .map(|index| hooks.remove(index).1)
        };
        if let Some(step) = step {
            step();
        }
    }
}

/// The prompt state of `agent_id` without its ended leased prompt, that prompt's settlement and
/// the agent state the ending leaves, in one commit.
pub(crate) fn append_durable_prompt_state_event_with_remote_settlement(
    store: &DurableKernelStateStore,
    session: &RuntimeSession,
    settlement: crate::durable_state::remote_prompt_settlements::RemotePromptSettlement,
    agent: CommittedAgentFields,
) -> Result<(), DaemonError> {
    let mut payload =
        DurablePromptStateEventPayload::capture_from_session(session, &settlement.agent_id)
            .leaving(agent);
    payload.remote_settlement = Some(settlement);
    append_prompt_state_payload(store, payload)
}

pub(crate) fn append_prompt_state_payload(
    store: &DurableKernelStateStore,
    state: DurablePromptStateEventPayload,
) -> Result<(), DaemonError> {
    let session_id = state.session_id.clone();
    let payload = serde_json::to_value(state).map_err(|error| DaemonError::LocalTransport {
        operation: "durable_state.encode_prompt_state_event",
        message: error.to_string(),
    })?;
    store.append_event(DURABLE_PROMPT_STATE_EVENT_KIND, Some(session_id), payload)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{DurablePromptDeliveryPhase, PromptStatus};

    #[test]
    fn durable_prompt_event_round_trips_private_delivery_state() {
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let mut prompt = PromptQueueItem::new(
            "prompt-1",
            "attachment-1",
            "agent-1",
            "visible prompt",
            PromptStatus::Running,
        )
        .with_source_attribution("client-1", "user-1")
        .with_hidden_system_context("private context")
        .with_durable_operation("command-1", "fingerprint-1");
        prompt.set_durable_delivery(
            DurablePromptDeliveryPhase::Delivered,
            Some("provider-run-1".to_string()),
            Some("provider-session-1".to_string()),
        );
        let recovery_operation_id = prompt.begin_durable_recovery_operation();
        assert!(prompt.mark_durable_recovery_phase(
            &recovery_operation_id,
            DurablePromptDeliveryPhase::Dispatching,
        ));
        session.mirror_agent_prompt_state(
            "agent-1",
            Some(prompt),
            std::collections::VecDeque::new(),
        );

        let encoded = serde_json::to_value(DurablePromptStateEventPayload::capture(
            &session,
            "agent-1",
            &crate::runtime::prompt_state::PromptStateOwner::default(),
        ))
        .expect("event should encode");
        assert_eq!(encoded["private_states"][0]["delivery_phase"], "delivered");
        assert_eq!(encoded["private_states"][0]["source_client_id"], "client-1");
        assert_eq!(encoded["private_states"][0]["source_user_id"], "user-1");
        assert_eq!(
            encoded["private_states"][0]["recovery_operation_id"],
            recovery_operation_id
        );
        assert!(encoded["active_prompt"].get("private_metadata").is_none());
        let mut restored: DurablePromptStateEventPayload =
            serde_json::from_value(encoded).expect("event should decode");
        restored.restore_private_states();
        let prompt = restored
            .active_prompt
            .expect("active prompt should restore");

        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(
            prompt.durable_delivery_provider_run_id(),
            Some("provider-run-1")
        );
        assert_eq!(
            prompt.durable_delivery_provider_session_id(),
            Some("provider-session-1")
        );
        assert_eq!(prompt.hidden_system_context(), "private context");
        assert_eq!(prompt.source_client_id(), Some("client-1"));
        assert_eq!(prompt.source_user_id(), Some("user-1"));
        assert_eq!(
            prompt.durable_recovery_operation_id(),
            Some(recovery_operation_id.as_str())
        );
        assert_eq!(
            prompt.durable_recovery_phase(),
            Some(DurablePromptDeliveryPhase::Dispatching)
        );
    }
}
