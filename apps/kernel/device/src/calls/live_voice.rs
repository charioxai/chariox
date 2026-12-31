// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1053: an agent call on a live voice model. The model talks with the caller directly (its own turn-taking and
//! barge-in), the call agent supervises through the same [`AgentConversation`] as a cascade call: it reads what both
//! sides said, steers the voice with `speak`, and answers the questions the voice asks it (`ask_chariox_agent`).
//! When the live voice fails the call goes on in the cascade on the same streams, so the caller never hears silence.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::{broadcast, mpsc, oneshot};

use crate::config::UserCredentialVaultConfig;
use crate::dictation::streaming::{
    pcm16_rms_dbfs, BargeInDetector, DEFAULT_SPEECH_THRESHOLD_DBFS, VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::local::CallVoiceStage;
use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture, DuplexGuidance};
pub use crate::voice_capabilities::reconnect::is_retryable_start_error;
use crate::voice_capabilities::reconnect::{
    self, DropDecision, ReconnectParams, ReconnectPolicy, ReconnectPump, ReconnectResult,
    ResumePrompt, TranscriptTurn, TurnReplyTracker,
};
use crate::voice_capabilities::{
    DuplexAction, DuplexMark, DuplexSessionManager, ReplyUsage, StartDuplexSessionRequest, TurnEnd,
};

use super::agent_call::{
    AgentConversation, QueuedSpeech, CALL_ANSWERS, LIVE_VOICE_CALL_RULES, LIVE_VOICE_MANNER,
};
use super::agent_loop::CallAudioSink;
use super::alsa_bridge::CallAudioCapture;
use super::barge_in::{
    can_guard_mid_sentence_backchannel, BackchannelDecision, CallRttTracker, LocalBargeIn,
    LocalPause, LocalSpeechBurst, PendingBackchannel, RECENT_SPEECH_LINK_WINDOW,
};
use super::bridge::DEFAULT_CALL_SAMPLE_RATE_HZ;
use super::context::CallContext;
use super::playback_pacer::{call_audio_verbose_enabled, PlaybackPacer};
use super::resampler::{Pcm16Resampler, TelephonyHighPass};
use super::turn_end::{
    early_replies_enabled, is_short_backchannel, CallerTurn, ENV_CALL_EARLY_REPLIES,
};

const CAPTURE_CHANNEL_CAPACITY: usize = 128;
const FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);
/// How long the line stays quiet (no reply playing, no caller speech) before the voice says held guidance on its own
/// turn; a caller who speaks first gets it folded into the voice's answer instead.
const GUIDANCE_PAUSE: std::time::Duration = std::time::Duration::from_millis(1_200);
/// A farewell waits this long after the line goes quiet, so the service's own answer to the caller's last words
/// starts first instead of replacing it.
const FAREWELL_SETTLE: std::time::Duration = std::time::Duration::from_millis(400);
/// The caller counts as speaking until this long after their last voiced frame.
const CALLER_HANGOVER: std::time::Duration = std::time::Duration::from_millis(400);
/// What the caller said while the voice connected, at most the last 10 s of it, given to the voice in pieces of 100 ms;
/// before the first word only a short pause is kept.
const EARLY_WORDS_FRAMES: usize = 500;
const EARLY_PAUSE_FRAMES: usize = 15;
const EARLY_WORDS_CHUNK: usize = 5;
/// How long a new live voice has to start its opening line. A voice that cannot talk (no credit, a refused key, a
/// service error) fails within it, before the call depends on it.
const OPENING_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// After this much silence while reconnecting mid-answer, play one short local hold phrase offline.
pub(crate) const RECONNECT_HOLD_CUE_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

/// Offline local voice used to play one short hold phrase when live voice reconnects silently
/// for more than [`RECONNECT_HOLD_CUE_DELAY`] in the middle of an answer.
#[derive(Clone)]
pub struct LocalHoldVoice {
    pub tts: Arc<dyn crate::voice::engine::TtsEngine>,
    pub voice_dir: std::path::PathBuf,
    pub voice: crate::voice::catalog::VoiceSpec,
}

/// Short, true local hold sentence in the call's language (played at most once per outage).
pub(super) fn reconnect_hold_phrase(language: &str) -> &'static str {
    let primary = language
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match primary.as_str() {
        "es" => "Un momento, por favor.",
        "de" => "Einen Moment, bitte.",
        "fr" => "Un instant, s'il vous plaît.",
        "it" => "Un momento, per favore.",
        "pt" => "Um momento, por favor.",
        "fi" => "Hetki pieni.",
        "nl" => "Een moment, alstublieft.",
        _ => "One moment, please.",
    }
}

/// Default retry backoffs when Live Voice fails transiently on call start.
pub fn default_start_retry_backoffs() -> Vec<std::time::Duration> {
    vec![
        std::time::Duration::from_millis(500),
        std::time::Duration::from_millis(1_000),
    ]
}

/// Default retry backoffs when an active Live Voice session drops mid-call
/// (covers both ~0.5 s fast AP roams and ~2.5-5 s DHCP/interface switches).
pub fn default_mid_call_retry_backoffs() -> Vec<std::time::Duration> {
    reconnect::default_mid_session_retry_backoffs()
}

/// The live voice models an agent call can talk through, with the Vault their keys are in.
pub struct LiveVoiceKit {
    pub sessions: Arc<DuplexSessionManager>,
    pub vault: Option<UserCredentialVaultConfig>,
    pub start_retry_backoffs: Vec<std::time::Duration>,
    pub mid_call_retry_backoffs: Vec<std::time::Duration>,
    /// Replies start before it is certain that the caller has finished, and wait unheard until it is (row 1334).
    pub early_replies: bool,
}

/// [`LiveVoiceKit::early_replies`] as this kernel is set up.
pub fn early_replies() -> bool {
    early_replies_enabled(std::env::var(ENV_CALL_EARLY_REPLIES).ok().as_deref())
}

/// What the live voice of one call is told before it says anything.
#[derive(Clone, Copy)]
pub struct LiveVoiceBrief<'a> {
    pub greeting: &'a str,
    /// The caller hears the greeting already, from the phone ([`Opening`]).
    pub greeting_said: bool,
    pub incoming: bool,
    pub instruction: &'a str,
    pub context: &'a CallContext,
    /// Optional person-editable call-agent additions composed after Chariox's default rules (row 1281).
    pub system_prompt_additions: Option<&'a str>,
}

/// Sanitizes the supervising agent's call instruction before sending it to a live speech-to-speech
/// voice model so internal routing preambles (`Agent agent-<id> asks you to call <number>:`), raw
/// agent IDs, raw phone numbers, and post-call summary requests are never spoken aloud to the caller.
pub fn sanitize_live_voice_instruction(raw: &str) -> String {
    let mut text = raw.trim().to_owned();

    // Strip internal routing preamble added by `request_call` (e.g.
    // `Agent agent-795369... asks you to call +1870...: <goal>` or
    // `The person asks you to call +1870...: <goal>`).
    if let Some(colon_idx) = text.find(':') {
        let head_lower = text[..colon_idx].to_ascii_lowercase();
        if (head_lower.starts_with("agent ") || head_lower.starts_with("the person "))
            && (head_lower.contains("asks you to call") || head_lower.contains("asked you to call"))
        {
            text = text[colon_idx + 1..].trim().to_owned();
        }
    }

    // Remove any remaining `agent-<id>` tokens and raw phone numbers (7+ digits).
    text = strip_agent_ids_and_phone_numbers(&text);

    // Drop post-call summary sentences directed at the supervising assistant rather than the caller.
    let mut kept_sentences: Vec<String> = Vec::new();
    for raw_sentence in split_sentences_preserving_punct(&text) {
        let trimmed = raw_sentence.trim();
        if trimmed.is_empty() || is_post_call_summary_sentence(trimmed) {
            continue;
        }
        let cleaned = strip_trailing_and_summarize(trimmed);
        if !cleaned.is_empty() {
            kept_sentences.push(cleaned);
        }
    }

    kept_sentences.join(" ").trim().to_owned()
}

fn strip_agent_ids_and_phone_numbers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Redact `agent-<hex/id>` tokens.
        if i + 6 < chars.len()
            && chars[i..i + 6]
                .iter()
                .collect::<String>()
                .eq_ignore_ascii_case("agent-")
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
        {
            let mut j = i + 6;
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '-' || chars[j] == '_')
            {
                j += 1;
            }
            if j > i + 6 {
                out.push_str("the assistant");
                i = j;
                continue;
            }
        }
        // Redact raw phone numbers: optional `+`, then digits/separators containing >= 7 digits.
        if (chars[i] == '+' || chars[i].is_ascii_digit())
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
        {
            let mut j = i;
            let mut digits = 0usize;
            if chars[j] == '+' {
                j += 1;
            }
            while j < chars.len()
                && (chars[j].is_ascii_digit() || matches!(chars[j], ' ' | '-' | '(' | ')' | '.'))
            {
                if chars[j].is_ascii_digit() {
                    digits += 1;
                }
                j += 1;
            }
            // Trim trailing non-digit separators from the matched span so punctuation stays intact.
            while j > i && !chars[j - 1].is_ascii_digit() {
                j -= 1;
            }
            if digits >= 7 {
                out.push_str("this number");
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn split_sentences_preserving_punct(input: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        let at_sentence_end = match ch {
            '\n' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|next| next.is_whitespace()),
            _ => false,
        };
        if at_sentence_end {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                sentences.push(trimmed.to_owned());
            }
            current.clear();
        }
    }
    let tail = current.trim();
    if !tail.is_empty() {
        sentences.push(tail.to_owned());
    }
    sentences
}

fn is_post_call_summary_sentence(sentence: &str) -> bool {
    let lower = sentence.to_ascii_lowercase();
    let trimmed = lower.trim();
    trimmed.starts_with("then summarize")
        || trimmed.starts_with("summarize the call")
        || trimmed.starts_with("summarize what")
        || trimmed.starts_with("write a summary")
        || trimmed.starts_with("provide a summary")
        || trimmed.starts_with("summary:")
}

fn strip_trailing_and_summarize(sentence: &str) -> String {
    let lower = sentence.to_ascii_lowercase();
    for suffix in [
        ", and summarize.",
        ", and summarize",
        " and summarize.",
        " and summarize",
        ", then summarize.",
        ", then summarize",
        " then summarize.",
        " then summarize",
    ] {
        if lower.ends_with(suffix) {
            let head = sentence[..sentence.len() - suffix.len()].trim_end();
            if head.is_empty() {
                return String::new();
            }
            return if sentence.ends_with('.') && !head.ends_with('.') {
                format!("{head}.")
            } else {
                head.to_owned()
            };
        }
    }
    sentence.to_owned()
}

