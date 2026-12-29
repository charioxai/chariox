// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
use crate::voice_capabilities::duplex::DuplexFrontTransport;
use crate::voice_capabilities::{
    DuplexSessionManager, StartDuplexSessionRequest, StartedDuplexSession, TurnEnd,
};

pub const RECONNECT_CONTEXT_LINES: usize = 12;
pub const RECONNECT_CONTEXT_MAX_CHARS: usize = 1_500;
/// Delay between staggered concurrent mid-session reconnect attempts. Earlier slow tries keep
/// running while the next starts; the first ready connection wins and all others are closed.
pub const MID_SESSION_RECONNECT_STAGGER: Duration = Duration::from_secs(3);
/// Maximum concurrent in-flight reconnect dials for one session (all sharing one capacity slot).
pub const MAX_IN_FLIGHT_RECONNECT_ATTEMPTS: usize = 5;
/// How long Talk keeps reconnecting without network before ending with an explanation.
pub const TALK_NO_NETWORK_TIMEOUT: Duration = Duration::from_secs(60);
pub const TALK_NO_NETWORK_END_REASON: &str =
    "The talk ended because the network stayed away for 60 seconds. Press Talk to go on.";
pub const QUICK_DROP_HEALTHY_WINDOW: Duration = Duration::from_secs(5);

