//! Row 1273: the call agent's provider can stall mid-call without failing. Claude retries a lost connection on its
//! own for minutes and writes nothing, so its turn never ends and the call never reaches the person. While the agent
//! is on a call, a turn that waits on its provider for [`CALL_AGENT_STALL`], or a provider that reports an API retry,
//! ends as a lost connection: [`KernelRuntimeState::call_agent_turn_failed`] then hands the call to the person.
//!
//! Row 1981: an agent can also end its turn normally while the call goes on. Nothing gives it a new one, so a caller who
//! then waits for its answer goes to the person too, within about two looks of the watchdog.
use std::time::Duration;

use super::KernelRuntimeState;
use crate::provider::{RuntimeProviderRun, TurnOutcome, TurnOutcomeKind};

/// The caller hears nothing while the call agent's provider is quiet. A healthy model starts answering within a few
/// seconds, and a caller left in silence much longer than this hangs up.
const CALL_AGENT_STALL: Duration = Duration::from_secs(10);
/// How often the watchdog looks; it also bounds how late it notices that a tool call ended.
const CHECK_EVERY: Duration = Duration::from_secs(1);

impl KernelRuntimeState {
    /// Watches the turns of the agent on `call_id` until the call closes or has gone to the person. Every way an agent
    /// comes onto a call (the person's answer, the ringing card, the call rules, the agent's own place or answer)
    /// publishes the call, which calls this; the conversation starts one watchdog per call.
    pub(super) fn watch_call_agent(&self, call_id: &str) {
        let Some(conversation) = self.owned.calls.conversation(call_id) else {
            return;
        };
        if !conversation.start_watch() {
            return;
        }
        let state = self.clone();
        let (session_id, agent_id, call_id) = (
            conversation.session_id.clone(),
            conversation.agent_id.clone(),
            call_id.to_string(),
        );
        // An agent that places a call does it in a turn it already has, which can end before the first look.
        let turn_started = self.call_agent_has_a_turn(&session_id, &agent_id);
        tokio::spawn(async move {
            state
                .watch_call_agent_turns(&session_id, &agent_id, &call_id, turn_started)
                .await;
        });
    }

    async fn watch_call_agent_turns(
        &self,
        session_id: &str,
        agent_id: &str,
        call_id: &str,
        mut turn_started: bool,
    ) {
        // Waiting on a tool or on nothing is not waiting on the provider: the clock starts again when that ends.
        let mut not_waiting_at_ms = crate::session::unix_epoch_ms();
        // Row 1981: how often in a row the caller waited while the agent, whose turn had started, had none.
        let mut left_waiting = 0u8;
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            if self.owned.calls.open_call(call_id).is_none() {
                return;
            }
            self.tell_the_person_about_the_voice(call_id);
            let now_ms = crate::session::unix_epoch_ms();
            let on_this_call = self
                .owned
                .calls
                .active_agent_call_of(session_id, agent_id)
                .filter(|(active, _)| active == call_id);
            let Some((_, conversation)) = on_this_call else {
                not_waiting_at_ms = now_ms;
                continue;
            };
            if conversation.has_agent_failed() {
                return;
            }
            if self.call_agent_has_a_turn(session_id, agent_id) {
                (turn_started, left_waiting) = (true, 0);
            } else if turn_started && conversation.caller_waits_for_the_agent() {
                left_waiting += 1;
                // The second look keeps a turn that is just about to start from being taken for none.
                if left_waiting >= 2 {
                    self.call_agent_left_the_call(session_id, agent_id, call_id, conversation);
                    return;
                }
            } else {
                left_waiting = 0;
            }
            let Some((run, quiet_since_ms)) = self.call_agent_provider_wait(session_id, agent_id)
            else {
                not_waiting_at_ms = now_ms;
                continue;
            };
            let quiet_ms = now_ms.saturating_sub(quiet_since_ms.max(not_waiting_at_ms));
            if quiet_ms >= CALL_AGENT_STALL.as_millis() as u64 {
                let detail = format!("no reply from the provider for {} seconds", quiet_ms / 1000);
                self.call_agent_lost_connection(session_id, &run, &detail)
                    .await;
                return;
            }
        }
    }

    /// The agent works on something: a turn that runs or waits to start, or one of its tools.
    fn call_agent_has_a_turn(&self, session_id: &str, agent_id: &str) -> bool {
        let tool_runs = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .is_some_and(|run| self.owned.runtime_tool_call_activity.active_count(run.id()) > 0);
        tool_runs
            || self
                .owned
                .session_store
                .get_session(session_id)
                .is_ok_and(|session| {
                    session.active_prompt_for_agent(agent_id).is_some()
                        || session
                            .queued_prompts_for_agent(agent_id)
                            .is_some_and(|queued| !queued.is_empty())
                })
    }

    /// The agent's run and since when its turn has waited on the provider; `None` while it has no turn or runs a tool.
    fn call_agent_provider_wait(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<(RuntimeProviderRun, u64)> {
        let run = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)?;
        let turn = self.owned.active_turns.get(run.id())?;
        let running_tool = self.owned.runtime_tool_call_activity.active_count(run.id()) > 0
            || self
                .owned
                .prompt_activity
                .read()
                .get(run.id())
                .and_then(crate::app::ActivePromptState::running_tool)
                .is_some();
        if running_tool {
            return None;
        }
        let quiet_since_ms = run.last_output_at_ms().max(turn.started_at_ms);
        Some((run, quiet_since_ms))
    }

    /// The provider reported an API retry. On a call nobody waits for it: the call goes to the person now.
    pub(super) fn call_agent_provider_retrying(&self, run: &RuntimeProviderRun, detail: &str) {
        let Some(agent_id) = run.agent_instance_id() else {
            return;
        };
        if self
            .owned
            .calls
            .active_agent_call_of(run.session_id(), agent_id)
            .is_none()
        {
            return;
        }
        let state = self.clone();
        let (run, detail) = (run.clone(), format!("the provider is retrying: {detail}"));
        tokio::spawn(async move {
            state
                .call_agent_lost_connection(run.session_id(), &run, &detail)
                .await;
        });
    }

    /// Ends the stuck turn as a lost connection, which hands the call over, and stops the run so a late reply of the
    /// provider can no longer act on the call.
    async fn call_agent_lost_connection(
        &self,
        session_id: &str,
        run: &RuntimeProviderRun,
        detail: &str,
    ) {
        let Some(agent_id) = run.agent_instance_id() else {
            return;
        };
        crate::logging::warn_with_fields(
            "calls.agent",
            "the call agent's provider stopped answering during a call",
            serde_json::json!({
                "provider_run_id": run.id(),
                "provider": run.provider(),
                "detail": detail,
            }),
        );
        let outcome = TurnOutcome::new(
            TurnOutcomeKind::Network,
            false,
            &format!("The provider stopped answering during the call ({detail})."),
        );
        let failed = self
            .fail_owned_provider_prompt_with_termination_if_matches(
                session_id,
                run.id(),
                &outcome.reason,
                false,
                None,
                None,
                Some(outcome.clone()),
            )
            .await;
        if !matches!(failed, Ok(true)) {
            // The turn was already gone; the call still goes to the person.
            self.call_agent_turn_failed(session_id, agent_id, &outcome, run);
        }
        self.retire_owned_provider_run_after_terminal_failure(session_id, run.id())
            .await;
    }
}