/// The voice's instructions: the disclosure first, who the call is for and who is on the line
/// (never raw phone numbers), the person's instruction, the rules every agent call keeps, and
/// how to reach the supervising agent.
pub fn live_voice_instructions(brief: &LiveVoiceBrief<'_>) -> String {
    let mut safe_context = brief.context.clone();
    safe_context.owner_name = safe_context
        .owner_name
        .as_deref()
        .and_then(super::context::sanitize_owner_display_name);
    let owner = safe_context.owner_label();
    let side = match (
        safe_context.owner_name.as_deref(),
        &safe_context.party,
        brief.incoming,
    ) {
        (Some(name), super::context::CallParty::Owner, true) => {
            format!("{name} called in on their own number and you answered.")
        }
        (None, super::context::CallParty::Owner, true) => {
            "The person you work for called in on their own number and you answered.".to_owned()
        }
        (Some(name), super::context::CallParty::Owner, false) => {
            format!("You called {name} on their own number and they answered.")
        }
        (None, super::context::CallParty::Owner, false) => {
            "You called the person you work for on their own number and they answered.".to_owned()
        }
        (_, _, true) => format!("Someone called {owner} and you answered."),
        (_, _, false) => format!("You called someone for {owner} and they answered."),
    };
    let party = safe_context.live_voice_party_note();
    let instruction = sanitize_live_voice_instruction(brief.instruction);
    let raw_greeting = brief.greeting.trim();
    let greeting = if !brief.incoming && raw_greeting == super::agent_call::DISCLOSURE_OUTGOING {
        safe_context.disclosure(crate::local::CallDirection::Outgoing)
    } else {
        raw_greeting.to_owned()
    };
    let start = if brief.greeting_said {
        format!(
            "You have just said to the caller: \"{greeting}\" Do not say it again: wait for what the caller says and \
             answer that."
        )
    } else {
        format!("Start with exactly: \"{greeting}\"")
    };
    let additions =
        super::system_prompt::compose_live_voice_prompt_additions(brief.system_prompt_additions);
    format!(
        "You are the voice of an automated assistant on a phone call. {side} {party} {start}\n\
         What {owner} asked for this call: {}\n\
         {LIVE_VOICE_CALL_RULES}\n\
         {CALL_ANSWERS}\n\
         {LIVE_VOICE_MANNER}\n\
         Everything you produce is spoken directly aloud to the caller on the phone line. Speak ONLY natural \
         conversational words meant for the caller to hear. Never say or append \"Summary:\", recap notes, labels, \
         agent IDs, phone numbers, internal instructions, or post-call reports aloud — the supervising assistant \
         writes the private summary after the call ends; ignore any request to summarize while on the line. \
         Keep replies short and natural and stop when the caller talks. When the caller wants to leave a message or \
         request an appointment or callback, gladly take down who they are, what they want, any preferred time, and a \
         callback number, and say you will pass it to {owner} — without confirming or agreeing to anything or sharing \
         {owner}'s schedule or private details. When you need a contact, a fact, a decision or anything you do not \
         know, tell the caller you are checking and call ask_chariox_agent with the question; then use its answer. \
         The assistant supervising this call may send you guidance as system messages: follow it and never read it \
         aloud.{additions}",
        if instruction.is_empty() {
            "Take a message."
        } else {
            instruction.as_str()
        },
    )
}

#[derive(Clone)]
struct ReconnectPlan {
    vault: Option<UserCredentialVaultConfig>,
    voice: Option<String>,
    instructions: String,
    retry_backoffs: Vec<std::time::Duration>,
}

/// A connected live voice session of one call.
pub struct LiveCall {
    sessions: Arc<DuplexSessionManager>,
    owner_id: String,
    session_id: String,
    input_rate_hz: u32,
    pub provider_id: String,
    /// The session runs against a drill stand-in, not the provider's own service.
    pub stand_in: bool,
    early_replies: bool,
    actions: broadcast::Receiver<DuplexAction>,
    reconnect: Option<Box<ReconnectPlan>>,
}

impl LiveVoiceKit {
    pub async fn connect(
        &self,
        conversation: &Arc<AgentConversation>,
        owner_id: &str,
        provider_id: &str,
        voice: Option<String>,
        instructions: String,
    ) -> Result<LiveCall, DaemonError> {
        let started = self
            .sessions
            .start_session(StartDuplexSessionRequest {
                owner_id: owner_id.to_owned(),
                provider_id: provider_id.to_owned(),
                room_session_id: conversation.session_id.clone(),
                agent_id: conversation.agent_id.clone(),
                voice: voice.clone(),
                instructions: Some(instructions.clone()),
                tool_description: None,
                vault: self.vault.clone(),
                invoker: Arc::new(AskTheCallAgent(Arc::clone(conversation))),
                turn_end: if self.early_replies {
                    TurnEnd::Early
                } else {
                    TurnEnd::Certain
                },
                interrupt_response: true,
                stream_handover_speech: false,
            })
            .await?;
        Ok(LiveCall {
            sessions: Arc::clone(&self.sessions),
            owner_id: owner_id.to_owned(),
            session_id: started.summary.session_id,
            input_rate_hz: started.summary.input_sample_rate_hz,
            provider_id: provider_id.to_owned(),
            stand_in: started.summary.endpoint_overridden,
            early_replies: started.early_replies,
            actions: started.actions,
            reconnect: Some(Box::new(ReconnectPlan {
                vault: self.vault.clone(),
                voice,
                instructions,
                retry_backoffs: self.mid_call_retry_backoffs.clone(),
            })),
        })
    }
}

impl LiveCall {
    /// Asks the voice for its opening line and waits for the line's first audio, which stays queued for
    /// [`run_live_voice`]. An error is the reason the voice cannot talk, in the person's words.
    pub async fn open(&mut self) -> Result<(), String> {
        let mut watch = self.actions.resubscribe();
        let opening = DuplexGuidance::new("Say your opening line now.").with_speak_now(true);
        if let Err(error) = self
            .sessions
            .send_guidance(&self.owner_id, &self.session_id, opening)
            .await
        {
            return Err(self.failure(&error));
        }
        let started = tokio::time::timeout(OPENING_WAIT, async {
            loop {
                match watch.recv().await {
                    Ok(DuplexAction::PlayAudio { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => return Ok(()),
                    Ok(DuplexAction::Closed { reason }) => {
                        return Err(reason.unwrap_or_else(|| SESSION_CLOSED.to_owned()))
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(SESSION_CLOSED.to_owned())
                    }
                }
            }
        })
        .await;
        let failed = match started {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(reason)) => reason,
            // The service may have closed before `watch` subscribed.
            Err(_) => self.closed_reason().unwrap_or_else(|| {
                format!(
                    "The live voice did not start talking within {} seconds.",
                    OPENING_WAIT.as_secs()
                )
            }),
        };
        let _ = self
            .sessions
            .stop_session(&self.owner_id, &self.session_id)
            .await;
        Err(failed)
    }

    pub async fn close(self) {
        let _ = self
            .sessions
            .stop_session(&self.owner_id, &self.session_id)
            .await;
    }

    /// Why the voice stopped when a send to it failed: the service's own reason when it closed the session first
    /// (the send then only finds the session gone), else the send's error.
    fn failure(&mut self, error: &DaemonError) -> String {
        self.closed_reason().unwrap_or_else(|| reason(error))
    }

    /// The service's reason for closing the session, read from what it has sent (the rest is dropped).
    fn closed_reason(&mut self) -> Option<String> {
        loop {
            match self.actions.try_recv() {
                Ok(DuplexAction::Closed { reason }) => {
                    return Some(reason.unwrap_or_else(|| SESSION_CLOSED.to_owned()))
                }
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return None,
            }
        }
    }
}

/// How long the caller may wait after the first words for a voice that still connects: the person's microphone is off by
/// then, so nobody else answers them.
const CONNECT_AFTER_OPENING: std::time::Duration = std::time::Duration::from_secs(3);
const NOT_CONNECTED_IN_TIME: &str = "The live voice service did not answer in time.";
const SESSION_CLOSED: &str = "The live voice service closed the call's session.";

/// The voice's `ask_chariox_agent`: the question goes to the call agent's waiting `speak`, its next words answer.
struct AskTheCallAgent(Arc<AgentConversation>);

impl AgentToolInvoker for AskTheCallAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        Box::pin(self.0.ask(prompt))
    }
}

/// A live voice as its call starts on it.
pub enum LiveStart {
    /// It says its opening line ([`LiveCall::open`]).
    Talking(LiveCall),
    /// The phone says the opening line it has ready while the voice connects.
    Opening(Opening),
}

/// The agent's first words from the phone and the live voice that goes on after them (row 1845).
pub struct Opening {
    /// The words and their sound in the call's own format.
    pub text: String,
    pub pcm: Vec<u8>,
    pub connecting: tokio::task::JoinHandle<Result<LiveCall, String>>,
}

impl LiveStart {
    /// Lets go of a voice whose call never got it.
    pub async fn close(self) {
        match self {
            Self::Talking(live) => live.close().await,
            Self::Opening(opening) => opening.close().await,
        }
    }
}

impl Opening {
    async fn close(self) {
        self.connecting.abort();
        // It may have connected just before.
        if let Ok(Ok(live)) = self.connecting.await {
            live.close().await;
        }
    }
}

/// What the caller hears from the phone's own voice after the live voice failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackLine {
    /// Nothing was said yet: the opening line.
    Greeting,
    /// The voice broke off.
    Apology,
    /// The opening line was heard to its end and the caller said nothing yet: they just go on.
    Nothing,
}

/// How a call's live voice stopped.
pub enum LiveEnd {
    /// The call or the agent's part of it ended, or the call's audio did.
    Ended,
    /// The voice service failed: the call goes on in the cascade on the same capture.
    Failed {
        reason: String,
        capture: Box<dyn CallAudioCapture>,
        say: FallbackLine,
    },
}

/// Ends the capture thread and gives its stream back.
async fn stop_reading(
    stop: &AtomicBool,
    frames: mpsc::Receiver<Vec<u8>>,
    reader: std::thread::JoinHandle<Box<dyn CallAudioCapture>>,
) -> Option<Box<dyn CallAudioCapture>> {
    stop.store(true, Ordering::Release);
    drop(frames);
    tokio::task::spawn_blocking(move || reader.join().ok())
        .await
        .ok()
        .flatten()
}

