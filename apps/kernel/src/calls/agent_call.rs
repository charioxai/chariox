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
use crate::local::{CallTranscriptLine, CallTranscriptSpeaker as LineSpeaker};
use crate::voice::engine::TtsEngine;

use super::agent_loop::{
    CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn, CallAudioSink,
    CallFuture, CallLoopEvent, CallTranscriber, CallTranscriptEvent, CallTranscriptObserver,
    CallTranscriptSpeaker, DuplexConversation,
};
use super::alsa_bridge::{AlsaCallBridge, CallAudioCapture};
use super::bridge::BridgeHandle;

/// What the kernel says before any agent word, on every agent call (design 1029, section 6).
pub const DISCLOSURE_INCOMING: &str =
    "Hello, this is the automated assistant of the person you called.";
pub const DISCLOSURE_OUTGOING: &str =
    "Hello, this is an automated assistant, calling for the person I work for.";
/// The services a cascade call uses on the phone itself.
pub const LOCAL_VOICE_SERVICES: [&str; 2] = ["whisper (on this phone)", "piper (on this phone)"];
/// A `speak` that waits gives up after this much caller silence.
pub const SPEAK_WAIT: Duration = Duration::from_secs(20);
/// An answer waits at most this long for a caller who is still talking (row 1297), then plays anyway, so a voice
/// detector held open by line noise never silences the agent.
pub const HOLD_FOR_CALLER: Duration = Duration::from_secs(5);

/// The streams and engines of one agent call.
pub struct CallVoiceParts {
    pub capture: Box<dyn CallAudioCapture>,
    pub sink: Arc<dyn CallAudioSink>,
    pub transcriber: Arc<dyn CallTranscriber>,
    pub tts: Arc<dyn TtsEngine>,
    pub voice_dir: PathBuf,
}

/// Opens the voice of a call whose audio path the bridge holds.
pub trait CallVoiceKit: Send + Sync {
    fn open(&self, handle: &BridgeHandle) -> Result<CallVoiceParts, DaemonError>;
}

/// A machine without call audio: an agent cannot talk on its calls.
pub struct NoCallVoice;

impl CallVoiceKit for NoCallVoice {
    fn open(&self, _handle: &BridgeHandle) -> Result<CallVoiceParts, DaemonError> {
        Err(super::refuse(
            "calls_voice_unavailable",
            "This machine has no call voice for an agent.",
            false,
        ))
    }
}

/// The phone's voice: the DSP call streams (`arecord`/`aplay`), local Whisper and the warm Piper worker.
pub struct PhoneVoiceKit {
    streams: AlsaCallBridge,
    dictation_dir: PathBuf,
    voice_dir: PathBuf,
    tts: Arc<super::PersistentPiperEngine>,
}

impl PhoneVoiceKit {
    /// `state_root` is the kernel's private state, where dictation keeps its model and voice its voices.
    pub fn new(state_root: &std::path::Path) -> Self {
        Self {
            streams: AlsaCallBridge::new(),
            dictation_dir: state_root.join("dictation"),
            voice_dir: state_root.join("voice"),
            tts: Arc::new(super::PersistentPiperEngine::new()),
        }
    }
}

