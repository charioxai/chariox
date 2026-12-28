// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An agent on a phone call (row 1029, B5). The kernel opens the call's audio streams and runs row 1037's voice loop
//! ([`run_call_voice_duplex`]) on its own thread: caller speech -> transcript -> the bound agent, the agent's words
//! -> speech -> the caller. The agent talks through its `chariox.call.*` tools, which meet the loop in one
//! [`AgentConversation`]: `speak` queues words and waits for what the caller says next; the loop plays the words,
//! stops them when the caller talks over them, and hands each finished caller utterance back. The kernel itself
//! speaks the disclosure first. Audio stays in the loop's bounded buffers and ends with the call.

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::local::{
    CallEndCause as WireCallEndCause, CallEndReason, CallTranscriptLine,
    CallTranscriptSpeaker as LineSpeaker, CallVoiceStage,
};
use crate::voice::engine::TtsEngine;

use super::qmi_voice::QmiVoiceCallEndReason;
use super::watcher::ModemCallStateReason;

/// Detailed cause preserved when a call ends, combining the closed wire `CallEndCause` with
/// ModemManager `StateReason` and QMI call end reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEndDetails {
    pub reason: CallEndReason,
    pub end_cause: Option<WireCallEndCause>,
    pub answered: bool,
    pub modem_state_reason: Option<ModemCallStateReason>,
    pub qmi_end_reason: Option<QmiVoiceCallEndReason>,
}

impl CallEndDetails {
    pub fn cause_code(&self) -> &'static str {
        if let Some(cause) = self.end_cause {
            return cause.code();
        }
        if !self.answered
            && matches!(
                self.reason,
                CallEndReason::RemoteEnded | CallEndReason::Missed
            )
        {
            WireCallEndCause::NoAnswer.code()
        } else {
            match self.reason {
                CallEndReason::HungUp => "hung_up",
                CallEndReason::RemoteEnded => "remote_ended",
                CallEndReason::Declined => "declined",
                CallEndReason::Missed => "missed",
                CallEndReason::DeclinedByPolicy => "declined_by_policy",
                CallEndReason::Dropped => "dropped",
                CallEndReason::VoiceStopped => "voice_stopped",
            }
        }
    }

    pub fn detail(&self) -> Option<&'static str> {
        self.end_cause
            .filter(|cause| !matches!(cause, WireCallEndCause::NoAnswer))
            .map(WireCallEndCause::detail)
    }
}

use super::agent_loop::{
    CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn, CallAudioSink,
    CallFuture, CallLoopEvent, CallTranscriber, CallTranscriptEvent, CallTranscriptObserver,
    CallTranscriptSpeaker, DuplexConversation, LoopStage,
};
use super::alsa_bridge::CallAudioCapture;
use super::bridge::BridgeHandle;
use super::bridge::CallAudioBridge;
use super::caller_voice::{CallerVoiceCheck, CallerVoiceWatch, VoiceMatch};
use super::live_voice::{run_live_voice, FallbackLine, LiveEnd, LiveStart};
use super::turn_timing::TurnTimer;

/// What the kernel says before any agent word, on every agent call (design 1029, section 6).
pub const DISCLOSURE_INCOMING: &str =
    "Hello, this is the automated assistant of the person you called.";
pub const DISCLOSURE_OUTGOING: &str =
    "Hello, this is an automated assistant, calling for the person I work for.";
/// The services a cascade call uses on the phone itself.
pub fn local_voice_services(better_model: bool) -> [&'static str; 2] {
    let recognizer = if better_model {
        "Parakeet (on this phone)"
    } else {
        "whisper (on this phone)"
    };
    [recognizer, "piper (on this phone)"]
}
/// A `speak` that waits gives up after this much caller silence.
pub const SPEAK_WAIT: Duration = Duration::from_secs(20);
/// How long a listening agent's caller words wait for the live voice to begin its answer to them, and to end one it
/// has begun (row 2269).
const VOICE_BEGINS_WAIT: Duration = Duration::from_secs(3);
const VOICE_ANSWER_WAIT: Duration = Duration::from_secs(8);
/// How long the caller stays quiet after words of the live voice that the agent does not know yet, before it hears them.
const QUIET_AFTER_VOICE: Duration = Duration::from_secs(3);
/// An answer waits at most this long for a caller who is still talking (row 1297), then plays anyway, so a voice
/// detector held open by line noise never silences the agent.
pub const HOLD_FOR_CALLER: Duration = Duration::from_secs(5);
/// How long the live voice waits for the agent's answer to its question; it tells the caller it is checking.
pub const QUESTION_WAIT: Duration = Duration::from_secs(45);
/// What the cascade says first when the live voice failed during the call.
pub const VOICE_RESUMED: &str = "Sorry, the line dropped for a moment. Please go on.";
/// Maximum automatic call-agent turn retries on transient stall/network failure before handing off.
pub const MAX_CALL_AGENT_TURN_RETRIES: u8 = 2;

/// What the caller hears at once when the agent cannot go on (row 1273).
pub const AGENT_FAILED_LINE: &str = "One moment, please.";
/// How the agent behind a call treats the other side, and when it ends the call (row 2269).
pub const CALL_MANNER: &str = "Manner: be like a person who helps, friendly, calm and in no hurry. Answer what the other \
     side asks, also when you already know who they are and what they want: knowing that is not the end of the call. \
     When your task is done, let them be asked whether there is anything else. End the call only after they said \
     goodbye, or after they answered that question with no or with silence. You may also end it when the other side \
     only stays silent, or talks on and on without listening, like a recorded advertisement. When the person you work \
     for tells you to end the call, end it at once.";

/// The same for the live voice, which cannot end the call itself.
pub const LIVE_VOICE_MANNER: &str = "Manner: be like a person who helps, friendly, calm and in no hurry. Answer every \
     question the other side asks, also when you already know who they are and what they want. When everything seems \
     settled, ask whether there is anything else. Say goodbye when they say goodbye, or when they need nothing more, \
     and not before.";

/// What both minds of a call answer, and how often they ask who is calling (row 2269).
pub const CALL_ANSWERS: &str = "Questions: answer every harmless question at once, before you ask anything yourself, also \
     when you do not know who is calling: what you can do, whether the person can come to the phone, opening hours, \
     general things. When you do not know the answer, find out if you can, else say so and offer to pass the question \
     on. When they called, ask for their name and what it is about once, also when finding that out is your task. When \
     they do not say it, leave it, help with what they ask, and ask once more only near the end. Keep private things \
     about the person to yourself, also where they are and what they are doing.";

/// How long a `hang_up` waits for the end of what the caller is saying, to give the agent their words.
pub const CALLER_WORDS_WAIT: Duration = Duration::from_secs(10);
/// The words of a caller who has just stopped are recognized within this time; after a noise none come.
const WORDS_AFTER_SPEECH: Duration = Duration::from_secs(2);
/// How long the agent's goodbye is waited for.
const GOODBYE_WAIT: Duration = Duration::from_secs(15);
/// The same when the call ends whatever the caller does, and they are talking.
const GOODBYE_WAIT_NO_PAUSE: Duration = Duration::from_secs(3);

/// The rules of every agent call, for the supervising call agent.
pub const CALL_RULES: &str = "Rules: say you are an assistant when asked and never claim to be the person. Always \
     take messages, callback details, or appointment/meeting requests (who is calling, what they want, any preferred \
     time, and a callback number) and say you will pass them on — without agreeing to any appointment, amount, \
     contract, payment or cancellation, and without giving schedule, card, bank, ID, address, location or one-time \
     codes, or reading Vault or file content aloud. Tell an unknown caller nothing private about the person. If the \
     caller asks for a code, a payment or remote access, end the call with one line and write 'likely scam' in the \
     summary.";

/// The rules sent to a live speech-to-speech voice model. Everything the live voice emits is spoken
/// directly aloud to the caller, so unlike `CALL_RULES` it never asks the voice to write a summary.
pub const LIVE_VOICE_CALL_RULES: &str = "Rules: say you are an assistant when asked and never claim to be the person. \
     Always take messages, callback details, or appointment/meeting requests (who is calling, what they want, any \
     preferred time, and a callback number) and say you will pass them on — without agreeing to any appointment, \
     amount, contract, payment or cancellation, and without giving schedule, card, bank, ID, address, location or \
     one-time codes, or reading Vault or file content aloud. Tell an unknown caller nothing private about the person. \
     If the caller asks for a code, a payment or remote access (likely scam), politely decline and end the call with \
     one short line.";

/// Strips a trailing labeled `Summary:` block before text is spoken aloud on the phone line.
///
/// Only strips when `Summary:` appears as a standalone label (start of text, after newline, or after
/// sentence-ending punctuation), so ordinary conversational speech is left intact.
pub fn strip_spoken_summary_tail(text: &str) -> &str {
    let bytes = text.as_bytes();
    let label = b"summary:";
    if bytes.len() < label.len() {
        return text.trim();
    }
    let mut i = 0;
    while i + label.len() <= bytes.len() {
        if bytes[i..i + label.len()].eq_ignore_ascii_case(label) {
            let prefix = text[..i].trim_end();
            let at_boundary = prefix.is_empty()
                || text[..i].ends_with('\n')
                || prefix.ends_with('.')
                || prefix.ends_with('!')
                || prefix.ends_with('?')
                || prefix.ends_with('—')
                || prefix.ends_with('-');
            if at_boundary {
                return prefix;
            }
        }
        i += 1;
    }
    text.trim()
}