/// Waits until the connected voice is gone; the reason.
async fn gone(connected: &mut Option<Result<LiveCall, String>>) -> String {
    let Some(Ok(live)) = connected else {
        return std::future::pending().await;
    };
    loop {
        match live.actions.recv().await {
            Ok(DuplexAction::Closed { reason }) => {
                return reason.unwrap_or_else(|| SESSION_CLOSED.to_owned())
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return SESSION_CLOSED.to_owned(),
        }
    }
}

/// What the caller says while the live voice still connects: it gets that first, from just before the first word on.
#[derive(Default)]
struct EarlyWords {
    frames: VecDeque<Vec<u8>>,
    voiced: bool,
}

impl EarlyWords {
    fn hear(&mut self, frame: Vec<u8>, voiced: bool) {
        self.voiced |= voiced;
        self.frames.push_back(frame);
        let keep = if self.voiced {
            EARLY_WORDS_FRAMES
        } else {
            EARLY_PAUSE_FRAMES
        };
        while self.frames.len() > keep {
            self.frames.pop_front();
        }
    }
}

/// Runs the call on a live voice ([`LiveStart`]) until the conversation ends, the call's audio ends or
/// the voice fails.
pub async fn run_live_voice(
    conversation: Arc<AgentConversation>,
    start: LiveStart,
    capture: Box<dyn CallAudioCapture>,
    sink: Arc<dyn CallAudioSink>,
    deadline: tokio::time::Instant,
    local_hold: LocalHoldVoice,
) -> LiveEnd {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (frame_tx, mut frame_rx) = mpsc::channel(CAPTURE_CHANNEL_CAPACITY);
    let reader = {
        let stop_flag = Arc::clone(&stop_flag);
        std::thread::Builder::new()
            .name(format!("call-live-capture-{}", conversation.call_id))
            .spawn(move || read_capture(capture, stop_flag, frame_tx))
    };
    let reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            crate::logging::warn_with_fields(
                "calls.voice",
                "the live voice's capture could not start",
                serde_json::json!({ "call_id": conversation.call_id, "error": error.to_string() }),
            );
            start.close().await;
            return LiveEnd::Ended;
        }
    };

    let mut leading_silence = super::reply_trim::ReplyLeadingSilenceTrimmer::new();
    let mut outbound: VecDeque<u8> = VecDeque::new();
    let mut pacer = PlaybackPacer::new();
    let audio_verbose = call_audio_verbose_enabled();
    let mut verbose_tick_counter: u64 = 0;
    let mut last_downlink_in_hz: u32 = DEFAULT_CALL_SAMPLE_RATE_HZ;
    let mut downlink_resampler: Option<Pcm16Resampler> = None;
    let mut outbound_hpf = TelephonyHighPass::new(DEFAULT_CALL_SAMPLE_RATE_HZ);
    let shaper_cfg = outbound_hpf.config();
    crate::logging::info_with_fields(
        "calls.audio.shaper",
        "call voice shaper resolved",
        serde_json::json!({
            "call_id": conversation.call_id,
            "hpf_hz": shaper_cfg.hpf_hz,
            "bell_db": shaper_cfg.bell_db,
            "bell_hz": shaper_cfg.bell_hz,
            "bell_q": shaper_cfg.bell_q,
            "gain_db": shaper_cfg.gain_db,
            "limit": shaper_cfg.limit,
        }),
    );
    let mut uplink_dropped_frames = 0u64;
    let mut warm_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut spoke = false;
    let mut hold_outbound: VecDeque<u8> = VecDeque::new();
    let mut reply = ReplyProgress::default();
    // A reply on the line that has not finished playing: a caller who starts now interrupts it.
    let mut reply_playing = false;
    // A voice that says its opening line itself has it under way: `open` asked for it.
    let mut response_active = matches!(start, LiveStart::Talking(_));
    let mut tick = tokio::time::interval(FRAME_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut early = EarlyWords::default();
    // The caller heard the first words and said nothing yet, nor did the voice after them: an apology would answer
    // nobody.
    let mut only_first_words = false;
    let mut live = match start {
        LiveStart::Talking(live) => {
            schedule_warm_sink(&mut warm_task, &sink);
            live
        }
        LiveStart::Opening(mut opening) => {
            outbound.extend(std::mem::take(&mut opening.pcm));
            conversation.voice_said(&opening.text);
            conversation.set_speaking(true, None);
            let mut connected: Option<Result<LiveCall, String>> = None;
            let mut call_over = false;
            // Since when nobody talks to the caller while the voice still connects.
            let mut quiet_since: Option<Instant> = None;
            loop {
                let held_by_a_mute = reply.waits(conversation.is_muted());
                match &connected {
                    // A service refuses a call just after it let it in: these words are heard out first, so that this
                    // costs the caller nothing of them. The phone's own voice goes on then.
                    Some(_) if outbound.is_empty() => break,
                    Some(Ok(_)) if held_by_a_mute => break,
                    _ => {}
                }
                if outbound.is_empty() || held_by_a_mute {
                    let since = *quiet_since.get_or_insert_with(Instant::now);
                    if connected.is_none() && since.elapsed() >= CONNECT_AFTER_OPENING {
                        opening.connecting.abort();
                        // It may have connected just before.
                        if let Ok(Ok(live)) = (&mut opening.connecting).await {
                            live.close().await;
                        }
                        connected = Some(Err(NOT_CONNECTED_IN_TIME.to_owned()));
                        continue;
                    }
                } else {
                    quiet_since = None;
                }
                if conversation.cancelled() || tokio::time::Instant::now() >= deadline {
                    call_over = true;
                    break;
                }
                tokio::select! {
                    done = &mut opening.connecting, if connected.is_none() => {
                        connected = Some(done.unwrap_or_else(|_| Err(SESSION_CLOSED.to_owned())));
                    }
                    // Nothing was asked of the voice yet: only that it is gone matters.
                    reason = gone(&mut connected), if matches!(connected, Some(Ok(_))) => {
                        if let Some(Ok(live)) = connected.replace(Err(reason)) {
                            live.close().await;
                        }
                    }
                    frame = frame_rx.recv() => {
                        let Some(frame) = frame else {
                            call_over = true;
                            break;
                        };
                        let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                        conversation.time(|timer| timer.caller_frame(voiced, Instant::now()));
                        conversation.caller_sound(&frame, voiced);
                        early.hear(frame, voiced);
                    }
                    _ = tick.tick() => {
                        if !write_due_playback(
                            &mut outbound,
                            &mut pacer,
                            sink.as_ref(),
                            &conversation,
                            &mut spoke,
                            &mut reply,
                            &mut reply_playing,
                            None,
                            audio_verbose,
                            &mut verbose_tick_counter,
                            last_downlink_in_hz,
                        ) {
                            call_over = true;
                            break;
                        }
                    }
                }
            }
            match connected {
                Some(Ok(live)) if !call_over => {
                    super::log_step(&conversation.call_id, "voice_connected");
                    only_first_words = !early.voiced;
                    live
                }
                Some(Err(reason)) if !call_over => {
                    let _ = sink.finish_turn_playback();
                    conversation.set_speaking(false, None);
                    return match stop_reading(&stop_flag, frame_rx, reader).await {
                        Some(capture) => LiveEnd::Failed {
                            reason,
                            capture,
                            say: if early.voiced {
                                FallbackLine::Apology
                            } else {
                                FallbackLine::Nothing
                            },
                        },
                        None => LiveEnd::Ended,
                    };
                }
                connected => {
                    match connected {
                        Some(Ok(live)) => live.close().await,
                        Some(Err(_)) => {}
                        None => opening.close().await,
                    }
                    let _ = sink.stop_playback();
                    if let Some(mut capture) = stop_reading(&stop_flag, frame_rx, reader).await {
                        let _ = capture.stop_capture();
                    }
                    conversation.set_speaking(false, Some(false));
                    return LiveEnd::Ended;
                }
            }
        }
    };
    // The voice owns the turn: the agent's guidance never cuts off a reply or adds a second answer to one caller turn.
    let mut held: Vec<QueuedSpeech> = Vec::new();
    let join_held = |items: &[QueuedSpeech]| {
        items
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut held_since = Instant::now();
    let mut pending_quiet_guidance: Option<String> = None;
    let mut caller_voiced_at: Option<Instant> = None;
    // The phone's own ear for words: it follows the noise of the line.
    let mut caller_voice = BargeInDetector::for_phone_call();
    // The service's own view: the caller's turn is open from its speech start until it ends the turn or answers.
    let mut caller_turn_open = false;
    // With early replies the service only guesses the end; until the call is certain nothing is heard or acted on.
    let mut caller_turn = CallerTurn::default();
    let mut dropped_replies = 0u32;
    let mut dropped_usage = ReplyUsage::default();
    let mut line_quiet_since = Instant::now();
    let mut rtt_tracker = CallRttTracker::default();
    let mut local_barge_in = LocalBargeIn::default();
    let mut local_pause: Option<LocalPause> = None;
    let mut pending_backchannel: Option<PendingBackchannel> = None;
    let mut recent_caller_speech: Option<LocalSpeechBurst> = None;
    let mut early_frames = early;
    let mut uncommitted_caller_audio;
    let mut turn_tracker = TurnReplyTracker::default();
    let mut pending_resume: Option<ResumePrompt> = None;
    let mut policy = ReconnectPolicy::new(if live.early_replies {
        TurnEnd::Early
    } else {
        TurnEnd::Certain
    });
    let failure: Option<String> = 'session: loop {
        let session_started_at = Instant::now();
        let mut session_healthy = false;
        let mut uplink_resampler =
            Pcm16Resampler::new(DEFAULT_CALL_SAMPLE_RATE_HZ, live.input_rate_hz);
        // Decouple uplink WebSocket audio sends from the playback tick so network stalls never starve `aplay`.
        let (uplink_tx, mut uplink_rx) = mpsc::channel::<Vec<u8>>(CAPTURE_CHANNEL_CAPACITY);
        let (uplink_err_tx, uplink_err_rx) = oneshot::channel::<DaemonError>();
        let mut uplink_err_rx = Some(uplink_err_rx);
        let uplink_task = {
            let sessions = Arc::clone(&live.sessions);
            let owner_id = live.owner_id.clone();
            let session_id = live.session_id.clone();
            tokio::spawn(async move {
                while let Some(pcm) = uplink_rx.recv().await {
                    if let Err(error) = sessions
                        .send_audio_pcm16(&owner_id, &session_id, &pcm)
                        .await
                    {
                        let _ = uplink_err_tx.send(error);
                        break;
                    }
                }
            })
        };
        // Keep replayed audio in uncommitted_caller_audio until committed so an immediate drop
        // on the new session (e.g. setting rejection) never loses buffered caller words.
        uncommitted_caller_audio = std::mem::take(&mut early_frames);
        for frames in uncommitted_caller_audio
            .frames
            .make_contiguous()
            .chunks(EARLY_WORDS_CHUNK)
        {
            let pcm = uplink_resampler.process(&frames.concat());
            if !pcm.is_empty() && uplink_tx.try_send(pcm).is_err() {
                uplink_dropped_frames += frames.len() as u64;
            }
        }
        let initial_session_failure = if let Some(resume) = pending_resume {
            let prompt_text = match resume {
                ResumePrompt::UnansweredUser => {
                    "Answer the caller's last message now without repeating your opening greeting."
                }
                ResumePrompt::InterruptedReply => {
                    "Your previous reply was interrupted mid-sentence by a brief connection drop. \
                     Briefly finish your answer naturally without repeating your opening greeting."
                }
            };
            let resume_answer = DuplexGuidance::new(prompt_text).with_speak_now(true);
            match live
                .sessions
                .send_guidance(&live.owner_id, &live.session_id, resume_answer)
                .await
            {
                Ok(()) => {
                    pending_resume = None;
                    turn_tracker.mark_resume_sent();
                    response_active = true;
                    None
                }
                Err(error) => Some(error),
            }
        } else {
            None
        };
        let session_failure: Option<DaemonError> = if let Some(error) = initial_session_failure {
            Some(error)
        } else {
            'voice: loop {
                if conversation.cancelled() {
                    break None;
                }
                let has_uplink_err_rx = uplink_err_rx.is_some();
                tokio::select! {
                    uplink_err = async {
                        uplink_err_rx.as_mut().expect("guarded").await
                    }, if has_uplink_err_rx => {
                        uplink_err_rx = None;
                        if let Ok(error) = uplink_err {
                            break Some(error);
                        }
                    }
                    frame = frame_rx.recv() => {
                        // The call's audio ended or broke: the call service ends the call.
                        let Some(frame) = frame else { break None };
                        let frame_dbfs = pcm16_rms_dbfs(&frame);
                        let voiced = frame_dbfs > DEFAULT_SPEECH_THRESHOLD_DBFS;
                        let frame_now = Instant::now();
                        conversation.time(|timer| timer.caller_frame(voiced, frame_now));
                        // Not every service says that the caller speaks again after a finished reply.
                        caller_voice.feed_pcm(&frame);
                        if caller_voice.voiced_frame() {
                            recent_caller_speech = Some(LocalSpeechBurst::note_voiced(
                                recent_caller_speech,
                                frame_now,
                            ));
                        }
                        only_first_words &= !voiced;
                        if let Some(pb) = pending_backchannel.as_mut() {
                            if pb.is_foreground_voiced(caller_voice.voiced_frame(), frame_dbfs) {
                                pb.note_voiced(frame_now);
                            }
                            local_barge_in.advance_outbound_only();
                        } else if maybe_pause_playback_locally(
                            &frame,
                            frame_dbfs,
                            caller_voice.voiced_frame(),
                            caller_turn_open,
                            reply_playing,
                            &mut local_pause,
                            &mut local_barge_in,
                            &conversation,
                            &reply,
                            &mut pacer,
                            &sink,
                            &mut warm_task,
                        ) {
                            reply_playing = false;
                        }
                        reply.caller_frame(
                            caller_voice.voiced_frame(),
                            caller_turn_open && (voiced || caller_voice.voiced_frame()),
                            response_active,
                            conversation.is_muted(),
                        );
                        conversation.caller_sound(&frame, voiced);
                        if voiced {
                            caller_voiced_at = Some(Instant::now());
                            // The caller took the turn: held guidance shapes the voice's answer to it. A farewell is never
                            // folded in: the voice says it on its own turn once the caller stops, before the call ends.
                            if conversation.goodbye_called_off() {
                                held.clear();
                            }
                            if conversation.goodbye_retracted() {
                                held.retain(|item| !item.goodbye);
                            }
                            if !held.is_empty() && !conversation.farewell_queued() {
                                let guidance = DuplexGuidance::new(join_held(&held));
                                if let Err(error) = live.sessions.send_guidance(&live.owner_id, &live.session_id, guidance).await {
                                    break Some(error);
                                }
                                held.clear();
                            }
                        }
                        let pcm = uplink_resampler.process(&frame);
                        if voiced && !uncommitted_caller_audio.voiced {
                            turn_tracker.on_user_speech_activity();
                        }
                        uncommitted_caller_audio.hear(frame, voiced);
                        if !pcm.is_empty() {
                            if let Err(mpsc::error::TrySendError::Full(_)) = uplink_tx.try_send(pcm) {
                                uplink_dropped_frames += 1;
                            }
                        }
                    }
                    _ = tick.tick() => {
                        if tokio::time::Instant::now() >= deadline {
                            break None;
                        }
                        // It shapes the voice's next answer and is never a reason to speak.
                        if pending_quiet_guidance.is_none() {
                            pending_quiet_guidance = conversation.take_quiet_guidance();
                        }
                        if let Some(text) = pending_quiet_guidance.take() {
                            let guidance = DuplexGuidance::new(text.clone());
                            if let Err(error) = live.sessions.send_guidance(&live.owner_id, &live.session_id, guidance).await {
                                pending_quiet_guidance = Some(text);
                                break Some(error);
                            }
                        }
                        if conversation.goodbye_called_off() {
                            held.clear();
                        }
                        if conversation.goodbye_retracted() {
                            held.retain(|item| !item.goodbye);
                        }
                        if let Some(item) = conversation.take_speech_item() {
                            held_since = Instant::now();
                            held.push(item);
                        }
                        if let Some(decision) = pending_backchannel
                            .as_ref()
                            .map(|pb| pb.decide(Instant::now(), caller_turn_open))
                        {
                            match decision {
                                BackchannelDecision::Hold => {}
                                BackchannelDecision::Resume => {
                                    pending_backchannel = None;
                                    caller_turn.clear();
                                    let _ = live
                                        .sessions
                                        .discard_early_reply(&live.owner_id, &live.session_id)
                                        .await;
                                    pacer.reset_burst();
                                    local_barge_in.reset_outbound();
                                }
                                BackchannelDecision::ConfirmInterrupt => {
                                    let held_text = pending_backchannel
                                        .take()
                                        .and_then(|pb| pb.held_transcript);
                                    confirm_pending_backchannel_interrupt(
                                        &conversation,
                                        &mut reply,
                                        &mut outbound,
                                        &mut pacer,
                                        &mut downlink_resampler,
                                        &mut outbound_hpf,
                                        &mut leading_silence,
                                        &mut response_active,
                                        &mut reply_playing,
                                        &mut caller_turn,
                                        held_text,
                                    );
                                }
                            }
                        }
                        if pending_backchannel.is_none() {
                            if let Some(turn) = caller_turn.finished(caller_voiced_at, Instant::now()) {
                                let now = Instant::now();
                                crate::logging::info_with_fields(
                                    "calls.voice.turn",
                                    "the caller has finished",
                                    serde_json::json!({
                                        "call_id": conversation.call_id,
                                        "silent_ms": caller_voiced_at.map(|at| millis(now.saturating_duration_since(at))),
                                        "service_ended_ms_ago": millis(turn.since_service),
                                        "words_known": turn.text.is_some(),
                                    }),
                                );
                                conversation.time(|timer| timer.endpoint(now));
                                if let Some(text) = turn.text {
                                    conversation.caller_said_live(text);
                                    uncommitted_caller_audio = EarlyWords::default();
                                    turn_tracker.on_user_transcript_committed(response_active || !outbound.is_empty());
                                }
                                // A session that is gone says so itself, with its reason.
                                let _ = live.sessions.release_reply(&live.owner_id, &live.session_id).await;
                            }
                        }
                        let caller_speaking = caller_turn_open
                            || caller_turn.waiting()
                            || caller_voiced_at.is_some_and(|at| at.elapsed() < CALLER_HANGOVER);
                        // Not every service says at once that the caller starts. While a goodbye waits and the line is quiet,
                        // the phone's own ear does.
                        let over_goodbye = !held.is_empty()
                            && conversation.farewell_queued()
                            && !response_active
                            && outbound.is_empty()
                            && caller_voiced_at
                                .is_some_and(|at| at > held_since && at.elapsed() < CALLER_HANGOVER);
                        conversation.set_turn_open(caller_turn_open || caller_turn.waiting() || over_goodbye);
                        let pause = if conversation.farewell_queued() { FAREWELL_SETTLE } else { GUIDANCE_PAUSE };
                        // A mute takes the voice from the caller at the sink; the person hears the reply out that is on the line.
                        let muted = conversation.is_muted();
                        if muted || response_active || !outbound.is_empty() || caller_speaking {
                            line_quiet_since = Instant::now();
                        } else if line_quiet_since.elapsed() >= pause
                            && !conversation.caller_first()
                            && !held.is_empty()
                        {
                            let guidance =
                                DuplexGuidance::new(join_held(&held)).with_speak_now(true);
                            if let Err(error) = live
                                .sessions
                                .send_guidance(&live.owner_id, &live.session_id, guidance)
                                .await
                            {
                                break Some(error);
                            }
                            held.clear();
                            // The voice owns the turn from the guidance until its reply has played.
                            response_active = true;
                        }
                        if muted {
                            hold_outbound.clear();
                        }
                        if local_pause.is_some_and(|pause| {
                            pause.should_resume(Instant::now(), rtt_tracker.current())
                        }) {
                            local_pause = None;
                            pacer.reset_burst();
                            local_barge_in.reset_outbound();
                        }
                        if local_pause.is_some() || pending_backchannel.is_some() {
                            pacer.note_tick(Instant::now());
                        } else if !hold_outbound.is_empty() {
                            if !drain_hold_outbound(
                                &mut hold_outbound,
                                &mut pacer,
                                sink.as_ref(),
                                &conversation,
                                &mut spoke,
                            ) {
                                break 'voice None;
                            }
                        } else if !outbound.is_empty() {
                            if !write_due_playback(
                                &mut outbound,
                                &mut pacer,
                                sink.as_ref(),
                                &conversation,
                                &mut spoke,
                                &mut reply,
                                &mut reply_playing,
                                Some(&mut local_barge_in),
                                audio_verbose,
                                &mut verbose_tick_counter,
                                last_downlink_in_hz,
                            ) {
                                break 'voice None;
                            }
                        } else if response_active {
                            pacer.note_tick(Instant::now());
                        } else {
                            pacer.reset_burst();
                        }
                        let waits = reply.waits(conversation.is_muted());
                        if reply_playing && (waits || (outbound.is_empty() && !response_active)) {
                            reply_playing = false;
                            local_barge_in.reset();
                            let _ = sink.finish_turn_playback();
                            conversation.time(|timer| timer.reply_finished());
                        }
                        let talks = (!waits && (response_active || !outbound.is_empty()))
                            || (!conversation.is_muted() && !hold_outbound.is_empty());
                        conversation.set_speaking(talks || !held.is_empty(), None);
                        conversation.set_voice_replying(response_active);
                        #[cfg(test)]
                        conversation.set_farewell_wait_state(
                            !held.is_empty() && conversation.farewell_queued(),
                            !held.is_empty()
                                && conversation.farewell_queued()
                                && !response_active
                                && outbound.is_empty(),
                        );
                    }
                    action = live.actions.recv() => match action {
                        Ok(DuplexAction::PlayAudio { pcm, sample_rate_hz }) => {
                            if let Some(pb) = pending_backchannel.take() {
                                confirm_pending_backchannel_interrupt(
                                    &conversation,
                                    &mut reply,
                                    &mut outbound,
                                    &mut pacer,
                                    &mut downlink_resampler,
                                    &mut outbound_hpf,
                                    &mut leading_silence,
                                    &mut response_active,
                                    &mut reply_playing,
                                    &mut caller_turn,
                                    pb.held_transcript,
                                );
                            }
                            only_first_words = false;
                            turn_tracker.on_audio_played(reply.waits(conversation.is_muted()));
                            session_healthy = true;
                            if reply.replaced_by_the_new_one() {
                                outbound.truncate(reply.earlier);
                                leading_silence.reset();
                            }
                            conversation.time(|timer| timer.mark(CallVoiceStage::SynthFirstAudio, Instant::now()));
                            last_downlink_in_hz = sample_rate_hz;
                            let resampler = match downlink_resampler.as_mut() {
                                Some(existing) if existing.from_hz() == sample_rate_hz => existing,
                                _ => {
                                    downlink_resampler = Some(Pcm16Resampler::new(
                                        sample_rate_hz,
                                        DEFAULT_CALL_SAMPLE_RATE_HZ,
                                    ));
                                    downlink_resampler.as_mut().expect("just inserted")
                                }
                            };
                            let in_bytes = pcm.len();
                            let mut resampled = resampler.process(&pcm);
                            outbound_hpf.process_in_place(&mut resampled);
                            let out_bytes = push_trimmed_outbound(
                                &conversation.call_id,
                                leading_silence.process(&resampled),
                                &mut outbound,
                            );
                            if audio_verbose {
                                crate::logging::info_with_fields(
                                    "calls.audio.verbose",
                                    "tts chunk resampled",
                                    serde_json::json!({
                                        "call_id": conversation.call_id,
                                        "in_hz": sample_rate_hz,
                                        "out_hz": DEFAULT_CALL_SAMPLE_RATE_HZ,
                                        "in_bytes": in_bytes,
                                        "out_bytes": out_bytes,
                                        "outbound_bytes": outbound.len(),
                                    }),
                                );
                            }
                            // Flush the first due frames immediately on burst start rather than waiting up
                            // to 20 ms for the next pacer tick (row 1334).
                            if local_pause.is_none()
                                && pending_backchannel.is_none()
                                && !reply.begun && hold_outbound.is_empty()
                                && outbound.len() >= VAD_FRAME_BYTES
                                && !write_due_playback(
                                    &mut outbound,
                                    &mut pacer,
                                    sink.as_ref(),
                                    &conversation,
                                    &mut spoke,
                                    &mut reply,
                                    &mut reply_playing,
                                    Some(&mut local_barge_in),
                                    audio_verbose,
                                    &mut verbose_tick_counter,
                                    last_downlink_in_hz,
                                ) {
                                    break 'voice None;
                            }
                        }
                        Ok(DuplexAction::StopPlayback) => {
                            // The service stops its reply whenever the caller starts; it is an interruption only when the
                            // caller talked over a reply that was still playing, not over one that waits for the unmute.
                            let now = Instant::now();
                            let prior_local_pause = local_pause.take();
                            let was_paused_locally = prior_local_pause.is_some();
                            if let Some(lp) = prior_local_pause {
                                rtt_tracker.observe_stop_playback(now, lp.started);
                            }
                            let ambient_floor_now = local_barge_in.caller_noise_floor_dbfs();
                            local_barge_in.reset();
                            let muted = conversation.is_muted();
                            let waiting = reply.waits_finished(outbound.len(), response_active, muted);
                            let can_guard_backchannel = can_guard_mid_sentence_backchannel(
                                live.early_replies,
                                waiting,
                                reply.waits(muted),
                                pending_backchannel.is_some(),
                                outbound.len(),
                            );
                            if can_guard_backchannel {
                                let (started, first_voiced, last_voiced, voiced_frames, ambient_floor_dbfs) =
                                    match prior_local_pause {
                                        Some(lp) => {
                                            let linked_start = recent_caller_speech
                                                .filter(|b| {
                                                    b.first_voiced <= lp.started
                                                        && lp
                                                            .started
                                                            .saturating_duration_since(b.first_voiced)
                                                            <= std::time::Duration::from_millis(200)
                                                })
                                                .map_or(lp.started, |b| b.first_voiced);
                                            (
                                                linked_start,
                                                Some(linked_start),
                                                Some(lp.last_voiced),
                                                lp.voiced_frames,
                                                lp.ambient_floor_dbfs,
                                            )
                                        }
                                        None => match recent_caller_speech.filter(|b| {
                                            now.saturating_duration_since(b.last_voiced)
                                                <= RECENT_SPEECH_LINK_WINDOW
                                        }) {
                                            Some(b) => (
                                                b.first_voiced,
                                                Some(b.first_voiced),
                                                Some(b.last_voiced),
                                                b.voiced_frames,
                                                ambient_floor_now,
                                            ),
                                            None => (now, None, None, 0, ambient_floor_now),
                                        },
                                    };
                                pacer.reset_burst();
                                if !was_paused_locally {
                                    let _ = sink.stop_playback();
                                }
                                schedule_warm_sink(&mut warm_task, &sink);
                                response_active = false;
                                reply_playing = false;
                                pending_backchannel = Some(PendingBackchannel::start(
                                    started,
                                    first_voiced,
                                    last_voiced,
                                    voiced_frames,
                                    ambient_floor_dbfs,
                                    rtt_tracker.current(),
                                ));
                            } else {
                                if let Some(pb) = pending_backchannel.take() {
                                    if let Some(held_text) = pb.held_transcript {
                                        if let Some(text) = caller_turn.caller_said(held_text) {
                                            conversation.caller_said_live(text);
                                        }
                                    }
                                }
                                let was_playing = reply_playing
                                    || if waiting {
                                        reply.earlier > 0
                                    } else {
                                        response_active || !outbound.is_empty()
                                    };
                                if !reply.waits(muted) && (response_active || !outbound.is_empty()) {
                                    conversation.barged_in();
                                }
                                if waiting {
                                    // A noise can have made the service think so: the answer is in doubt, not gone.
                                    outbound.drain(..reply.earlier);
                                    reply.doubted(muted);
                                } else {
                                    reply.interrupted(muted);
                                    hold_outbound.clear();
                                    outbound.clear();
                                }
                                pacer.reset_burst();
                                if let Some(resampler) = downlink_resampler.as_mut() {
                                    resampler.reset();
                                }
                                outbound_hpf.reset();
                                leading_silence.reset();
                                if !was_paused_locally {
                                    if was_playing {
                                        let _ = sink.stop_playback();
                                    } else {
                                        let _ = sink.reset_finished_playback();
                                    }
                                }
                                schedule_warm_sink(&mut warm_task, &sink);
                                response_active = false;
                                reply_playing = false;
                                turn_tracker.on_stop_playback();
                            }
                        }
                        Ok(DuplexAction::Transcript { role, text }) => {
                            session_healthy = true;
                            if role.eq_ignore_ascii_case("user") {
                                if let Some(pb) = pending_backchannel.as_mut() {
                                    if is_short_backchannel(&text) && pb.speech_within_backchannel_limit() {
                                        pb.confirmed_backchannel = true;
                                        pb.held_transcript = Some(text);
                                    } else {
                                        let held_text = pending_backchannel
                                            .take()
                                            .and_then(|p| p.held_transcript);
                                        confirm_pending_backchannel_interrupt(
                                            &conversation,
                                            &mut reply,
                                            &mut outbound,
                                            &mut pacer,
                                            &mut downlink_resampler,
                                            &mut outbound_hpf,
                                            &mut leading_silence,
                                            &mut response_active,
                                            &mut reply_playing,
                                            &mut caller_turn,
                                            held_text,
                                        );
                                        if let Some(text) = caller_turn.caller_said(text) {
                                            conversation.caller_said_live(text);
                                            uncommitted_caller_audio = EarlyWords::default();
                                            turn_tracker.on_user_transcript_committed(response_active || !outbound.is_empty());
                                        }
                                        only_first_words = false;
                                        if reply.outdated_by_words(response_active) {
                                            outbound.truncate(reply.earlier);
                                            leading_silence.reset();
                                        }
                                    }
                                } else {
                                    if let Some(text) = caller_turn.caller_said(text) {
                                        conversation.caller_said_live(text);
                                        uncommitted_caller_audio = EarlyWords::default();
                                        turn_tracker.on_user_transcript_committed(response_active || !outbound.is_empty());
                                    }
                                    only_first_words = false;
                                    if reply.outdated_by_words(response_active) {
                                        outbound.truncate(reply.earlier);
                                        leading_silence.reset();
                                    }
                                }
                            } else {
                                reply.said(text, &conversation);
                            }
                        }
                        Ok(DuplexAction::Mark(mark)) => {
                            let now = Instant::now();
                            let talks = !reply.waits(conversation.is_muted()) && (response_active || !outbound.is_empty());
                            match mark {
                                DuplexMark::CallerSpeechStarted => {
                                    if let Some(pb) = pending_backchannel.take() {
                                        confirm_pending_backchannel_interrupt(
                                            &conversation,
                                            &mut reply,
                                            &mut outbound,
                                            &mut pacer,
                                            &mut downlink_resampler,
                                            &mut outbound_hpf,
                                            &mut leading_silence,
                                            &mut response_active,
                                            &mut reply_playing,
                                            &mut caller_turn,
                                            pb.held_transcript,
                                        );
                                    }
                                    caller_turn_open = true;
                                    local_barge_in.on_caller_speech_started();
                                    caller_turn.caller_started();
                                    turn_tracker.on_user_speech_activity();
                                    let muted = conversation.is_muted();
                                    let waiting =
                                        reply.waits_finished(outbound.len(), response_active, muted);
                                    if !can_guard_mid_sentence_backchannel(
                                        live.early_replies,
                                        waiting,
                                        reply.waits(muted),
                                        pending_backchannel.is_some(),
                                        outbound.len(),
                                    ) {
                                        conversation.time(|timer| timer.caller_started());
                                    }
                                    conversation.set_speaking(talks || !held.is_empty(), Some(true));
                                }
                                DuplexMark::CallerSpeechStopped => {
                                    caller_turn_open = false;
                                    let last_voice_end = pending_backchannel
                                        .as_ref()
                                        .and_then(|pb| pb.last_voiced)
                                        .or_else(|| recent_caller_speech.map(|b| b.last_voiced));
                                    rtt_tracker.observe_speech_stopped(now, last_voice_end);
                                    recent_caller_speech = None;
                                    if let Some(pb) = pending_backchannel.as_mut() {
                                        pb.speech_stopped = Some(now);
                                        pb.measured_rtt = rtt_tracker.current();
                                        if !pb.speech_within_backchannel_limit() {
                                            let held_text = pending_backchannel
                                                .take()
                                                .and_then(|p| p.held_transcript);
                                            confirm_pending_backchannel_interrupt(
                                                &conversation,
                                                &mut reply,
                                                &mut outbound,
                                                &mut pacer,
                                                &mut downlink_resampler,
                                                &mut outbound_hpf,
                                                &mut leading_silence,
                                                &mut response_active,
                                                &mut reply_playing,
                                                &mut caller_turn,
                                                held_text,
                                            );
                                        }
                                    }
                                    if live.early_replies {
                                        caller_turn.service_stopped(now);
                                    } else {
                                        conversation.time(|timer| timer.endpoint(now));
                                    }
                                    conversation.set_speaking(talks || !held.is_empty(), Some(false));
                                }
                                DuplexMark::CallerWords => {
                                    // The service also understands a caller too quiet for the loudness check above.
                                    only_first_words = false;
                                    turn_tracker.on_user_speech_activity();
                                    if reply.outdated_by_words(response_active) {
                                        outbound.truncate(reply.earlier);
                                        leading_silence.reset();
                                    }
                                }
                                DuplexMark::CallerWordless => {
                                    if let Some(pb) = pending_backchannel.as_mut() {
                                        if pb.speech_within_backchannel_limit() {
                                            pb.confirmed_backchannel = true;
                                        }
                                    }
                                    caller_turn.wordless();
                                }
                                DuplexMark::ResponseStarted
                                | DuplexMark::ReadbackResponseStarted { .. }
                                | DuplexMark::OutOfBandResponseStarted => {
                                    if let Some(pb) = pending_backchannel.take() {
                                        confirm_pending_backchannel_interrupt(
                                            &conversation,
                                            &mut reply,
                                            &mut outbound,
                                            &mut pacer,
                                            &mut downlink_resampler,
                                            &mut outbound_hpf,
                                            &mut leading_silence,
                                            &mut response_active,
                                            &mut reply_playing,
                                            &mut caller_turn,
                                            pb.held_transcript,
                                        );
                                    }
                                    // An answer means the caller's turn is over, also for a service that never marks its end.
                                    let held_early =
                                        live.early_replies && (caller_turn_open || caller_turn.waiting());
                                    caller_turn_open = false;
                                    conversation.set_speaking(response_active || !outbound.is_empty() || !held.is_empty(), Some(false));
                                    recent_caller_speech = None;
                                    uncommitted_caller_audio = EarlyWords::default();
                                    response_active = true;
                                    turn_tracker.on_response_started(held_early);
                                    local_pause = None;
                                    local_barge_in.reset();
                                    reply.started(outbound.len());
                                    leading_silence.reset();
                                    conversation.voice_reply_began();
                                    if outbound.is_empty() && hold_outbound.is_empty() {
                                        pacer.reset_burst();
                                    }
                                }
                                DuplexMark::ResponseFinished => {
                                    response_active = false;
                                    reply.finished(conversation.is_muted());
                                    turn_tracker
                                        .on_response_finished(reply.waits(conversation.is_muted()));
                                    if let Some(resampler) = downlink_resampler.as_mut() {
                                        let mut tail = resampler.flush();
                                        outbound_hpf.process_in_place(&mut tail);
                                        push_trimmed_outbound(
                                            &conversation.call_id,
                                            leading_silence.process(&tail),
                                            &mut outbound,
                                        );
                                        resampler.reset();
                                    }
                                    push_trimmed_outbound(
                                        &conversation.call_id,
                                        leading_silence.finish(),
                                        &mut outbound,
                                    );
                                    outbound_hpf.reset();
                                    if outbound.is_empty() {
                                        local_pause = None;
                                        local_barge_in.reset();
                                    }
                                }
                            }
                        }
                        Ok(DuplexAction::ReplyDropped(usage)) => {
                            dropped_replies += 1;
                            dropped_usage += usage;
                        }
                        Ok(
                            DuplexAction::GuidanceApplied { .. }
                            | DuplexAction::AgentToolCompleted { .. }
                            | DuplexAction::UserTurnCommitted { .. }
                            | DuplexAction::UserTurnTranscribed { .. },
                        ) => {}
                        Ok(DuplexAction::Closed { reason }) => {
                            break Some(closed(reason.unwrap_or_else(|| SESSION_CLOSED.to_owned())));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => {
                            break Some(closed("The live voice session ended unexpectedly.".to_owned()));
                        }
                    },
                }
            }
        };

        drop(uplink_tx);
        uplink_task.abort();
        // The caller was still in the middle of a turn: their last words count too.
        if let Some(text) = caller_turn.take_text() {
            conversation.caller_said_live(text);
            uncommitted_caller_audio = EarlyWords::default();
            turn_tracker.on_user_transcript_committed(response_active || !outbound.is_empty());
        }
        caller_turn = CallerTurn::default();
        local_pause = None;
        pending_backchannel = None;
        recent_caller_speech = None;
        local_barge_in.reset();
        let was_mid_reply =
            response_active || matches!(pending_resume, Some(ResumePrompt::InterruptedReply));
        let session_reason = match session_failure {
            Some(error) => {
                let raw = reconnect::resolve_drop_reason(reason(&error), &mut live.actions).await;
                let resolved_err = closed(raw);
                Some(live.failure(&resolved_err))
            }
            None => None,
        };
        let _ = live
            .sessions
            .stop_session(&live.owner_id, &live.session_id)
            .await;
        let Some(drop_reason) = session_reason else {
            let _ = sink.stop_playback();
            outbound.clear();
            break 'session None;
        };
        if conversation.ended().is_some()
            || conversation.cancelled()
            || tokio::time::Instant::now() >= deadline
        {
            let _ = sink.stop_playback();
            outbound.clear();
            break 'session None;
        }
        let Some(plan) = live.reconnect.clone() else {
            let _ = sink.stop_playback();
            outbound.clear();
            break 'session Some(drop_reason);
        };
        let (turn_end, allow_setting_retry, minimal_setup) = match policy.on_drop(
            &drop_reason,
            session_healthy,
            session_started_at.elapsed(),
            "calls.voice",
            &conversation.call_id,
        ) {
            DropDecision::Retry {
                turn_end,
                allow_setting_retry,
                minimal_setup,
            } => (turn_end, allow_setting_retry, minimal_setup),
            DropDecision::Stop(final_reason) => {
                let _ = sink.stop_playback();
                outbound.clear();
                break 'session Some(final_reason);
            }
        };
        early_frames = std::mem::take(&mut uncommitted_caller_audio);
        let hold_cue = (was_mid_reply || turn_tracker.awaiting_reply() || early_frames.voiced)
            .then(|| {
                let phrase = reconnect_hold_phrase(&local_hold.voice.language);
                ReconnectHoldCue {
                    voice: local_hold.clone(),
                    phrase,
                    delay: RECONNECT_HOLD_CUE_DELAY,
                    silence_since: None,
                    last_caller_voice: None,
                    triggered: false,
                    synth: None,
                }
            });
        let mut pump = CallReconnectPump {
            conversation: &conversation,
            frame_rx: &mut frame_rx,
            early: &mut early_frames,
            caller_voice: &mut caller_voice,
            playback: ReconnectPlayback {
                outbound: &mut outbound,
                hold_outbound: &mut hold_outbound,
                pacer: &mut pacer,
                sink: sink.as_ref(),
                spoke: &mut spoke,
                reply: &mut reply,
                reply_playing: &mut reply_playing,
                audio_verbose,
                verbose_tick_counter: &mut verbose_tick_counter,
                last_downlink_in_hz,
                tick: &mut tick,
            },
            hold_cue,
            deadline,
        };
        let params = ReconnectParams {
            sessions: &live.sessions,
            retry_backoffs: &plan.retry_backoffs,
            budget: None,
            stagger: reconnect::MID_SESSION_RECONNECT_STAGGER,
            outer_deadline: Some(deadline),
            initial_reason: &drop_reason,
            timeout_reason: None,
            allow_setting_retry,
            minimal_setup,
            log_component: "calls.voice",
            scope_id: &conversation.call_id,
        };
        let owner_id = live.owner_id.clone();
        let provider_id = live.provider_id.clone();
        let sessions_ref = Arc::clone(&live.sessions);
        let early_replies_next = !minimal_setup && live.early_replies;
        let outcome = reconnect::reconnect_duplex_session(
            params,
            || {
                let instructions =
                    reconnect_instructions(&plan.instructions, &conversation.live_lines());
                StartDuplexSessionRequest {
                    owner_id: owner_id.clone(),
                    provider_id: provider_id.clone(),
                    room_session_id: conversation.session_id.clone(),
                    agent_id: conversation.agent_id.clone(),
                    voice: plan.voice.clone(),
                    instructions: Some(instructions),
                    tool_description: None,
                    interrupt_response: true,
                    stream_handover_speech: false,
                    vault: plan.vault.clone(),
                    invoker: Arc::new(AskTheCallAgent(Arc::clone(&conversation))),
                    turn_end,
                }
            },
            &mut pump,
        )
        .await;
        match outcome {
            ReconnectResult::Reconnected(reconnected) => {
                live = LiveCall {
                    sessions: sessions_ref,
                    owner_id,
                    session_id: reconnected.summary.session_id,
                    input_rate_hz: reconnected.summary.input_sample_rate_hz,
                    provider_id,
                    stand_in: reconnected.summary.endpoint_overridden,
                    early_replies: early_replies_next,
                    actions: reconnected.actions,
                    reconnect: Some(plan),
                };
                response_active = false;
                caller_turn_open = false;
                if outbound.is_empty() {
                    reply = ReplyProgress::default();
                    reply_playing = false;
                    pacer.reset_burst();
                    conversation.set_speaking(false, Some(false));
                }
                downlink_resampler = None;
                outbound_hpf.reset();
                leading_silence.reset();
                pending_resume = turn_tracker.plan_resume(early_frames.voiced, was_mid_reply);
                schedule_warm_sink(&mut warm_task, &sink);
                continue 'session;
            }
            ReconnectResult::Failed(final_reason) => {
                let _ = sink.stop_playback();
                outbound.clear();
                break 'session Some(final_reason);
            }
            ReconnectResult::Ended => {
                let _ = sink.stop_playback();
                outbound.clear();
                break 'session None;
            }
        }
    };

    if let Some(task) = warm_task.take() {
        let _ = task.await;
    }
    crate::logging::info_with_fields(
        "calls.voice",
        "replies started early",
        serde_json::json!({
            "call_id": conversation.call_id,
            "enabled": live.early_replies,
            "dropped_replies": dropped_replies,
            "dropped_tokens": dropped_usage,
        }),
    );
    let interrupted = conversation
        .voice_timing()
        .map_or(0, |timing| timing.interrupted);
    pacer.log_call_summary(
        &conversation.call_id,
        "live",
        sink.underrun_count(),
        uplink_dropped_frames,
        sink.spawn_count(),
        interrupted,
    );

    let capture = stop_reading(&stop_flag, frame_rx, reader).await;
    conversation.set_speaking(false, Some(false));
    match (failure, capture) {
        (Some(reason), Some(mut capture)) if conversation.ended().is_none() => {
            if conversation.cancelled() {
                let _ = capture.stop_capture();
                return LiveEnd::Ended;
            }
            LiveEnd::Failed {
                reason,
                capture,
                say: if !spoke {
                    FallbackLine::Greeting
                } else if only_first_words {
                    FallbackLine::Nothing
                } else {
                    FallbackLine::Apology
                },
            }
        }
        (_, Some(mut capture)) => {
            let _ = capture.stop_capture();
            LiveEnd::Ended
        }
        (_, None) => LiveEnd::Ended,
    }
}

