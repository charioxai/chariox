// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1273: the call agent cannot go on (its provider turn failed on a usage limit, a provider error or a missing
//! model). The caller is never left in silence: the conversation says one line at once, the kernel hands the call to
//! the person on every client with the reason, keeps the caller company while it asks, and says goodbye and ends the
//! call when nobody takes it. The person reads why in their inbox either way.
use std::sync::Arc;
use std::time::Duration;

use super::call_tools::HandOver;
use super::KernelRuntimeState;
use crate::calls::agent_call::{AgentConversation, ConversationEnd};
use crate::error::DaemonError;
use crate::provider::{RuntimeProviderRun, TurnOutcome, TurnOutcomeKind};
use crate::runtime::person_inbox::PersonNotice;

/// While the person is asked to take the call, the caller hears this every [`HOLD_EVERY`].
pub const HOLD_LINE: &str = "Please hold, I'm getting the person for you.";
const HOLD_EVERY: Duration = Duration::from_secs(8);
/// The last words when nobody takes the call.
pub const NOBODY_LINE: &str =
    "Sorry, nobody can take your call right now. Please call again later. Goodbye.";
/// Row 2265: retry cadence and bound when a concurrent button press (`call_busy`) races hang-up.
const FAILED_CALL_HANGUP_RETRY_DELAY: Duration = Duration::from_millis(50);
const FAILED_CALL_HANGUP_MAX_RETRIES: usize = 200;

/// Why the person is asked when the agent's turn ended before the call did (row 1981).
const CALL_AGENT_LEFT: &str = "The call agent stopped before the call was over";

impl KernelRuntimeState {
    /// A turn of `agent_id` failed for good. When that agent is on a call, the call goes to the person.
    pub fn call_agent_turn_failed(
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
        let cause = self.call_agent_failure_cause(agent_id, failure, run);
        if failure.retryable && is_retryable_call_agent_failure(failure.kind) {
            if let Some(attempt) = conversation.try_claim_turn_retry() {
                crate::logging::warn_with_fields(
                    "calls.agent",
                    "the call agent turn stalled transiently; retrying with active call context",
                    serde_json::json!({
                        "call_id": call_id,
                        "provider": run.provider(),
                        "account_profile": run.account_profile(),
                        "outcome": failure.kind.label(),
                        "attempt": attempt,
                        "max_retries": crate::calls::agent_call::MAX_CALL_AGENT_TURN_RETRIES,
                        "live_voice": conversation.is_live(),
                    }),
                );
                let state = self.clone();
                let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
                tokio::spawn(async move {
                    state
                        .retry_stalled_call_agent_turn(
                            &session_id,
                            &agent_id,
                            &call_id,
                            conversation,
                            &cause,
                            attempt,
                        )
                        .await;
                });
                return;
            }
        }
        let log = serde_json::json!({
            "call_id": call_id,
            "provider": run.provider(),
            "account_profile": run.account_profile(),
            "outcome": failure.kind.label(),
            "detail": failure.reason.trim(),
        });
        self.give_the_call_to_the_person(session_id, agent_id, call_id, conversation, cause, log);
    }

    /// Row 1981: the agent's turn ended normally while the call goes on, and the caller waits for it. The person is
    /// asked, as when the agent cannot go on.
    pub fn call_agent_left_the_call(
        &self,
        session_id: &str,
        agent_id: &str,
        call_id: &str,
        conversation: Arc<AgentConversation>,
    ) {
        self.give_the_call_to_the_person(
            session_id,
            agent_id,
            call_id.to_string(),
            conversation,
            CALL_AGENT_LEFT.to_string(),
            serde_json::json!({ "call_id": call_id, "outcome": "turn_ended_during_the_call" }),
        );
    }

    /// The caller hears at once that someone is coming, then the person is asked. Once per call.
    fn give_the_call_to_the_person(
        &self,
        session_id: &str,
        agent_id: &str,
        call_id: String,
        conversation: Arc<AgentConversation>,
        cause: String,
        log: serde_json::Value,
    ) {
        if !conversation.agent_failed(&format!("{cause}.")) {
            return;
        }
        crate::logging::warn_with_fields(
            "calls.agent",
            "the call agent cannot go on; the call goes to the person",
            log,
        );
        let state = self.clone();
        let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
        tokio::spawn(async move {
            state
                .hand_failed_call_to_person(&session_id, &agent_id, &call_id, conversation, &cause)
                .await;
        });
    }

