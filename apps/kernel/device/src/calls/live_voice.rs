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
use crate::voice_capabilities::duplex::{
    AgentToolInvoker, BoxFuture, DuplexGuidance, OPENAI_REALTIME_EARLY_SILENCE_MS,
};
use crate::voice_capabilities::{
    DuplexAction, DuplexMark, DuplexSessionManager, ReplyUsage, StartDuplexSessionRequest, TurnEnd,
};

use super::agent_call::{AgentConversation, LIVE_VOICE_CALL_RULES};
use super::agent_loop::CallAudioSink;
use super::alsa_bridge::CallAudioCapture;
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

/// Default retry backoffs when Live Voice fails transiently on call start.
pub fn default_start_retry_backoffs() -> Vec<std::time::Duration> {
    vec![
        std::time::Duration::from_millis(500),
        std::time::Duration::from_millis(1_000),
    ]
}

/// The live voice models an agent call can talk through, with the Vault their keys are in.
pub struct LiveVoiceKit {
    pub sessions: Arc<DuplexSessionManager>,
    pub vault: Option<UserCredentialVaultConfig>,
    pub start_retry_backoffs: Vec<std::time::Duration>,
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
                voice,
                instructions: Some(instructions),
                vault: self.vault.clone(),
                invoker: Arc::new(AskTheCallAgent(Arc::clone(conversation))),
                turn_end: if self.early_replies {
                    TurnEnd::Early
                } else {
                    TurnEnd::Certain
                },
            })
            .await?;
        Ok(LiveCall {
            sessions: Arc::clone(&self.sessions),
            owner_id: owner_id.to_owned(),
            session_id: started.summary.session_id,
            input_rate_hz: started.summary.input_sample_rate_hz,
            provider_id: provider_id.to_owned(),
            stand_in: started.summary.endpoint_overridden,
            early_replies: self.early_replies,
            actions: started.actions,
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
    let mut uplink_resampler = Pcm16Resampler::new(DEFAULT_CALL_SAMPLE_RATE_HZ, live.input_rate_hz);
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
    for frames in early.frames.make_contiguous().chunks(EARLY_WORDS_CHUNK) {
        let pcm = uplink_resampler.process(&frames.concat());
        if !pcm.is_empty() && uplink_tx.try_send(pcm).is_err() {
            uplink_dropped_frames += frames.len() as u64;
        }
    }
    // The voice owns the turn: the agent's guidance never cuts off a reply or adds a second answer to one caller turn.
    let mut held: Option<String> = None;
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
    let failure: Option<DaemonError> = 'voice: loop {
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
                    local_barge_in.observe_caller_idle(&frame, caller_voice.voiced_frame());
                } else if maybe_pause_playback_locally(
                    &frame,
                    frame_dbfs,
                    caller_voice.voiced_frame(),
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
                    if let Some(text) = held.take_if(|_| !conversation.farewell_queued()) {
                        let guidance = DuplexGuidance::new(text);
                        if let Err(error) = live.sessions.send_guidance(&live.owner_id, &live.session_id, guidance).await {
                            break Some(error);
                        }
                    }
                }
                let pcm = uplink_resampler.process(&frame);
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
                if let Some(text) = conversation.take_quiet_guidance() {
                    let guidance = DuplexGuidance::new(text);
                    if let Err(error) = live.sessions.send_guidance(&live.owner_id, &live.session_id, guidance).await {
                        break Some(error);
                    }
                }
                if let Some(text) = conversation.take_speech() {
                    held = Some(match held.take() {
                        Some(earlier) => format!("{earlier} {text}"),
                        None => text,
                    });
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
                        }
                        // A session that is gone says so itself, with its reason.
                        let _ = live.sessions.release_reply(&live.owner_id, &live.session_id).await;
                    }
                }
                let caller_speaking = caller_turn_open
                    || caller_turn.waiting()
                    || caller_voiced_at.is_some_and(|at| at.elapsed() < CALLER_HANGOVER);
                let pause = if conversation.farewell_queued() { FAREWELL_SETTLE } else { GUIDANCE_PAUSE };
                // A mute takes the voice from the caller at the sink; the person hears the reply out that is on the line.
                let muted = conversation.is_muted();
                if muted || response_active || !outbound.is_empty() || caller_speaking {
                    line_quiet_since = Instant::now();
                } else if line_quiet_since.elapsed() >= pause {
                    if let Some(text) = held.take() {
                        let guidance = DuplexGuidance::new(text).with_speak_now(true);
                        if let Err(error) = live.sessions.send_guidance(&live.owner_id, &live.session_id, guidance).await {
                            break Some(error);
                        }
                        // The voice owns the turn from the guidance until its reply has played.
                        response_active = true;
                    }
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
                    let _ = sink.finish_turn_playback();
                    conversation.time(|timer| timer.reply_finished());
                }
                let talks = !waits && (response_active || !outbound.is_empty());
                conversation.set_speaking(talks || held.is_some(), None);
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
                            &mut response_active,
                            &mut reply_playing,
                            &mut caller_turn,
                            pb.held_transcript,
                        );
                    }
                    only_first_words = false;
                    if reply.replaced_by_the_new_one() {
                        outbound.truncate(reply.earlier);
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
                    let out_bytes = resampled.len();
                    outbound.extend(resampled);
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
                        && !reply.begun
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
                            outbound.clear();
                        }
                        pacer.reset_burst();
                        if let Some(resampler) = downlink_resampler.as_mut() {
                            resampler.reset();
                        }
                        outbound_hpf.reset();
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
                    }
                }
                Ok(DuplexAction::Transcript { role, text }) => {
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
                                    &mut response_active,
                                    &mut reply_playing,
                                    &mut caller_turn,
                                    held_text,
                                );
                                if let Some(text) = caller_turn.caller_said(text) {
                                    conversation.caller_said_live(text);
                                }
                                only_first_words = false;
                                if reply.outdated_by_words(response_active) {
                                    outbound.truncate(reply.earlier);
                                }
                            }
                        } else {
                            if let Some(text) = caller_turn.caller_said(text) {
                                conversation.caller_said_live(text);
                            }
                            only_first_words = false;
                            if reply.outdated_by_words(response_active) {
                                outbound.truncate(reply.earlier);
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
                                    &mut response_active,
                                    &mut reply_playing,
                                    &mut caller_turn,
                                    pb.held_transcript,
                                );
                            }
                            caller_turn_open = true;
                            caller_turn.caller_started();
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
                            conversation.set_speaking(talks || held.is_some(), Some(true));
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
                            conversation.set_speaking(talks || held.is_some(), Some(false));
                        }
                        DuplexMark::CallerWords => {
                            // The service also understands a caller too quiet for the loudness check above.
                            only_first_words = false;
                            if reply.outdated_by_words(response_active) {
                                outbound.truncate(reply.earlier);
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
                        DuplexMark::ResponseStarted => {
                            if let Some(pb) = pending_backchannel.take() {
                                confirm_pending_backchannel_interrupt(
                                    &conversation,
                                    &mut reply,
                                    &mut outbound,
                                    &mut pacer,
                                    &mut downlink_resampler,
                                    &mut outbound_hpf,
                                    &mut response_active,
                                    &mut reply_playing,
                                    &mut caller_turn,
                                    pb.held_transcript,
                                );
                            }
                            // An answer means the caller's turn is over, also for a service that never marks its end.
                            caller_turn_open = false;
                            recent_caller_speech = None;
                            response_active = true;
                            local_pause = None;
                            local_barge_in.reset();
                            reply.started(outbound.len());
                            if outbound.is_empty() {
                                pacer.reset_burst();
                            }
                        }
                        DuplexMark::ResponseFinished => {
                            response_active = false;
                            local_barge_in.reset();
                            reply.finished(conversation.is_muted());
                            if let Some(resampler) = downlink_resampler.as_mut() {
                                let mut tail = resampler.flush();
                                outbound_hpf.process_in_place(&mut tail);
                                outbound.extend(tail);
                                resampler.reset();
                            }
                            outbound_hpf.reset();
                            if outbound.is_empty() {
                                local_pause = None;
                            }
                        }
                    }
                }
                Ok(DuplexAction::ReplyDropped(usage)) => {
                    dropped_replies += 1;
                    dropped_usage += usage;
                }
                Ok(DuplexAction::GuidanceApplied { .. } | DuplexAction::AgentToolCompleted { .. }) => {}
                Ok(DuplexAction::Closed { reason }) => {
                    break Some(closed(reason.unwrap_or_else(|| SESSION_CLOSED.to_owned())));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    break Some(closed("The live voice session ended unexpectedly.".to_owned()));
                }
            },
        }
    };

    drop(uplink_tx);
    uplink_task.abort();
    if let Some(task) = warm_task.take() {
        let _ = task.await;
    }
    // The caller was still in the middle of a turn: their last words count too.
    if let Some(text) = caller_turn.take_text() {
        conversation.caller_said_live(text);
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

    let failure = failure.map(|error| live.failure(&error));
    let _ = sink.stop_playback();
    let _ = live
        .sessions
        .stop_session(&live.owner_id, &live.session_id)
        .await;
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

fn millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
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

fn is_actionable_account_reason(reason: &str) -> bool {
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

/// True when a live-voice start error looks transient (network/connect/TLS/WS/opening timeout)
/// and is worth a short bounded retry before falling back to the phone's local voice.
/// Account, credit, key, vault, and model-configuration refusals never retry.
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
    ] {
        if lower.contains(non_retryable) {
            return false;
        }
    }
    true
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

/// Echo-safe local barge-in detector during active agent playback: pauses our own audio locally
/// within ~120 ms when the caller clearly speaks over the agent instead of waiting 560-880 ms for
/// the remote service's `StopPlayback`.
///
/// The local pause keeps unwritten reply audio buffered in `outbound`:
/// - If the remote service confirms with `StopPlayback` mid-sentence while >= 400 ms of reply
///   remains buffered, playback stays silent in [`PendingBackchannel`] until we know whether the
///   caller only uttered a brief backchannel ("Mm." / "Yes.") or a real interruption:
///   - Real interruption (non-backchannel words, speech > 750 ms, second speech onset, or > 1.2 s
///     unconfirmed): `outbound` is discarded immediately and the new reply proceeds normally.
///   - Brief backchannel ("Mm." / "Yes." / wordless <= 750 ms): the service's early reply is
///     discarded cleanly and buffered `outbound` resumes 450 ms after the backchannel ended with
///     zero words lost or repeated.
/// - While the caller keeps speaking without remote `StopPlayback`, the local pause stays held so
///   slow confirmations (560-740 ms) never briefly resume over the caller.
/// - Once the caller stops speaking without remote `StopPlayback`, playback resumes automatically
///   after [`LOCAL_BARGEIN_CONFIRM_TIMEOUT`] (550 ms) — or [`LOCAL_BARGEIN_MAX_PAUSE`] (2.0 s) —
///   from the exact buffered position with no words lost or repeated.
///
/// Holds a 240 ms sliding-max outbound peak window (`outbound_peak - 11 dB`) so delayed echo down
/// to `-30 dBFS` active RMS (`40-160 ms` lag) never triggers a pause. Tracks an 8.0 s p90 ambient
/// room envelope (cold-guarded at 3.0 s so short quiet turns stay crisp while 3-5 s passing-car
/// street lulls do not forget street noise), fed through a 200 ms onset lag during active playback
/// so a caller's own initial ramp-up never poisons p90 in loud demo rooms (`p90 + 8 dB` onset,
/// `2.0 dB` floor-only continuation hysteresis, disabling local pause only on saturating roar
/// `p90 >= -18 dBFS`). Also verifies voiced human vocal-fold periodicity (< 1 kHz autocorrelation
/// and formant-band ratio, rejecting pure-tone car horns) across the 3-frame streak so broadband
/// street/engine roar and car horns do not cause false pauses. Quiet callers below `-24 dBFS` keep
/// remote `StopPlayback` untouched.
/// Audio duration of one 16 kHz PCM16 VAD frame (`VAD_FRAME_BYTES` = 640 bytes = 20 ms).
const CALLER_FRAME_DURATION: std::time::Duration = std::time::Duration::from_millis(20);
/// Server VAD silence window configured on the duplex session (`duplex.rs`: 200 ms).
const SERVER_VAD_SILENCE: std::time::Duration =
    std::time::Duration::from_millis(OPENAI_REALTIME_EARLY_SILENCE_MS as u64);
/// Default call round-trip estimate before any turn in this call has measured one.
const INITIAL_CALL_RTT: std::time::Duration = std::time::Duration::from_millis(400);
/// Bounds on the per-call measured round-trip estimate used for backchannel safety windows.
const MIN_CALL_RTT: std::time::Duration = std::time::Duration::from_millis(50);
const MAX_CALL_RTT: std::time::Duration = std::time::Duration::from_millis(1_500);
/// Margin above `voice_span + SERVER_VAD_SILENCE + measured_rtt` for cellular/service jitter.
const BACKCHANNEL_RTT_MARGIN: std::time::Duration = std::time::Duration::from_millis(350);
/// Additional wait for transcript/wordless confirmation after the open-turn safety end.
const BACKCHANNEL_TRANSCRIPT_WAIT: std::time::Duration = std::time::Duration::from_millis(600);
/// Maximum silence gap within one local caller speech burst before starting a new burst.
const LOCAL_SPEECH_GAP: std::time::Duration = std::time::Duration::from_millis(500);
/// Window during which a just-finished local speech burst pairs with a delayed `StopPlayback`.
const RECENT_SPEECH_LINK_WINDOW: std::time::Duration = std::time::Duration::from_millis(1_500);
/// Ambient noise threshold above which foreground voice span requires clearing the room floor.
const FOREGROUND_NOISE_GUARD_DBFS: f32 = -35.0;
const FOREGROUND_FLOOR_MARGIN_DB: f32 = 4.0;

#[derive(Clone, Copy)]
struct LocalSpeechBurst {
    first_voiced: Instant,
    last_voiced: Instant,
    voiced_frames: u32,
}

impl LocalSpeechBurst {
    fn note_voiced(current: Option<Self>, now: Instant) -> Self {
        match current {
            Some(burst) if now.saturating_duration_since(burst.last_voiced) <= LOCAL_SPEECH_GAP => {
                Self {
                    first_voiced: burst.first_voiced,
                    last_voiced: now,
                    voiced_frames: burst.voiced_frames.saturating_add(1),
                }
            }
            _ => Self {
                first_voiced: now,
                last_voiced: now,
                voiced_frames: 1,
            },
        }
    }
}

/// Tracks this call's observed round-trip latency to the far voice service so wall-clock safety
/// deadlines adapt to fast or slow networks instead of hard-coding a single fixed timeout.
struct CallRttTracker {
    estimate: std::time::Duration,
    measured: bool,
}

impl Default for CallRttTracker {
    fn default() -> Self {
        Self {
            estimate: INITIAL_CALL_RTT,
            measured: false,
        }
    }
}

impl CallRttTracker {
    fn current(&self) -> std::time::Duration {
        self.estimate
    }

    fn record_sample(&mut self, sample: std::time::Duration) {
        let clamped = sample.clamp(MIN_CALL_RTT, MAX_CALL_RTT);
        if !self.measured {
            self.estimate = clamped;
            self.measured = true;
        } else if clamped >= self.estimate {
            // Fast upward adaptation so a slow turn widens safety windows immediately.
            self.estimate = clamped;
        } else {
            // Gentle downward decay so one fast event does not under-estimate jitter.
            self.estimate = (self.estimate * 3 + clamped) / 4;
        }
    }

    /// Measures round trip from the caller's last locally voiced frame to remote
    /// `CallerSpeechStopped` (`elapsed ~= SERVER_VAD_SILENCE + rtt`).
    fn observe_speech_stopped(&mut self, now: Instant, last_voiced: Option<Instant>) {
        let Some(last) = last_voiced else {
            return;
        };
        let elapsed = now.saturating_duration_since(last);
        if elapsed <= MAX_CALL_RTT + SERVER_VAD_SILENCE {
            self.record_sample(elapsed.saturating_sub(SERVER_VAD_SILENCE));
        }
    }

    /// Upward-only round-trip observation from local barge-in onset (~60 ms into speech) to
    /// remote `StopPlayback` (~100 ms server VAD onset + rtt) so even the very first turn on a
    /// slow link widens its safety window immediately.
    fn observe_stop_playback(&mut self, now: Instant, local_pause_started: Instant) {
        let elapsed = now.saturating_duration_since(local_pause_started);
        if elapsed <= MAX_CALL_RTT + std::time::Duration::from_millis(200) {
            let sample = elapsed
                .saturating_sub(std::time::Duration::from_millis(40))
                .clamp(MIN_CALL_RTT, MAX_CALL_RTT);
            if sample > self.estimate {
                self.estimate = sample;
                self.measured = true;
            }
        }
    }
}

fn is_foreground_voice(vad_voiced: bool, frame_dbfs: f32, ambient_floor_dbfs: f32) -> bool {
    if !vad_voiced {
        return false;
    }
    if ambient_floor_dbfs <= FOREGROUND_NOISE_GUARD_DBFS {
        return true;
    }
    frame_dbfs
        >= (ambient_floor_dbfs + FOREGROUND_FLOOR_MARGIN_DB)
            .min(LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS)
}

#[derive(Clone, Copy)]
struct LocalPause {
    started: Instant,
    last_voiced: Instant,
    voiced_frames: u32,
    ambient_floor_dbfs: f32,
}

impl LocalPause {
    fn start(now: Instant, ambient_floor_dbfs: f32) -> Self {
        Self {
            started: now,
            last_voiced: now,
            voiced_frames: LOCAL_BARGEIN_STREAK_FRAMES as u32,
            ambient_floor_dbfs,
        }
    }

    fn is_foreground_voiced(&self, vad_voiced: bool, frame_dbfs: f32) -> bool {
        is_foreground_voice(vad_voiced, frame_dbfs, self.ambient_floor_dbfs)
    }

    fn note_voiced(&mut self, now: Instant) {
        self.last_voiced = now;
        self.voiced_frames = self.voiced_frames.saturating_add(1);
    }

    fn should_resume(&self, now: Instant, measured_rtt: std::time::Duration) -> bool {
        let confirm_timeout = LOCAL_BARGEIN_CONFIRM_TIMEOUT
            .max(measured_rtt + std::time::Duration::from_millis(150))
            .min(LOCAL_BARGEIN_MAX_PAUSE);
        now.saturating_duration_since(self.last_voiced) >= confirm_timeout
            || now.saturating_duration_since(self.started) >= LOCAL_BARGEIN_MAX_PAUSE
    }
}

/// Minimum buffered reply audio required to guard a mid-sentence `StopPlayback` against short
/// backchannels (400 ms at 16 kHz PCM16). Shorter tails (including replies already finished after
/// a question) always treat "Yes." as a real caller turn.
const BACKCHANNEL_MIN_REMAINING_BYTES: usize = 12_800;

fn can_guard_mid_sentence_backchannel(
    early_replies: bool,
    waiting: bool,
    waits: bool,
    already_guarding: bool,
    outbound_len: usize,
) -> bool {
    early_replies
        && !waiting
        && !waits
        && !already_guarding
        && outbound_len >= BACKCHANNEL_MIN_REMAINING_BYTES
}
/// Maximum caller heard voice span still eligible to be treated as a brief backchannel ("Mm."/"Yes.").
const BACKCHANNEL_MAX_SPEECH: std::time::Duration = std::time::Duration::from_millis(750);
/// Quiet hold after the caller's last voiced frame before resuming the paused sentence (0.4-0.6 s).
const BACKCHANNEL_RESUME_SILENCE: std::time::Duration = std::time::Duration::from_millis(450);
/// Minimum hold after `CallerSpeechStopped` (which already includes ~200 ms service silence -> 450 ms total).
const BACKCHANNEL_POST_SERVICE_STOP: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BackchannelDecision {
    Hold,
    Resume,
    ConfirmInterrupt,
}

/// Guards buffered mid-sentence `outbound` across a remote `StopPlayback` long enough to tell a
/// brief listener backchannel ("Mm.", "Yes.") from a real interruption, without slowing real stops.
///
/// Eligibility is decided by how long the caller's voice was actually HEARD locally (up to 750 ms),
/// not by how long the far service's `speech_stopped` took to return over the network. Wall-clock
/// timeouts serve only as a safety end derived from this call's measured round trip.
struct PendingBackchannel {
    started: Instant,
    first_voiced: Option<Instant>,
    last_voiced: Option<Instant>,
    voiced_frames: u32,
    ambient_floor_dbfs: f32,
    measured_rtt: std::time::Duration,
    speech_stopped: Option<Instant>,
    confirmed_backchannel: bool,
    held_transcript: Option<String>,
}

impl PendingBackchannel {
    fn start(
        started: Instant,
        first_voiced: Option<Instant>,
        last_voiced: Option<Instant>,
        voiced_frames: u32,
        ambient_floor_dbfs: f32,
        measured_rtt: std::time::Duration,
    ) -> Self {
        Self {
            started,
            first_voiced,
            last_voiced,
            voiced_frames,
            ambient_floor_dbfs,
            measured_rtt,
            speech_stopped: None,
            confirmed_backchannel: false,
            held_transcript: None,
        }
    }

    fn is_foreground_voiced(&self, vad_voiced: bool, frame_dbfs: f32) -> bool {
        is_foreground_voice(vad_voiced, frame_dbfs, self.ambient_floor_dbfs)
    }

    fn note_voiced(&mut self, now: Instant) {
        if self.first_voiced.is_none() {
            self.first_voiced = Some(now);
        }
        self.last_voiced = Some(now);
        self.voiced_frames = self.voiced_frames.saturating_add(1);
    }

    /// Caller's actual locally heard voice span (max of elapsed voiced window and 20 ms frame count).
    fn voiced_span(&self) -> std::time::Duration {
        let wall_span = match (self.first_voiced, self.last_voiced) {
            (Some(first), Some(last)) => last.saturating_duration_since(first),
            _ => std::time::Duration::ZERO,
        };
        let frame_span = CALLER_FRAME_DURATION.saturating_mul(self.voiced_frames);
        wall_span.max(frame_span)
    }

    fn speech_within_backchannel_limit(&self) -> bool {
        if self.first_voiced.is_some() {
            self.voiced_span() <= BACKCHANNEL_MAX_SPEECH
        } else {
            // Fallback when the caller was too quiet for local VAD: `started` is `StopPlayback`
            // arrival (~onset + RTT) and `speech_stopped` is (~end + 200 ms + RTT), so RTT cancels.
            self.speech_stopped.is_none_or(|st| {
                st.saturating_duration_since(self.started)
                    .saturating_sub(SERVER_VAD_SILENCE)
                    <= BACKCHANNEL_MAX_SPEECH
            })
        }
    }

    /// Wall-clock safety deadline while the remote service still reports the caller turn open:
    /// `span + SERVER_VAD_SILENCE (200 ms) + measured_rtt + margin`.
    fn open_turn_safety_end(&self) -> std::time::Duration {
        let span = if self.first_voiced.is_some() {
            self.voiced_span().min(BACKCHANNEL_MAX_SPEECH)
        } else {
            BACKCHANNEL_MAX_SPEECH
        };
        span + SERVER_VAD_SILENCE + self.measured_rtt + BACKCHANNEL_RTT_MARGIN
    }

    /// Overall wall-clock safety cap if transcript/wordless confirmation never arrives.
    fn total_safety_end(&self) -> std::time::Duration {
        self.open_turn_safety_end() + BACKCHANNEL_TRANSCRIPT_WAIT
    }

    fn decide(&self, now: Instant, caller_turn_open: bool) -> BackchannelDecision {
        if !self.speech_within_backchannel_limit() {
            return BackchannelDecision::ConfirmInterrupt;
        }
        if caller_turn_open
            && now.saturating_duration_since(self.started) > self.open_turn_safety_end()
        {
            return BackchannelDecision::ConfirmInterrupt;
        }
        if self.confirmed_backchannel && !caller_turn_open {
            if let Some(stopped) = self.speech_stopped {
                let post_stop_ready =
                    now.saturating_duration_since(stopped) >= BACKCHANNEL_POST_SERVICE_STOP;
                let local_quiet_ready = self.last_voiced.is_none_or(|lv| {
                    now.saturating_duration_since(lv) >= BACKCHANNEL_RESUME_SILENCE
                });
                if post_stop_ready && local_quiet_ready {
                    return BackchannelDecision::Resume;
                }
            }
        }
        if now.saturating_duration_since(self.started) >= self.total_safety_end() {
            return BackchannelDecision::ConfirmInterrupt;
        }
        BackchannelDecision::Hold
    }
}

#[allow(clippy::too_many_arguments)]
fn confirm_pending_backchannel_interrupt(
    conversation: &AgentConversation,
    reply: &mut ReplyProgress,
    outbound: &mut VecDeque<u8>,
    pacer: &mut PlaybackPacer,
    downlink_resampler: &mut Option<Pcm16Resampler>,
    outbound_hpf: &mut TelephonyHighPass,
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
    *response_active = false;
    *reply_playing = false;
    if let Some(held_text) = held_transcript {
        if let Some(text) = caller_turn.caller_said(held_text) {
            conversation.caller_said_live(text);
        }
    }
}

struct LocalBargeIn {
    outbound_ring: [f32; LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES],
    outbound_idx: usize,
    pending_outbound_dbfs: f32,
    floor_ring: [f32; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES],
    floor_idx: usize,
    floor_count: usize,
    floor_lag_ring: [f32; LOCAL_BARGEIN_FLOOR_LAG_FRAMES],
    floor_lag_idx: usize,
    floor_lag_len: usize,
    idle_quiet_streak: usize,
    streak: usize,
    recent_speech: [bool; LOCAL_BARGEIN_STREAK_FRAMES],
    recent_speech_idx: usize,
    noisy_line: bool,
    quiet_clear_streak: usize,
}

const LOCAL_BARGEIN_MIN_DBFS: f32 = -24.0;
const LOCAL_BARGEIN_ECHO_MARGIN_DB: f32 = 11.0;
const LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES: usize = 12; // 240 ms sliding max window
const LOCAL_BARGEIN_STREAK_FRAMES: usize = 3; // 60 ms post-VAD (120 ms total incl. 80 ms VAD onset)
const LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES: usize = 400; // 8.0 s ambient p90 memory spans 3-5 s street lulls
const LOCAL_BARGEIN_FLOOR_MIN_WINDOW_FRAMES: usize = 150; // 3.0 s cold-start guard after quiet reset
const LOCAL_BARGEIN_FLOOR_LAG_FRAMES: usize = 10; // 200 ms onset lag prevents caller ramp-up poisoning p90
const LOCAL_BARGEIN_FLOOR_MARGIN_DB: f32 = 8.0; // p90 + 8 dB separates close speaker from demo room/music/TV
const LOCAL_BARGEIN_FLOOR_CONTINUE_HYSTERESIS_DB: f32 = 2.0; // once frame 1 clears p90 + 8 dB, hold streak across shallow intra-syllable dips
const LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS: f32 = -18.0; // disable only on saturating roar (p90 >= -18 dBFS)
const LOCAL_BARGEIN_NOISY_LINE_CLEAR_DBFS: f32 = -24.0;
const LOCAL_BARGEIN_NOISY_LINE_CLEAR_FRAMES: usize = 100; // 2.0 s quiet floor to re-enable mid-reply
const LOCAL_BARGEIN_IDLE_QUIET_RESET_DBFS: f32 = -45.0;
const LOCAL_BARGEIN_IDLE_QUIET_RESET_FRAMES: usize = 25; // 500 ms quiet turn-end clears caller's prior turn
const LOCAL_BARGEIN_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(550);
const LOCAL_BARGEIN_MAX_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);
/// Vocal-fold pitch autocorrelation threshold on the <1 kHz low-passed 20 ms frame (75-400 Hz).
const LOCAL_BARGEIN_MIN_SPEECH_AC: f32 = 0.75;
/// Minimum fraction of frame energy below ~1 kHz (voiced vowel formants vs high-freq horns/hiss).
const LOCAL_BARGEIN_MIN_LOW_BAND_RATIO: f32 = 0.50;
/// Pure-tone car horn detector: ultra-periodic (`ac >= 0.96`), low crest (`< 6.2 dB`), and narrow mid/high energy.
const LOCAL_BARGEIN_HORN_AC: f32 = 0.96;
const LOCAL_BARGEIN_HORN_MAX_CREST_DB: f32 = 6.2;
const LOCAL_BARGEIN_HORN_MAX_LOW_RATIO: f32 = 0.60;