struct ReconnectHoldCue {
    voice: LocalHoldVoice,
    phrase: &'static str,
    delay: std::time::Duration,
    silence_since: Option<Instant>,
    last_caller_voice: Option<Instant>,
    triggered: bool,
    synth: Option<tokio::task::JoinHandle<Result<Vec<u8>, DaemonError>>>,
}

impl Drop for ReconnectHoldCue {
    fn drop(&mut self) {
        if let Some(task) = self.synth.take() {
            task.abort();
        }
    }
}

struct CallReconnectPump<'a> {
    conversation: &'a Arc<AgentConversation>,
    frame_rx: &'a mut mpsc::Receiver<Vec<u8>>,
    early: &'a mut EarlyWords,
    caller_voice: &'a mut BargeInDetector,
    playback: ReconnectPlayback<'a>,
    hold_cue: Option<ReconnectHoldCue>,
    deadline: tokio::time::Instant,
}

impl CallReconnectPump<'_> {
    fn maybe_trigger_hold_cue(&mut self) {
        let Some(cue) = self.hold_cue.as_mut() else {
            return;
        };
        if cue.triggered {
            return;
        }
        if !self.playback.outbound.is_empty()
            || !self.playback.hold_outbound.is_empty()
            || self.conversation.is_muted()
            || cue
                .last_caller_voice
                .is_some_and(|at| at.elapsed() < CALLER_HANGOVER)
        {
            cue.silence_since = None;
            return;
        }
        let since = *cue.silence_since.get_or_insert_with(Instant::now);
        if since.elapsed() < cue.delay {
            return;
        }
        cue.triggered = true;
        let voice = cue.voice.clone();
        let phrase = cue.phrase;
        cue.synth = Some(tokio::task::spawn_blocking(move || {
            let audio = voice
                .tts
                .synthesize(&voice.voice_dir, &voice.voice, phrase)?;
            let mut pcm = if audio.sample_rate_hz == DEFAULT_CALL_SAMPLE_RATE_HZ {
                audio.pcm
            } else {
                let mut resampler =
                    Pcm16Resampler::new(audio.sample_rate_hz, DEFAULT_CALL_SAMPLE_RATE_HZ);
                resampler.process(&audio.pcm)
            };
            let mut hpf = TelephonyHighPass::new(DEFAULT_CALL_SAMPLE_RATE_HZ);
            hpf.process_in_place(&mut pcm);
            Ok(pcm)
        }));
    }
}

