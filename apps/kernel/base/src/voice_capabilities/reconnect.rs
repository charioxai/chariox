//! Shared mid-session reconnect controller for live duplex voice (calls and agent conversations).
//!
//! Both phone calls (`calls/live_voice.rs`) and live agent conversations (`voice/conversation.rs`)
//! share the same bounded retry loop, setting-refusal fallback to `TurnEnd::Minimal`, quick-drop
//! loop guard, newest-first reconnect context window, and late-transcript turn-reply tracking.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::voice_capabilities::{
    DuplexSessionManager, StartDuplexSessionRequest, StartedDuplexSession, TurnEnd,
};

pub const RECONNECT_CONTEXT_LINES: usize = 12;
pub const RECONNECT_CONTEXT_MAX_CHARS: usize = 1_500;
pub const MID_SESSION_RECONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
pub const MID_SESSION_RECONNECT_BUDGET: Duration = Duration::from_secs(8);
pub const QUICK_DROP_HEALTHY_WINDOW: Duration = Duration::from_secs(5);

/// Backoffs between mid-session reconnect retries after the immediate (0 ms) first try.
/// Sums to 7.0 s across 8 waits (9 attempts), covering a typical 2.5-5 s Wi-Fi AP roam while
/// staying inside [`MID_SESSION_RECONNECT_BUDGET`].
pub fn default_mid_session_retry_backoffs() -> Vec<Duration> {
    vec![
        Duration::from_millis(200),
        Duration::from_millis(300),
        Duration::from_millis(500),
        Duration::from_millis(700),
        Duration::from_millis(800),
        Duration::from_millis(1000),
        Duration::from_millis(1500),
        Duration::from_millis(2000),
    ]
}

/// One final spoken turn kept for reconnect context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptTurn {
    pub role: &'static str,
    pub text: String,
}

/// Builds reconnect instructions carrying the newest final transcript turns within
/// [`RECONNECT_CONTEXT_LINES`] and [`RECONNECT_CONTEXT_MAX_CHARS`], in chronological order.
pub fn build_reconnect_instructions(
    base: &str,
    session_phrase: &str,
    turns: &[TranscriptTurn],
    working_note: Option<&str>,
) -> String {
    let candidates: Vec<String> = turns
        .iter()
        .filter_map(|turn| {
            let text = turn.text.trim();
            (!text.is_empty()).then(|| format!("{}: {text}", turn.role))
        })
        .collect();
    let window_start = candidates.len().saturating_sub(RECONNECT_CONTEXT_LINES);
    let mut kept_rev: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    for entry in candidates[window_start..].iter().rev() {
        let entry_chars = entry.chars().count();
        let sep = usize::from(!kept_rev.is_empty());
        if used_chars + sep + entry_chars <= RECONNECT_CONTEXT_MAX_CHARS {
            used_chars += sep + entry_chars;
            kept_rev.push(entry.clone());
        } else if kept_rev.is_empty() {
            let clipped: String = entry.chars().take(RECONNECT_CONTEXT_MAX_CHARS).collect();
            kept_rev.push(clipped);
            break;
        } else {
            break;
        }
    }
    kept_rev.reverse();
    let summary = kept_rev.join("\n");

    let mut out = if summary.is_empty() {
        format!(
            "{base}\nThe live voice connection just reconnected during an active {session_phrase}. \
             Do NOT repeat your opening greeting; continue naturally."
        )
    } else {
        format!(
            "{base}\nThe live voice connection just reconnected during an active {session_phrase}. \
             Do NOT repeat your opening greeting; continue naturally from the conversation so far:\n{summary}"
        )
    };
    if let Some(note) = working_note {
        out.push('\n');
        out.push_str(note);
    }
    out
}

/// What the reconnected live voice should proactively continue when no fresh user speech was buffered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePrompt {
    UnansweredUser,
    InterruptedReply,
}

/// Tracks whether the user's latest turn has already received a reply, handling OpenAI Realtime's
/// asynchronous `input_audio_transcription.completed` arriving after `ResponseStarted`, `PlayAudio`,
/// or `ResponseFinished` without double-answering on a later idle reconnect.
#[derive(Debug, Default, Clone)]
pub struct TurnReplyTracker {
    user_had_turn: bool,
    replied_for_current_turn: bool,
    awaiting_reply_to_user: bool,
    response_active: bool,
}