impl Default for LocalBargeIn {
    fn default() -> Self {
        Self {
            outbound_ring: [-90.0; LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES],
            outbound_idx: 0,
            pending_outbound_dbfs: -90.0,
            floor_ring: [-90.0; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES],
            floor_idx: 0,
            floor_count: 0,
            floor_lag_ring: [-90.0; LOCAL_BARGEIN_FLOOR_LAG_FRAMES],
            floor_lag_idx: 0,
            floor_lag_len: 0,
            idle_quiet_streak: 0,
            streak: 0,
            recent_speech: [false; LOCAL_BARGEIN_STREAK_FRAMES],
            recent_speech_idx: 0,
            noisy_line: false,
            quiet_clear_streak: 0,
        }
    }
}

/// Returns `true` when a 20 ms 16 kHz mono PCM16 frame exhibits voiced human vocal-fold periodicity
/// (75-400 Hz autocorrelation on the `< 1 kHz` band) and vowel-band spectral balance, rejecting
/// broadband engine/road roar, high-frequency hiss/squeals, and pure-tone car horns.
fn is_voiced_speech_frame(pcm_16khz: &[u8]) -> bool {
    let n = (pcm_16khz.len() / 2).min(320);
    if n < 220 {
        return true;
    }
    let mut raw = [0.0f32; 320];
    let mut mean = 0.0f32;
    for (i, slot) in raw[..n].iter_mut().enumerate() {
        let v = i16::from_le_bytes([pcm_16khz[2 * i], pcm_16khz[2 * i + 1]]) as f32;
        *slot = v;
        mean += v;
    }
    mean /= n as f32;

    // Single-pole 1 kHz low-pass at 16 kHz: alpha = 1 - exp(-2*pi*1000/16000) ~= 0.3247.
    const LP_ALPHA: f32 = 0.3247;
    let mut lp_buf = [0.0f32; 320];
    let mut energy = 0.0f32;
    let mut peak = 0.0f32;
    let mut lp = 0.0f32;
    let mut lp_energy = 0.0f32;
    for (&sample, lp_slot) in raw[..n].iter().zip(lp_buf[..n].iter_mut()) {
        let v = sample - mean;
        energy += v * v;
        peak = peak.max(v.abs());
        lp += LP_ALPHA * (v - lp);
        *lp_slot = lp;
        lp_energy += lp * lp;
    }
    if energy <= 1.0 || lp_energy <= 1.0 {
        return false;
    }
    let low_ratio = lp_energy / energy;
    if low_ratio < LOCAL_BARGEIN_MIN_LOW_BAND_RATIO {
        return false;
    }
    let rms = (energy / n as f32).sqrt();
    let crest_db = 20.0 * (peak / rms.max(1.0)).log10();

    let lp_mean = lp_buf[..n].iter().sum::<f32>() / n as f32;
    for v in &mut lp_buf[..n] {
        *v -= lp_mean;
    }

    // Normalized autocorrelation over human F0 pitch lags 40..=213 (75..400 Hz at 16 kHz).
    let corr_at = |lag: usize| -> f32 {
        let m = n - lag;
        let (mut num, mut e1, mut e2) = (0.0f32, 0.0f32, 0.0f32);
        for (&a, &b) in lp_buf[..m].iter().zip(&lp_buf[lag..lag + m]) {
            num += a * b;
            e1 += a * a;
            e2 += b * b;
        }
        let den = (e1 * e2).sqrt();
        if den > 1.0 {
            num / den
        } else {
            0.0
        }
    };
    let mut best_ac = 0.0f32;
    let mut best_lag = 40usize;
    let mut lag = 40usize;
    while lag <= 212 && lag < n {
        let r = corr_at(lag);
        if r > best_ac {
            best_ac = r;
            best_lag = lag;
        }
        lag += 2;
    }
    for refine in [best_lag.saturating_sub(1).max(40), (best_lag + 1).min(213)] {
        if refine < n {
            best_ac = best_ac.max(corr_at(refine));
        }
    }

    let pure_horn = best_ac >= LOCAL_BARGEIN_HORN_AC
        && crest_db < LOCAL_BARGEIN_HORN_MAX_CREST_DB
        && low_ratio < LOCAL_BARGEIN_HORN_MAX_LOW_RATIO;
    best_ac >= LOCAL_BARGEIN_MIN_SPEECH_AC && !pure_horn
}