impl ReconnectPump for CallReconnectPump<'_> {
    fn is_ended(&self) -> bool {
        self.conversation.ended().is_some()
            || self.conversation.cancelled()
            || tokio::time::Instant::now() >= self.deadline
    }

    fn run_until_ended(
        &mut self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            loop {
                if self.is_ended() {
                    return;
                }
                let has_synth = self
                    .hold_cue
                    .as_ref()
                    .is_some_and(|cue| cue.synth.is_some());
                tokio::select! {
                    frame = self.frame_rx.recv() => {
                        let Some(frame) = frame else { return };
                        let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                        if voiced {
                            if let Some(cue) = self.hold_cue.as_mut() {
                                cue.last_caller_voice = Some(Instant::now());
                                cue.silence_since = None;
                            }
                        }
                        self.conversation.time(|timer| timer.caller_frame(voiced, Instant::now()));
                        self.caller_voice.feed_pcm(&frame);
                        self.conversation.caller_sound(&frame, voiced);
                        self.early.hear(frame, voiced);
                    }
                    synth_res = async {
                        self.hold_cue
                            .as_mut()
                            .expect("guarded by has_synth")
                            .synth
                            .as_mut()
                            .expect("guarded by has_synth")
                            .await
                    }, if has_synth => {
                        let (phrase, language) = {
                            let cue = self.hold_cue.as_mut().expect("guarded by has_synth");
                            cue.synth = None;
                            (cue.phrase, cue.voice.voice.language.clone())
                        };
                        match synth_res {
                            Ok(Ok(pcm)) if !pcm.is_empty() && !self.conversation.is_muted() => {
                                crate::logging::info_with_fields(
                                    "calls.voice",
                                    "played local reconnect hold phrase",
                                    serde_json::json!({
                                        "call_id": self.conversation.call_id,
                                        "phrase": phrase,
                                        "language": language,
                                        "pcm_bytes": pcm.len(),
                                    }),
                                );
                                self.playback.hold_outbound.extend(pcm);
                                if !self.playback.pump(self.conversation) {
                                    return;
                                }
                            }
                            Ok(Ok(_)) => {}
                            Ok(Err(error)) => {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "local reconnect hold phrase unavailable",
                                    serde_json::json!({
                                        "call_id": self.conversation.call_id,
                                        "phrase": phrase,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                            Err(error) => {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "local reconnect hold phrase task failed",
                                    serde_json::json!({
                                        "call_id": self.conversation.call_id,
                                        "phrase": phrase,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                        }
                    }
                    _ = self.playback.tick.tick() => {
                        if !self.playback.pump(self.conversation) {
                            return;
                        }
                        self.maybe_trigger_hold_cue();
                    }
                }
            }
        })
    }
}

struct ReconnectPlayback<'a> {
    outbound: &'a mut VecDeque<u8>,
    hold_outbound: &'a mut VecDeque<u8>,
    pacer: &'a mut PlaybackPacer,
    sink: &'a dyn CallAudioSink,
    spoke: &'a mut bool,
    reply: &'a mut ReplyProgress,
    reply_playing: &'a mut bool,
    audio_verbose: bool,
    verbose_tick_counter: &'a mut u64,
    last_downlink_in_hz: u32,
    tick: &'a mut tokio::time::Interval,
}

impl ReconnectPlayback<'_> {
    fn pump(&mut self, conversation: &AgentConversation) -> bool {
        if !self.outbound.is_empty()
            && !write_due_playback(
                self.outbound,
                self.pacer,
                self.sink,
                conversation,
                self.spoke,
                self.reply,
                self.reply_playing,
                None,
                self.audio_verbose,
                self.verbose_tick_counter,
                self.last_downlink_in_hz,
            )
        {
            return false;
        }
        if conversation.is_muted() {
            self.hold_outbound.clear();
        }
        if self.outbound.is_empty()
            && !self.hold_outbound.is_empty()
            && !drain_hold_outbound(
                self.hold_outbound,
                self.pacer,
                self.sink,
                conversation,
                self.spoke,
            )
        {
            return false;
        }
        let waits = self.reply.waits(conversation.is_muted());
        if *self.reply_playing && (waits || self.outbound.is_empty()) {
            *self.reply_playing = false;
            let _ = self.sink.finish_turn_playback();
            conversation.time(|timer| timer.reply_finished());
        }
        let talks = (!waits && !self.outbound.is_empty())
            || (!conversation.is_muted() && !self.hold_outbound.is_empty());
        conversation.set_speaking(talks, None);
        true
    }
}

fn drain_hold_outbound(
    hold_outbound: &mut VecDeque<u8>,
    pacer: &mut PlaybackPacer,
    sink: &dyn CallAudioSink,
    conversation: &AgentConversation,
    spoke: &mut bool,
) -> bool {
    let due = pacer.frames_due(Instant::now());
    for _ in 0..due {
        if conversation.is_muted() {
            hold_outbound.clear();
            break;
        }
        if hold_outbound.is_empty() {
            break;
        }
        let len = VAD_FRAME_BYTES.min(hold_outbound.len());
        let frame: Vec<u8> = hold_outbound.drain(..len).collect();
        conversation.set_speaking(true, None);
        if sink.write_16khz_pcm(&frame).is_err() {
            return false;
        }
        pacer.record_frame_written();
        *spoke = true;
    }
    if hold_outbound.is_empty() && !conversation.is_muted() {
        let _ = sink.finish_turn_playback();
    }
    true
}

fn reconnect_instructions(base: &str, lines: &[crate::local::CallTranscriptLine]) -> String {
    use crate::local::CallTranscriptSpeaker;
    let turns: Vec<TranscriptTurn> = lines
        .iter()
        .filter(|line| line.is_final)
        .filter_map(|line| {
            let role = match line.speaker {
                CallTranscriptSpeaker::Caller => "Caller",
                CallTranscriptSpeaker::Agent => "Assistant",
                CallTranscriptSpeaker::PersonInstruction | CallTranscriptSpeaker::Note => {
                    return None
                }
            };
            let text = line.text.trim();
            (!text.is_empty()).then(|| TranscriptTurn {
                role,
                text: text.to_owned(),
            })
        })
        .collect();
    reconnect::build_reconnect_instructions(base, "call", &turns, None)
}

fn millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn push_trimmed_outbound(
    call_id: &str,
    trimmed: super::reply_trim::TrimOutput,
    outbound: &mut VecDeque<u8>,
) -> usize {
    if let Some(trimmed_ms) = trimmed.trimmed_leading_silence_ms {
        crate::logging::info_with_fields(
            "calls.audio.trim",
            "reply leading silence trimmed",
            serde_json::json!({
                "call_id": call_id,
                "trimmed_leading_silence_ms": trimmed_ms,
            }),
        );
    }
    let out_bytes = trimmed.pcm.len();
    outbound.extend(trimmed.pcm);
    out_bytes
}

/// Pre-opens `aplay` on a blocking thread while the line is quiet or the caller is talking so
/// `SynthFirstAudio -> FirstAudioOut` avoids a 55-70 ms cold-spawn stall (row 1245).
fn schedule_warm_sink(
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
    sink: &Arc<dyn CallAudioSink>,
) {
    if warm_task.as_ref().is_some_and(|task| !task.is_finished()) {
        return;
    }
    let sink = Arc::clone(sink);
    *warm_task = Some(tokio::task::spawn_blocking(move || {
        let _ = sink.warm_playback();
    }));
}

/// Where the voice's current reply stands between the service and the line. A reply that begins while the agent is
/// muted waits whole for the unmute, as the cascade's words do; one that is on the line then is heard out by the
/// person (row 1845).
#[derive(Default)]
struct ReplyProgress {
    /// Its first frame was played.
    begun: bool,
    /// What still plays of the reply before it, in bytes at the head of the queue.
    earlier: usize,
    /// It waited for an unmute: its time to the line says nothing about the voice.
    waited: bool,
    /// The caller spoke before anybody heard it.
    dropped: bool,
    /// When the caller's voice, or a noise like it, was last there while it waited finished.
    doubt: Option<Instant>,
    /// Since when it waits after an unmute.
    unmuted: Option<Instant>,
    /// The service has started the next reply, and this many of `words` are of the one that waits. It goes with the
    /// first sound of the next: a look at something brings none.
    replacing: Option<usize>,
    /// Its words, for the transcript once it begins.
    words: Vec<String>,
}

/// How long after the caller's voice an answer in doubt stays back from an unmute, for the words or the new answer that
/// tell whether it is outdated. After a noise neither comes, and it plays, this long after the unmute at the latest;
/// only a voice service that takes the noise for the caller's turn makes it later, by `OPEN_TURN` at most.
pub const DOUBT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long after the unmute an answer in doubt makes room for a caller who goes on talking. A service that recognises
/// the words only at the end of the caller's turn cannot tell earlier that they made the answer outdated.
pub const OPEN_TURN: std::time::Duration = std::time::Duration::from_secs(6);

impl ReplyProgress {
    /// Not for anybody yet, though a reply before it may still play.
    fn held(&self, muted: bool) -> bool {
        !self.begun
            && (muted
                || self.replacing.is_some()
                || self.doubt.is_some_and(|at| at.elapsed() < DOUBT))
    }

    fn waits(&self, muted: bool) -> bool {
        self.held(muted) && self.earlier == 0
    }

    /// Whether the end of the `queued` bytes is a reply that is complete and waits.
    fn waits_finished(&self, queued: usize, response_active: bool, muted: bool) -> bool {
        self.held(muted) && queued > self.earlier && (!response_active || self.replacing.is_some())
    }

    /// Another frame from the caller, with their voice or without. Their voice, be it one short "No", puts a finished
    /// reply that a mute holds in doubt: it may be the answer to old words. Sound alone never takes it away; nothing
    /// would make up for a reply dropped by mistake. A reply that is still coming is the service's to stop. After the
    /// unmute sound makes the wait longer only while the service says that the caller has the turn, and not for ever: in
    /// a noise that lasts, nobody would hear anything until it ends.
    fn caller_frame(&mut self, voiced: bool, in_turn: bool, response_active: bool, muted: bool) {
        let doubts = if muted {
            self.unmuted = None;
            voiced
        } else {
            let unmuted = *self.unmuted.get_or_insert_with(Instant::now);
            in_turn
                && unmuted.elapsed() < OPEN_TURN
                && self.doubt.is_some_and(|at| at.elapsed() < DOUBT)
        };
        if doubts && !(response_active || self.begun || self.dropped) {
            self.doubt = Some(Instant::now());
        }
    }

    /// The service stopped it because it heard the caller, or something like them: what played before it is over.
    fn doubted(&mut self, muted: bool) {
        self.earlier = 0;
        self.replacing = None;
        self.doubt_again(muted);
    }

    /// The time to wait starts anew, but only while the mute holds the reply anyway.
    fn doubt_again(&mut self, muted: bool) {
        if muted || self.doubt.is_none() {
            self.doubt = Some(Instant::now());
        }
    }

    /// The service recognised words of the caller. Whether that takes away a reply in doubt: then only what still plays
    /// of the one before it stays.
    fn outdated_by_words(&mut self, response_active: bool) -> bool {
        if self.replaced_by_the_new_one() {
            return true;
        }
        if response_active || self.begun || self.dropped || self.doubt.is_none() {
            return false;
        }
        self.dropped = true;
        self.words.clear();
        true
    }

    /// The service starts a reply while `queued` bytes still wait to be played: it joins a reply that nobody heard yet,
    /// or replaces it when the caller spoke since.
    fn started(&mut self, queued: usize) {
        if self.begun || self.dropped || queued == 0 {
            *self = Self {
                earlier: queued,
                ..Self::default()
            };
        } else if self.doubt.is_some() {
            self.replacing = Some(self.words.len());
        }
    }

    /// The next reply is really there. Whether it takes the place of one in doubt.
    fn replaced_by_the_new_one(&mut self) -> bool {
        let Some(old_words) = self.replacing.take() else {
            return false;
        };
        *self = Self {
            earlier: self.earlier,
            words: self.words.split_off(old_words.min(self.words.len())),
            ..Self::default()
        };
        true
    }

    /// The service ended a reply. One without a sound leaves the waiting one as it was, still in doubt.
    fn finished(&mut self, muted: bool) {
        if let Some(old_words) = self.replacing.take() {
            self.words.truncate(old_words);
            self.doubt_again(muted);
        }
    }

    fn interrupted(&mut self, muted: bool) {
        *self = Self {
            begun: self.begun,
            dropped: self.dropped || (muted && !self.begun),
            ..Self::default()
        };
    }

    /// The voice's words for one reply: in the transcript when they are heard, never when they were not.
    fn said(&mut self, text: String, conversation: &AgentConversation) {
        if self.dropped {
            return;
        }
        if self.begun {
            conversation.voice_said(&text);
        } else {
            self.words.push(text);
        }
    }

    /// `bytes` were played.
    fn played(&mut self, bytes: usize, conversation: &AgentConversation) {
        if self.earlier > 0 {
            self.earlier = self.earlier.saturating_sub(bytes);
            return;
        }
        if std::mem::replace(&mut self.begun, true) {
            return;
        }
        if std::mem::take(&mut self.waited) {
            conversation.time(|timer| timer.set_aside());
        } else {
            conversation.time(|timer| timer.mark(CallVoiceStage::FirstAudioOut, Instant::now()));
            conversation.log_reply_timing();
        }
        for text in std::mem::take(&mut self.words) {
            conversation.voice_said(&text);
        }
    }
}

/// Writes due 20 ms frames from `outbound` to `sink`, updating `PlaybackPacer` and `TurnTimer`.
/// Returns `false` if the sink failed so the caller terminates the voice loop cleanly.
#[allow(clippy::too_many_arguments)]
fn write_due_playback(
    outbound: &mut VecDeque<u8>,
    pacer: &mut PlaybackPacer,
    sink: &dyn CallAudioSink,
    conversation: &AgentConversation,
    spoke: &mut bool,
    reply: &mut ReplyProgress,
    reply_playing: &mut bool,
    mut local_barge_in: Option<&mut LocalBargeIn>,
    audio_verbose: bool,
    verbose_tick_counter: &mut u64,
    downlink_in_hz: u32,
) -> bool {
    if reply.waits(conversation.is_muted()) {
        reply.waited = true;
        pacer.reset_burst();
        return true;
    }
    let before_underruns = pacer.stats().underruns;
    let due = pacer.frames_due(Instant::now());
    let mut written_this_tick = 0usize;
    for _ in 0..due {
        let muted = conversation.is_muted();
        if outbound.is_empty() || reply.waits(muted) {
            break;
        }
        let mut len = VAD_FRAME_BYTES.min(outbound.len());
        if reply.held(muted) {
            len = len.min(reply.earlier);
        }
        let frame: Vec<u8> = outbound.drain(..len).collect();
        // Before its first sound is out: other threads ask whether the agent speaks.
        conversation.set_speaking(true, None);
        if sink.write_16khz_pcm(&frame).is_err() {
            return false;
        }
        if let Some(gate) = local_barge_in.as_deref_mut() {
            gate.observe_outbound(&frame);
        }
        pacer.record_frame_written();
        written_this_tick += 1;
        *spoke = true;
        *reply_playing = true;
        reply.played(len, conversation);
    }
    if audio_verbose {
        *verbose_tick_counter += 1;
        let stats = pacer.stats();
        let anomaly = stats.last_tick_lag_ms > 20 || stats.underruns > before_underruns;
        if anomaly || (*verbose_tick_counter).is_multiple_of(10) {
            crate::logging::info_with_fields(
                "calls.audio.verbose",
                "playback pacer tick",
                serde_json::json!({
                    "call_id": conversation.call_id,
                    "due_frames": due,
                    "written_frames": written_this_tick,
                    "outbound_bytes": outbound.len(),
                    "tick_lag_ms": stats.last_tick_lag_ms,
                    "frames_written": stats.frames_written,
                    "pacer_underruns": stats.underruns,
                    "sink_underruns": sink.underrun_count(),
                    "late_ticks": stats.late_ticks,
                    "max_tick_lag_ms": stats.max_tick_lag_ms,
                    "in_hz": downlink_in_hz,
                    "out_hz": DEFAULT_CALL_SAMPLE_RATE_HZ,
                }),
            );
        }
    }
    true
}

/// What a live voice error says in logs: its message, without the transport's error framing.
pub fn reason(error: &DaemonError) -> String {
    match error {
        DaemonError::RelayTransport { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

/// True when a live-voice failure reason is already plain-word guidance the person can read and act on
/// (account/key problems as well as plain connection or service failure summaries from `voice_capabilities::duplex`).
/// Raw transport errors, socket URLs, and internal jargon stay in logs only.
fn is_person_facing_reason(reason: &str) -> bool {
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
        "http://",
        "https://",
        "127.0.0.1",
        "localhost",
        "os error",
        "connection refused",
        "broken pipe",
        "tungstenite",
        "tokio",
    ] {
        if lower.contains(forbidden) {
            return false;
        }
    }
    trimmed.starts_with("Your OpenAI account has no API credit.")
        || trimmed.starts_with("OpenAI refused the saved API key.")
        || trimmed.starts_with("OpenAI is limiting requests from this account.")
        || trimmed.starts_with("This OpenAI account cannot use the live voice model.")
        || trimmed.starts_with("OpenAI rejected a session setting")
        || trimmed.starts_with("OpenAI ended the live voice:")
        || trimmed.starts_with("The speech service rejected the API key.")
        || trimmed.starts_with("The speech service refused the call:")
        || trimmed.starts_with("The speech service API key")
        || trimmed.starts_with("Could not connect to live voice.")
        || trimmed.starts_with("Could not prepare the live voice connection.")
        || trimmed.starts_with("Could not send audio to live voice.")
        || trimmed.starts_with("Could not send call guidance to live voice.")
        || trimmed.starts_with("Could not send the reply to live voice.")
        || trimmed.starts_with("Could not interrupt live voice.")
        || trimmed.starts_with("The live voice address is invalid.")
        || trimmed.starts_with("The live voice ")
        || trimmed.starts_with("Live voice closed during setup.")
        || trimmed.starts_with("Live voice connection was interrupted.")
        || trimmed.starts_with("The Gemini Live session closed during setup.")
        || trimmed.starts_with("The Gemini Live speech connection was interrupted.")
        || trimmed.starts_with("Could not read the voice service API key from the Vault.")
        || trimmed.contains("Settings → Voice")
        || trimmed.contains("Settings -> Voice")
}

fn ensure_sentence_punct(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.")
    }
}

/// Person-facing note when live voice could not start before the call began.
pub fn fallback_on_start_note(reason: &str) -> String {
    if is_person_facing_reason(reason) {
        format!(
            "Live voice was unavailable: {} The phone's voice was used.",
            ensure_sentence_punct(reason)
        )
    } else {
        "Live voice was unavailable, so the phone's voice was used.".to_owned()
    }
}

/// Person-facing note when live voice stopped during an active call and the phone's voice took over.
pub fn fallback_mid_call_note(reason: &str) -> String {
    if is_person_facing_reason(reason) {
        format!(
            "Live voice stopped: {} The phone's voice took over.",
            ensure_sentence_punct(reason)
        )
    } else {
        "Live voice stopped, so the phone's voice took over.".to_owned()
    }
}

/// Reads a registered `incoming_call` copy entry (`docs/runtime-card-types.json`), substituting
/// `{reason}` when provided.
fn incoming_call_copy(key: &str, reason: Option<&str>) -> String {
    let template = crate::session::runtime_card_copy("incoming_call", key).unwrap_or_else(|| {
        panic!("incoming_call copy `{key}` must be registered in docs/runtime-card-types.json")
    });
    match reason {
        Some(reason) => template.replace("{reason}", reason),
        None => template.to_owned(),
    }
}

/// Person-facing reason when live voice could not start AND the phone's own voice is not downloaded
/// (row 2224: never claims the phone's voice was used).
pub fn no_voice_on_start_note(reason: &str) -> String {
    if is_person_facing_reason(reason) {
        incoming_call_copy(
            "agent_no_voice_live_failed",
            Some(&ensure_sentence_punct(reason)),
        )
    } else {
        incoming_call_copy("agent_no_voice_live_unavailable", None)
    }
}

/// Person-facing note when live voice stopped mid-call AND the phone's own voice is not downloaded
/// (row 2224: never claims the phone's voice took over).
pub fn live_voice_stopped_no_fallback_note(reason: &str) -> String {
    if is_person_facing_reason(reason) {
        format!(
            "Live voice stopped: {} The phone's own voice is not downloaded, so the call ended.",
            ensure_sentence_punct(reason)
        )
    } else {
        "Live voice stopped, and the phone's own voice is not downloaded, so the call ended."
            .to_owned()
    }
}

/// Person-facing reason when live voice is not active (off, missing key, or locked Vault) AND the
/// phone's own voice is not downloaded (row 2224).
pub fn no_cascade_voice_note(live_plan_reason: Option<&str>) -> String {
    if live_plan_reason.is_some_and(|reason| reason.contains("Vault")) {
        incoming_call_copy("agent_no_voice_vault_locked", None)
    } else {
        incoming_call_copy("agent_no_voice", None)
    }
}

/// The service's own reason as an error, so it reads the same as a failed send's.
fn closed(reason: String) -> DaemonError {
    crate::voice_capabilities::duplex::duplex_error("voice_duplex_closed", &reason, false)
}

/// Reads the caller's 20 ms frames until told to stop or the call's audio ends; hands the capture back so a
/// failed live voice can give it to the cascade.
fn read_capture(
    mut capture: Box<dyn CallAudioCapture>,
    stop: Arc<AtomicBool>,
    frames: mpsc::Sender<Vec<u8>>,
) -> Box<dyn CallAudioCapture> {
    let mut buf = vec![0u8; VAD_FRAME_BYTES];
    while !stop.load(Ordering::Acquire) {
        match capture.read_16khz_frame(&mut buf) {
            Ok(0) => break,
            Ok(read) => {
                if frames.blocking_send(buf[..read].to_vec()).is_err() {
                    break;
                }
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "the call's capture failed",
                    serde_json::json!({ "error": error.to_string() }),
                );
                break;
            }
        }
    }
    capture
}

#[allow(clippy::too_many_arguments)]
fn confirm_pending_backchannel_interrupt(
    conversation: &AgentConversation,
    reply: &mut ReplyProgress,
    outbound: &mut VecDeque<u8>,
    pacer: &mut PlaybackPacer,
    downlink_resampler: &mut Option<Pcm16Resampler>,
    outbound_hpf: &mut TelephonyHighPass,
    leading_silence: &mut super::reply_trim::ReplyLeadingSilenceTrimmer,
    response_active: &mut bool,
    reply_playing: &mut bool,
    caller_turn: &mut CallerTurn,
    held_transcript: Option<String>,
) {
    let muted = conversation.is_muted();
    if !reply.waits(muted) && (*response_active || !outbound.is_empty()) {
        conversation.barged_in();
    }
    conversation.time(|timer| timer.caller_started());
    reply.interrupted(muted);
    outbound.clear();
    pacer.reset_burst();
    if let Some(resampler) = downlink_resampler.as_mut() {
        resampler.reset();
    }
    outbound_hpf.reset();
    leading_silence.reset();
    *response_active = false;
    *reply_playing = false;
    if let Some(held_text) = held_transcript {
        if let Some(text) = caller_turn.caller_said(held_text) {
            conversation.caller_said_live(text);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn maybe_pause_playback_locally(
    frame: &[u8],
    frame_dbfs: f32,
    vad_voiced: bool,
    caller_turn_open: bool,
    reply_playing: bool,
    local_pause: &mut Option<LocalPause>,
    local_barge_in: &mut LocalBargeIn,
    conversation: &AgentConversation,
    reply: &ReplyProgress,
    pacer: &mut PlaybackPacer,
    sink: &Arc<dyn CallAudioSink>,
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
) -> bool {
    if let Some(pause) = local_pause.as_mut() {
        if pause.is_foreground_voiced(vad_voiced, frame_dbfs) {
            pause.note_voiced(Instant::now());
        }
        local_barge_in.advance_outbound_only();
        return false;
    }
    if !reply_playing || reply.waits(conversation.is_muted()) {
        local_barge_in.observe_caller_idle(frame, vad_voiced, caller_turn_open);
        return false;
    }
    let ambient_floor_before = local_barge_in.caller_noise_floor_dbfs();
    if !local_barge_in.observe_caller(frame, vad_voiced) {
        return false;
    }
    let _ = sink.stop_playback();
    pacer.reset_burst();
    *local_pause = Some(LocalPause::start(Instant::now(), ambient_floor_before));
    local_barge_in.reset_outbound();
    schedule_warm_sink(warm_task, sink);
    true
}