impl CallVoiceKit for PhoneVoiceKit {
    fn open(&self, handle: &BridgeHandle) -> Result<CallVoiceParts, DaemonError> {
        Ok(CallVoiceParts {
            capture: Box::new(self.streams.open_capture(handle)?),
            sink: Arc::new(self.streams.open_sink(handle)?),
            transcriber: Arc::new(super::LocalWhisperCallTranscriber::for_phone_call(
                &self.dictation_dir,
                &self.voice_dir,
                None,
            )),
            tts: self.tts.clone(),
            voice_dir: self.voice_dir.clone(),
        })
    }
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

#[derive(Default)]
struct ConversationState {
    lines: Vec<CallTranscriptLine>,
    speech: VecDeque<String>,
    /// When the first queued words were queued: they wait while the caller talks (row 1297).
    speech_queued_at: Option<Instant>,
    /// Queued words were dropped for newer caller words; the agent has not been told yet.
    dropped: bool,
    /// The queued words are waiting for the caller to pause.
    held_for_caller: bool,
    /// The agent is hanging up: its farewell is said without waiting and is never dropped.
    farewell: bool,
    heard: VecDeque<Heard>,
    /// The caller talked over the agent since the last utterance.
    barged_in: bool,
    agent_speaking: bool,
    caller_speaking: bool,
    reply: ReplyWindow,
    ended: Option<ConversationEnd>,
    tools_used: BTreeSet<String>,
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
    cancel: Arc<AtomicBool>,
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
            cancel: Arc::new(AtomicBool::new(false)),
            teardown: tokio::sync::watch::Sender::new(false),
            on_line,
        })
    }

    fn lock(&self) -> MutexGuard<'_, ConversationState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push_line(&self, speaker: LineSpeaker, text: &str) {
        {
            let mut state = self.lock();
            let seq = state.lines.len() as u64 + 1;
            state.lines.push(CallTranscriptLine {
                seq,
                at_ms: crate::session::unix_epoch_ms(),
                speaker,
                text: crate::secret_redaction::redact_secrets(text.trim()).into_owned(),
                is_final: true,
            });
        }
        (self.on_line)();
    }

    pub fn lines_after(&self, after_seq: u64) -> Vec<CallTranscriptLine> {
        self.lock()
            .lines
            .iter()
            .filter(|line| line.seq > after_seq)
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

    pub fn is_agent_speaking(&self) -> bool {
        let state = self.lock();
        state.agent_speaking || !state.speech.is_empty()
    }

    /// One waiting tool owns the turn, including its silence timeout. A cancelled wait leaves
    /// any queued words in place, so a retry listens instead of repeating them.
    ///
    /// Row 1297: an answer is never thrown away because the caller is talking. It waits, and the voice loop plays it
    /// at the caller's end of speech. Only caller words that reach the agent first (recognized before the answer
    /// started) drop it: the agent gets those words, and [`Self::take_dropped`] tells it its words were not said.
    pub async fn speak(&self, text: &str, wait: bool) -> (Heard, usize) {
        let Ok(_speaker) = self.speaker.try_lock() else {
            return (Heard::Waiting, 0);
        };
        let text = text.trim();
        let spoken = {
            let mut state = self.lock();
            if let Some(end) = state.ended {
                return (Heard::Ended(end), 0);
            }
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
                if state.speech.is_empty() {
                    state.speech_queued_at = Some(Instant::now());
                }
                state.speech.push_back(text.to_string());
                state.reply = ReplyWindow::Playing;
                text.chars().count()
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
        loop {
            let notified = self.changed.notified();
            let deadline = {
                let mut state = self.lock();
                if let Some(heard) = state.heard.pop_front() {
                    state.reply = ReplyWindow::Ready;
                    return (heard, if state.dropped { 0 } else { spoken });
                }
                if let Some(end) = state.ended {
                    return (Heard::Ended(end), spoken);
                }
                if state.agent_speaking || !state.speech.is_empty() || state.caller_speaking {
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
    pub(super) fn queue_farewell(&self, text: &str) {
        let mut state = self.lock();
        if state.ended.is_none() {
            state.speech.push_back(text.trim().to_string());
            state.farewell = true;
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

    /// Guidance the person gave while the call rang: in the transcript, and in the agent's prompt.
    pub fn record_guidance(&self, text: &str) {
        self.push_line(LineSpeaker::PersonInstruction, text);
    }

    pub fn instruct(&self, text: &str) {
        self.push_line(LineSpeaker::PersonInstruction, text);
        self.lock()
            .heard
            .push_back(Heard::Instruction(text.trim().to_string()));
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
        {
            let mut state = self.lock();
            if state.ended.is_none() {
                state.ended = Some(how);
            }
            state.agent_speaking = false;
            state.speech.clear();
        }
        self.cancel.store(true, Ordering::Release);
        self.changed.notify_waiters();
    }

    /// The agent's last words were dropped unsaid since it was last told (row 1297).
    pub fn take_dropped(&self) -> bool {
        std::mem::take(&mut self.lock().dropped)
    }

    /// The next queued words, held while the caller talks (at most [`HOLD_FOR_CALLER`]); a farewell is not held.
    pub(super) fn take_speech_after_caller(&self, caller_speaking: bool) -> Option<String> {
        let mut state = self.lock();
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
        Some(next)
    }

    pub(super) fn caller_said(&self, text: String) {
        {
            let mut state = self.lock();
            state.caller_speaking = false;
            // Words the voice has not started were written before these caller words: the agent answers anew.
            if !state.farewell && !state.agent_speaking && !state.speech.is_empty() {
                let chars: usize = state.speech.iter().map(|words| words.chars().count()).sum();
                state.speech.clear();
                state.speech_queued_at = None;
                state.held_for_caller = false;
                state.dropped = true;
                crate::logging::info_with_fields(
                    "calls.agent.reply_dropped",
                    "The caller's newer words reached the agent before its answer started; it was not said",
                    serde_json::json!({ "call_id": self.call_id, "chars": chars }),
                );
            }
            let barged = std::mem::take(&mut state.barged_in);
            state.heard.push_back(if barged {
                Heard::Interrupted(text)
            } else {
                Heard::Reply(text)
            });
        }
        self.changed.notify_waiters();
    }
}

/// The loop's responder: a caller utterance goes to the agent's waiting `speak`; the reply comes as `speak` words.
struct ToConversation(Arc<AgentConversation>);

impl CallAgentResponder for ToConversation {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String> {
        self.0.caller_said(turn.caller_transcript);
        Box::pin(async { Ok(String::new()) })
    }
}

impl CallTranscriptObserver for ToConversation {
    fn on_transcript(&self, event: CallTranscriptEvent) {
        if !event.is_final {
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

    fn on_event(&mut self, event: &CallLoopEvent, agent_speaking: bool) {
        let mut state = self.0.lock();
        let caller_speaking = matches!(
            event,
            CallLoopEvent::SpeechStarted
                | CallLoopEvent::Listening
                | CallLoopEvent::BargeInInterrupted
        );
        match event {
            CallLoopEvent::BargeInInterrupted => state.barged_in = true,
            CallLoopEvent::EmptyTranscript => state.barged_in = false,
            _ => {}
        }
        if state.agent_speaking
            && !agent_speaking
            && matches!(state.reply, ReplyWindow::Playing)
            && state.speech.is_empty()
        {
            state.reply = ReplyWindow::ListeningUntil(tokio::time::Instant::now() + SPEAK_WAIT);
        }
        if state.agent_speaking != agent_speaking || state.caller_speaking != caller_speaking {
            state.agent_speaking = agent_speaking;
            state.caller_speaking = caller_speaking;
            drop(state);
            self.0.changed.notify_waiters();
        }
    }
}

/// Starts the call's voice on its own thread (the streams block); the disclosure is the first thing said.
pub fn start_voice(
    conversation: Arc<AgentConversation>,
    parts: CallVoiceParts,
    mut config: CallAgentConfig,
    greeting: String,
    on_exit: Box<dyn FnOnce() + Send>,
) -> Result<std::thread::JoinHandle<()>, DaemonError> {
    config.voice_dir = parts.voice_dir.clone();
    // The automatic greeting goes straight to the duplex loop, bypassing speak(). On
    // incoming calls it is the first turn. Outgoing callers still need to state their goal.
    {
        let mut state = conversation.lock();
        state.agent_speaking = true;
        if config.direction == super::modem::ModemCallDirection::Incoming {
            state.reply = ReplyWindow::Playing;
        }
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
            let to_conversation = Arc::new(ToConversation(conversation.clone()));
            let session = CallAgentSession::new(
                config,
                parts.transcriber,
                to_conversation.clone(),
                parts.tts,
                parts.sink,
            )
            .with_transcript_observer(to_conversation);
            let result = runtime.block_on(super::voice_driver::run_call_voice_duplex_owned(
                session,
                parts.capture,
                conversation.cancel.clone(),
                LoopHook(conversation.clone()),
                Some(greeting),
            ));
            if let Err(error) = result {
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "the call's voice stopped on an error",
                    serde_json::json!({ "call_id": conversation.call_id, "error": error.to_string() }),
                );
            }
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