impl LocalBargeIn {
    #[cfg(test)]
    fn reset_all(&mut self) {
        *self = Self::default();
    }

    fn reset_outbound(&mut self) {
        self.outbound_ring = [-90.0; LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES];
        self.outbound_idx = 0;
        self.pending_outbound_dbfs = -90.0;
        self.streak = 0;
        self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
        self.recent_speech_idx = 0;
    }

    fn reset(&mut self) {
        self.reset_outbound();
        if self.idle_quiet_streak >= LOCAL_BARGEIN_IDLE_QUIET_RESET_FRAMES {
            self.floor_ring = [-90.0; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES];
            self.floor_idx = 0;
            self.floor_count = 0;
            self.floor_lag_ring = [-90.0; LOCAL_BARGEIN_FLOOR_LAG_FRAMES];
            self.floor_lag_idx = 0;
            self.floor_lag_len = 0;
        }
        self.noisy_line = self.caller_noise_floor_dbfs() >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS;
        self.quiet_clear_streak = 0;
    }

    fn observe_outbound(&mut self, pcm_16khz: &[u8]) {
        let level = pcm16_rms_dbfs(pcm_16khz);
        if level > self.pending_outbound_dbfs {
            self.pending_outbound_dbfs = level;
        }
    }

    fn advance_outbound_window(&mut self) {
        let level = std::mem::replace(&mut self.pending_outbound_dbfs, -90.0);
        self.outbound_ring[self.outbound_idx] = level;
        self.outbound_idx = (self.outbound_idx + 1) % LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES;
    }

