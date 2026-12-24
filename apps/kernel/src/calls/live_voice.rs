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
use crate::voice_capabilities::{
    DuplexAction, DuplexMark, DuplexSessionManager, StartDuplexSessionRequest,
};

use super::agent_call::{AgentConversation, LIVE_VOICE_CALL_RULES};
use super::agent_loop::CallAudioSink;
use super::alsa_bridge::CallAudioCapture;
use super::bridge::DEFAULT_CALL_SAMPLE_RATE_HZ;
use super::context::CallContext;
use super::playback_pacer::{call_audio_verbose_enabled, PlaybackPacer};
use super::resampler::{Pcm16Resampler, TelephonyHighPass};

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
/// How long a new live voice has to start its opening line. A voice that cannot talk (no credit, a refused key, a
/// service error) fails within it, before the call depends on it.
const OPENING_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Default retry backoffs when Live Voice fails transiently on call start.
pub(crate) fn default_start_retry_backoffs() -> Vec<std::time::Duration> {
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
}

/// What the live voice of one call is told before it says anything.
pub struct LiveVoiceBrief<'a> {
    pub greeting: &'a str,
    pub incoming: bool,
    pub instruction: &'a str,
    pub context: &'a CallContext,
    /// Optional person-editable call-agent additions composed after Chariox's default rules (row 1281).
    pub system_prompt_additions: Option<&'a str>,
}