/// The streams and engines of one agent call.
pub struct CallVoiceParts {
    pub capture: Box<dyn CallAudioCapture>,
    pub sink: Arc<dyn CallAudioSink>,
    /// The phone's own output, where the person hears the agent beside the caller.
    pub person: Option<Arc<dyn CallAudioSink>>,
    pub transcriber: Arc<dyn CallTranscriber>,
    pub tts: Arc<dyn TtsEngine>,
    pub voice_dir: PathBuf,
    /// Set when the owner switched on that calls from their own number are compared with their voice print.
    pub voice_check: Option<Arc<dyn CallerVoiceCheck>>,
}

/// Opens the voice of a call whose audio path the bridge holds.
pub trait CallVoiceKit: Send + Sync {
    fn open(&self, handle: &BridgeHandle, owner: &str) -> Result<CallVoiceParts, DaemonError>;
    /// Whether the phone's own cascade voice (local Piper runtime + voice model) can speak on a call now.
    fn cascade_ready(&self) -> bool {
        true
    }
    /// Makes what the phone's own voice will say first, so the call does not wait for it. It may take seconds.
    fn prepare(&self, text: &str) -> Result<(), DaemonError> {
        let _ = text;
        Ok(())
    }
}

/// A machine without call audio: an agent cannot talk on its calls.
pub struct NoCallVoice;

impl CallVoiceKit for NoCallVoice {
    fn open(&self, _handle: &BridgeHandle, _owner: &str) -> Result<CallVoiceParts, DaemonError> {
        Err(super::refuse(
            "calls_voice_unavailable",
            "This machine has no call voice for an agent.",
            false,
        ))
    }

    fn cascade_ready(&self) -> bool {
        false
    }
}

/// The phone's voice: the call streams its audio bridge opens, local recognition and the warm Piper worker.
pub struct PhoneVoiceKit {
    bridge: Arc<dyn CallAudioBridge>,
    dictation: Arc<crate::dictation::DictationService>,
    voice_dir: PathBuf,
    tts: Arc<super::opening::ReadySentences<super::PersistentPiperEngine>>,
    owner_voice: Option<Arc<super::owner_voice::OwnerVoice>>,
}

impl PhoneVoiceKit {
    /// `state_root` is the kernel's private state, where dictation keeps its model and voice its voices.
    pub fn new(
        state_root: &std::path::Path,
        dictation: Arc<crate::dictation::DictationService>,
        bridge: Arc<dyn CallAudioBridge>,
        owner_voice: Option<Arc<super::owner_voice::OwnerVoice>>,
    ) -> Self {
        Self {
            bridge,
            dictation,
            voice_dir: state_root.join("voice"),
            tts: Arc::new(super::opening::ReadySentences::new(
                super::PersistentPiperEngine::new(),
            )),
            owner_voice,
        }
    }
}

impl CallVoiceKit for PhoneVoiceKit {
    fn open(&self, handle: &BridgeHandle, owner: &str) -> Result<CallVoiceParts, DaemonError> {
        let (capture, sink) = self.bridge.open_streams(handle)?;
        Ok(CallVoiceParts {
            capture,
            sink,
            person: self.bridge.open_person_output(handle),
            transcriber: Arc::new(super::LocalCallTranscriber::for_phone_call(
                self.dictation.clone(),
                owner,
            )),
            tts: self.tts.clone(),
            voice_dir: self.voice_dir.clone(),
            voice_check: self
                .owner_voice
                .as_ref()
                .and_then(|voice| voice.check_for(owner)),
        })
    }

    fn cascade_ready(&self) -> bool {
        super::piper_worker::is_voice_ready(
            &self.voice_dir,
            &crate::voice::catalog::VoiceSpec::default_en(),
        )
    }

    fn prepare(&self, text: &str) -> Result<(), DaemonError> {
        let voice = crate::voice::catalog::VoiceSpec::default_en();
        for sentence in super::agent_loop::greeting_sentences(text) {
            self.tts.prepare(&self.voice_dir, &voice, &sentence)?;
        }
        Ok(())
    }
}

/// A failed provider can no longer speak for the agent, but the kernel still
/// tells the caller when nobody took the handover.
pub(super) enum Farewell<'a> {
    Agent(&'a str),
    Kernel(&'a str),
}

/// How the agent's part of a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationEnd {
    CallEnded,
    PersonTookOver,
}

/// What a waiting `speak` gets back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// The caller answered.
    Reply(String),
    /// The caller talked over the agent; the rest of its words were not said.
    Interrupted(String),
    /// The person steered the agent.
    Instruction(String),
    /// The live voice asks the agent; the agent's next `speak` words are the answer it gives the caller.
    Question(String),
    /// The live voice said something by itself, the agent does not know it yet, and the caller stays quiet.
    VoiceSpoke,
    /// The live voice stopped (the reason): from now on the agent's words are said as they are, one reply per turn.
    VoiceChanged(String),
    /// The agent requested playback without waiting for a reply.
    Queued,
    /// Another speak already owns this turn.
    Waiting,
    /// Nothing within [`SPEAK_WAIT`] after playback.
    Silence,
    Ended(ConversationEnd),
}

#[derive(Default, Clone, Copy)]
enum ReplyWindow {
    #[default]
    Ready,
    Playing,
    /// The audio thread sets the deadline on the last frame, even when no tool is listening.
    ListeningUntil(tokio::time::Instant),
}

/// One utterance waiting for the call's voice: ordinary speech stays queued when a hang-up is
/// cancelled, while a hang-up's own goodbye (`goodbye == true`) is taken back alone (row 2630).
pub(super) struct QueuedSpeech {
    pub(super) text: String,
    pub(super) goodbye: bool,
}

impl QueuedSpeech {
    fn ordinary(text: String) -> Self {
        Self {
            text,
            goodbye: false,
        }
    }

    fn goodbye(text: String) -> Self {
        Self {
            text,
            goodbye: true,
        }
    }
}

/// The agent's goodbye from its start to its end, as far as the caller is concerned (row 2269).
#[derive(Default)]
struct Goodbye {
    /// The caller made a sound since it began: it waits until it is known whether they said something.
    caller_started: bool,
    /// What they said since.
    words: Vec<String>,
}

#[derive(Default)]
struct ConversationState {
    lines: Vec<CallTranscriptLine>,
    /// Reserved until the caller finishes, even if a note arrives in between.
    partial: Option<CallTranscriptLine>,
    next_seq: u64,
    speech: VecDeque<QueuedSpeech>,
    /// When the cascade's first queued words were queued: they wait while the caller talks (row 1297).
    speech_queued_at: Option<Instant>,
    /// The call ended with queued words not yet said.
    ended_unsaid: bool,
    /// The queued words are waiting for the caller to pause.
    held_for_caller: bool,
    heard: VecDeque<Heard>,
    /// The caller said something and no words of the agent followed yet (row 1981).
    /// Whether the caller has spoken and nobody has answered yet (line 821 uses `!open_words.is_empty()`).
    /// The caller talked over the agent since the last utterance.
    barged_in: bool,
    agent_speaking: bool,
    caller_speaking: bool,
    reply: ReplyWindow,
    ended: Option<ConversationEnd>,
    /// Detailed end cause recorded when the modem/network ended the call (row 2542).
    end_cause: Option<CallEndDetails>,
    /// Automatic recovery retries already attempted for transient call-agent turn stalls.
    turn_retries: u8,
    /// True while a transient call-agent turn failure is actively being retried in the background.
    retrying_turn: bool,
    tools_used: BTreeSet<String>,
    /// A live voice talks with the caller; the agent supervises it.
    live: bool,
    /// What the live voice said since the agent last heard.
    voice_lines: Vec<String>,
    /// The caller said something and the live voice has not said a word to it yet.
    voice_owes_since: Option<tokio::time::Instant>,
    /// Since when the caller's words wait for the end of the live voice's answer.
    words_wait_since: Option<tokio::time::Instant>,
    /// The live voice is making a reply.
    voice_replying: bool,
    /// It began one since the caller started to talk: some services give the caller's words only after that.
    answer_began: bool,
    /// And has said some of it.
    answer_said: bool,
    /// The caller's words before the live voice's question, which reaches the agent at once.
    words_before_question: Vec<String>,
    /// Sentences the phone's voice could not synthesize and skipped since the agent last heard.
    unsaid_sentences: Vec<String>,
    /// Where the answer to the live voice's open question goes.
    question: Option<tokio::sync::oneshot::Sender<String>>,
    /// Compares the caller's voice on a call from the owner's number.
    voice_watch: Option<CallerVoiceWatch>,
    /// What the comparison means for the agent, until its next `speak` result.
    voice_hint: Option<String>,
    /// The same for the live voice, until it was sent.
    quiet_guidance: Option<String>,
    timer: TurnTimer,
    /// The agent is hanging up: its last words are said without waiting for a pause and are never dropped.
    farewell: bool,
    /// The goodbye of the agent's `hang_up`, while the caller's words can still call it off (row 2269).
    goodbye: Option<Goodbye>,
    /// They did: a voice that holds it drops it.
    goodbye_called_off: bool,
    /// A hang-up was cancelled (not interrupted by the caller): drop only its own goodbye from any held speech (row 2630).
    goodbye_retracted: bool,
    /// Test-visible live-voice state while a farewell is held before `send_guidance`.
    #[cfg(test)]
    farewell_held: bool,
    #[cfg(test)]
    farewell_waiting_quietly: bool,
    /// It was said, or its time was up.
    goodbye_over: bool,
    /// What the caller said since anybody answered them.
    open_words: Vec<String>,
    /// The live voice's caller has the turn, or their words are still being recognized.
    turn_open: bool,
    /// A `hang_up` of the agent waits for the caller: what they say now is for it, also when the live voice answers.
    hanging_up: bool,
    /// The agent's `hang_up` came back once with the caller's words: the next one ends the call.
    hang_up_came_back: bool,
    /// The person told the agent something and it has not said anything since: it may have been to end the call.
    person_steered: bool,
    /// Why the live voice could not start or stopped, as the person reads it.
    live_failure: Option<String>,
    /// The live voice talked and then stopped during the call.
    live_stopped: bool,
    /// The person was told why this call has the phone's voice, and its live voice was counted (row 1965).
    fallback_told: bool,
    live_use_counted: bool,
    /// Why the agent cannot go on (its provider turn failed, row 1273); the kernel holds the line for the person.
    agent_failed: Option<String>,
    /// The kernel follows the agent's turns on this call (row 1273).
    watched: bool,
    /// True once bounded silent-uplink recovery attempts were exhausted ("the other side cannot hear").
    uplink_silent: bool,
}