    fn outbound_peak_dbfs(&self) -> f32 {
        self.outbound_ring
            .iter()
            .copied()
            .fold(self.pending_outbound_dbfs, f32::max)
    }

    fn caller_noise_floor_dbfs(&self) -> f32 {
        let eff = self.floor_count.clamp(
            LOCAL_BARGEIN_FLOOR_MIN_WINDOW_FRAMES,
            LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES,
        );
        let mut sorted = [-90.0f32; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES];
        if self.floor_count >= LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES {
            sorted = self.floor_ring;
        } else {
            sorted[..self.floor_count].copy_from_slice(&self.floor_ring[..self.floor_count]);
        }
        sorted[..eff].sort_unstable_by(f32::total_cmp);
        sorted[eff * 9 / 10]
    }

    fn push_caller_floor(&mut self, level_dbfs: f32) {
        self.floor_ring[self.floor_idx] = level_dbfs;
        self.floor_idx = (self.floor_idx + 1) % LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES;
        self.floor_count = (self.floor_count + 1).min(LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES);
    }

    fn push_lagged_caller_floor(&mut self, level_dbfs: f32) {
        if self.floor_lag_len < LOCAL_BARGEIN_FLOOR_LAG_FRAMES {
            self.floor_lag_ring[self.floor_lag_len] = level_dbfs;
            self.floor_lag_len += 1;
        } else {
            let delayed = self.floor_lag_ring[self.floor_lag_idx];
            self.floor_lag_ring[self.floor_lag_idx] = level_dbfs;
            self.floor_lag_idx = (self.floor_lag_idx + 1) % LOCAL_BARGEIN_FLOOR_LAG_FRAMES;
            self.push_caller_floor(delayed);
        }
    }

