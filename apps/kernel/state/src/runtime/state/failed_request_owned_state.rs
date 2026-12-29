//! A turn that failed before completing is marked "not carried out" in the
//! transcript and remembered, so the agent's next turn tells the provider,
//! which may resume a session still holding the request, to drop it.

use super::*;

impl KernelRuntimeOwnedState {
    /// Row 1930: a leased turn belongs to its home, which repeats one whose provider stopped
    /// answering or tells the person that it stopped. Its worker reports the failure alone.
    pub fn home_decides_failed_turn(
        &self,
        provider_run_id: &str,
        prompt: &crate::session::PromptQueueItem,
        failure: &crate::provider::TurnOutcome,
    ) -> bool {
        prompt.workflow_run_id().is_none()
            && self
                .provider_run_projection
                .is_leased_provider_run(provider_run_id)
            && failure.retryable
            && failure.kind == crate::provider::TurnOutcomeKind::StreamEnded
    }

    pub fn record_failed_request(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        failed_prompt: &crate::session::PromptQueueItem,
        failure: Option<&crate::provider::TurnOutcome>,
    ) {
        let reason = crate::agent::failed_request_reason(failure);
        // The prompt-failure transcript entry, rendered by the web and the TUI.
        self.record_provider_failure_notice(
            session_id,
            provider_run_id,
            agent_id,
            crate::agent::failed_request_notice(&reason),
        );
        self.remember_failed_request(session_id, agent_id, failed_prompt, failure);
    }

    /// The note for the agent's next turn alone; nobody reads it.
    pub fn remember_failed_request(
        &self,
        session_id: &str,
        agent_id: &str,
        failed_prompt: &crate::session::PromptQueueItem,
        failure: Option<&crate::provider::TurnOutcome>,
    ) {
        let reason = crate::agent::failed_request_reason(failure);
        if let Err(error) = self.agent_store.record_failed_request_durably(
            &self.durable_state_store,
            agent_id,
            crate::agent::FailedRequest::new(failed_prompt.id(), failed_prompt.prompt(), reason),
        ) {
            crate::logging::warn_with_fields(
                "daemon.prompt_delivery",
                "failed to record the failed request note",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": failed_prompt.id(),
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn delivered_hidden_context(
        &self,
        agent_id: &str,
        hidden_system_context: &str,
    ) -> Result<String, DaemonError> {
        self.agent_store.delivered_hidden_context(
            &self.durable_state_store,
            agent_id,
            hidden_system_context,
        )
    }

    /// Clears the one-time context the provider accepted with a turn: the
    /// provider-switch handoff and the failed-request note.
    pub fn consume_delivered_turn_context(
        &self,
        session_id: &str,
        agent_id: &str,
        delivered_prompt_id: &str,
        target_run: &crate::provider::RuntimeProviderRun,
    ) {
        self.consume_pending_context_handoff(
            session_id,
            agent_id,
            Some(delivered_prompt_id),
            target_run,
        );
        self.consume_failed_requests(agent_id, delivered_prompt_id);
    }

    pub fn consume_failed_requests(&self, agent_id: &str, delivered_prompt_id: &str) {
        if let Err(error) = self.agent_store.consume_failed_requests_durably(
            &self.durable_state_store,
            agent_id,
            delivered_prompt_id,
        ) {
            crate::logging::warn_with_fields(
                "daemon.prompt_delivery",
                "failed to clear the delivered failed request note",
                serde_json::json!({
                    "agent_id": agent_id,
                    "prompt_id": delivered_prompt_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}