impl TurnReplyTracker {
    pub fn response_active(&self) -> bool {
        self.response_active
    }

    pub fn set_response_active(&mut self, active: bool) {
        self.response_active = active;
    }

    pub fn awaiting_reply_to_user(&self) -> bool {
        self.awaiting_reply_to_user
    }

    /// Marks that the user started or produced new speech for a turn.
    pub fn on_user_speech_activity(&mut self) {
        self.user_had_turn = true;
        self.replied_for_current_turn = false;
    }

    /// Marks that a model reply started. `held_early` is true while an early call reply is still
    /// held back waiting for the caller to finish their sentence.
    pub fn on_response_started(&mut self, held_early: bool) {
        self.response_active = true;
        if !held_early {
            self.awaiting_reply_to_user = false;
            if self.user_had_turn {
                self.replied_for_current_turn = true;
            }
        }
    }

    /// Marks that outbound reply audio arrived from the voice model.
    pub fn on_audio_played(&mut self, held_early: bool) {
        if !held_early {
            self.awaiting_reply_to_user = false;
            if self.user_had_turn {
                self.replied_for_current_turn = true;
            }
        }
    }

    /// Marks that the model finished generating its current reply.
    pub fn on_response_finished(&mut self, held_early: bool) {
        self.response_active = false;
        if !held_early {
            self.awaiting_reply_to_user = false;
            if self.user_had_turn {
                self.replied_for_current_turn = true;
            }
        }
    }

    /// Marks barge-in / playback stop.
    pub fn on_stop_playback(&mut self) {
        self.response_active = false;
        self.awaiting_reply_to_user = false;
    }

    /// Records a committed final user transcript. If a reply has already started, played, or
    /// finished for this turn (late async transcription), it consumes that credit and does NOT mark
    /// the turn unanswered.
    pub fn on_user_transcript_committed(&mut self, reply_already_in_flight_or_queued: bool) {
        if self.replied_for_current_turn
            || reply_already_in_flight_or_queued
            || self.response_active
        {
            self.replied_for_current_turn = false;
            self.user_had_turn = false;
            self.awaiting_reply_to_user = false;
        } else {
            self.awaiting_reply_to_user = true;
            self.user_had_turn = false;
        }
    }

    /// Computes what the reconnected session should proactively resume when no new user speech was
    /// buffered during the gap.
    pub fn plan_resume(
        &mut self,
        buffered_voiced: bool,
        was_mid_reply: bool,
    ) -> Option<ResumePrompt> {
        self.response_active = false;
        if buffered_voiced {
            None
        } else if self.awaiting_reply_to_user {
            Some(ResumePrompt::UnansweredUser)
        } else if was_mid_reply {
            Some(ResumePrompt::InterruptedReply)
        } else {
            None
        }
    }

    /// Clears pending resume state only after the resume guidance has actually been accepted.
    pub fn mark_resume_sent(&mut self) {
        self.awaiting_reply_to_user = false;
        self.response_active = true;
    }
}

pub fn is_setting_refusal(reason: &str) -> bool {
    reason
        .trim()
        .starts_with("OpenAI rejected a session setting")
}

pub fn is_actionable_account_reason(reason: &str) -> bool {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    for forbidden in [
        "kernel",
        "duplex speech",
        "voice_duplex",
        "runtime events",
        "bounded recovery",
        "ws://",
        "wss://",
    ] {
        if lower.contains(forbidden) {
            return false;
        }
    }
    trimmed.starts_with("Your OpenAI account has no API credit.")
        || trimmed.starts_with("OpenAI refused the saved API key.")
        || trimmed.starts_with("OpenAI is limiting requests from this account.")
        || trimmed.starts_with("This OpenAI account cannot use the live voice model.")
        || trimmed.starts_with("The speech service rejected the API key.")
        || trimmed.starts_with("The speech service refused the call:")
        || trimmed.starts_with("The speech service API key")
        || trimmed.starts_with("Could not read the voice service API key from the Vault.")
        || trimmed.contains("Settings → Voice")
        || trimmed.contains("Settings -> Voice")
}