    #[cfg(test)]
    fn is_noisy_line(&self) -> bool {
        self.noisy_line
    }

    fn threshold_dbfs(&self) -> f32 {
        let echo_thr = self.outbound_peak_dbfs() - LOCAL_BARGEIN_ECHO_MARGIN_DB;
        let floor_thr = self.caller_noise_floor_dbfs() + LOCAL_BARGEIN_FLOOR_MARGIN_DB;
        echo_thr.max(floor_thr).max(LOCAL_BARGEIN_MIN_DBFS)
    }

    fn continue_threshold_dbfs(&self) -> f32 {
        let echo_thr = self.outbound_peak_dbfs() - LOCAL_BARGEIN_ECHO_MARGIN_DB;
        let floor_thr = self.caller_noise_floor_dbfs() + LOCAL_BARGEIN_FLOOR_MARGIN_DB
            - LOCAL_BARGEIN_FLOOR_CONTINUE_HYSTERESIS_DB;
        echo_thr.max(floor_thr).max(LOCAL_BARGEIN_MIN_DBFS)
    }

    fn observe_caller_idle(&mut self, pcm_16khz: &[u8], _vad_voiced: bool) {
        self.pending_outbound_dbfs = -90.0;
        self.advance_outbound_window();
        let level = pcm16_rms_dbfs(pcm_16khz);
        self.push_caller_floor(level);
        if level <= LOCAL_BARGEIN_IDLE_QUIET_RESET_DBFS {
            self.idle_quiet_streak = self.idle_quiet_streak.saturating_add(1);
        } else {
            self.idle_quiet_streak = 0;
        }
        self.streak = 0;
        self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
        self.recent_speech_idx = 0;
        self.noisy_line = self.caller_noise_floor_dbfs() >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS;
        self.quiet_clear_streak = 0;
    }