/// One agent call's meeting point of the voice loop, the agent's tools and the person.
pub struct AgentConversation {
    pub call_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub instruction: String,
    state: Mutex<ConversationState>,
    speaker: tokio::sync::Mutex<()>,
    changed: tokio::sync::Notify,
    speech_ready: Arc<tokio::sync::Notify>,
    cancel: Arc<AtomicBool>,
    /// True while the person muted an active agent call: silences outbound agent audio and holds
    /// queued agent speech until unmuted.
    muted: Arc<AtomicBool>,
    /// Live playback sink for immediate stop on mute.
    sink: Mutex<Option<Arc<dyn CallAudioSink>>>,
    /// True while the kernel itself is ending the call (its voice stopped): the agent's summary waits for the
    /// ended record.
    teardown: tokio::sync::watch::Sender<bool>,
    on_line: Box<dyn Fn() + Send + Sync>,
}

impl AgentConversation {
    pub fn new(
        call_id: String,
        session_id: String,
        agent_id: String,
        instruction: String,
        on_line: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            call_id,
            session_id,
            agent_id,
            instruction,
            state: Mutex::default(),
            speaker: tokio::sync::Mutex::new(()),
            changed: tokio::sync::Notify::new(),
            speech_ready: Arc::new(tokio::sync::Notify::new()),
            cancel: Arc::new(AtomicBool::new(false)),
            muted: Arc::new(AtomicBool::new(false)),
            sink: Mutex::new(None),
            teardown: tokio::sync::watch::Sender::new(false),
            on_line,
        })
    }

    /// Carries accumulated final transcript lines, sequence counter, recorded tools and what the person was told
    /// about the voice from an earlier agent segment on the same call (e.g. `take_over` followed by `hand_to_agent`), so
    /// prior lines survive `read` and persisted history and `seq` stays strictly monotonic.
    pub fn carry_transcript_from(&self, prior: &AgentConversation) {
        let (lines, next_seq, tools_used, fallback_told) = {
            let prior_state = prior.lock();
            let max_seq = prior_state
                .lines
                .iter()
                .map(|line| line.seq)
                .max()
                .unwrap_or(0);
            (
                prior_state.lines.clone(),
                prior_state.next_seq.max(max_seq),
                prior_state.tools_used.clone(),
                prior_state.fallback_told,
            )
        };
        let mut state = self.lock();
        state.lines = lines;
        state.next_seq = next_seq;
        state.tools_used = tools_used;
        state.fallback_told = fallback_told;
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn attach_sink(&self, sink: Option<Arc<dyn CallAudioSink>>) {
        *self
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = sink;
    }

    /// Silences the agent for the caller while muted and resumes when unmuted. The person hears the sentence out; what
    /// the agent says next waits, so the caller misses none of it.
    pub fn set_muted(&self, muted: bool) {
        let was_muted = self.muted.swap(muted, Ordering::AcqRel);
        if muted {
            let sink = self
                .sink
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(sink) = sink {
                let _ = sink.silence_line();
            }
            self.lock().agent_speaking = false;
        }
        if was_muted != muted {
            self.changed.notify_waiters();
        }
    }

    fn lock(&self) -> MutexGuard<'_, ConversationState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn caller_partial(&self, text: &str) {
        self.transcript_line(LineSpeaker::Caller, text, false);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_partial(&self) {
        let cleared = self.lock().partial.take().is_some();
        if cleared {
            (self.on_line)();
        }
    }

    fn push_line(&self, speaker: LineSpeaker, text: &str) {
        self.transcript_line(speaker, text, true);
    }

    fn transcript_line(&self, speaker: LineSpeaker, text: &str, is_final: bool) {
        {
            let mut state = self.lock();
            let pending = if speaker == LineSpeaker::Caller {
                state.partial.take()
            } else {
                None
            };
            if !is_final && state.ended.is_some() {
                return;
            }
            let mut line = pending.unwrap_or_else(|| {
                state.next_seq += 1;
                CallTranscriptLine {
                    seq: state.next_seq,
                    at_ms: crate::session::unix_epoch_ms(),
                    speaker,
                    text: String::new(),
                    is_final,
                }
            });
            line.text = crate::secret_redaction::redact_secrets(text.trim()).into_owned();
            line.is_final = is_final;
            if is_final {
                let index = state.lines.partition_point(|other| other.seq < line.seq);
                state.lines.insert(index, line);
            } else {
                state.partial = Some(line);
            }
        }
        (self.on_line)();
    }

    /// Only the active phone view includes tentative captions. History and agent
    /// reads use lines_after, which contains final text only and stops before a
    /// pending caption, so a reader's cursor never passes the caption's number.
    pub fn live_lines(&self) -> Vec<CallTranscriptLine> {
        let state = self.lock();
        let mut lines = state.lines.clone();
        if let Some(line) = &state.partial {
            let index = lines.partition_point(|other| other.seq < line.seq);
            lines.insert(index, line.clone());
        }
        lines
    }

    pub fn lines_after(&self, after_seq: u64) -> Vec<CallTranscriptLine> {
        let state = self.lock();
        let before = state.partial.as_ref().map_or(u64::MAX, |line| line.seq);
        state
            .lines
            .iter()
            .filter(|line| line.seq > after_seq && line.seq < before)
            .cloned()
            .collect()
    }

    pub fn tools_used(&self) -> Vec<String> {
        self.lock().tools_used.iter().cloned().collect()
    }

    pub fn record_tool(&self, tool: &str) {
        self.lock().tools_used.insert(tool.to_string());
    }

    pub fn ended(&self) -> Option<ConversationEnd> {
        self.lock().ended
    }

    pub fn end_cause(&self) -> Option<CallEndDetails> {
        self.lock().end_cause.clone()
    }

    /// True only the first time: one kernel watchdog follows the agent's turns on this call (row 1273).
    pub fn start_watch(&self) -> bool {
        !std::mem::replace(&mut self.lock().watched, true)
    }

    pub fn has_agent_failed(&self) -> bool {
        self.lock().agent_failed.is_some()
    }

    pub fn is_agent_speaking(&self) -> bool {
        let state = self.lock();
        state.agent_speaking || !state.speech.is_empty()
    }

    /// One waiting tool owns the turn, including its silence timeout. A cancelled wait leaves
    /// any queued words in place, so a retry listens instead of repeating them.
    ///
    /// Row 1297: an answer is never thrown away because the caller is talking. It waits, and the voice loop plays it
    /// at the caller's pause; caller words recognized meanwhile reach the agent as usual and never cancel it. Words
    /// are refused only before they are queued: caller words already waiting, or a reply already open.
    pub async fn speak(&self, text: &str, wait: bool) -> (Heard, usize) {
        let Ok(_speaker) = self.speaker.try_lock() else {
            return (Heard::Waiting, 0);
        };
        let text = strip_spoken_summary_tail(text.trim());
        let spoken = {
            let mut state = self.lock();
            if let Some(end) = state.ended {
                return (Heard::Ended(end), 0);
            }
            if state.agent_failed.is_some() {
                return (Heard::Ended(ConversationEnd::CallEnded), 0);
            }
            // Words while the live voice waits on a question are its answer, not guidance. Listening (no words)
            // leaves the question open for the agent's next words.
            let question = if text.is_empty() {
                None
            } else {
                state.question.take()
            };
            let answered = question
                .map(|question| question.send(text.to_string()).is_ok())
                .unwrap_or(false);
            if !text.is_empty() && state.live {
                state.open_words.clear();
                state.person_steered = false;
            }
            if state.live {
                // The voice takes guidance at any time: it says it next, in its own words.
                if !text.is_empty() && !answered {
                    state
                        .speech
                        .push_back(QueuedSpeech::ordinary(text.to_string()));
                }
                state.reply = ReplyWindow::ListeningUntil(tokio::time::Instant::now() + SPEAK_WAIT);
                if !wait || state.words_wait_for_the_voice().is_none() {
                    if let Some(heard) = state.next_heard() {
                        return (heard, text.chars().count());
                    }
                }
                text.chars().count()
            } else {
                // The caller can finish while the agent is deciding what to say. Let the agent
                // hear that line before it speaks, never as the answer to an unplayed question.
                if let Some(heard) = state.heard.pop_front() {
                    state.reply = ReplyWindow::Ready;
                    return (heard, 0);
                }
                let waiting = match state.reply {
                    ReplyWindow::Ready => false,
                    ReplyWindow::Playing => true,
                    ReplyWindow::ListeningUntil(until) => tokio::time::Instant::now() < until,
                };
                // A caller who is talking does not stop the answer: the voice loop holds it until they pause.
                if waiting || text.is_empty() {
                    0
                } else {
                    let now = Instant::now();
                    if state.speech.is_empty() {
                        state.speech_queued_at = Some(now);
                    }
                    state.timer.mark(CallVoiceStage::ModelFirstToken, now);
                    state
                        .speech
                        .push_back(QueuedSpeech::ordinary(text.to_string()));
                    state.open_words.clear();
                    state.person_steered = false;
                    state.reply = ReplyWindow::Playing;
                    self.speech_ready.notify_one();
                    text.chars().count()
                }
            }
        };
        if !wait {
            return (
                if spoken == 0 {
                    Heard::Waiting
                } else {
                    Heard::Queued
                },
                spoken,
            );
        }
        let mut quiet_since = None;
        loop {
            let notified = self.changed.notified();
            let deadline = {
                let mut state = self.lock();
                let voice_answers_until = state.words_wait_for_the_voice();
                if let Some(end) = state.ended {
                    let said = if state.ended_unsaid { 0 } else { spoken };
                    // The caller's last words still reach the agent: they belong into its summary.
                    let last = voice_answers_until.and_then(|_| state.heard.pop_front());
                    return (last.unwrap_or(Heard::Ended(end)), said);
                }
                if state.agent_failed.is_some() {
                    return (Heard::Ended(ConversationEnd::CallEnded), spoken);
                }
                if voice_answers_until.is_none() {
                    if let Some(heard) = state.next_heard() {
                        state.reply = ReplyWindow::Ready;
                        return (heard, spoken);
                    }
                }
                let voice_unknown = state.voice_said_something_unknown();
                if !voice_unknown {
                    quiet_since = None;
                }
                if voice_answers_until.is_some() {
                    voice_answers_until
                } else if voice_unknown {
                    let now = tokio::time::Instant::now();
                    let until = *quiet_since.get_or_insert(now) + QUIET_AFTER_VOICE;
                    if now >= until {
                        state.reply = ReplyWindow::Ready;
                        return (Heard::VoiceSpoke, spoken);
                    }
                    Some(until)
                } else if state.agent_speaking || !state.speech.is_empty() || state.caller_speaking
                {
                    None
                } else {
                    let now = tokio::time::Instant::now();
                    let until = match state.reply {
                        ReplyWindow::ListeningUntil(until) => until,
                        _ => {
                            let until = now + SPEAK_WAIT;
                            state.reply = ReplyWindow::ListeningUntil(until);
                            until
                        }
                    };
                    if now >= until {
                        state.reply = ReplyWindow::Ready;
                        return (Heard::Silence, spoken);
                    }
                    Some(until)
                }
            };
            if let Some(until) = deadline {
                // Check for a racing reply under the lock even when the timer wins.
                let _ = tokio::time::timeout_at(until, notified).await;
            } else {
                notified.await;
            }
        }
    }

    /// The closing words are part of hang-up and never start another turn.
    pub(super) fn queue_farewell(&self, farewell: Farewell<'_>) {
        let mut state = self.lock();
        if state.ended.is_some() {
            return;
        }
        let item = match farewell {
            Farewell::Agent(_) if state.agent_failed.is_some() => return,
            Farewell::Agent(text) => QueuedSpeech::goodbye(text.trim().to_string()),
            Farewell::Kernel(text) => QueuedSpeech::ordinary(text.trim().to_string()),
        };
        state.speech.push_back(item);
        state.farewell = true;
        self.speech_ready.notify_one();
    }

    pub fn farewell_queued(&self) -> bool {
        self.lock().farewell
    }

    /// Claims one automatic turn-recovery retry slot for a transient call-agent failure while
    /// the call is still active. Returns the 1-based attempt number, or `None` when retries are
    /// exhausted, a retry is already in flight, or the call has ended/failed.
    pub fn try_claim_turn_retry(&self) -> Option<u8> {
        let mut state = self.lock();
        if state.ended.is_some()
            || state.agent_failed.is_some()
            || state.retrying_turn
            || state.turn_retries >= MAX_CALL_AGENT_TURN_RETRIES
        {
            return None;
        }
        state.turn_retries += 1;
        state.retrying_turn = true;
        Some(state.turn_retries)
    }

    pub fn finish_turn_retry(&self) {
        self.lock().retrying_turn = false;
    }

    pub fn is_retrying_turn(&self) -> bool {
        self.lock().retrying_turn
    }

    pub fn turn_retry_count(&self) -> u8 {
        self.lock().turn_retries
    }

    /// The agent cannot go on (row 1273): the caller hears at once that someone is coming and the transcript says why.
    /// False when it was already known, so the kernel hands the call over once.
    pub fn agent_failed(&self, reason: &str) -> bool {
        {
            let mut state = self.lock();
            if state.ended.is_some() || state.agent_failed.is_some() {
                return false;
            }
            state.agent_failed = Some(reason.trim().to_string());
            state.speech.clear();
            state
                .speech
                .push_back(QueuedSpeech::ordinary(AGENT_FAILED_LINE.to_string()));
            self.speech_ready.notify_one();
        }
        let note = match reason.trim() {
            "" => "The call agent stopped responding.",
            text => text,
        };
        self.push_line(LineSpeaker::Note, note);
        self.changed.notify_waiters();
        true
    }

    /// The caller waits for something only the agent can give (row 1981): an answer to their words, or, while a live
    /// voice talks with them, the answer to that voice's open question. Without a turn of the agent it never comes.
    pub fn caller_waits_for_the_agent(&self) -> bool {
        let state = self.lock();
        if state.ended.is_some()
            || state.agent_failed.is_some()
            || state.retrying_turn
            || state.farewell
        {
            return false;
        }
        if state.live {
            return state
                .question
                .as_ref()
                .is_some_and(|question| !question.is_closed());
        }
        !state.open_words.is_empty()
            && !state.agent_speaking
            && !state.caller_speaking
            && state.speech.is_empty()
    }

    /// The kernel's own words while it holds the line for the person, after the agent could not go on.
    pub fn say_for_kernel(&self, text: &str) {
        let mut state = self.lock();
        if state.ended.is_none() {
            state
                .speech
                .push_back(QueuedSpeech::ordinary(text.trim().to_string()));
            self.speech_ready.notify_one();
        }
    }

    /// Waits until the agent's queued words have been played (or the call ended), at most `within`.
    pub async fn finish_speaking(&self, within: Duration) {
        let deadline = tokio::time::Instant::now() + within;
        while self.is_agent_speaking() && self.ended().is_none() {
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub fn note(&self, text: &str) {
        self.push_line(LineSpeaker::Note, text);
    }

    /// Shared cancellation flag flipped when the call ends or is handed over.
    pub fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    /// Records that the agent's outbound audio is not reaching the cellular uplink after bounded
    /// recovery attempts, surfacing the state once in the call transcript.
    pub fn mark_uplink_silent(&self, message: &str) {
        let newly_silent = {
            let mut state = self.lock();
            if state.uplink_silent {
                false
            } else {
                state.uplink_silent = true;
                true
            }
        };
        if newly_silent {
            self.note(message);
        }
    }

    pub fn is_uplink_silent(&self) -> bool {
        self.lock().uplink_silent
    }

    /// Guidance the person gave while the call rang: in the transcript, and in the agent's prompt.
    pub fn record_guidance(&self, text: &str) {
        self.push_line(LineSpeaker::PersonInstruction, text);
    }

    pub fn instruct(&self, text: &str) {
        self.push_line(LineSpeaker::PersonInstruction, text);
        let mut state = self.lock();
        state.person_steered = true;
        state
            .heard
            .push_back(Heard::Instruction(text.trim().to_string()));
        drop(state);
        self.changed.notify_waiters();
    }

    /// Ends the agent's part: the voice loop stops writing at its next frame and every waiting `speak` returns.
    /// The kernel starts ending the call by itself; the agent's `hang_up` waits for [`Self::teardown_done`].
    pub fn begin_teardown(&self) {
        self.teardown.send_replace(true);
    }

    pub fn teardown_done(&self) {
        self.teardown.send_replace(false);
    }

    /// Waits, at most `within`, until no kernel teardown of the call is running.
    pub async fn until_torn_down(&self, within: Duration) {
        let mut busy = self.teardown.subscribe();
        let _ = tokio::time::timeout(within, busy.wait_for(|running| !*running)).await;
    }

    pub fn end(&self, how: ConversationEnd) {
        self.end_inner(how, None);
    }

    pub fn end_with_cause(&self, how: ConversationEnd, cause: CallEndDetails) {
        self.end_inner(how, Some(cause));
    }

    fn end_inner(&self, how: ConversationEnd, cause: Option<CallEndDetails>) {
        {
            let mut state = self.lock();
            if state.ended.is_none() {
                state.ended = Some(how);
            }
            if state.end_cause.is_none() {
                state.end_cause = cause;
            }
            state.ended_unsaid = !state.speech.is_empty();
            state.agent_speaking = false;
            state.speech.clear();
            state.question = None;
            state.partial = None;
        }
        self.cancel.store(true, Ordering::Release);
        self.changed.notify_waiters();
    }

    /// Hanging up: the words still queued or held are said before the line closes, like a farewell (row 1297).
    pub fn say_queued_before_hang_up(&self) {
        let mut state = self.lock();
        if !state.speech.is_empty() {
            state.farewell = true;
        }
    }

    /// The agent's own `hang_up` (row 2269): its goodbye is said and the call may end, or the caller talks before or
    /// during it and their words come back. That happens once in a call, and never after the person told the agent
    /// something: a caller who does not stop cannot hold the line. A caller who is silent is no reason to wait. This is
    /// the only wait for the goodbye: `None` means the call ends now.
    pub async fn say_goodbye(&self, farewell: Option<&str>) -> Option<String> {
        let farewell = farewell.map(str::trim).filter(|text| !text.is_empty());
        let asks = {
            let mut state = self.lock();
            if state.ended.is_some() || state.agent_failed.is_some() {
                return None;
            }
            state.hanging_up = true;
            !(state.hang_up_came_back || state.person_steered)
        };
        let _given_up = GoodbyeEnds {
            conversation: self,
            has_words: farewell.is_some(),
        };
        if asks {
            if let Some(words) = self.caller_goes_on(farewell.is_some()).await {
                return Some(words);
            }
        }
        {
            let state = self.lock();
            if state.ended.is_some() || state.agent_failed.is_some() {
                return None;
            }
        }
        if let Some(farewell) = farewell {
            self.queue_farewell(Farewell::Agent(farewell));
        }
        self.say_queued_before_hang_up();
        let started = tokio::time::Instant::now();
        let mut talking_since = None;
        loop {
            let caller_first = {
                let mut state = self.lock();
                let now = tokio::time::Instant::now();
                let talking = state.caller_speaking || state.turn_open;
                let over = now - started >= GOODBYE_WAIT;
                let caller_first = state.caller_first() && (talking || !over);
                if state.ended.is_some() || state.agent_failed.is_some() {
                    return None;
                }
                if !caller_first {
                    let since = talking.then(|| *talking_since.get_or_insert(now));
                    talking_since = since;
                    let said = !state.agent_speaking && state.speech.is_empty();
                    let talks_on = state.goodbye.is_none()
                        && since.is_some_and(|since| now - since >= GOODBYE_WAIT_NO_PAUSE);
                    if said || over || talks_on {
                        state.goodbye = None;
                        state.goodbye_over = true;
                        return None;
                    }
                }
                caller_first
            };
            if caller_first {
                if let Some(words) = self.caller_goes_on(false).await {
                    return Some(words);
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// What the caller is saying, said last without an answer, or said to a live voice while the agent did not listen.
    /// Words the agent has already heard are answered by its goodbye when it talks itself; a live voice answers them on
    /// its own. During the goodbye only what the caller says from then on counts, and their words call it off. Without
    /// any the goodbye begins, or goes on after a noise.
    async fn caller_goes_on(&self, answers: bool) -> Option<String> {
        let started = tokio::time::Instant::now();
        let mut quiet_since = started;
        let mut talked = self.lock().goodbye.is_some();
        loop {
            {
                let mut state = self.lock();
                if state.ended.is_some() || state.agent_failed.is_some() {
                    return None;
                }
                let now = tokio::time::Instant::now();
                let too_long = now - started >= CALLER_WORDS_WAIT;
                let talking = state.caller_speaking || state.turn_open;
                if talking {
                    talked = true;
                    quiet_since = now;
                }
                let waited = now - quiet_since >= WORDS_AFTER_SPEECH;
                if !talking || too_long {
                    let unheard: Vec<String> = state
                        .heard
                        .iter()
                        .filter_map(|heard| match heard {
                            Heard::Reply(words) | Heard::Interrupted(words) => Some(words.clone()),
                            _ => None,
                        })
                        .collect();
                    let open = match &state.goodbye {
                        Some(goodbye) => !goodbye.words.is_empty(),
                        None => {
                            // What a live voice has answered may still be news to the agent: it decided without it.
                            (state.live && !unheard.is_empty())
                                || !state.open_words.is_empty()
                                    && (state.live || talked || !unheard.is_empty() || !answers)
                        }
                    };
                    if open || (talking && too_long) {
                        let mut words = std::mem::take(&mut state.open_words);
                        // Both end with the caller's last words, so the longer one holds the other.
                        if state.live && unheard.len() > words.len() {
                            words = unheard;
                        }
                        if let Some(goodbye) = state.goodbye.take() {
                            words = goodbye.words;
                            state.call_goodbye_off();
                        }
                        if let Some(partial) = state.partial.as_ref().filter(|_| talking) {
                            words.push(partial.text.clone());
                        }
                        // The agent has them now: the next `speak` does not bring them again, and may say something.
                        state.heard.retain(|heard| {
                            !matches!(heard, Heard::Reply(_) | Heard::Interrupted(_))
                        });
                        state.reply = ReplyWindow::Ready;
                        state.hang_up_came_back = true;
                        return Some(words.join(" "));
                    }
                    if !talked || waited {
                        state.goodbye = Some(Goodbye::default());
                        self.speech_ready.notify_one();
                        return None;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Whether the goodbye was said or given up: the call ends without waiting for it again.
    pub(super) fn goodbye_over(&self) -> bool {
        self.lock().goodbye_over
    }

    /// The caller talked before or during the goodbye: nothing of it is said now.
    pub(super) fn caller_first(&self) -> bool {
        self.lock().caller_first()
    }

    /// True once after the caller's words called the goodbye off: a voice that holds it drops it.
    pub(super) fn goodbye_called_off(&self) -> bool {
        std::mem::take(&mut self.lock().goodbye_called_off)
    }

    /// True once after a hang-up was cancelled without a caller interruption: a voice that holds its
    /// goodbye drops only the goodbye and keeps any earlier sentences in order (row 2630).
    pub(super) fn goodbye_retracted(&self) -> bool {
        std::mem::take(&mut self.lock().goodbye_retracted)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_caller_turn_for_test(&self) {
        self.set_turn_open(true);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn waiting_for_caller_at_hangup(&self) -> bool {
        let state = self.lock();
        state.hanging_up && state.turn_open && !state.farewell
    }

    #[cfg(test)]
    pub(super) fn set_farewell_wait_state(&self, held: bool, waiting_quietly: bool) {
        let mut state = self.lock();
        state.farewell_held = held;
        state.farewell_waiting_quietly = waiting_quietly;
    }

    #[cfg(test)]
    pub(super) fn farewell_held(&self) -> bool {
        self.lock().farewell_held
    }

    #[cfg(test)]
    pub(super) fn farewell_waiting_quietly(&self) -> bool {
        self.lock().farewell_waiting_quietly
    }

    /// The live voice's view of the caller's turn.
    pub(super) fn set_turn_open(&self, open: bool) {
        let mut state = self.lock();
        state.turn_open = open;
        if open {
            state.caller_starts();
        }
    }

    pub fn caller_said(&self, text: String) {
        {
            let mut state = self.lock();
            state.caller_speaking = false;
            let barged = std::mem::take(&mut state.barged_in);
            state.open_words.push(text.clone());
            if let Some(goodbye) = &mut state.goodbye {
                goodbye.caller_started = true;
                goodbye.words.push(text.clone());
            }
            state.heard.push_back(if barged {
                Heard::Interrupted(text)
            } else {
                Heard::Reply(text)
            });
        }
        self.changed.notify_waiters();
    }
}

impl ConversationState {
    /// Until when the caller's words wait for the live voice's answer: the agent gets both together. With the words
    /// alone it cannot know that the voice said goodbye too, and says once more what the voice already answers.
    /// Anything else to hear, such as the voice's question or the caller's next words, does not let them wait.
    fn words_wait_for_the_voice(&self) -> Option<tokio::time::Instant> {
        let since = self.words_wait_since?;
        let until = match (self.voice_replying, self.voice_owes_since) {
            (true, _) => since + VOICE_ANSWER_WAIT,
            (false, Some(_)) => since + VOICE_BEGINS_WAIT,
            (false, None) => return None,
        };
        let only_words = self.heard.len() == 1
            && matches!(
                self.heard.front(),
                Some(Heard::Reply(_) | Heard::Interrupted(_))
            );
        (self.live && only_words && tokio::time::Instant::now() < until).then_some(until)
    }

    /// What the agent hears next. A question of the live voice does not wait behind the caller's words that led to it.
    fn next_heard(&mut self) -> Option<Heard> {
        let words_first = matches!(
            self.heard.front(),
            Some(Heard::Reply(_) | Heard::Interrupted(_))
        );
        if self.live && words_first && matches!(self.heard.get(1), Some(Heard::Question(_))) {
            if let Some(Heard::Reply(words) | Heard::Interrupted(words)) = self.heard.pop_front() {
                self.words_before_question.push(words);
            }
        }
        self.heard.pop_front()
    }

    /// The live voice said something, perhaps goodbye, that no words of the caller bring to the agent, and the line is
    /// quiet now.
    fn voice_said_something_unknown(&self) -> bool {
        self.live
            && self.heard.is_empty()
            && !self.voice_lines.is_empty()
            && !(self.voice_replying || self.agent_speaking || self.caller_speaking)
            && self.speech.is_empty()
            && self
                .lines
                .iter()
                .any(|line| line.speaker == LineSpeaker::Caller)
    }

    fn caller_starts(&mut self) {
        if let Some(goodbye) = &mut self.goodbye {
            goodbye.caller_started = true;
        }
    }

    /// Nothing that waits to be said is said any more, and what the agent says next is no farewell.
    fn call_goodbye_off(&mut self) {
        self.speech.clear();
        self.speech_queued_at = None;
        self.farewell = false;
        self.goodbye_called_off = true;
        self.goodbye_retracted = false;
    }

    /// A cancelled hang-up takes back only its own goodbye; any sentences queued before it stay in order (row 2630).
    fn retract_cancelled_goodbye(&mut self) {
        self.speech.retain(|item| !item.goodbye);
        if self.speech.is_empty() {
            self.speech_queued_at = None;
        }
        self.farewell = false;
        self.goodbye_retracted = true;
    }

    /// The goodbye waits for the caller. The kernel's own words, once the agent cannot go on, do not.
    fn caller_first(&self) -> bool {
        self.agent_failed.is_none()
            && self.goodbye.as_ref().is_some_and(|goodbye| {
                goodbye.caller_started || self.caller_speaking || self.turn_open
            })
    }
}

/// A `hang_up` that is cancelled in the middle leaves no goodbye behind: the call goes on, the goodbye is not said later,
/// and the agent's next words are ordinary ones. Without words of its own, what the agent said before still is.
struct GoodbyeEnds<'a> {
    conversation: &'a AgentConversation,
    has_words: bool,
}

impl Drop for GoodbyeEnds<'_> {
    fn drop(&mut self) {
        let mut state = self.conversation.lock();
        state.goodbye = None;
        state.hanging_up = false;
        // The kernel's own last words, once the agent cannot go on, stay.
        if state.goodbye_over || state.ended.is_some() || state.agent_failed.is_some() {
            return;
        }
        if state.farewell && self.has_words {
            state.retract_cancelled_goodbye();
        }
        state.farewell = false;
        // The agent was about to go and goes on instead: its next words do not wait for an answer to its last ones.
        state.reply = ReplyWindow::Ready;
        self.conversation.speech_ready.notify_one();
    }
}

impl AgentConversation {
    /// The call's voice is a live voice model; the agent supervises it.
    pub fn set_live(&self, live: bool) {
        self.lock().live = live;
    }

    pub fn is_live(&self) -> bool {
        self.lock().live
    }

    /// Why the live voice could not start or stopped, when it did.
    pub fn live_voice_failure(&self) -> Option<String> {
        self.lock().live_failure.clone()
    }

    /// The live voice had started and stopped during the call.
    pub fn live_voice_stopped(&self) -> bool {
        self.lock().live_stopped
    }

    /// True once per call: the caller tells the person why the call has the phone's voice.
    pub fn claim_voice_fallback_notice(&self) -> bool {
        !std::mem::replace(&mut self.lock().fallback_told, true)
    }

    /// True once per call: the caller counts that a live voice talks on it.
    pub fn claim_live_voice_use(&self) -> bool {
        !std::mem::replace(&mut self.lock().live_use_counted, true)
    }

    /// The disclosure plays first: the agent's words wait for it, and an incoming caller's first words answer it.
    fn greeting_playing(&self, direction: super::modem::ModemCallDirection) {
        let mut state = self.lock();
        state.agent_speaking = true;
        if direction == super::modem::ModemCallDirection::Incoming {
            state.reply = ReplyWindow::Playing;
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// The next words the agent queued; the voice is speaking from now until it says it stopped.
    pub fn take_speech(&self) -> Option<String> {
        self.take_speech_item().map(|item| item.text)
    }

    pub(super) fn take_speech_item(&self) -> Option<QueuedSpeech> {
        if self.is_muted() {
            return None;
        }
        let mut state = self.lock();
        if state.caller_first() {
            return None;
        }
        let next = state.speech.pop_front();
        if next.is_some() {
            state.agent_speaking = true;
        }
        next
    }

    /// The cascade's next words, held while muted or while the caller talks (at most [`HOLD_FOR_CALLER`]); a farewell is held only while their words can call it off.
    pub fn take_speech_after_caller(&self, caller_speaking: bool) -> Option<String> {
        if self.is_muted() {
            return None;
        }
        let mut state = self.lock();
        if state.caller_first() || (caller_speaking && state.goodbye.is_some()) {
            return None;
        }
        let waited = state
            .speech_queued_at
            .map_or(Duration::ZERO, |at| at.elapsed());
        if caller_speaking
            && !state.farewell
            && !state.speech.is_empty()
            && waited < HOLD_FOR_CALLER
        {
            state.held_for_caller = true;
            return None;
        }
        let next = state.speech.pop_front()?;
        state.agent_speaking = true;
        state.speech_queued_at = (!state.speech.is_empty()).then(Instant::now);
        if std::mem::take(&mut state.held_for_caller) {
            crate::logging::info_with_fields(
                "calls.agent.reply_held",
                "The agent's words waited for the caller to pause",
                serde_json::json!({
                    "call_id": self.call_id,
                    "held_ms": waited.as_millis() as u64,
                    "caller_still_speaking": caller_speaking,
                }),
            );
        }
        Some(next.text)
    }

    /// Who is talking now. A `speak` waiting after the agent's words starts its quiet wait when the voice stops.
    pub fn set_speaking(&self, agent_speaking: bool, caller_speaking: Option<bool>) {
        let mut state = self.lock();
        let caller_speaking = caller_speaking.unwrap_or(state.caller_speaking);
        if caller_speaking {
            state.caller_starts();
            state.answer_began = false;
        }
        if state.agent_speaking && !agent_speaking && state.speech.is_empty() {
            match state.reply {
                ReplyWindow::Playing => {
                    state.reply =
                        ReplyWindow::ListeningUntil(tokio::time::Instant::now() + SPEAK_WAIT);
                }
                ReplyWindow::ListeningUntil(_) if state.live => {
                    state.reply =
                        ReplyWindow::ListeningUntil(tokio::time::Instant::now() + SPEAK_WAIT);
                }
                _ => {}
            }
        }
        if state.agent_speaking && !agent_speaking {
            state.answer_began = false;
        }
        if state.agent_speaking != agent_speaking || state.caller_speaking != caller_speaking {
            state.agent_speaking = agent_speaking;
            state.caller_speaking = caller_speaking;
            drop(state);
            self.changed.notify_waiters();
        }
    }

    /// The caller talked over the voice: their next words arrive as an interruption.
    pub fn barged_in(&self) {
        let mut state = self.lock();
        state.barged_in = true;
        state.caller_starts();
    }

    pub fn caller_said_live(&self, text: String) {
        self.push_line(LineSpeaker::Caller, &text);
        {
            let mut state = self.lock();
            let now = Some(tokio::time::Instant::now());
            let answered = std::mem::take(&mut state.answer_began) && state.answer_said;
            state.voice_owes_since = now.filter(|_| !answered);
            state.words_wait_since = now;
        }
        self.caller_said(text);
    }

    /// The live voice's own words: in the transcript, and with the agent's next `speak` result.
    pub fn voice_said(&self, text: &str) {
        self.push_line(LineSpeaker::Agent, text);
        let text = crate::secret_redaction::redact_secrets(text.trim()).into_owned();
        if !text.is_empty() {
            let mut state = self.lock();
            if !state.hanging_up {
                state.open_words.clear();
            }
            state.voice_lines.push(text);
            state.voice_owes_since = None;
            state.answer_said = true;
            drop(state);
            self.changed.notify_waiters();
        }
    }

    /// The live voice begins to answer the caller, or to say what the agent gave it.
    pub(super) fn voice_reply_began(&self) {
        {
            let mut state = self.lock();
            state.answer_began = true;
            state.answer_said = false;
        }
        self.set_voice_replying(true);
    }

    /// Whether the live voice is making a reply: its question to the agent comes before the reply ends.
    pub(super) fn set_voice_replying(&self, replying: bool) {
        if std::mem::replace(&mut self.lock().voice_replying, replying) != replying {
            self.changed.notify_waiters();
        }
    }

    /// The caller's words that led to the question the agent has just got.
    pub fn take_words_before_question(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().words_before_question)
    }

    /// Compares the caller's voice with the owner's from now on.
    pub fn watch_caller_voice(&self, check: Arc<dyn CallerVoiceCheck>, owner: Option<&str>) {
        self.lock().voice_watch = Some(CallerVoiceWatch::new(check, owner.map(str::to_owned)));
    }

    /// One frame of the caller's side. A comparison runs beside the call; no reply waits for it.
    pub fn caller_sound(self: &Arc<Self>, frame: &[u8], voiced: bool) {
        let compare = {
            let mut state = self.lock();
            // The agent's own words can come back on the caller's side.
            if state.agent_speaking {
                return;
            }
            let Some(watch) = state.voice_watch.as_mut() else {
                return;
            };
            watch.frame(frame, voiced)
        };
        let Some(compare) = compare else {
            return;
        };
        let conversation = Arc::clone(self);
        tokio::spawn(async move {
            let result = compare.await.unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "the caller's voice could not be compared; the call goes on",
                    serde_json::json!({ "call_id": conversation.call_id, "error": error.to_string() }),
                );
                VoiceMatch::NotSure
            });
            conversation.caller_compared(result);
        });
    }

    fn caller_compared(&self, result: VoiceMatch) {
        let change = {
            let mut state = self.lock();
            let change = state
                .voice_watch
                .as_mut()
                .and_then(|watch| watch.compared(result));
            if let Some(change) = &change {
                state.voice_hint = Some(change.agent.clone());
                state.quiet_guidance = Some(change.agent.clone());
            }
            change
        };
        if let Some(change) = change {
            self.note(change.person);
        }
    }

    /// What the agent has to know about the caller's voice since it last heard.
    pub fn take_voice_hint(&self) -> Option<String> {
        self.lock().voice_hint.take()
    }

    pub fn take_quiet_guidance(&self) -> Option<String> {
        self.lock().quiet_guidance.take()
    }

    /// What the live voice said since the agent last heard.
    pub fn take_voice_lines(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().voice_lines)
    }

    /// Records a sentence the phone's voice could not synthesize so the transcript notes it and
    /// the agent learns it was not said on its next `chariox.call.speak` result.
    pub fn sentence_not_said(&self, sentence: &str) {
        let sentence = crate::secret_redaction::redact_secrets(sentence.trim()).into_owned();
        if sentence.is_empty() {
            return;
        }
        self.note(&format!("Could not speak sentence: {sentence}"));
        self.lock().unsaid_sentences.push(sentence);
    }

    /// Sentences of the agent's reply that the phone's voice had to skip since the last `speak` result.
    pub fn take_unsaid_sentences(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().unsaid_sentences)
    }

    /// The voice's question to the agent: its waiting `speak` gets it, its next words answer it.
    pub async fn ask(&self, question: &str) -> Result<String, DaemonError> {
        let (answer, answered) = tokio::sync::oneshot::channel();
        {
            let mut state = self.lock();
            if state.ended.is_some() {
                return Err(super::refuse("call_not_active", "The call ended.", false));
            }
            // A newer question replaces one the agent has not answered.
            state.question = Some(answer);
            state
                .heard
                .push_back(Heard::Question(question.trim().to_string()));
        }
        self.changed.notify_waiters();
        match tokio::time::timeout(QUESTION_WAIT, answered).await {
            Ok(Ok(answer)) => Ok(answer),
            _ => Err(super::refuse(
                "call_agent_no_answer",
                "The assistant has no answer yet. Offer the caller a message or a call back.",
                true,
            )),
        }
    }

    /// The live voice could not start or stopped: the person reads why in the transcript (`note`), and an agent
    /// already briefed for the live voice hears it and talks itself from now on.
    pub fn live_voice_failed(&self, note: &str, tell_agent: bool) {
        self.push_line(LineSpeaker::Note, note);
        {
            let mut state = self.lock();
            state.live_failure = Some(note.trim().to_string());
            state.live = false;
            state.question = None;
            state.speech.clear();
            if tell_agent {
                state
                    .heard
                    .push_back(Heard::VoiceChanged(note.trim().to_string()));
            }
        }
        self.changed.notify_waiters();
    }

    pub fn time(&self, mark: impl FnOnce(&mut TurnTimer)) {
        mark(&mut self.lock().timer);
    }

    /// One line per reply with its stage times (no audio, text or numbers), as the reply reaches the line.
    pub fn log_reply_timing(&self) {
        let Some(marks) = self.lock().timer.reply_marks() else {
            super::log_step(&self.call_id, "first_sound");
            return;
        };
        let stages = marks
            .into_iter()
            .filter_map(|(stage, ms)| {
                let stage = serde_json::to_value(stage).ok()?.as_str()?.to_owned();
                Some((stage, serde_json::json!(ms)))
            })
            .collect::<serde_json::Map<_, _>>();
        crate::logging::info_with_fields(
            "calls.voice.turn",
            "a reply reached the line",
            serde_json::json!({ "call_id": self.call_id, "ms_from_speech_end": stages }),
        );
    }

    /// The call's response timing, once its voice has timed anything.
    pub fn voice_timing(&self) -> Option<crate::local::CallVoiceTiming> {
        let timing = self.lock().timer.summary();
        (timing.replies + timing.greetings + timing.interrupted + timing.unanswered > 0)
            .then_some(timing)
    }
}

/// The loop's responder: a caller utterance goes to the agent's waiting `speak`; the reply comes as `speak` words.
struct ToConversation(Arc<AgentConversation>);

impl CallAgentResponder for ToConversation {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String> {
        let now = Instant::now();
        self.0
            .time(|timer| timer.mark(CallVoiceStage::Delivered, now));
        super::log_step(&self.0.call_id, "passed_to_agent");
        self.0.caller_said(turn.caller_transcript);
        Box::pin(async { Ok(String::new()) })
    }
}

impl CallTranscriptObserver for ToConversation {
    fn on_transcript(&self, event: CallTranscriptEvent) {
        if !event.is_final {
            if event.speaker == CallTranscriptSpeaker::Caller {
                self.0.caller_partial(&event.text);
            }
            return;
        }
        let speaker = match event.speaker {
            CallTranscriptSpeaker::Caller => LineSpeaker::Caller,
            CallTranscriptSpeaker::Agent => LineSpeaker::Agent,
        };
        self.0.push_line(speaker, &event.text);
    }
}

struct LoopHook(Arc<AgentConversation>);

impl DuplexConversation for LoopHook {
    fn next_speech(&mut self, caller_speaking: bool) -> Option<String> {
        self.0.take_speech_after_caller(caller_speaking)
    }

    fn speech_notify(&self) -> Option<Arc<tokio::sync::Notify>> {
        Some(Arc::clone(&self.0.speech_ready))
    }

    fn on_caller_sound(&mut self, frame: &[u8], voiced: bool) {
        self.0.caller_sound(frame, voiced);
    }

    fn on_stage(&mut self, stage: LoopStage) {
        let now = Instant::now();
        match stage {
            LoopStage::CallerFrame { voiced } => {
                self.0.time(|timer| timer.caller_frame(voiced, now))
            }
            LoopStage::Endpoint => self.0.time(|timer| timer.endpoint(now)),
            LoopStage::Recognized => {
                self.0
                    .time(|timer| timer.mark(CallVoiceStage::Recognized, now));
                super::log_step(&self.0.call_id, "understood");
            }
            LoopStage::SynthFirstAudio => self
                .0
                .time(|timer| timer.mark(CallVoiceStage::SynthFirstAudio, now)),
            LoopStage::AudioOut => {
                // The first frame of a reply on the line logs its stage times once.
                let first = {
                    let mut state = self.0.lock();
                    let first = !state.timer.on_line();
                    state.timer.mark(CallVoiceStage::FirstAudioOut, now);
                    first
                };
                if first {
                    self.0.log_reply_timing();
                }
            }
            LoopStage::ReplyFinished => self.0.time(|timer| timer.reply_finished()),
        }
    }

    fn on_sentence_not_said(&mut self, sentence: &str, _reason: &str) {
        self.0.sentence_not_said(sentence);
    }

    fn on_event(&mut self, event: &CallLoopEvent, agent_speaking: bool) {
        let caller_speaking = matches!(
            event,
            CallLoopEvent::SpeechStarted
                | CallLoopEvent::Listening
                | CallLoopEvent::BargeInInterrupted
        );
        if matches!(
            event,
            CallLoopEvent::SpeechStarted | CallLoopEvent::BargeInInterrupted
        ) {
            self.0.time(TurnTimer::caller_started);
        }
        let cleared = match event {
            CallLoopEvent::BargeInInterrupted => {
                self.0.barged_in();
                false
            }
            CallLoopEvent::EmptyTranscript => {
                let mut state = self.0.lock();
                state.barged_in = false;
                state.partial.take().is_some()
            }
            _ => false,
        };
        self.0.set_speaking(agent_speaking, Some(caller_speaking));
        if cleared {
            (self.0.on_line)();
        }
    }
}

/// Where the agent's voice goes, whichever engine makes it: to the caller, and to the person on the phone's own output
/// (row 1845). A mute takes it from the caller only.
struct AgentVoiceSink {
    line: Arc<dyn CallAudioSink>,
    person: Option<Arc<dyn CallAudioSink>>,
    muted: Arc<AtomicBool>,
}

impl CallAudioSink for AgentVoiceSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        let sent = if self.muted.load(Ordering::Acquire) {
            Ok(())
        } else {
            let written = self.line.write_16khz_pcm(pcm_16khz_s16le);
            // Muted meanwhile: these words may have reached the line after it was silenced.
            if self.muted.load(Ordering::Acquire) {
                let _ = self.line.stop_playback();
            }
            written
        };
        // The caller's side alone decides whether the call goes on.
        if let Some(person) = &self.person {
            let _ = person.write_16khz_pcm(pcm_16khz_s16le);
        }
        sent
    }

    fn warm_playback(&self) -> Result<(), DaemonError> {
        if let Some(person) = &self.person {
            let _ = person.warm_playback();
        }
        self.line.warm_playback()
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        if let Some(person) = &self.person {
            let _ = person.finish_turn_playback();
        }
        self.line.finish_turn_playback()
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        if let Some(person) = &self.person {
            let _ = person.reset_finished_playback();
        }
        self.line.reset_finished_playback()
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        let stopped = self.line.stop_playback();
        if let Some(person) = &self.person {
            let _ = person.stop_playback();
        }
        stopped
    }

    fn silence_line(&self) -> Result<(), DaemonError> {
        self.line.stop_playback()
    }

    fn underrun_count(&self) -> u64 {
        self.line.underrun_count()
    }

    fn spawn_count(&self) -> u64 {
        self.line.spawn_count()
    }
}

/// The voice a call talks through.
pub enum CallVoiceEngine {
    /// Speech to text, the agent, text to speech on this phone.
    Cascade,
    /// A live voice model talks with the caller; the agent supervises (row 1053).
    Live(LiveStart),
}

impl CallVoiceEngine {
    /// Lets go of an engine whose call never got its voice.
    pub async fn close(self) {
        if let Self::Live(live) = self {
            live.close().await;
        }
    }
}

/// Starts the call's voice on its own thread (the streams block); the disclosure is the first thing said. A live voice
/// that fails hands the call's streams to the cascade: it says the disclosure when the caller has not heard the live
/// voice yet, else a short apology, and `on_fallback` gets the line the person reads about it.
#[allow(clippy::too_many_arguments)]
pub fn start_voice(
    conversation: Arc<AgentConversation>,
    parts: CallVoiceParts,
    mut config: CallAgentConfig,
    greeting: String,
    engine: CallVoiceEngine,
    cascade_ready: bool,
    on_fallback: Box<dyn FnOnce(String, bool) + Send>,
    on_exit: Box<dyn FnOnce() + Send>,
) -> Result<std::thread::JoinHandle<()>, DaemonError> {
    config.voice_dir = parts.voice_dir.clone();
    if matches!(engine, CallVoiceEngine::Cascade) {
        conversation.greeting_playing(config.direction);
    }
    std::thread::Builder::new()
        .name(format!("call-voice-{}", conversation.call_id))
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "calls.voice",
                        "the call's voice could not start",
                        serde_json::json!({ "call_id": conversation.call_id, "error": error.to_string() }),
                    );
                    on_exit();
                    return;
                }
            };
            let CallVoiceParts {
                capture,
                sink,
                person,
                transcriber,
                tts,
                ..
            } = parts;
            let sink: Arc<dyn CallAudioSink> = Arc::new(AgentVoiceSink {
                line: sink,
                person,
                muted: Arc::clone(&conversation.muted),
            });
            conversation.attach_sink(Some(Arc::clone(&sink)));
            let (capture, greeting) = match engine {
                CallVoiceEngine::Cascade => (capture, Some(greeting)),
                CallVoiceEngine::Live(live) => {
                    let started = tokio::time::Instant::now();
                    let deadline =
                        started + Duration::from_secs(u64::from(config.max_call_duration_secs));
                    let local_hold = super::live_voice::LocalHoldVoice {
                        tts: Arc::clone(&tts),
                        voice_dir: config.voice_dir.clone(),
                        voice: config.voice.clone(),
                    };
                    match runtime.block_on(run_live_voice(
                        conversation.clone(),
                        live,
                        capture,
                        sink.clone(),
                        deadline,
                        local_hold,
                    )) {
                        LiveEnd::Ended => {
                            conversation.attach_sink(None);
                            conversation.lock().agent_speaking = false;
                            conversation.changed.notify_waiters();
                            on_exit();
                            return;
                        }
                        LiveEnd::Failed {
                            reason,
                            capture,
                            say,
                        } => {
                            if !cascade_ready {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "the live voice failed and the phone's own voice is not downloaded; ending call",
                                    serde_json::json!({ "call_id": conversation.call_id, "reason": reason }),
                                );
                                let note =
                                    super::live_voice::live_voice_stopped_no_fallback_note(&reason);
                                conversation.lock().live_stopped = true;
                                on_fallback(note.clone(), false);
                                conversation.live_voice_failed(&note, false);
                                conversation.attach_sink(None);
                                conversation.lock().agent_speaking = false;
                                conversation.changed.notify_waiters();
                                on_exit();
                                return;
                            }
                            crate::logging::warn_with_fields(
                                "calls.voice",
                                "the live voice failed; the call goes on in the cascade",
                                serde_json::json!({ "call_id": conversation.call_id, "reason": reason }),
                            );
                            let used = u32::try_from(started.elapsed().as_secs()).unwrap_or(u32::MAX);
                            config.max_call_duration_secs =
                                config.max_call_duration_secs.saturating_sub(used).max(1);
                            let note = super::live_voice::fallback_mid_call_note(&reason);
                            // The record first: whoever the agent's event wakes reads the voice the call has now.
                            conversation.lock().live_stopped = true;
                            on_fallback(note.clone(), true);
                            conversation.live_voice_failed(&note, true);
                            let line = match say {
                                FallbackLine::Greeting => Some(greeting),
                                FallbackLine::Apology => Some(VOICE_RESUMED.to_string()),
                                FallbackLine::Nothing => None,
                            };
                            if line.is_some() {
                                conversation.greeting_playing(config.direction);
                            }
                            (capture, line)
                        }
                    }
                }
            };
            // The greeting first: a phone loads one model at a time.
            let (first, then) = (Arc::clone(&tts), Arc::clone(&transcriber));
            let (voice_dir, voice) = (config.voice_dir.clone(), config.voice.clone());
            std::thread::spawn(move || {
                first.prepare(&voice_dir, &voice);
                then.warm();
            });
            let to_conversation = Arc::new(ToConversation(conversation.clone()));
            let session = CallAgentSession::new(
                config,
                transcriber,
                to_conversation.clone(),
                tts,
                sink,
            )
            .with_transcript_observer(to_conversation);
            let result = runtime.block_on(super::voice_driver::run_call_voice_duplex_owned(
                session,
                capture,
                conversation.cancel.clone(),
                LoopHook(conversation.clone()),
                greeting,
            ));
            if let Err(error) = result {
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "the call's voice stopped on an error",
                    serde_json::json!({ "call_id": conversation.call_id, "error": error.to_string() }),
                );
            }
            conversation.attach_sink(None);
            conversation.lock().agent_speaking = false;
            conversation.changed.notify_waiters();
            // The loop ends by itself on an audio or speech error, the end of the call's audio, or the call's time
            // limit; the call service then ends the call (a hang-up or take-over already ended the conversation).
            on_exit();
        })
        .map_err(|error| {
            super::refuse(
                "calls_voice_unavailable",
                format!("The call's voice thread could not start: {error}."),
                true,
            )
        })
}