    /// Why the call agent stopped, in plain words with zero internal terms or raw account IDs.
    /// Technical details stay in structured logs only.
    fn call_agent_failure_cause(
        &self,
        agent_id: &str,
        failure: &TurnOutcome,
        run: &RuntimeProviderRun,
    ) -> String {
        let usage_reset_clock = (failure.kind == TurnOutcomeKind::UsageLimit).then(|| {
            let now = crate::session::unix_epoch_ms();
            self.owned
                .agent_store
                .get_agent(agent_id)
                .ok()
                .and_then(|agent| {
                    self.owned
                        .usage_limit_profile(&agent, run.account_profile())
                        .and_then(|profile| profile.usage_limit_reset_at_ms(agent.model(), now))
                })
                .or_else(|| crate::provider::usage_limit_reset_at_ms(&failure.reason, now))
                .map(|at_ms| {
                    super::usage_limit_runtime::clock(
                        at_ms,
                        self.owned.owner_time_zone().as_deref(),
                    )
                })
        });
        plain_call_agent_failure_cause(failure.kind, usage_reset_clock.flatten().as_deref())
    }

    async fn retry_stalled_call_agent_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        call_id: &str,
        conversation: Arc<AgentConversation>,
        cause: &str,
        attempt: u8,
    ) {
        // Wait briefly for the failed prompt settlement to clear the active prompt slot.
        for _ in 0..20 {
            if conversation.ended().is_some() {
                conversation.finish_turn_retry();
                return;
            }
            let still_active = self
                .owned
                .session_store
                .get_session(session_id)
                .ok()
                .and_then(|session| session.active_prompt_for_agent(agent_id).cloned())
                .is_some();
            if !still_active {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if conversation.ended().is_some() {
            conversation.finish_turn_retry();
            return;
        }
        let Some(call) = self.owned.calls.open_call(call_id) else {
            conversation.finish_turn_retry();
            return;
        };
        let Some(binding) = self.owned.calls.agent_binding(call_id) else {
            conversation.finish_turn_retry();
            return;
        };
        let lines = conversation.lines_after(0);
        let prompt = super::calls_runtime::call_recovery_prompt(
            &call,
            &binding,
            conversation.is_live(),
            &lines,
            attempt,
        );
        let submitted = self.submit_call_prompt_text(&binding, &call, prompt).await;
        conversation.finish_turn_retry();
        match submitted {
            Ok(()) => {
                crate::logging::info_with_fields(
                    "calls.agent",
                    "call agent recovery turn started",
                    serde_json::json!({
                        "call_id": call_id,
                        "attempt": attempt,
                        "live_voice": conversation.is_live(),
                    }),
                );
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.agent",
                    "call agent recovery turn could not start; handing call to the person",
                    serde_json::json!({
                        "call_id": call_id,
                        "attempt": attempt,
                        "error": error.to_string(),
                    }),
                );
                let note = format!("{cause}.");
                if conversation.agent_failed(&note) {
                    self.hand_failed_call_to_person(
                        session_id,
                        agent_id,
                        call_id,
                        conversation,
                        cause,
                    )
                    .await;
                }
            }
        }
    }

    async fn hand_failed_call_to_person(
        &self,
        session_id: &str,
        agent_id: &str,
        call_id: &str,
        conversation: Arc<AgentConversation>,
        cause: &str,
    ) {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        self.notify_call_agent_failed(&session, agent_id, cause);
        let message = format!("{cause}.");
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
        let summary = format!("{cause}, and nobody took the call.");
        if let Err(error) = self
            .end_failed_agent_call(&session, agent_id, call_id, &conversation, &summary)
            .await
        {
            crate::logging::warn_with_fields(
                "calls.agent",
                "the call of a stopped agent could not be ended",
                serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
            );
        }
    }

    /// Row 2265: if the person pressed Mute, Speaker, or another button in the same second,
    /// `end_agent_call` can be refused once with retryable `call_busy`. Retry until the transient
    /// action finishes without repeating goodbye, and stop immediately if the person took over.
    async fn end_failed_agent_call(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        call_id: &str,
        conversation: &AgentConversation,
        summary: &str,
    ) -> Result<(), DaemonError> {
        let mut farewell = Some(NOBODY_LINE);
        for attempt in 0..=FAILED_CALL_HANGUP_MAX_RETRIES {
            match self
                .end_agent_call(session, agent_id, call_id, conversation, farewell, summary)
                .await
            {
                Ok(_) => return Ok(()),
                Err(error)
                    if is_retryable_call_busy(&error)
                        && attempt < FAILED_CALL_HANGUP_MAX_RETRIES =>
                {
                    farewell = None;
                    if conversation.ended() == Some(ConversationEnd::PersonTookOver) {
                        return Ok(());
                    }
                    tokio::time::sleep(FAILED_CALL_HANGUP_RETRY_DELAY).await;
                    if conversation.ended() == Some(ConversationEnd::PersonTookOver) {
                        return Ok(());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("loop returns on the final attempt")
    }

    fn notify_call_agent_failed(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        cause: &str,
    ) {
        let owner = self.owned.config_projection.local_owner_user_id();
        let notice = PersonNotice {
            title: "Your call assistant stopped during a call".into(),
            body: Some(format!("{cause}, so the call is being handed to you.")),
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

/// True when a call hang-up failed because a concurrent button action (e.g. Mute or Speaker)
/// held the call briefly (`call_busy`, retryable).
fn is_retryable_call_busy(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::RelayTransport {
            code,
            retryable: true,
            ..
        } if code == "call_busy"
    )
}

/// True when a call-agent turn failure is transient (stall / stream drop / network / overload)
/// and should automatically retry with the active call context before handing the call off.
/// Permanent refusals (`UsageLimit`, `SignInRequired`, `ModelRefused`, `Other`) hand off immediately.
fn is_retryable_call_agent_failure(kind: TurnOutcomeKind) -> bool {
    matches!(
        kind,
        TurnOutcomeKind::StreamEnded | TurnOutcomeKind::Network | TurnOutcomeKind::Overloaded
    )
}

/// Plain-word cause for every call-agent turn failure, without trailing punctuation.
fn plain_call_agent_failure_cause(
    kind: TurnOutcomeKind,
    usage_reset_clock: Option<&str>,
) -> String {
    match kind {
        TurnOutcomeKind::UsageLimit => match usage_reset_clock {
            Some(clock) => format!("The call agent reached its usage limit until {clock}"),
            None => "The call agent reached its usage limit".to_owned(),
        },
        TurnOutcomeKind::SignInRequired => {
            "The call agent's account needs to be signed in again".to_owned()
        }
        TurnOutcomeKind::Overloaded => "The call agent's service is busy right now".to_owned(),
        TurnOutcomeKind::Network => "The call agent lost its connection".to_owned(),
        TurnOutcomeKind::ModelRefused => "The call agent's model is unavailable".to_owned(),
        TurnOutcomeKind::InterruptedByRestart => {
            "The call agent was interrupted by a restart".to_owned()
        }
        TurnOutcomeKind::ProviderCrashed
        | TurnOutcomeKind::StreamEnded
        | TurnOutcomeKind::Other
        | TurnOutcomeKind::Unknown
        | TurnOutcomeKind::Completed
        | TurnOutcomeKind::AnsweredInTurn
        | TurnOutcomeKind::Cancelled => "The call agent stopped responding".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_call_agent_failure_kind_uses_plain_words_without_internal_terms() {
        let kinds = [
            (TurnOutcomeKind::UsageLimit, Some("21:00 UTC")),
            (TurnOutcomeKind::UsageLimit, None),
            (TurnOutcomeKind::SignInRequired, None),
            (TurnOutcomeKind::Overloaded, None),
            (TurnOutcomeKind::Network, None),
            (TurnOutcomeKind::ModelRefused, None),
            (TurnOutcomeKind::InterruptedByRestart, None),
            (TurnOutcomeKind::ProviderCrashed, None),
            (TurnOutcomeKind::StreamEnded, None),
            (TurnOutcomeKind::Other, None),
            (TurnOutcomeKind::Unknown, None),
        ];
        for (kind, reset) in kinds {
            let cause = plain_call_agent_failure_cause(kind, reset);
            let notice = format!("{cause}, so the call is being handed to you.");
            let summary = format!("{cause}, and nobody took the call.");
            for text in [&cause, &notice, &summary] {
                let lower = text.to_ascii_lowercase();
                for forbidden in [
                    "runtime events",
                    "bounded recovery",
                    "(other)",
                    "kernel",
                    "copied account",
                    "claude",
                    "codex",
                    "antigravity",
                    "opencode",
                    "duplex speech",
                ] {
                    assert!(
                        !lower.contains(forbidden),
                        "{kind:?} leaked {forbidden:?} in {text:?}"
                    );
                }
            }
        }
        assert_eq!(
            format!(
                "{}, so the call is being handed to you.",
                plain_call_agent_failure_cause(TurnOutcomeKind::Other, None)
            ),
            "The call agent stopped responding, so the call is being handed to you."
        );
    }

    #[test]
    fn transient_call_agent_failures_are_retryable_while_permanent_refusals_hand_off() {
        for retryable in [
            TurnOutcomeKind::StreamEnded,
            TurnOutcomeKind::Network,
            TurnOutcomeKind::Overloaded,
        ] {
            assert!(
                is_retryable_call_agent_failure(retryable),
                "{retryable:?} should trigger automatic call-agent turn retry"
            );
        }
        for permanent in [
            TurnOutcomeKind::UsageLimit,
            TurnOutcomeKind::SignInRequired,
            TurnOutcomeKind::ModelRefused,
            TurnOutcomeKind::InterruptedByRestart,
            TurnOutcomeKind::ProviderCrashed,
            TurnOutcomeKind::Other,
            TurnOutcomeKind::Unknown,
        ] {
            assert!(
                !is_retryable_call_agent_failure(permanent),
                "{permanent:?} must hand off immediately without retrying"
            );
        }
    }
}