    fn observe_caller(&mut self, pcm_16khz: &[u8], vad_voiced: bool) -> bool {
        self.advance_outbound_window();
        let level = pcm16_rms_dbfs(pcm_16khz);
        // Onset must clear the full p90 + 8 dB margin; once a streak has started, allow 2.0 dB
        // continuation hysteresis on the ambient-floor term only (echo and -24 dBFS floor stay strict).
        let threshold = if self.streak > 0 {
            self.continue_threshold_dbfs()
        } else {
            self.threshold_dbfs()
        };
        // Feed the ambient envelope through a 200 ms lag during active playback so the caller's
        // own cut-in ramp-up cannot raise p90 ahead of their vowel peak in busy rooms, while
        // continuous background noise (demo talk, music, TV, cafe, traffic) still tracks cleanly.
        self.push_lagged_caller_floor(level);
        self.idle_quiet_streak = 0;
        let new_floor = self.caller_noise_floor_dbfs();
        if new_floor >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS {
            self.noisy_line = true;
            self.quiet_clear_streak = 0;
        } else if self.noisy_line {
            if new_floor <= LOCAL_BARGEIN_NOISY_LINE_CLEAR_DBFS {
                self.quiet_clear_streak = self.quiet_clear_streak.saturating_add(1);
                if self.quiet_clear_streak >= LOCAL_BARGEIN_NOISY_LINE_CLEAR_FRAMES {
                    self.noisy_line = false;
                    self.quiet_clear_streak = 0;
                }
            } else {
                self.quiet_clear_streak = 0;
            }
        }
        if self.noisy_line {
            self.streak = 0;
            self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
            self.recent_speech_idx = 0;
            return false;
        }
        if vad_voiced && level >= threshold {
            self.recent_speech[self.recent_speech_idx % LOCAL_BARGEIN_STREAK_FRAMES] =
                is_voiced_speech_frame(pcm_16khz);
            self.recent_speech_idx += 1;
            self.streak += 1;
            if self.streak >= LOCAL_BARGEIN_STREAK_FRAMES {
                if self
                    .recent_speech
                    .iter()
                    .any(|&voiced_harmonic| voiced_harmonic)
                {
                    self.streak = 0;
                    self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
                    self.recent_speech_idx = 0;
                    return true;
                }
                // Keep a rolling 3-frame window across initial voiceless fricatives ("s-", "sh-")
                // so the following vowel triggers immediately on the next frame.
                self.streak = LOCAL_BARGEIN_STREAK_FRAMES - 1;
            }
        } else {
            self.streak = 0;
            self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
            self.recent_speech_idx = 0;
        }
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn maybe_pause_playback_locally(
    frame: &[u8],
    frame_dbfs: f32,
    vad_voiced: bool,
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
        local_barge_in.observe_caller_idle(frame, vad_voiced);
        return false;
    }
    if !reply_playing || reply.waits(conversation.is_muted()) {
        local_barge_in.observe_caller_idle(frame, vad_voiced);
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

#[cfg(test)]
mod local_barge_in_tests {
    use super::*;

    fn pcm_frame_at_dbfs(dbfs: f32) -> Vec<u8> {
        // Voiced harmonic speech waveform (160 Hz F0 + 320 Hz + 480 Hz) scaled to exact target RMS.
        let target_rms = 32767.0 * 10f32.powf(dbfs / 20.0);
        let scale = target_rms / 0.455_521_7;
        let sr = 16_000.0f32;
        let f0 = 160.0f32;
        (0..VAD_FRAME_BYTES / 2)
            .flat_map(|i| {
                let t = i as f32 / sr;
                let w = 2.0 * std::f32::consts::PI * f0 * t;
                let v = 0.55 * w.sin() + 0.30 * (2.0 * w).sin() + 0.15 * (3.0 * w).sin();
                ((v * scale).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes()
            })
            .collect()
    }

    fn pure_tone_frame_at_dbfs(freq_hz: f32, dbfs: f32) -> Vec<u8> {
        let amp = (32767.0 * 10f32.powf(dbfs / 20.0) * std::f32::consts::SQRT_2).min(32767.0);
        (0..VAD_FRAME_BYTES / 2)
            .flat_map(|i| {
                let w = 2.0 * std::f32::consts::PI * freq_hz * (i as f32 / 16_000.0);
                ((w.sin() * amp).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes()
            })
            .collect()
    }

    fn broadband_noise_frame_at_dbfs(dbfs: f32, seed: u64) -> Vec<u8> {
        let mut x = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut vals = [0.0f32; VAD_FRAME_BYTES / 2];
        let mut sq = 0.0f32;
        for slot in &mut vals {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let u = ((x >> 40) as f32 / ((1u64 << 24) as f32)) * 2.0 - 1.0;
            *slot = u;
            sq += u * u;
        }
        let cur_rms = (sq / vals.len() as f32).sqrt().max(1e-6);
        let target_rms = 32767.0 * 10f32.powf(dbfs / 20.0);
        let gain = target_rms / cur_rms;
        vals.into_iter()
            .flat_map(|v| ((v * gain).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes())
            .collect()
    }

    #[test]
    fn local_barge_in_holds_echo_window_adapts_noise_floor_and_stops_on_speech() {
        let mut gate = LocalBargeIn::default();
        let agent_peak = pcm_frame_at_dbfs(-10.0);
        let silence = pcm_frame_at_dbfs(-58.0);
        let echo_m22 = pcm_frame_at_dbfs(-22.0);
        let soft_mhm = pcm_frame_at_dbfs(-30.0);
        let quiet_caller = pcm_frame_at_dbfs(-26.0);
        let caller = pcm_frame_at_dbfs(-14.0);

        // 1. Loud agent syllable followed by a 160 ms pause with delayed -22 dBFS echo peaks
        // (matching -30 dBFS active-RMS echo) must never false-pause playback.
        gate.observe_outbound(&agent_peak);
        assert!(!gate.observe_caller(&silence, false));
        for _ in 0..8 {
            assert!(!gate.observe_caller(&echo_m22, true));
        }

        // 2. Soft "mhm" backchannel / quiet voice below -24 dBFS must not locally pause playback
        // AND must not poison the room noise floor into disabling local barge-in.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();
        for _ in 0..50 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&quiet_caller, true));
        }
        assert!(
            !gate.is_noisy_line(),
            "quiet caller's own voiced speech must not poison the ambient room noise floor"
        );
        for _ in 0..10 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&soft_mhm, true));
        }

        // 3. Demo-room background talk (-26 dBFS) stays silent on its own, while a closer
        // caller speaking at -14 dBFS peaks breaks through cleanly; continuous -12 dBFS roar
        // (row 1845 choppy 8-on/3-off) disables local pause completely.
        gate.reset_all();
        let demo_room = pcm_frame_at_dbfs(-26.0);
        let close_caller = pcm_frame_at_dbfs(-14.0);
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true);
        }
        gate.reset();
        assert!(!gate.is_noisy_line());
        for _ in 0..20 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&demo_room, true));
        }
        let mut demo_triggered_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
            if gate.observe_caller(&close_caller, true) {
                demo_triggered_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(demo_triggered_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 3b. In a loud -26 dBFS demo room (onset -18 dBFS, continuation -20.0 dBFS):
        // a steady -19 dBFS background swell must never start a streak, while a close caller who
        // clears onset (-17 dBFS), dips briefly to -19.5 dBFS on frame 2, and returns to -17.5 dBFS
        // triggers on frame 3 without echo or -24 dBFS relaxation; a deeper -21 dBFS dip resets streak.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true);
        }
        gate.reset();
        let bg_swell = pcm_frame_at_dbfs(-19.0);
        for _ in 0..10 {
            gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
            assert!(
                !gate.observe_caller(&bg_swell, true),
                "background swell below p90 + 8 dB must not start a streak"
            );
        }
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(!gate.observe_caller(&pcm_frame_at_dbfs(-17.0), true));
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(!gate.observe_caller(&pcm_frame_at_dbfs(-21.0), true));
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(
            !gate.observe_caller(&pcm_frame_at_dbfs(-17.5), true),
            "dip deeper than 2.0 dB hysteresis must reset the streak"
        );
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(!gate.observe_caller(&pcm_frame_at_dbfs(-19.5), true));
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(
            gate.observe_caller(&pcm_frame_at_dbfs(-17.5), true),
            "caller clearing onset must survive a 2.0 dB intra-syllable dip on frame 2"
        );

        gate.reset_all();
        let loud_roar = pcm_frame_at_dbfs(-16.0);
        for _ in 0..5 {
            for _ in 0..8 {
                gate.observe_caller_idle(&loud_roar, true);
            }
            for _ in 0..3 {
                gate.observe_caller_idle(&silence, false);
            }
        }
        gate.reset();
        assert!(gate.is_noisy_line());
        for _ in 0..40 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&loud_roar, true));
        }
        assert!(gate.is_noisy_line());

        // 4. After a normal caller turn followed by 600 ms (30 frames) of silence, reset()
        // re-enables local pause and sustained -18 dBFS caller speech triggers on frame 3.
        gate.reset_all();
        for _ in 0..60 {
            gate.observe_caller_idle(&caller, true);
        }
        for _ in 0..30 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();
        assert!(!gate.is_noisy_line());
        let mut triggered_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
            if gate.observe_caller(&caller, true) {
                triggered_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(triggered_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 5. LocalPause counts 550 ms from the END of caller speech, capped at 2.0 s total.
        let t0 = Instant::now();
        let mut pause = LocalPause::start(t0, -58.0);
        let normal_rtt = std::time::Duration::from_millis(300);
        assert!(!pause.should_resume(t0 + std::time::Duration::from_millis(500), normal_rtt));
        pause.note_voiced(t0 + std::time::Duration::from_millis(400));
        assert!(!pause.should_resume(t0 + std::time::Duration::from_millis(900), normal_rtt));
        assert!(pause.should_resume(t0 + std::time::Duration::from_millis(950), normal_rtt));
        pause.note_voiced(t0 + std::time::Duration::from_millis(1_900));
        assert!(
            pause.should_resume(t0 + std::time::Duration::from_millis(2_000), normal_rtt),
            "firm 2.0 s upper cap must resume even if continuous sound refreshes last_voiced"
        );
    }

    #[test]
    fn pending_backchannel_uses_heard_voice_span_and_measured_rtt_safety_end() {
        let ms = std::time::Duration::from_millis;

        // 1. CallRttTracker measures this call's RTT across fast, medium, and slow networks.
        for rtt_ms in [200u64, 400, 600, 1_000] {
            let mut tracker = CallRttTracker::default();
            let t0 = Instant::now();
            tracker.observe_speech_stopped(t0 + SERVER_VAD_SILENCE + ms(rtt_ms), Some(t0));
            assert_eq!(tracker.current(), ms(rtt_ms));

            // 360 ms heard "Mm." (18 frames) MUST stay held while waiting for speech_stopped at
            // 360 + 200 + rtt_ms, then resume once confirmed and quiet.
            let mut pb = PendingBackchannel::start(
                t0,
                Some(t0),
                Some(t0 + ms(360)),
                18,
                -58.0,
                tracker.current(),
            );
            assert!(pb.speech_within_backchannel_limit());
            let stop_at = t0 + ms(360) + SERVER_VAD_SILENCE + ms(rtt_ms);
            assert_eq!(
                pb.decide(stop_at, true),
                BackchannelDecision::Hold,
                "rtt={rtt_ms}: 360 ms heard 'Mm.' must still be held when speech_stopped arrives"
            );

            // Wall-clock safety end scales dynamically with measured_rtt (span + 200 + rtt + margin),
            // NOT a fixed 1300 ms cap.
            let past_safety =
                t0 + ms(360) + SERVER_VAD_SILENCE + ms(rtt_ms) + BACKCHANNEL_RTT_MARGIN + ms(10);
            assert_eq!(
                pb.decide(past_safety, true),
                BackchannelDecision::ConfirmInterrupt,
                "rtt={rtt_ms}: open turn past measured-RTT safety end must confirm interrupt"
            );

            pb.speech_stopped = Some(stop_at);
            pb.confirmed_backchannel = true;
            assert_eq!(
                pb.decide(stop_at + BACKCHANNEL_POST_SERVICE_STOP, false),
                BackchannelDecision::Resume,
                "rtt={rtt_ms}: confirmed 360 ms 'Mm.' must resume cleanly"
            );
        }

        // 2. Real interruption (> 750 ms heard locally) confirms immediately regardless of slow RTT.
        let t0 = Instant::now();
        let mut long_pb =
            PendingBackchannel::start(t0, Some(t0), Some(t0 + ms(740)), 37, -58.0, ms(1_000));
        assert_eq!(
            long_pb.decide(t0 + ms(740), true),
            BackchannelDecision::Hold
        );
        long_pb.note_voiced(t0 + ms(760));
        assert_eq!(
            long_pb.decide(t0 + ms(760), true),
            BackchannelDecision::ConfirmInterrupt,
            "heard voice span > 750 ms must confirm interrupt immediately even on a 1000 ms RTT link"
        );

        // 3. In a loud -26 dBFS room, -26 dBFS background talk does not extend foreground voice span,
        // while -18 dBFS foreground caller speech does.
        let loud_pb =
            PendingBackchannel::start(t0, Some(t0), Some(t0 + ms(200)), 10, -26.0, ms(400));
        assert!(!loud_pb.is_foreground_voiced(true, -26.0));
        assert!(loud_pb.is_foreground_voiced(true, -18.0));
    }

    #[test]
    fn quiet_reset_keeps_fast_stop_active_and_still_learns_new_noise() {
        let mut gate = LocalBargeIn::default();
        let silence = pcm_frame_at_dbfs(-58.0);
        let agent = pcm_frame_at_dbfs(-16.0);
        let caller = pcm_frame_at_dbfs(-14.0);
        let new_cafe = pcm_frame_at_dbfs(-24.0);
        let new_roar = pcm_frame_at_dbfs(-16.0);

        // 1. Quiet 1.0 s idle -> reset() -> 0.5 s quiet playback -> normal caller cuts in.
        // Fast stop MUST trigger on frame 3 and must NOT mark the caller's own voice as noisy_line.
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();
        for _ in 0..25 {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&silence, false));
        }
        let mut triggered_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&caller, true) {
                triggered_at = Some(frame_no);
                break;
            }
        }
        assert!(
            !gate.is_noisy_line(),
            "caller's own 3-frame cut-in after quiet reset must not flip noisy_line"
        );
        assert_eq!(
            triggered_at,
            Some(LOCAL_BARGEIN_STREAK_FRAMES),
            "fast stop must stay active in quiet room after 500 ms quiet reset"
        );

        // 2. A genuinely new noise starting after a quiet reset MUST still be learned within ~500 ms
        // (200 ms onset lag + 300 ms p90 fill = 25 frames).
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();
        for _ in 0..30 {
            gate.observe_outbound(&agent);
            let _ = gate.observe_caller(&new_cafe, true);
        }
        assert!(
            gate.caller_noise_floor_dbfs() >= -25.0,
            "new -24 dBFS ambient noise after quiet reset must be learned (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
        // Once learned, continued -24 dBFS noise stays well below p90 + 8 dB and stops triggering.
        for _ in 0..20 {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&new_cafe, true));
        }
        // Continuous -16 dBFS roar after a quiet reset must still disable local stop via is_noisy_line.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();
        for _ in 0..30 {
            gate.observe_outbound(&agent);
            let _ = gate.observe_caller(&new_roar, true);
        }
        assert!(
            gate.is_noisy_line(),
            "continuous -16 dBFS roar after quiet reset must still flip noisy_line"
        );
    }

    #[test]
    fn demo_room_onset_ramp_does_not_poison_floor_p90() {
        // Reproduces the exact demo_bgtalk -26 dBFS miss cause: a populated room tail around
        // -24 dBFS followed by a caller's gradual 100 ms onset ramp (-23 -> -18 dBFS) before
        // reaching their -15 dBFS vowel peak. Without the 200 ms floor lag, those 5 ramp frames
        // immediately shifted p90 upward by +2..+3 dB and blocked the -15 dBFS vowel peak.
        let mut gate = LocalBargeIn::default();
        let agent = pcm_frame_at_dbfs(-16.0);
        for i in 0..150 {
            let bg_db = if i % 10 == 0 { -23.5 } else { -26.5 };
            gate.observe_caller_idle(&pcm_frame_at_dbfs(bg_db), true);
        }
        gate.reset();
        let floor_before = gate.caller_noise_floor_dbfs();
        assert!(floor_before <= -23.0, "room p90={floor_before}");

        // 5 frames (100 ms) of gradual caller ramp-up below p90 + 8 dB, then 3 vowel peak frames at -14.5 dBFS.
        for ramp_db in [-23.0, -22.0, -21.0, -19.5, -18.5] {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&pcm_frame_at_dbfs(ramp_db), true));
        }
        let mut triggered_on = None;
        for step in 1..=4 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&pcm_frame_at_dbfs(-14.5), true) {
                triggered_on = Some(step);
                break;
            }
        }
        assert_eq!(
            triggered_on,
            Some(LOCAL_BARGEIN_STREAK_FRAMES),
            "caller ramp-up must not poison p90 ahead of the -14.5 dBFS vowel peak"
        );
    }

    #[test]
    fn traffic_engine_roar_car_horns_and_street_lulls_do_not_false_pause() {
        let mut gate = LocalBargeIn::default();
        let agent = pcm_frame_at_dbfs(-16.0);
        let silence = pcm_frame_at_dbfs(-58.0);
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();

        // 1. Broadband aperiodic engine roar at -16 dBFS must not trigger local pause.
        for idx in 0..20u64 {
            gate.observe_outbound(&agent);
            let engine = broadband_noise_frame_at_dbfs(-16.0, idx + 1);
            assert!(
                !gate.observe_caller(&engine, true),
                "broadband engine roar must not trigger voiced local barge-in"
            );
        }

        // 2. High-frequency (2350 Hz) and mid-band (1000 Hz) pure-tone car horns must not trigger.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false);
        }
        gate.reset();
        for freq in [2350.0f32, 1000.0f32] {
            let horn = pure_tone_frame_at_dbfs(freq, -15.0);
            for _ in 0..10 {
                gate.observe_outbound(&agent);
                assert!(
                    !gate.observe_caller(&horn, true),
                    "pure-tone {freq} Hz car horn must not trigger local barge-in"
                );
            }
        }

        // 3. Passing-car -24 dBFS street burst followed by a 4.0 s lull (-45 dBFS) must retain
        // memory of the street floor across the lull (8.0 s window) so a -20 dBFS follow-up does
        // not look like +25 dB over a quiet room.
        gate.reset_all();
        let passing_car = pcm_frame_at_dbfs(-24.0);
        let street_lull = pcm_frame_at_dbfs(-45.0);
        for _ in 0..60 {
            gate.observe_caller_idle(&passing_car, true);
        }
        gate.reset();
        for _ in 0..200 {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&street_lull, false));
        }
        assert!(
            gate.caller_noise_floor_dbfs() >= -25.0,
            "8 s ambient window must remember -24 dBFS passing traffic across a 4 s street lull (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
    }
}
