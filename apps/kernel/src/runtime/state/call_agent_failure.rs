//! Row 1273: the call agent cannot go on (its provider turn failed on a usage limit, a provider error or a missing
//! model). The caller is never left in silence: the conversation says one line at once, the kernel hands the call to
//! the person on every client with the reason, keeps the caller company while it asks, and says goodbye and ends the
//! call when nobody takes it. The person reads why in their inbox either way.
use std::sync::Arc;
use std::time::Duration;

use super::call_tools::HandOver;
use super::KernelRuntimeState;
use crate::calls::agent_call::AgentConversation;
use crate::provider::{RuntimeProviderRun, TurnOutcome, TurnOutcomeKind};
use crate::runtime::person_inbox::PersonNotice;

/// While the person is asked to take the call, the caller hears this every [`HOLD_EVERY`].
pub(crate) const HOLD_LINE: &str = "Please hold, I'm getting the person for you.";
const HOLD_EVERY: Duration = Duration::from_secs(8);
/// The last words when nobody takes the call.
pub(crate) const NOBODY_LINE: &str =
    "Sorry, nobody can take your call right now. Please call again later. Goodbye.";

impl KernelRuntimeState {
    /// A turn of `agent_id` failed for good. When that agent is on a call, the call goes to the person.
    pub(super) fn call_agent_turn_failed(
        &self,
        session_id: &str,
        agent_id: &str,
        failure: &TurnOutcome,
        run: &RuntimeProviderRun,
    ) {
        if matches!(
            failure.kind,
            TurnOutcomeKind::Completed
                | TurnOutcomeKind::AnsweredInTurn
                | TurnOutcomeKind::Cancelled
        ) {
            return;
        }
        let active = self.owned.calls.active_agent_call_of(session_id, agent_id);
        if failure.kind == TurnOutcomeKind::UsageLimit
            && (active.is_some()
                || self
                    .owned
                    .calls
                    .agent_call_of(session_id, agent_id)
                    .is_some())
        {
            let now = crate::session::unix_epoch_ms();
            let reset_at_ms = self
                .owned
                .agent_store
                .get_agent(agent_id)
                .ok()
                .and_then(|agent| {
                    self.owned
                        .usage_limit_profile(&agent, run.account_profile())
                        .and_then(|profile| profile.usage_limit_reset_at_ms(agent.model(), now))
                })
                .or_else(|| crate::provider::usage_limit_reset_at_ms(&failure.reason, now))
                .filter(|&at| at > now);
            self.owned
                .calls
                .record_call_agent_usage_limit(crate::calls::CallAgentUsageLimit {
                    provider: run.provider().to_string(),
                    account_profile: run.account_profile().to_string(),
                    stopped_at_ms: now,
                    reset_at_ms,
                });
        }
        let Some((call_id, conversation)) = active else {
            return;
        };
        let reason = self.call_agent_failure_reason(agent_id, failure, run);
        if !conversation.agent_failed(&reason) {
            return;
        }
        crate::logging::warn_with_fields(
            "calls.agent",
            "the call agent cannot go on; the call goes to the person",
            serde_json::json!({ "call_id": call_id, "outcome": failure.kind.label() }),
        );
        let state = self.clone();
        let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
        tokio::spawn(async move {
            state
                .hand_failed_call_to_person(&session_id, &agent_id, &call_id, conversation, &reason)
                .await;
        });
    }

    /// Why the agent stopped, in the person's words: the account and, for a usage limit, when it is back.
    fn call_agent_failure_reason(
        &self,
        agent_id: &str,
        failure: &TurnOutcome,
        run: &RuntimeProviderRun,
    ) -> String {
        let provider = provider_name(run.provider());
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return format!("its {provider} turn failed: {}", failure.reason.trim());
        };
        let account = self.owned.account_label(&agent, run.account_profile());
        match failure.kind {
            TurnOutcomeKind::UsageLimit => {
                let now = crate::session::unix_epoch_ms();
                let back = self
                    .owned
                    .usage_limit_profile(&agent, run.account_profile())
                    .and_then(|profile| profile.usage_limit_reset_at_ms(agent.model(), now))
                    .or_else(|| crate::provider::usage_limit_reset_at_ms(&failure.reason, now))
                    .map(|at| format!(" until {}", super::usage_limit_runtime::clock(at)))
                    .unwrap_or_default();
                format!("the {provider} account {account} reached its usage limit{back}")
            }
            kind => format!(
                "its {provider} turn on the account {account} failed ({}): {}",
                kind.label(),
                failure.reason.trim()
            ),
        }
    }

    async fn hand_failed_call_to_person(
        &self,
        session_id: &str,
        agent_id: &str,
        call_id: &str,
        conversation: Arc<AgentConversation>,
        reason: &str,
    ) {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        self.notify_call_agent_failed(&session, agent_id, reason);
        let message = format!("The assistant can't go on: {reason}.");
        let asked = self.hand_over_call(call_id, &message);
        tokio::pin!(asked);
        let mut hold =
            tokio::time::interval_at(tokio::time::Instant::now() + HOLD_EVERY, HOLD_EVERY);
        let answer = loop {
            tokio::select! {
                answer = &mut asked => break answer,
                _ = hold.tick() => conversation.say_for_kernel(HOLD_LINE),
            }
        };
        if matches!(answer, Ok(HandOver::Accepted)) || conversation.ended().is_some() {
            return;
        }
        let summary = format!("The assistant could not go on ({reason}) and nobody took the call.");
        if let Err(error) = self
            .end_agent_call(
                &session,
                agent_id,
                call_id,
                &conversation,
                Some(NOBODY_LINE),
                &summary,
            )
            .await
        {
            crate::logging::warn_with_fields(
                "calls.agent",
                "the call of a stopped agent could not be ended",
                serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
            );
        }
    }

    fn notify_call_agent_failed(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        reason: &str,
    ) {
        let owner = self.owned.config_projection.local_owner_user_id();
        let notice = PersonNotice {
            title: "Your call assistant stopped during a call".into(),
            body: Some(format!(
                "It can't go on: {reason}. The call is being handed to you."
            )),
            link: None,
            priority: crate::local::PersonInboxPriority::High,
        };
        if let Err(error) =
            crate::runtime::person_inbox::notify_person(self, session, agent_id, &owner, notice)
        {
            crate::logging::warn_with_fields(
                "calls.agent",
                "the person could not be told that the call agent stopped",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }
}

/// The provider as people say it: `claude-p` is Claude.
fn provider_name(provider: &str) -> String {
    let base = provider.split(['-', '_']).next().unwrap_or(provider);
    let mut chars = base.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