/// True when a live-voice error looks transient (network/connect/TLS/WS/close/runtime timeout)
/// and is worth a bounded retry. Account, credit, key, vault, and model refusals never retry.
pub fn is_retryable_start_error(reason: &str) -> bool {
    if is_actionable_account_reason(reason) {
        return false;
    }
    let lower = reason.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    for non_retryable in [
        "vault",
        "no key",
        "no api key",
        "not configured",
        "unsupported",
        "invalid api key",
        "insufficient_quota",
        "no api credit",
        "refused the saved api key",
        "rejected the api key",
        "unauthorized",
        "forbidden",
    ] {
        if lower.contains(non_retryable) {
            return false;
        }
    }
    true
}

pub fn daemon_error_reason(error: &DaemonError) -> String {
    match error {
        DaemonError::RelayTransport { message, .. }
        | DaemonError::MachineRequest { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

/// When an uplink send fails because the duplex session already closed (e.g. a setting rejection or
/// peer close frame arrived milliseconds earlier), prefer the authoritative `DuplexAction::Closed`
/// reason queued on `actions` over the generic write/session-not-found error.
pub async fn resolve_drop_reason(
    fallback_reason: String,
    actions: &mut tokio::sync::broadcast::Receiver<crate::voice_capabilities::DuplexAction>,
) -> String {
    use tokio::sync::broadcast::error::TryRecvError;
    loop {
        match actions.try_recv() {
            Ok(crate::voice_capabilities::DuplexAction::Closed {
                reason: Some(reason),
            }) if !reason.trim().is_empty() => return reason,
            Ok(_) | Err(TryRecvError::Lagged(_)) => continue,
            Err(TryRecvError::Closed) => return fallback_reason,
            Err(TryRecvError::Empty) => break,
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(50);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return fallback_reason;
        }
        match tokio::time::timeout(remaining, actions.recv()).await {
            Ok(Ok(crate::voice_capabilities::DuplexAction::Closed {
                reason: Some(reason),
            })) if !reason.trim().is_empty() => return reason,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => {
                return fallback_reason
            }
        }
    }
}

/// Decision made by [`ReconnectPolicy::on_drop`] after a live session disconnects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropDecision {
    Retry {
        turn_end: TurnEnd,
        allow_setting_retry: bool,
        minimal_setup: bool,
    },
    Stop(String),
}

/// Shared state machine across mid-session reconnects: tracks `TurnEnd::Minimal` escalation on
/// setting refusals and guards against tight drop loops.
#[derive(Debug, Clone)]
pub struct ReconnectPolicy {
    preferred_turn_end: TurnEnd,
    minimal_setup: bool,
    consecutive_quick_drops: u32,
}

impl ReconnectPolicy {
    pub fn new(preferred_turn_end: TurnEnd) -> Self {
        Self {
            preferred_turn_end,
            minimal_setup: matches!(preferred_turn_end, TurnEnd::Minimal),
            consecutive_quick_drops: 0,
        }
    }

    pub fn minimal_setup(&self) -> bool {
        self.minimal_setup
    }

    pub fn turn_end(&self) -> TurnEnd {
        if self.minimal_setup {
            TurnEnd::Minimal
        } else {
            self.preferred_turn_end
        }
    }

    pub fn on_drop(
        &mut self,
        drop_reason: &str,
        session_healthy: bool,
        session_elapsed: Duration,
        log_component: &str,
        scope_id: &str,
    ) -> DropDecision {
        if session_healthy || session_elapsed >= QUICK_DROP_HEALTHY_WINDOW {
            self.consecutive_quick_drops = 0;
        } else {
            self.consecutive_quick_drops = self.consecutive_quick_drops.saturating_add(1);
        }

        if is_setting_refusal(drop_reason) {
            if self.minimal_setup {
                return DropDecision::Stop(drop_reason.to_owned());
            }
            self.minimal_setup = true;
            crate::logging::warn_with_fields(
                log_component,
                "live voice setting refused; reconnecting with minimal session setup",
                serde_json::json!({
                    "scope_id": scope_id,
                    "reason": drop_reason,
                }),
            );
            return DropDecision::Retry {
                turn_end: TurnEnd::Minimal,
                allow_setting_retry: true,
                minimal_setup: true,
            };
        }

        if !is_retryable_start_error(drop_reason) {
            return DropDecision::Stop(drop_reason.to_owned());
        }

        if self.consecutive_quick_drops >= 2 {
            if !self.minimal_setup {
                self.minimal_setup = true;
                crate::logging::warn_with_fields(
                    log_component,
                    "live voice dropped repeatedly after setup; escalating to minimal session setup",
                    serde_json::json!({
                        "scope_id": scope_id,
                        "quick_drops": self.consecutive_quick_drops,
                        "reason": drop_reason,
                    }),
                );
            } else if self.consecutive_quick_drops >= 4 {
                return DropDecision::Stop(drop_reason.to_owned());
            }
        }

        DropDecision::Retry {
            turn_end: self.turn_end(),
            allow_setting_retry: false,
            minimal_setup: self.minimal_setup,
        }
    }
}

/// Keeps audio buffering / playback / cancellation responsive during reconnect waits and handshakes.
pub trait ReconnectPump: Send {
    fn is_ended(&self) -> bool;
    /// Runs concurrently with backoff sleeps and connect attempts; resolves only if the call or
    /// conversation has ended/been cancelled.
    fn run_until_ended(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub enum ReconnectResult {
    Reconnected(StartedDuplexSession),
    Failed(String),
    Ended,
}

pub struct ReconnectParams<'a> {
    pub sessions: &'a Arc<DuplexSessionManager>,
    pub retry_backoffs: &'a [Duration],
    pub budget: Duration,
    pub attempt_timeout: Duration,
    pub outer_deadline: Option<tokio::time::Instant>,
    pub initial_reason: &'a str,
    pub allow_setting_retry: bool,
    pub minimal_setup: bool,
    pub log_component: &'a str,
    pub scope_id: &'a str,
}

/// Shared bounded mid-session reconnect loop used by both phone calls and live agent conversations.
pub async fn reconnect_duplex_session<F, P>(
    params: ReconnectParams<'_>,
    mut build_request: F,
    pump: &mut P,
) -> ReconnectResult
where
    F: FnMut() -> StartDuplexSessionRequest,
    P: ReconnectPump,
{
    if !params.allow_setting_retry && !is_retryable_start_error(params.initial_reason) {
        return ReconnectResult::Failed(params.initial_reason.to_owned());
    }
    crate::outbound_dial::clear_connected_addresses();
    let started = Instant::now();
    let mut reconnect_deadline = tokio::time::Instant::now() + params.budget;
    if let Some(outer) = params.outer_deadline {
        reconnect_deadline = reconnect_deadline.min(outer);
    }
    let max_attempts = params.retry_backoffs.len() + 1;
    let backoffs = std::iter::once(Duration::ZERO).chain(params.retry_backoffs.iter().copied());

    for (idx, backoff) in backoffs.enumerate() {
        let attempt = idx + 1;
        if pump.is_ended() {
            return ReconnectResult::Ended;
        }
        if tokio::time::Instant::now() >= reconnect_deadline {
            break;
        }
        crate::logging::warn_with_fields(
            params.log_component,
            "live voice interrupted mid-session; reconnecting",
            serde_json::json!({
                "scope_id": params.scope_id,
                "attempt": attempt,
                "max_attempts": max_attempts,
                "backoff_ms": backoff.as_millis() as u64,
                "reason": params.initial_reason,
            }),
        );
        if !backoff.is_zero() {
            let wait_until = (tokio::time::Instant::now() + backoff).min(reconnect_deadline);
            let ended = tokio::select! {
                () = tokio::time::sleep_until(wait_until) => false,
                () = pump.run_until_ended() => true,
            };
            if ended || pump.is_ended() {
                return ReconnectResult::Ended;
            }
        }
        if pump.is_ended() {
            return ReconnectResult::Ended;
        }
        if tokio::time::Instant::now() >= reconnect_deadline {
            break;
        }
        let attempt_deadline =
            (tokio::time::Instant::now() + params.attempt_timeout).min(reconnect_deadline);
        let connect_fut = params.sessions.start_session(build_request());
        tokio::pin!(connect_fut);
        let connect_result = tokio::select! {
            res = &mut connect_fut => Some(res),
            () = tokio::time::sleep_until(attempt_deadline) => None,
            () = pump.run_until_ended() => return ReconnectResult::Ended,
        };
        let Some(connect_result) = connect_result else {
            continue;
        };
        match connect_result {
            Ok(reconnected) => {
                crate::logging::info_with_fields(
                    params.log_component,
                    "live voice reconnected mid-session",
                    serde_json::json!({
                        "scope_id": params.scope_id,
                        "attempt": attempt,
                        "elapsed_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                        "minimal_setup": params.minimal_setup,
                    }),
                );
                return ReconnectResult::Reconnected(reconnected);
            }
            Err(error) => {
                let err_reason = daemon_error_reason(&error);
                if !is_retryable_start_error(&err_reason) {
                    return ReconnectResult::Failed(err_reason);
                }
            }
        }
    }
    ReconnectResult::Failed(params.initial_reason.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_instructions_keep_newest_turns_when_over_char_budget() {
        let turns = vec![
            TranscriptTurn {
                role: "Caller",
                text: "oldest ".repeat(140),
            },
            TranscriptTurn {
                role: "Assistant",
                text: "middle ".repeat(140),
            },
            TranscriptTurn {
                role: "Caller",
                text: "FINAL_LATEST_QUESTION".to_owned(),
            },
        ];
        let prompt = build_reconnect_instructions("BASE", "call", &turns, None);
        assert!(
            prompt.contains("FINAL_LATEST_QUESTION"),
            "newest turn must be preserved when older lines exceed budget: {prompt}"
        );
        assert!(
            !prompt.contains("oldest oldest"),
            "oldest verbose turn should be dropped before the newest turn"
        );
        let mid_pos = prompt.find("Assistant: middle");
        let last_pos = prompt.find("Caller: FINAL_LATEST_QUESTION").unwrap();
        if let Some(mid_pos) = mid_pos {
            assert!(
                mid_pos < last_pos,
                "kept turns must remain in chronological order"
            );
        }
    }

    #[test]
    fn turn_reply_tracker_does_not_double_answer_on_late_user_transcript() {
        let mut tracker = TurnReplyTracker::default();
        tracker.on_user_speech_activity();
        tracker.on_response_started(false);
        tracker.on_audio_played(false);
        tracker.on_response_finished(false);
        // Late async input transcription arrives after reply finished.
        tracker.on_user_transcript_committed(false);
        assert!(
            !tracker.awaiting_reply_to_user(),
            "late transcript for an already-answered turn must not mark awaiting_reply_to_user"
        );
        assert_eq!(tracker.plan_resume(false, false), None);

        // Next turn where transcript arrives BEFORE reply starts must still resume if dropped.
        tracker.on_user_speech_activity();
        tracker.on_user_transcript_committed(false);
        assert!(tracker.awaiting_reply_to_user());
        assert_eq!(
            tracker.plan_resume(false, false),
            Some(ResumePrompt::UnansweredUser)
        );
    }

    #[test]
    fn reconnect_policy_escalates_on_setting_refusal_and_not_on_session_expired() {
        let mut policy = ReconnectPolicy::new(TurnEnd::Early);
        // session_expired is a runtime reconnect, NOT a setting refusal.
        let decision = policy.on_drop(
            "OpenAI ended the live voice: Session hit maximum duration",
            true,
            Duration::from_secs(600),
            "calls.voice",
            "call-1",
        );
        assert_eq!(
            decision,
            DropDecision::Retry {
                turn_end: TurnEnd::Early,
                allow_setting_retry: false,
                minimal_setup: false,
            }
        );
        assert!(!policy.minimal_setup());

        // Real setting refusal escalates to TurnEnd::Minimal once, then stops if refused again.
        let decision = policy.on_drop(
            "OpenAI rejected a session setting (session.audio.input.turn_detection): unsupported",
            false,
            Duration::from_millis(50),
            "calls.voice",
            "call-1",
        );
        assert_eq!(
            decision,
            DropDecision::Retry {
                turn_end: TurnEnd::Minimal,
                allow_setting_retry: true,
                minimal_setup: true,
            }
        );
        let second = policy.on_drop(
            "OpenAI rejected a session setting (session.audio.input.turn_detection): unsupported",
            false,
            Duration::from_millis(50),
            "calls.voice",
            "call-1",
        );
        assert!(matches!(second, DropDecision::Stop(_)));
    }

    #[tokio::test]
    async fn resolve_drop_reason_prefers_queued_closed_reason_over_send_error() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        tx.send(crate::voice_capabilities::DuplexAction::Closed {
            reason: Some(
                "OpenAI rejected a session setting (session.audio.input.turn_detection): bad"
                    .to_owned(),
            ),
        })
        .unwrap();
        let resolved = resolve_drop_reason(
            "The kernel has no active duplex voice session with this id.".to_owned(),
            &mut rx,
        )
        .await;
        assert!(is_setting_refusal(&resolved), "{resolved}");
    }
}