/// Sanitizes the supervising agent's call instruction before sending it to a live speech-to-speech
/// voice model so internal routing preambles (`Agent agent-<id> asks you to call <number>:`), raw
/// agent IDs, raw phone numbers, and post-call summary requests are never spoken aloud to the caller.
pub(crate) fn sanitize_live_voice_instruction(raw: &str) -> String {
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
    let additions =
        super::system_prompt::compose_live_voice_prompt_additions(brief.system_prompt_additions);
    format!(
        "You are the voice of an automated assistant on a phone call. {side} {party} Start with exactly: \"{}\"\n\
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
        greeting,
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
    actions: broadcast::Receiver<DuplexAction>,
}

impl LiveVoiceKit {
    pub async fn connect(
        &self,
        conversation: &Arc<AgentConversation>,
        owner_id: &str,
        provider_id: &str,
        voice: Option<String>,
        brief: &LiveVoiceBrief<'_>,
    ) -> Result<LiveCall, DaemonError> {
        let started = self
            .sessions
            .start_session(StartDuplexSessionRequest {
                owner_id: owner_id.to_owned(),
                provider_id: provider_id.to_owned(),
                room_session_id: conversation.session_id.clone(),
                agent_id: conversation.agent_id.clone(),
                voice,
                instructions: Some(live_voice_instructions(brief)),
                vault: self.vault.clone(),
                invoker: Arc::new(AskTheCallAgent(Arc::clone(conversation))),
            })
            .await?;
        Ok(LiveCall {
            sessions: Arc::clone(&self.sessions),
            owner_id: owner_id.to_owned(),
            session_id: started.summary.session_id,
            input_rate_hz: started.summary.input_sample_rate_hz,
            provider_id: provider_id.to_owned(),
            stand_in: started.summary.endpoint_overridden,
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

/// How a call's live voice stopped.
pub enum LiveEnd {
    /// The call or the agent's part of it ended, or the call's audio did.
    Ended,
    /// The voice service failed: the call goes on in the cascade on the same capture.
    Failed {
        reason: String,
        capture: Box<dyn CallAudioCapture>,
        /// Some of the voice's audio reached the line: the caller heard it talk.
        spoke: bool,
    },
}

/// Runs the call on an opened live voice ([`LiveCall::open`]) until the conversation ends, the call's audio ends or
/// the voice fails.
pub async fn run_live_voice(
    conversation: Arc<AgentConversation>,
    mut live: LiveCall,
    capture: Box<dyn CallAudioCapture>,
    sink: Arc<dyn CallAudioSink>,
    deadline: tokio::time::Instant,
) -> LiveEnd {
    let stop_reading = Arc::new(AtomicBool::new(false));
    let (frame_tx, mut frame_rx) = mpsc::channel(CAPTURE_CHANNEL_CAPACITY);
    let reader = {
        let stop_reading = Arc::clone(&stop_reading);
        std::thread::Builder::new()
            .name(format!("call-live-capture-{}", conversation.call_id))
            .spawn(move || read_capture(capture, stop_reading, frame_tx))
    };
    let reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            crate::logging::warn_with_fields(
                "calls.voice",
                "the live voice's capture could not start",
                serde_json::json!({ "call_id": conversation.call_id, "error": error.to_string() }),
            );
            let _ = live
                .sessions
                .stop_session(&live.owner_id, &live.session_id)
                .await;
            return LiveEnd::Ended;
        }
    };

    let mut outbound: VecDeque<u8> = VecDeque::new();
    let mut pacer = PlaybackPacer::new();
    let audio_verbose = call_audio_verbose_enabled();
    let mut verbose_tick_counter: u64 = 0;
    let mut last_downlink_in_hz: u32 = DEFAULT_CALL_SAMPLE_RATE_HZ;
    let mut uplink_resampler = Pcm16Resampler::new(DEFAULT_CALL_SAMPLE_RATE_HZ, live.input_rate_hz);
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
    schedule_warm_sink(&mut warm_task, &sink);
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
    // The opening line is under way: `open` asked for it.
    let mut response_active = true;
    let mut reply = ReplyProgress::default();
    let mut spoke = false;
    // A reply on the line that has not finished playing: a caller who starts now interrupts it.
    let mut reply_playing = false;
    // The voice owns the turn: the agent's guidance never cuts off a reply or adds a second answer to one caller turn.
    let mut held: Option<String> = None;
    let mut caller_voiced_at: Option<Instant> = None;
    // The phone's own ear for words: it follows the noise of the line.
    let mut caller_voice = BargeInDetector::for_phone_call();
    // The service's own view: the caller's turn is open from its speech start until it ends the turn or answers.
    let mut caller_turn_open = false;
    let mut line_quiet_since = Instant::now();
    let mut tick = tokio::time::interval(FRAME_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
                let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                conversation.time(|timer| timer.caller_frame(voiced, Instant::now()));
                // Not every service says that the caller speaks again after a finished reply.
                caller_voice.feed_pcm(&frame);
                reply.caller_frame(
                    caller_voice.voiced_frame(),
                    caller_turn_open && (voiced || caller_voice.voiced_frame()),
                    response_active,
                    conversation.is_muted(),
                );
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
                if let Some(text) = conversation.take_speech() {
                    held = Some(match held.take() {
                        Some(earlier) => format!("{earlier} {text}"),
                        None => text,
                    });
                }
                let caller_speaking =
                    caller_turn_open || caller_voiced_at.is_some_and(|at| at.elapsed() < CALLER_HANGOVER);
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
                if !outbound.is_empty() {
                    if !write_due_playback(
                        &mut outbound,
                        &mut pacer,
                        sink.as_ref(),
                        &conversation,
                        &mut spoke,
                        &mut reply,
                        &mut reply_playing,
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
                    if !reply.begun && outbound.len() >= VAD_FRAME_BYTES {
                        if !write_due_playback(
                            &mut outbound,
                            &mut pacer,
                            sink.as_ref(),
                            &conversation,
                            &mut spoke,
                            &mut reply,
                            &mut reply_playing,
                            audio_verbose,
                            &mut verbose_tick_counter,
                            last_downlink_in_hz,
                        ) {
                            break 'voice None;
                        }
                    }
                }
                Ok(DuplexAction::StopPlayback) => {
                    // The service stops its reply whenever the caller starts; it is an interruption only when the
                    // caller talked over a reply that was still playing, not over one that waits for the unmute.
                    let muted = conversation.is_muted();
                    let waiting = reply.waits_finished(outbound.len(), response_active, muted);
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
                    if was_playing {
                        let _ = sink.stop_playback();
                    } else {
                        let _ = sink.reset_finished_playback();
                    }
                    schedule_warm_sink(&mut warm_task, &sink);
                    response_active = false;
                    reply_playing = false;
                }
                Ok(DuplexAction::Transcript { role, text }) => {
                    if role.eq_ignore_ascii_case("user") {
                        conversation.caller_said_live(text);
                        if reply.outdated_by_words(response_active) {
                            outbound.truncate(reply.earlier);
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
                            caller_turn_open = true;
                            conversation.time(|timer| timer.caller_started());
                            conversation.set_speaking(talks || held.is_some(), Some(true));
                        }
                        DuplexMark::CallerSpeechStopped => {
                            caller_turn_open = false;
                            conversation.time(|timer| timer.endpoint(now));
                            conversation.set_speaking(talks || held.is_some(), Some(false));
                        }
                        DuplexMark::CallerWords => {
                            if reply.outdated_by_words(response_active) {
                                outbound.truncate(reply.earlier);
                            }
                        }
                        DuplexMark::ResponseStarted => {
                            // An answer means the caller's turn is over, also for a service that never marks its end.
                            caller_turn_open = false;
                            response_active = true;
                            reply.started(outbound.len());
                            if outbound.is_empty() {
                                pacer.reset_burst();
                            }
                        }
                        DuplexMark::ResponseFinished => {
                            response_active = false;
                            reply.finished(conversation.is_muted());
                            if let Some(resampler) = downlink_resampler.as_mut() {
                                let mut tail = resampler.flush();
                                outbound_hpf.process_in_place(&mut tail);
                                outbound.extend(tail);
                                resampler.reset();
                            }
                            outbound_hpf.reset();
                        }
                    }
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
    stop_reading.store(true, Ordering::Release);
    drop(frame_rx);
    let capture = tokio::task::spawn_blocking(move || reader.join().ok())
        .await
        .ok()
        .flatten();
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
                spoke,
            }
        }
        (_, Some(mut capture)) => {
            let _ = capture.stop_capture();
            LiveEnd::Ended
        }
        (_, None) => LiveEnd::Ended,
    }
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
pub(super) const DOUBT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long after the unmute an answer in doubt makes room for a caller who goes on talking. A service that recognises
/// the words only at the end of the caller's turn cannot tell earlier that they made the answer outdated.
pub(super) const OPEN_TURN: std::time::Duration = std::time::Duration::from_secs(6);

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
pub(super) fn reason(error: &DaemonError) -> String {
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
pub(super) fn is_retryable_start_error(reason: &str) -> bool {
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
pub(super) fn fallback_on_start_note(reason: &str) -> String {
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
pub(super) fn fallback_mid_call_note(reason: &str) -> String {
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