/// Backoffs between immediate-failure mid-session reconnect retries (e.g. `ECONNREFUSED` /
/// `ENETUNREACH` while offline), before repeating at [`MID_SESSION_RECONNECT_STAGGER`].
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

    /// True when the user completed a turn and no reply has started/played yet.
    pub fn awaiting_reply(&self) -> bool {
        self.awaiting_reply_to_user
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

        if self.consecutive_quick_drops >= 2 && !self.minimal_setup {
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
    /// How long to keep trying when there is no network (`None` = as long as the call lasts,
    /// bounded only by `outer_deadline` and `pump`).
    pub budget: Option<Duration>,
    /// Interval before starting another concurrent try while earlier slow tries keep running.
    pub stagger: Duration,
    pub outer_deadline: Option<tokio::time::Instant>,
    pub initial_reason: &'a str,
    pub timeout_reason: Option<&'a str>,
    pub allow_setting_retry: bool,
    pub minimal_setup: bool,
    pub log_component: &'a str,
    pub scope_id: &'a str,
}

async fn close_losing_transport(transport: Box<dyn DuplexFrontTransport>) {
    let uplink = transport.uplink();
    let _ = tokio::time::timeout(Duration::from_millis(200), uplink.close()).await;
    drop(transport);
}

type DialAttemptOutcome = (
    usize,
    Result<(Box<dyn DuplexFrontTransport>, bool), DaemonError>,
);

async fn abort_and_close_in_flight(in_flight: &mut tokio::task::JoinSet<DialAttemptOutcome>) {
    in_flight.abort_all();
    while let Some(joined) = in_flight.join_next().await {
        if let Ok((_, Ok((transport, _)))) = joined {
            close_losing_transport(transport).await;
        }
    }
}

/// Shared staggered mid-session reconnect loop used by both phone calls and live agent
/// conversations. Starts a fresh try every `params.stagger` (3 s) while earlier slow tries keep
/// running; the first ready connection wins and every other try is aborted/closed immediately so
/// two live sessions are never active at the same time. Wakes immediately when the machine
/// reports its network back.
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
    let budget_deadline = params.budget.map(|b| tokio::time::Instant::now() + b);
    let reconnect_deadline = match (budget_deadline, params.outer_deadline) {
        (Some(b), Some(o)) => Some(b.min(o)),
        (Some(b), None) => Some(b),
        (None, Some(o)) => Some(o),
        (None, None) => None,
    };

    if pump.is_ended() {
        return ReconnectResult::Ended;
    }

    let initial_request = build_request();
    let initial_instructions = initial_request.instructions.clone().unwrap_or_default();
    let turn_end = initial_request.turn_end;

    let prepare_fut = params.sessions.prepare_reconnect(initial_request);
    tokio::pin!(prepare_fut);
    let prepared = tokio::select! {
        res = &mut prepare_fut => match res {
            Ok(prepared) => prepared,
            Err(error) => return ReconnectResult::Failed(daemon_error_reason(&error)),
        },
        () = pump.run_until_ended() => return ReconnectResult::Ended,
        () = async {
            match reconnect_deadline {
                Some(d) => tokio::time::sleep_until(d).await,
                None => std::future::pending::<()>().await,
            }
        } => {
            if params.outer_deadline.is_some_and(|o| tokio::time::Instant::now() >= o) {
                return ReconnectResult::Ended;
            }
            return ReconnectResult::Failed(
                params.timeout_reason.unwrap_or(params.initial_reason).to_owned(),
            );
        }
    };

    let mut network_regained = crate::outbound_dial::subscribe_network_regained();
    let _ = network_regained.borrow_and_update();

    let mut in_flight: tokio::task::JoinSet<DialAttemptOutcome> = tokio::task::JoinSet::new();
    let mut attempt_seq: usize = 0;
    let mut fast_fail_idx: usize = 0;
    let mut next_launch_at = tokio::time::Instant::now();
    let mut first_instructions = Some(initial_instructions);
    let mut immediate_regained_slot = false;

    loop {
        if pump.is_ended() {
            abort_and_close_in_flight(&mut in_flight).await;
            return ReconnectResult::Ended;
        }
        let now = tokio::time::Instant::now();
        if let Some(deadline) = reconnect_deadline {
            if now >= deadline {
                abort_and_close_in_flight(&mut in_flight).await;
                if params.outer_deadline.is_some_and(|o| now >= o) {
                    return ReconnectResult::Ended;
                }
                return ReconnectResult::Failed(
                    params
                        .timeout_reason
                        .unwrap_or(params.initial_reason)
                        .to_owned(),
                );
            }
        }

        let max_slots = if immediate_regained_slot {
            MAX_IN_FLIGHT_RECONNECT_ATTEMPTS + 1
        } else {
            MAX_IN_FLIGHT_RECONNECT_ATTEMPTS
        };
        if now >= next_launch_at && in_flight.len() < max_slots {
            immediate_regained_slot = false;
            attempt_seq += 1;
            let attempt = attempt_seq;
            let instructions = first_instructions
                .take()
                .unwrap_or_else(|| build_request().instructions.unwrap_or_default());
            crate::logging::warn_with_fields(
                params.log_component,
                "live voice interrupted mid-session; reconnecting",
                serde_json::json!({
                    "scope_id": params.scope_id,
                    "attempt": attempt,
                    "in_flight": in_flight.len() + 1,
                    "reason": params.initial_reason,
                }),
            );
            let dial = prepared.dial_once(instructions, turn_end);
            in_flight.spawn(async move { (attempt, dial.await) });
            next_launch_at = tokio::time::Instant::now() + params.stagger;
        }

        let can_launch_more = in_flight.len() < MAX_IN_FLIGHT_RECONNECT_ATTEMPTS;
        tokio::select! {
            biased;
            () = pump.run_until_ended() => {
                abort_and_close_in_flight(&mut in_flight).await;
                return ReconnectResult::Ended;
            }
            Some(joined) = in_flight.join_next(), if !in_flight.is_empty() => {
                match joined {
                    Ok((winner_attempt, Ok((transport, endpoint_overridden)))) => {
                        // Close every other in-flight or simultaneous connection before committing
                        // the winner so two live sessions are never active at the same time.
                        abort_and_close_in_flight(&mut in_flight).await;
                        if pump.is_ended() {
                            close_losing_transport(transport).await;
                            return ReconnectResult::Ended;
                        }
                        crate::logging::info_with_fields(
                            params.log_component,
                            "live voice reconnected mid-session",
                            serde_json::json!({
                                "scope_id": params.scope_id,
                                "attempt": winner_attempt,
                                "elapsed_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                                "minimal_setup": params.minimal_setup,
                            }),
                        );
                        let started_session = prepared.commit(transport, endpoint_overridden, turn_end);
                        return ReconnectResult::Reconnected(started_session);
                    }
                    Ok((_failed_attempt, Err(error))) => {
                        let err_reason = daemon_error_reason(&error);
                        if !is_retryable_start_error(&err_reason) {
                            abort_and_close_in_flight(&mut in_flight).await;
                            return ReconnectResult::Failed(err_reason);
                        }
                        // If no other attempt is still running (e.g. fast ECONNREFUSED/ENETUNREACH
                        // while offline), pace retries along `retry_backoffs` up to `stagger`.
                        if in_flight.is_empty() {
                            let backoff = params
                                .retry_backoffs
                                .get(fast_fail_idx)
                                .copied()
                                .or_else(|| params.retry_backoffs.last().copied())
                                .unwrap_or(params.stagger)
                                .min(params.stagger);
                            fast_fail_idx = fast_fail_idx.saturating_add(1);
                            next_launch_at = (tokio::time::Instant::now() + backoff).min(next_launch_at);
                        }
                    }
                    Err(_) => {}
                }
            }
            changed = network_regained.changed() => {
                if changed.is_ok() {
                    let _ = network_regained.borrow_and_update();
                    crate::logging::info_with_fields(
                        params.log_component,
                        "network regained during live voice reconnect; trying at once",
                        serde_json::json!({
                            "scope_id": params.scope_id,
                            "in_flight": in_flight.len(),
                        }),
                    );
                    fast_fail_idx = 0;
                    immediate_regained_slot = true;
                    next_launch_at = tokio::time::Instant::now();
                }
            }
            () = async {
                match reconnect_deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                abort_and_close_in_flight(&mut in_flight).await;
                if params.outer_deadline.is_some_and(|o| tokio::time::Instant::now() >= o) {
                    return ReconnectResult::Ended;
                }
                return ReconnectResult::Failed(
                    params
                        .timeout_reason
                        .unwrap_or(params.initial_reason)
                        .to_owned(),
                );
            }
            () = tokio::time::sleep_until(next_launch_at), if can_launch_more => {}
        }
    }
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

    struct StaticKeyResolver;
    impl crate::voice_capabilities::VaultKeyResolver for StaticKeyResolver {
        fn resolve_key(
            &self,
            _owner_id: &str,
            _provider_id: &str,
            _vault: Option<&crate::config::UserCredentialVaultConfig>,
        ) -> Result<zeroize::Zeroizing<String>, DaemonError> {
            Ok(zeroize::Zeroizing::new("test-key".to_owned()))
        }
    }

    struct NoopInvoker;
    impl crate::voice_capabilities::duplex::AgentToolInvoker for NoopInvoker {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> crate::voice_capabilities::duplex::BoxFuture<'a, Result<String, DaemonError>> {
            Box::pin(async { Ok("ok".to_owned()) })
        }
    }

    struct WatchPump {
        stop_rx: tokio::sync::watch::Receiver<bool>,
    }
    impl ReconnectPump for WatchPump {
        fn is_ended(&self) -> bool {
            *self.stop_rx.borrow()
        }
        fn run_until_ended(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move {
                while !*self.stop_rx.borrow() {
                    if self.stop_rx.changed().await.is_err() {
                        return;
                    }
                }
            })
        }
    }

    /// Stand-in WS server where each incoming connection index gets a scripted handshake delay
    /// before upgrading, tracking current open WS count and peak concurrent WS count.
    async fn start_scripted_ws(
        delays: Vec<Duration>,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use futures_util::{SinkExt as _, StreamExt as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let open_now = Arc::new(AtomicUsize::new(0));
        let active_now = Arc::new(AtomicUsize::new(0));
        let peak_active = Arc::new(AtomicUsize::new(0));
        let acc = Arc::clone(&accepted);
        let open = Arc::clone(&open_now);
        let active = Arc::clone(&active_now);
        let peak = Arc::clone(&peak_active);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let idx = acc.fetch_add(1, Ordering::SeqCst);
                let delay = delays.get(idx).copied().unwrap_or(Duration::ZERO);
                let open_c = Arc::clone(&open);
                let active_c = Arc::clone(&active);
                let peak_c = Arc::clone(&peak);
                tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    open_c.fetch_add(1, Ordering::SeqCst);
                    let mut counted_active = false;
                    let _ = ws
                        .send(tokio_tungstenite::tungstenite::Message::Text(
                            r#"{"type":"session.created","session":{"id":"s"}}"#.into(),
                        ))
                        .await;
                    while let Some(msg) = ws.next().await {
                        match msg {
                            Ok(tokio_tungstenite::tungstenite::Message::Text(_)) => {
                                if !counted_active {
                                    counted_active = true;
                                    let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                                    peak_c.fetch_max(cur, Ordering::SeqCst);
                                }
                            }
                            Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_) => break,
                            _ => {}
                        }
                    }
                    if counted_active {
                        active_c.fetch_sub(1, Ordering::SeqCst);
                    }
                    open_c.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (
            format!("ws://127.0.0.1:{}/v1/realtime", addr.port()),
            accepted,
            open_now,
            peak_active,
            handle,
        )
    }

    fn test_request() -> StartDuplexSessionRequest {
        StartDuplexSessionRequest {
            owner_id: "owner-1".to_owned(),
            provider_id: "openai".to_owned(),
            room_session_id: "room-1".to_owned(),
            agent_id: "agent-1".to_owned(),
            voice: None,
            instructions: Some("Continue.".to_owned()),
            tool_description: None,
            interrupt_response: false,
            stream_handover_speech: false,
            vault: None,
            invoker: Arc::new(NoopInvoker),
            turn_end: TurnEnd::Certain,
        }
    }

    #[tokio::test]
    async fn staggered_reconnect_does_not_cut_slow_try_and_closes_losers() {
        use std::sync::atomic::Ordering;
        // Try #1 takes 350 ms (> 120 ms stagger), try #2 stalls 5 s.
        // Try #1 must complete without being cut at 120 ms, and try #2 must be aborted so only 1 session exists.
        let (url, accepted, open_now, _peak, srv) =
            start_scripted_ws(vec![Duration::from_millis(350), Duration::from_secs(5)]).await;
        let sessions =
            DuplexSessionManager::with_test_config(Arc::new(StaticKeyResolver), Some(url), 1, 1);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let mut pump = WatchPump { stop_rx: rx };
        let res = reconnect_duplex_session(
            ReconnectParams {
                sessions: &sessions,
                retry_backoffs: &[Duration::from_millis(20)],
                budget: Some(Duration::from_secs(5)),
                stagger: Duration::from_millis(120),
                outer_deadline: None,
                initial_reason: "Live voice connection was interrupted.",
                timeout_reason: None,
                allow_setting_retry: false,
                minimal_setup: false,
                log_component: "test",
                scope_id: "slow-wins",
            },
            test_request,
            &mut pump,
        )
        .await;
        let ReconnectResult::Reconnected(started) = res else {
            panic!("expected slow try #1 to win without being cut off");
        };
        assert!(
            accepted.load(Ordering::SeqCst) >= 2,
            "staggered try #2 should have launched while try #1 was still running"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(sessions.active_session_count(), 1);
        assert_eq!(open_now.load(Ordering::SeqCst), 1);
        let _ = sessions
            .stop_session("owner-1", &started.summary.session_id)
            .await;
        srv.abort();
    }

    #[tokio::test]
    async fn staggered_reconnect_fast_second_try_beats_stalled_first_and_never_leaves_two_open() {
        use std::sync::atomic::Ordering;
        // Try #1 stalls 450 ms, try #2 starts at 100 ms and upgrades in 20 ms -> try #2 wins at ~120 ms.
        let (url, _accepted, open_now, peak_open, srv) =
            start_scripted_ws(vec![Duration::from_millis(450), Duration::from_millis(20)]).await;
        let sessions =
            DuplexSessionManager::with_test_config(Arc::new(StaticKeyResolver), Some(url), 1, 1);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let mut pump = WatchPump { stop_rx: rx };
        let t0 = Instant::now();
        let res = reconnect_duplex_session(
            ReconnectParams {
                sessions: &sessions,
                retry_backoffs: &[Duration::from_millis(20)],
                budget: Some(Duration::from_secs(5)),
                stagger: Duration::from_millis(100),
                outer_deadline: None,
                initial_reason: "Live voice connection was interrupted.",
                timeout_reason: None,
                allow_setting_retry: false,
                minimal_setup: false,
                log_component: "test",
                scope_id: "fast-second",
            },
            test_request,
            &mut pump,
        )
        .await;
        let ReconnectResult::Reconnected(started) = res else {
            panic!("expected fast try #2 to win");
        };
        assert!(
            t0.elapsed() < Duration::from_millis(380),
            "try #2 should win before try #1 finishes ({:?})",
            t0.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert_eq!(sessions.active_session_count(), 1);
        assert_eq!(open_now.load(Ordering::SeqCst), 1);
        assert_eq!(
            peak_open.load(Ordering::SeqCst),
            1,
            "losing try must be aborted before opening a second live session"
        );
        let _ = sessions
            .stop_session("owner-1", &started.summary.session_id)
            .await;
        srv.abort();
    }

    #[tokio::test]
    async fn network_regained_triggers_immediate_try_without_waiting_stagger() {
        // Try #1 stalls 10 s, stagger is 10 s; network_regained fires at 80 ms and try #2 wins at once.
        let (url, _accepted, open_now, _peak, srv) =
            start_scripted_ws(vec![Duration::from_secs(10), Duration::from_millis(10)]).await;
        let sessions =
            DuplexSessionManager::with_test_config(Arc::new(StaticKeyResolver), Some(url), 1, 1);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let mut pump = WatchPump { stop_rx: rx };
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            crate::outbound_dial::notify_network_regained();
        });
        let t0 = Instant::now();
        let res = reconnect_duplex_session(
            ReconnectParams {
                sessions: &sessions,
                retry_backoffs: &[Duration::from_secs(10)],
                budget: Some(Duration::from_secs(5)),
                stagger: Duration::from_secs(10),
                outer_deadline: None,
                initial_reason: "Live voice connection was interrupted.",
                timeout_reason: None,
                allow_setting_retry: false,
                minimal_setup: false,
                log_component: "test",
                scope_id: "net-back",
            },
            test_request,
            &mut pump,
        )
        .await;
        let ReconnectResult::Reconnected(started) = res else {
            panic!("expected immediate reconnect on network_regained");
        };
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "must reconnect promptly on network_regained, took {:?}",
            t0.elapsed()
        );
        assert_eq!(open_now.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = sessions
            .stop_session("owner-1", &started.summary.session_id)
            .await;
        srv.abort();
    }

    #[tokio::test]
    async fn cancel_during_reconnect_aborts_all_tries_and_leaves_zero_sessions() {
        let (url, _accepted, open_now, _peak, srv) =
            start_scripted_ws(vec![Duration::from_secs(10), Duration::from_secs(10)]).await;
        let sessions =
            DuplexSessionManager::with_test_config(Arc::new(StaticKeyResolver), Some(url), 1, 1);
        let (tx, rx) = tokio::sync::watch::channel(false);
        let mut pump = WatchPump { stop_rx: rx };
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = tx.send(true);
        });
        let t0 = Instant::now();
        let res = reconnect_duplex_session(
            ReconnectParams {
                sessions: &sessions,
                retry_backoffs: &[Duration::from_millis(20)],
                budget: None,
                stagger: Duration::from_secs(3),
                outer_deadline: None,
                initial_reason: "Live voice connection was interrupted.",
                timeout_reason: None,
                allow_setting_retry: false,
                minimal_setup: false,
                log_component: "test",
                scope_id: "cancel-mid-outage",
            },
            test_request,
            &mut pump,
        )
        .await;
        assert!(matches!(res, ReconnectResult::Ended));
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert_eq!(sessions.active_session_count(), 0);
        assert_eq!(open_now.load(std::sync::atomic::Ordering::SeqCst), 0);
        srv.abort();
    }
}