#[cfg(test)]
mod mute_tests {
    use super::*;
    use crate::calls::agent_loop::BufferCallAudioSink;

    #[test]
    fn agent_conversation_mute_stops_playback_holds_speech_and_unmute_resumes() {
        let conv = AgentConversation::new(
            "call-mute-1".into(),
            "sess-1".into(),
            "agent-1".into(),
            "Answer the call.".into(),
            Box::new(|| {}),
        );
        let raw_sink = Arc::new(BufferCallAudioSink::new());
        let person = Arc::new(BufferCallAudioSink::new());
        let gated_sink = Arc::new(AgentVoiceSink {
            line: raw_sink.clone(),
            person: Some(person.clone()),
            muted: Arc::clone(&conv.muted),
        });
        conv.attach_sink(Some(gated_sink.clone()));
        conv.say_for_kernel("Hello caller.");

        // Muting immediately stops playback, drops outbound PCM, and holds queued speech.
        conv.set_muted(true);
        assert_eq!(
            raw_sink.stop_count(),
            1,
            "mute must stop active playback immediately"
        );
        gated_sink.write_16khz_pcm(&[1_u8; 640]).unwrap();
        assert!(
            raw_sink.pcm_bytes().is_empty(),
            "muted sink must drop outbound agent audio"
        );
        assert_eq!(
            person.pcm_bytes(),
            [1_u8; 640],
            "the person still hears the sentence the mute took from the caller"
        );
        assert_eq!(person.stop_count(), 0);
        assert_eq!(
            conv.take_speech(),
            None,
            "queued agent speech stays held while muted"
        );
        assert_eq!(conv.take_speech_after_caller(false), None);

        // Unmuting resumes both speech delivery and outbound audio.
        conv.set_muted(false);
        assert_eq!(conv.take_speech().as_deref(), Some("Hello caller."));
        gated_sink.write_16khz_pcm(&[2_u8; 640]).unwrap();
        assert_eq!(raw_sink.pcm_bytes(), [2_u8; 640]);
        assert_eq!(person.pcm_bytes().len(), 1280);

        // The caller interrupts, or the person takes over: both outputs stop.
        gated_sink.stop_playback().unwrap();
        assert_eq!((raw_sink.stop_count(), person.stop_count()), (2, 1));
    }
}
