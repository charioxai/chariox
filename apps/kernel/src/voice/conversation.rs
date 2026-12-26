// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1248: live voice conversations between a person and one of their agents.
//!
//! A conversation runs on the same live session engine as an agent call ([`DuplexSessionManager`]): the live model
//! talks with the person and passes each request to the agent through `ask_chariox_agent`, which the caller's invoker
//! turns into a normal prompt in the agent's pane. This module keeps the open conversations, carries the client's
//! microphone frames up and the model's state, captions and audio down the `voice_conversation` feed.
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use tokio::sync::{broadcast, mpsc, watch, Notify};

use crate::config::UserCredentialVaultConfig;
use crate::dictation::streaming::{pcm16_rms_dbfs, DEFAULT_SPEECH_THRESHOLD_DBFS};
use crate::error::DaemonError;
use crate::local::{
    VoiceCaptionSpeaker, VoiceConversationEngine, VoiceConversationFeedEvent,
    VoiceConversationState, VoiceConversationTarget, VoiceConversationView,
    VOICE_CONVERSATION_INPUT_RATE_HZ, VOICE_CONVERSATION_MAX_FRAME_BYTES,
};
use crate::voice_capabilities::duplex::{
    AgentToolInvoker, BoxFuture, DuplexAction, DuplexGuidance,
};
use crate::voice_capabilities::reconnect::{
    self, DropDecision, ReconnectParams, ReconnectPolicy, ReconnectPump, ReconnectResult,
    ResumePrompt, TranscriptTurn, TurnReplyTracker,
};
use crate::voice_capabilities::{
    DuplexMark, DuplexSessionManager, StartDuplexSessionRequest, TurnEnd,
};

const FEED_BUFFER: usize = 512;
const LIVE_FRAME_BACKLOG: usize = 256;
/// Keep up to ~6 s of 16 kHz mono 16-bit audio while reconnecting so words spoken during a drop are heard.
const MAX_UNCOMMITTED_AUDIO_BYTES: usize = VOICE_CONVERSATION_INPUT_RATE_HZ as usize * 2 * 6;
/// Keep ~0.4 s of pre-speech audio before voice onset.
const MAX_UNVOICED_AUDIO_BYTES: usize = VOICE_CONVERSATION_INPUT_RATE_HZ as usize * 2 * 2 / 5;
const MAX_CONVERSATION_HISTORY_TURNS: usize = 32;
/// A conversation nobody watches ends after this long, so a closed tab never leaves a paid live session open.
#[cfg(not(test))]
pub const UNWATCHED_GRACE: Duration = Duration::from_secs(15);
#[cfg(test)]
pub const UNWATCHED_GRACE: Duration = Duration::from_millis(400);

/// Quiet beat after `CallerSpeechStopped` before delivering a queued background agent answer
/// when no automatic voice reply starts for the person's utterance.
const POST_SPEECH_ANSWER_QUIET: Duration = Duration::from_millis(350);
/// Matches `JITTER_LEAD_SECS = 0.04` in `browser-live-audio.ts` when an empty playout queue starts.
const PLAYOUT_JITTER_LEAD: Duration = Duration::from_millis(40);
const MAX_REQUEST_LABEL_CHARS: usize = 160;

/// Talk-specific `ask_chariox_agent` tool description (separate from Calls so Calls stay untouched).
pub const TALK_AGENT_TOOL_DESCRIPTION: &str =
    "Start work in the background with the person's Chariox agent. Call ONLY when the request \
     needs the person's own files, data, or account context, work or status in the Room, running \
     commands or tools, or taking an action. Do NOT call for general questions, explanations, \
     math, or conversation you can answer yourself. Returns immediately before the agent finishes; \
     say one short true sentence once and stay free to talk until the answer arrives.";

/// What the live model is told before the person says anything.
pub fn conversation_instructions(agent_name: &str) -> String {
    format!(
        "You are the voice of {agent_name}, the person's Chariox agent, in a live spoken \
         conversation with the person you work for. Keep replies short and natural, in the \
         language the person is speaking, and stop when the person talks. Answer directly \
         yourself whenever you can: general knowledge, explanations, math, ideas, follow-ups, \
         and normal conversation do not need a tool. Call ask_chariox_agent ONLY when the \
         person asks about their own files, code, data, or account context, asks for work or \
         status in the Room, or asks to run commands, use tools, or take an action. Pass their \
         request in their own words. ask_chariox_agent returns immediately while {agent_name} \
         works in the background: say ONE short true sentence once, in the language the person \
         is speaking, telling them you asked {agent_name} and that the answer is not back yet — \
         never guess the answer, never claim the work is done, never invent progress, and do not \
         repeat filler like 'one moment' while waiting. Stay free to keep talking. When \
         {agent_name}'s reply arrives, tell the person briefly and naturally in the same \
         language. Never read code, diffs, logs or long lists aloud: summarize them."
    )
}

pub(crate) fn conversation_error(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice_conversation",
        code: code.to_owned(),
        message: message.into(),
        retryable: false,
    }
}

/// The open conversations of this kernel; at most one per person.
pub struct VoiceConversations {
    sessions: Arc<DuplexSessionManager>,
    device: Arc<crate::device::DeviceServices>,
    open: Mutex<HashMap<String, Arc<Conversation>>>,
    read_aloud_pauses: Mutex<HashMap<String, usize>>,
    me: Weak<VoiceConversations>,
    reconnect_backoffs: Vec<Duration>,
}

/// RAII guard that pauses an owner's open read-aloud stream while press-to-talk or Hey phone runs,
/// keeping the person's speaker setting on and preventing double-speaking.
pub struct ReadAloudPause {
    conversations: Arc<VoiceConversations>,
    owner_id: String,
}

impl Drop for ReadAloudPause {
    fn drop(&mut self) {
        let resumed = {
            let mut pauses = self
                .conversations
                .read_aloud_pauses
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match pauses.get_mut(&self.owner_id) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    false
                }
                Some(_) => {
                    pauses.remove(&self.owner_id);
                    true
                }
                None => false,
            }
        };
        if resumed {
            let open = self.conversations.open();
            for conversation in open.values() {
                if conversation.owner_id == self.owner_id
                    && matches!(conversation.engine, Engine::ReadAloud { .. })
                {
                    conversation
                        .shared
                        .read_aloud_drain_gen
                        .fetch_add(1, Ordering::SeqCst);
                    conversation
                        .shared
                        .read_aloud_paused
                        .store(false, Ordering::SeqCst);
                    conversation.shared.read_aloud_pause_changed.notify_one();
                }
            }
        }
    }
}

/// One open conversation.
pub struct Conversation {
    owner_id: String,
    from_device_screen: bool,
    lock_guard: Mutex<Option<tokio::task::AbortHandle>>,
    engine: Engine,
    shared: Arc<Shared>,
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.abort_agent_tasks();
        if let Engine::Live { stop, task, .. } = &self.engine {
            let _ = stop.send(true);
            task.abort();
        }
        if let Some(handle) = self
            .lock_guard
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}

/// What produces a conversation's voice.
enum Engine {
    /// The live session the person talks with, with shared mid-session reconnect.
    Live {
        frames: mpsc::Sender<Vec<u8>>,
        stop: watch::Sender<bool>,
        task: tokio::task::AbortHandle,
    },
    /// Reads the agent's replies aloud as they stream; it does not listen. A cloud speech service keeps the Vault
    /// open for it while it runs.
    /// No live voice: endpointer, recognizer, the agent, and speech output, on the person's microphone frames.
    StepByStep {
        frames: tokio::sync::mpsc::Sender<Vec<u8>>,
        task: tokio::task::AbortHandle,
    },
    ReadAloud {
        task: tokio::task::AbortHandle,
        _vault_open: Option<Box<dyn std::any::Any + Send + Sync>>,
    },
}

/// One finished agent result queued for delivery to the live voice after a mid-work reconnect
/// (or background handover).
#[derive(Clone, Debug)]
struct PendingAgentAnswer {
    text: String,
    /// True when the agent's answer already stands in the Room pane's history, so the live voice
    /// reading it aloud must not mirror a second copy into pane history.
    suppress_pane_mirror: bool,
}

/// Tracks whether the live voice's current spoken reply is reading aloud an answer that already
/// stands in the agent's pane history, so pane history keeps each answer once by origin rather
/// than by comparing text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AgentReadbackState {
    /// Direct voice reply, handover sentence, or spoken failure reason: mirror into pane history.
    #[default]
    Mirror,
    /// A pane-stored agent answer was just handed to the live voice; its next spoken response is
    /// the readback of that answer.
    AwaitingReadback,
    /// The live voice is speaking that readback response.
    InReadback,
    /// The person interrupted mid-readback; suppress any trailing cancelled transcript of that
    /// readback until `ResponseFinished` or the next `ResponseStarted`.
    ReadbackInterrupted,
}

impl AgentReadbackState {
    fn expect_readback(&mut self) {
        *self = Self::AwaitingReadback;
    }

    fn on_response_started(&mut self) {
        *self = match *self {
            Self::AwaitingReadback | Self::InReadback => Self::InReadback,
            Self::ReadbackInterrupted | Self::Mirror => Self::Mirror,
        };
    }

    fn on_barge_in(&mut self) {
        *self = match *self {
            Self::InReadback | Self::ReadbackInterrupted => Self::ReadbackInterrupted,
            Self::AwaitingReadback | Self::Mirror => Self::Mirror,
        };
    }

    fn on_response_finished(&mut self) {
        *self = match *self {
            Self::InReadback | Self::ReadbackInterrupted => Self::Mirror,
            Self::AwaitingReadback => Self::AwaitingReadback,
            Self::Mirror => Self::Mirror,
        };
    }

    fn should_mirror_voice(&mut self) -> bool {
        match *self {
            Self::Mirror => true,
            Self::AwaitingReadback => {
                *self = Self::InReadback;
                false
            }
            Self::InReadback | Self::ReadbackInterrupted => false,
        }
    }
}

/// What the feed, the invoker and the action pump share.
pub(super) struct Shared {
    view: Mutex<VoiceConversationView>,
    pub(super) feed: broadcast::Sender<VoiceConversationFeedEvent>,
    history_mirror: broadcast::Sender<VoiceConversationFeedEvent>,
    speaker: AtomicBool,
    speaker_changed: Notify,
    audio_seq: AtomicU64,
    last_pushed_seq: Mutex<Option<u64>>,
    watchers: AtomicUsize,
    active_session_id: Mutex<Option<String>>,
    in_flight_agent_work: AtomicUsize,
    ack_response_pending: AtomicBool,
    pending_agent_answers: Mutex<VecDeque<PendingAgentAnswer>>,
    agent_answer_ready: Notify,
    agent_tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    read_aloud_paused: AtomicBool,
    read_aloud_pause_changed: Notify,
    read_aloud_drain_gen: AtomicU64,
    closed: AtomicBool,
}

impl Shared {
    pub(super) fn new(
        conversation_id: &str,
        target: VoiceConversationTarget,
        agent_name: String,
        engine: VoiceConversationEngine,
    ) -> Arc<Self> {
        Arc::new(Self {
            view: Mutex::new(VoiceConversationView {
                conversation_id: conversation_id.to_owned(),
                target,
                agent_name,
                engine,
                state: VoiceConversationState::Listening,
                speaker: true,
                started_at_unix_ms: crate::session::unix_epoch_ms(),
            }),
            feed: broadcast::channel(FEED_BUFFER).0,
            history_mirror: broadcast::channel(FEED_BUFFER).0,
            speaker: AtomicBool::new(true),
            speaker_changed: Notify::new(),
            audio_seq: AtomicU64::new(0),
            last_pushed_seq: Mutex::new(None),
            watchers: AtomicUsize::new(0),
            active_session_id: Mutex::new(None),
            in_flight_agent_work: AtomicUsize::new(0),
            ack_response_pending: AtomicBool::new(false),
            pending_agent_answers: Mutex::new(VecDeque::new()),
            agent_answer_ready: Notify::new(),
            agent_tasks: Mutex::new(Vec::new()),
            read_aloud_paused: AtomicBool::new(false),
            read_aloud_pause_changed: Notify::new(),
            read_aloud_drain_gen: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        })
    }

    fn set_active_session_id(&self, session_id: Option<String>) {
        *self
            .active_session_id
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = session_id;
    }

    fn active_session_id(&self) -> Option<String> {
        self.active_session_id
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn abort_agent_tasks(&self) {
        let handles = std::mem::take(
            &mut *self
                .agent_tasks
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        for handle in handles {
            handle.abort();
        }
    }

    fn has_pending_agent_answers(&self) -> bool {
        !self
            .pending_agent_answers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty()
    }

    fn push_pending_agent_answer(&self, answer: PendingAgentAnswer) {
        self.pending_agent_answers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push_back(answer);
    }

    fn pop_pending_agent_answer(&self) -> Option<PendingAgentAnswer> {
        self.pending_agent_answers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pop_front()
    }

    fn requeue_pending_agent_answer(&self, answer: PendingAgentAnswer) {
        self.pending_agent_answers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push_front(answer);
    }

    fn view(&self) -> MutexGuard<'_, VoiceConversationView> {
        self.view.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn set_state(&self, state: VoiceConversationState) {
        let changed = {
            let mut view = self.view();
            let changed = view.state != state;
            view.state = state;
            changed
        };
        if changed {
            let event = VoiceConversationFeedEvent::State { state };
            let _ = self.history_mirror.send(event.clone());
            let _ = self.feed.send(event);
        }
    }

    fn send_ended(&self, reason: String) {
        let event = VoiceConversationFeedEvent::Ended { reason };
        let _ = self.history_mirror.send(event.clone());
        let _ = self.feed.send(event);
    }
}

/// Everything a new read-aloud stream needs; the target was already checked against the caller.
pub struct NewReadAloud {
    pub owner_id: String,
    pub from_device_screen: bool,
    pub target: VoiceConversationTarget,
    pub agent_name: String,
    pub voice: Arc<crate::voice::VoiceService>,
    pub vault: Option<UserCredentialVaultConfig>,
    pub vault_open: Option<Box<dyn std::any::Any + Send + Sync>>,
}

/// Everything a new conversation needs; the target was already checked against the caller.
pub struct NewConversation {
    pub owner_id: String,
    pub from_device_screen: bool,
    pub target: VoiceConversationTarget,
    pub agent_name: String,
    pub provider_id: String,
    pub voice: Option<String>,
    pub vault: Option<UserCredentialVaultConfig>,
    /// Passes the live model's requests to the agent as normal prompts and returns the agent's answer.
    pub invoker: Arc<dyn AgentToolInvoker>,
}

impl VoiceConversations {
    pub fn new(
        sessions: Arc<DuplexSessionManager>,
        device: Arc<crate::device::DeviceServices>,
    ) -> Arc<Self> {
        Self::with_reconnect_backoffs(
            sessions,
            device,
            reconnect::default_mid_session_retry_backoffs(),
        )
    }

    pub fn with_reconnect_backoffs(
        sessions: Arc<DuplexSessionManager>,
        device: Arc<crate::device::DeviceServices>,
        reconnect_backoffs: Vec<Duration>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            sessions,
            device,
            open: Mutex::new(HashMap::new()),
            read_aloud_pauses: Mutex::new(HashMap::new()),
            me: me.clone(),
            reconnect_backoffs,
        })
    }

    pub fn sessions(&self) -> &Arc<DuplexSessionManager> {
        &self.sessions
    }

    fn device_locked_error(&self) -> DaemonError {
        DaemonError::MachineRequest {
            code: "device_locked".into(),
            message: self.device.locked_message().into(),
        }
    }

    /// Immediately ends all open conversations started from this device's own screen.
    pub async fn end_device_screen_conversations(&self, reason: &str) {
        let victims: Vec<(String, String)> = self
            .open()
            .iter()
            .filter(|(_, conversation)| conversation.from_device_screen)
            .map(|(id, conversation)| (conversation.owner_id.clone(), id.clone()))
            .collect();
        for (owner_id, conversation_id) in victims {
            let _ = self.end(&owner_id, &conversation_id, reason).await;
        }
    }

    /// Keeps a new conversation, which ends unless a device watches it within the grace, and ends
    /// immediately on screen lock when started from this device's own screen.
    fn keep(&self, conversation_id: String, conversation: Arc<Conversation>) {
        end_unless_watched(
            self.me.clone(),
            conversation.owner_id.clone(),
            conversation_id.clone(),
            Arc::clone(&conversation.shared),
        );
        let mut open = self.open();
        open.insert(conversation_id.clone(), Arc::clone(&conversation));
        if conversation.from_device_screen {
            let guard = end_when_device_locks(
                self.me.clone(),
                conversation.owner_id.clone(),
                conversation_id,
                self.device.subscribe_lock_changes(),
            );
            *conversation
                .lock_guard
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = guard;
        }
    }

    fn open(&self) -> MutexGuard<'_, HashMap<String, Arc<Conversation>>> {
        self.open.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn list(&self, owner_id: &str) -> Vec<VoiceConversationView> {
        let mut views: Vec<_> = self
            .open()
            .values()
            .filter(|conversation| conversation.owner_id == owner_id)
            .map(|conversation| conversation.shared.view().clone())
            .collect();
        views.sort_by_key(|view| view.started_at_unix_ms);
        views
    }

    /// True when the owner has an active Talk conversation (`Live` or `StepByStep`), ignoring
    /// read-aloud-only streams.
    pub fn has_live_conversation(&self, owner_id: &str) -> bool {
        self.open().values().any(|conversation| {
            conversation.owner_id == owner_id
                && !matches!(conversation.engine, Engine::ReadAloud { .. })
        })
    }

    /// Pauses any open read-aloud stream for `owner_id`, halting playback immediately and
    /// discarding replies emitted until dropped, without ending the stream or changing speaker state.
    pub fn suspend_read_aloud(self: &Arc<Self>, owner_id: &str) -> ReadAloudPause {
        let first = {
            let mut pauses = self
                .read_aloud_pauses
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let count = pauses.entry(owner_id.to_owned()).or_insert(0);
            *count += 1;
            *count == 1
        };
        if first {
            let open = self.open();
            for conversation in open.values() {
                if conversation.owner_id == owner_id
                    && matches!(conversation.engine, Engine::ReadAloud { .. })
                {
                    conversation
                        .shared
                        .read_aloud_paused
                        .store(true, Ordering::SeqCst);
                    conversation.shared.read_aloud_pause_changed.notify_one();
                    let _ = conversation
                        .shared
                        .feed
                        .send(VoiceConversationFeedEvent::StopPlayback);
                }
            }
        }
        ReadAloudPause {
            conversations: Arc::clone(self),
            owner_id: owner_id.to_owned(),
        }
    }

    fn owned(
        &self,
        owner_id: &str,
        conversation_id: &str,
    ) -> Result<Arc<Conversation>, DaemonError> {
        self.open()
            .get(conversation_id)
            .filter(|conversation| conversation.owner_id == owner_id)
            .cloned()
            .ok_or_else(|| {
                conversation_error(
                    "voice_conversation_unknown",
                    "That voice conversation has ended. Start a new one with Talk.",
                )
            })
    }

    pub async fn start(&self, new: NewConversation) -> Result<VoiceConversationView, DaemonError> {
        self.make_room_for_talk(&new.owner_id).await?;
        let conversation_id = format!("voice-{}", uuid::Uuid::new_v4().simple());
        let shared = Shared::new(
            &conversation_id,
            new.target.clone(),
            new.agent_name.clone(),
            VoiceConversationEngine::Live {
                provider_id: new.provider_id.clone(),
                stand_in: false,
            },
        );
        let base_instructions = conversation_instructions(&new.agent_name);
        let invoker: Arc<dyn AgentToolInvoker> = Arc::new(ThinkingInvoker {
            agent_name: new.agent_name.clone(),
            inner: new.invoker,
            shared: Arc::clone(&shared),
        });
        let started = self
            .sessions
            .start_session(StartDuplexSessionRequest {
                owner_id: new.owner_id.clone(),
                provider_id: new.provider_id.clone(),
                room_session_id: new.target.session_id.clone(),
                agent_id: new.target.agent_id.clone(),
                voice: new.voice.clone(),
                instructions: Some(base_instructions.clone()),
                tool_description: Some(TALK_AGENT_TOOL_DESCRIPTION.to_owned()),
                vault: new.vault.clone(),
                invoker: Arc::clone(&invoker),
                turn_end: TurnEnd::Certain,
            })
            .await?;
        if started.summary.endpoint_overridden {
            if let VoiceConversationEngine::Live { stand_in, .. } = &mut shared.view().engine {
                *stand_in = true;
            }
        }
        if new.from_device_screen && self.device.is_locked() {
            let _ = self
                .sessions
                .stop_session(&new.owner_id, &started.summary.session_id)
                .await;
            return Err(self.device_locked_error());
        }
        shared.set_active_session_id(Some(started.summary.session_id.clone()));
        let (frames_tx, frames_rx) = mpsc::channel(LIVE_FRAME_BACKLOG);
        let (stop_tx, stop_rx) = watch::channel(false);
        let live_plan = LiveConversationPlan {
            sessions: Arc::clone(&self.sessions),
            owner_id: new.owner_id.clone(),
            provider_id: new.provider_id,
            room_session_id: new.target.session_id,
            agent_id: new.target.agent_id,
            voice: new.voice,
            base_instructions,
            vault: new.vault,
            invoker,
            retry_backoffs: self.reconnect_backoffs.clone(),
        };
        let task = tokio::spawn(run_live_conversation(
            self.me.clone(),
            conversation_id.clone(),
            live_plan,
            started,
            frames_rx,
            stop_rx,
            Arc::clone(&shared),
        ));
        let conversation = Arc::new(Conversation {
            owner_id: new.owner_id,
            from_device_screen: new.from_device_screen,
            lock_guard: Mutex::new(None),
            engine: Engine::Live {
                frames: frames_tx,
                stop: stop_tx,
                task: task.abort_handle(),
            },
            shared: Arc::clone(&shared),
        });
        self.keep(conversation_id, Arc::clone(&conversation));
        let view = conversation.shared.view().clone();
        Ok(view)
    }

    /// Talk without a live voice: `reason` says why (no key saved, live voice off).
    pub async fn start_step_by_step(
        &self,
        new: NewConversation,
        reason: String,
        transcriber: Arc<dyn crate::calls::CallTranscriber>,
        voice: Arc<crate::voice::VoiceService>,
    ) -> Result<VoiceConversationView, DaemonError> {
        if new.from_device_screen && self.device.is_locked() {
            return Err(self.device_locked_error());
        }
        self.make_room_for_talk(&new.owner_id).await?;
        let conversation_id = format!("voice-{}", uuid::Uuid::new_v4().simple());
        let shared = Shared::new(
            &conversation_id,
            new.target.clone(),
            new.agent_name.clone(),
            VoiceConversationEngine::StepByStep { reason },
        );
        let (frames, received) = tokio::sync::mpsc::channel(super::step_by_step::FRAME_BACKLOG);
        let parts = super::step_by_step::StepByStep {
            transcriber,
            invoker: new.invoker,
            voice,
            vault: new.vault,
            owner_id: new.owner_id.clone(),
            session_id: new.target.session_id.clone(),
            agent_id: new.target.agent_id.clone(),
        };
        let conversations = self.me.clone();
        let (id, follower) = (conversation_id.clone(), Arc::clone(&shared));
        let task = tokio::spawn(async move {
            let reason = super::step_by_step::run(parts, received, Arc::clone(&follower)).await;
            if let Some(conversations) = conversations.upgrade() {
                if conversations.open().remove(&id).is_some() {
                    let _ = follower
                        .feed
                        .send(VoiceConversationFeedEvent::Ended { reason });
                }
            }
        });
        self.keep(
            conversation_id,
            Arc::new(Conversation {
                owner_id: new.owner_id,
                from_device_screen: new.from_device_screen,
                lock_guard: Mutex::new(None),
                engine: Engine::StepByStep {
                    frames,
                    task: task.abort_handle(),
                },
                shared: Arc::clone(&shared),
            }),
        );
        let view = shared.view().clone();
        Ok(view)
    }

    /// A person talks in one conversation at a time. Talking replaces their read-aloud: in a conversation the
    /// speaker belongs to the conversation.
    async fn make_room_for_talk(&self, owner_id: &str) -> Result<(), DaemonError> {
        let open: Vec<_> = self
            .open()
            .iter()
            .filter(|(_, conversation)| conversation.owner_id == owner_id)
            .map(|(id, conversation)| {
                (
                    id.clone(),
                    !matches!(conversation.engine, Engine::ReadAloud { .. }),
                    conversation.shared.view().agent_name.clone(),
                )
            })
            .collect();
        if let Some((_, _, agent_name)) = open.iter().find(|(_, live, _)| *live) {
            return Err(conversation_error(
                "voice_conversation_busy",
                format!("You are already talking with {agent_name}. End that conversation first."),
            ));
        }
        for (conversation_id, _, _) in open {
            let _ = self.end(owner_id, &conversation_id, "Talk started.").await;
        }
        Ok(())
    }

    /// Speaker on with no conversation: the agent's replies are read aloud sentence by sentence as they stream.
    /// It replaces the person's earlier read-aloud (the focus moved); during a conversation the speaker is the
    /// conversation's.
    pub async fn start_read_aloud(
        &self,
        new: NewReadAloud,
    ) -> Result<VoiceConversationView, DaemonError> {
        let NewReadAloud {
            owner_id,
            from_device_screen,
            target,
            agent_name,
            voice,
            vault,
            vault_open,
        } = new;
        if from_device_screen && self.device.is_locked() {
            return Err(self.device_locked_error());
        }
        let open: Vec<_> = self
            .open()
            .iter()
            .filter(|(_, conversation)| conversation.owner_id == owner_id)
            .map(|(id, conversation)| {
                (
                    id.clone(),
                    !matches!(conversation.engine, Engine::ReadAloud { .. }),
                )
            })
            .collect();
        if open.iter().any(|(_, live)| *live) {
            return Err(conversation_error(
                "voice_conversation_busy",
                "In a conversation the speaker plays the conversation. End it to have replies read aloud.",
            ));
        }
        for (conversation_id, _) in open {
            let _ = self
                .end(
                    &owner_id,
                    &conversation_id,
                    "The speaker follows another agent now.",
                )
                .await;
        }
        let conversation_id = format!("voice-{}", uuid::Uuid::new_v4().simple());
        let shared = Shared::new(
            &conversation_id,
            target.clone(),
            agent_name,
            VoiceConversationEngine::ReadAloud {
                service: voice.selected_service().id().to_owned(),
            },
        );
        if self
            .read_aloud_pauses
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&owner_id)
            .copied()
            .unwrap_or(0)
            > 0
        {
            shared.read_aloud_paused.store(true, Ordering::SeqCst);
        }
        let replies = voice.replies().listen(&target.session_id, &target.agent_id);
        let task = tokio::spawn(read_aloud(
            self.me.clone(),
            conversation_id.clone(),
            owner_id.clone(),
            voice,
            vault,
            replies,
            Arc::clone(&shared),
        ));
        self.keep(
            conversation_id,
            Arc::new(Conversation {
                owner_id,
                from_device_screen,
                lock_guard: Mutex::new(None),
                engine: Engine::ReadAloud {
                    task: task.abort_handle(),
                    _vault_open: vault_open,
                },
                shared: Arc::clone(&shared),
            }),
        );
        let view = shared.view().clone();
        Ok(view)
    }

    /// One microphone frame from the person's client, in order; repeats of an already pushed `seq` are ignored.
    pub async fn push_audio(
        &self,
        owner_id: &str,
        conversation_id: &str,
        seq: u64,
        pcm_base64: &str,
    ) -> Result<(), DaemonError> {
        let conversation = self.owned(owner_id, conversation_id)?;
        if let Engine::ReadAloud { .. } = &conversation.engine {
            return Err(conversation_error(
                "voice_conversation_listen_only",
                "Reading aloud does not listen. Press Talk to speak with the agent.",
            ));
        }
        let pcm = base64::engine::general_purpose::STANDARD
            .decode(pcm_base64)
            .map_err(|_| {
                conversation_error(
                    "voice_conversation_invalid_audio",
                    "The audio frame is not base64.",
                )
            })?;
        if pcm.len() > VOICE_CONVERSATION_MAX_FRAME_BYTES || !pcm.len().is_multiple_of(2) {
            return Err(conversation_error(
                "voice_conversation_invalid_audio",
                "Send 16 kHz mono 16-bit audio frames of at most 64 KiB.",
            ));
        }
        {
            let mut last = conversation
                .shared
                .last_pushed_seq
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if last.is_some_and(|last| seq <= last) {
                return Ok(());
            }
            *last = Some(seq);
        }
        match &conversation.engine {
            Engine::Live { frames, .. } | Engine::StepByStep { frames, .. } => {
                let _ = frames.try_send(pcm);
                Ok(())
            }
            Engine::ReadAloud { .. } => Ok(()),
        }
    }

    /// Speaker off: no more audio frames go to the client and what it still plays is dropped.
    pub fn set_speaker(
        &self,
        owner_id: &str,
        conversation_id: &str,
        speaker: bool,
    ) -> Result<VoiceConversationView, DaemonError> {
        let conversation = self.owned(owner_id, conversation_id)?;
        conversation.shared.speaker.store(speaker, Ordering::SeqCst);
        conversation.shared.speaker_changed.notify_one();
        if !speaker {
            let _ = conversation
                .shared
                .feed
                .send(VoiceConversationFeedEvent::StopPlayback);
        }
        let mut view = conversation.shared.view();
        view.speaker = speaker;
        Ok(view.clone())
    }

    pub async fn end(
        &self,
        owner_id: &str,
        conversation_id: &str,
        reason: &str,
    ) -> Result<(), DaemonError> {
        let conversation = self.owned(owner_id, conversation_id)?;
        self.open().remove(conversation_id);
        conversation.shared.closed.store(true, Ordering::SeqCst);
        conversation.shared.abort_agent_tasks();
        let stopped = match &conversation.engine {
            Engine::Live { stop, task, .. } => {
                let _ = stop.send(true);
                task.abort();
                if let Some(session_id) = conversation.shared.active_session_id() {
                    match self.sessions.stop_session(owner_id, &session_id).await {
                        Ok(_) => Ok(()),
                        Err(DaemonError::RelayTransport { ref code, .. })
                            if code == "voice_duplex_session_unknown" =>
                        {
                            Ok(())
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    Ok(())
                }
            }
            Engine::StepByStep { task, .. } | Engine::ReadAloud { task, .. } => {
                task.abort();
                Ok(())
            }
        };
        conversation.shared.send_ended(reason.to_owned());
        stopped
    }

    /// The feed of one conversation: its current view first, then every change. Dropping the watch lets the
    /// conversation end when nobody watches it any more.
    pub fn watch(
        &self,
        owner_id: &str,
        conversation_id: &str,
    ) -> Result<ConversationWatch, DaemonError> {
        let conversation = self.owned(owner_id, conversation_id)?;
        conversation.shared.watchers.fetch_add(1, Ordering::SeqCst);
        let view = conversation.shared.view().clone();
        Ok(ConversationWatch {
            view,
            events: conversation.shared.feed.subscribe(),
            conversations: self.me.clone(),
            owner_id: owner_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            shared: Arc::clone(&conversation.shared),
        })
    }

    /// Passive subscription to a conversation's feed events (does not keep `unwatched_grace` alive).
    pub fn subscribe_feed(
        &self,
        owner_id: &str,
        conversation_id: &str,
    ) -> Option<broadcast::Receiver<VoiceConversationFeedEvent>> {
        self.owned(owner_id, conversation_id)
            .ok()
            .map(|conversation| conversation.shared.feed.subscribe())
    }

    /// Passive subscription for mirroring live voice captions into the focused agent's pane
    /// history: omits voice readbacks of answers already stored in the agent's pane.
    pub fn subscribe_history_mirror(
        &self,
        owner_id: &str,
        conversation_id: &str,
    ) -> Option<broadcast::Receiver<VoiceConversationFeedEvent>> {
        self.owned(owner_id, conversation_id)
            .ok()
            .map(|conversation| conversation.shared.history_mirror.subscribe())
    }
}

pub struct ConversationWatch {
    pub view: VoiceConversationView,
    pub events: broadcast::Receiver<VoiceConversationFeedEvent>,
    conversations: Weak<VoiceConversations>,
    owner_id: String,
    conversation_id: String,
    shared: Arc<Shared>,
}

impl Drop for ConversationWatch {
    fn drop(&mut self) {
        if self.shared.watchers.fetch_sub(1, Ordering::SeqCst) == 1 {
            end_unless_watched(
                self.conversations.clone(),
                self.owner_id.clone(),
                self.conversation_id.clone(),
                Arc::clone(&self.shared),
            );
        }
    }
}

/// Ends the conversation when no device watches it once the grace is over: a closed tab, or a client that went
/// away after Start before it ever watched, never leaves a live session open.
fn end_unless_watched(
    conversations: Weak<VoiceConversations>,
    owner_id: String,
    conversation_id: String,
    shared: Arc<Shared>,
) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        tokio::time::sleep(UNWATCHED_GRACE).await;
        if shared.watchers.load(Ordering::SeqCst) > 0 {
            return;
        }
        if let Some(conversations) = conversations.upgrade() {
            let _ = conversations
                .end(
                    &owner_id,
                    &conversation_id,
                    "No device was listening any more.",
                )
                .await;
        }
    });
}

/// Ends a device-screen conversation as soon as the device screen lock engages (via explicit lock,
/// power button, sleep, auto-lock, or shell lock).
fn end_when_device_locks(
    conversations: Weak<VoiceConversations>,
    owner_id: String,
    conversation_id: String,
    mut lock_changes: tokio::sync::watch::Receiver<bool>,
) -> Option<tokio::task::AbortHandle> {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return None;
    };
    let handle = runtime.spawn(async move {
        if lock_changes.wait_for(|locked| *locked).await.is_err() {
            return;
        }
        if let Some(conversations) = conversations.upgrade() {
            let _ = conversations
                .end(&owner_id, &conversation_id, "This device was locked.")
                .await;
        }
    });
    Some(handle.abort_handle())
}

fn summarize_request_label(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "their request".to_owned();
    }
    let mut chars = collapsed.chars();
    let prefix: String = chars.by_ref().take(MAX_REQUEST_LABEL_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Runs Talk's `ask_chariox_agent` requests in the background so the live voice acknowledges the
/// handover immediately in one short true sentence and stays free to talk until the Room agent
/// finishes (including across mid-work WebSocket reconnects). Ending Talk aborts the waiter task
/// at once while the already-submitted Room prompt continues in the Room.
struct ThinkingInvoker {
    agent_name: String,
    inner: Arc<dyn AgentToolInvoker>,
    shared: Arc<Shared>,
}

impl AgentToolInvoker for ThinkingInvoker {
    fn invoke_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let agent_name = self.agent_name.clone();
        let inner = Arc::clone(&self.inner);
        let shared = Arc::clone(&self.shared);
        let session_id = session_id.to_owned();
        let agent_id = agent_id.to_owned();
        let prompt = prompt.to_owned();
        Box::pin(async move {
            if shared.closed.load(Ordering::SeqCst) {
                return Err(conversation_error(
                    "voice_conversation_ended",
                    "The voice conversation has ended.",
                ));
            }
            let request_label = summarize_request_label(&prompt);
            shared.in_flight_agent_work.fetch_add(1, Ordering::SeqCst);
            shared.ack_response_pending.store(true, Ordering::SeqCst);
            let shared_task = Arc::clone(&shared);
            let agent_name_task = agent_name.clone();
            let request_label_task = request_label.clone();
            let handle = tokio::spawn(async move {
                let result = inner.invoke_agent(&session_id, &agent_id, &prompt).await;
                shared_task
                    .in_flight_agent_work
                    .fetch_sub(1, Ordering::SeqCst);
                if shared_task.closed.load(Ordering::SeqCst) {
                    return;
                }
                let (spoken, suppress_pane_mirror) = match result {
                    Ok(answer) if !answer.trim().is_empty() => (
                        format!(
                            "{agent_name_task} finished working on the request ({request_label_task}) \
                             and replied:\n{}\nTell the person this answer briefly and naturally.",
                            answer.trim()
                        ),
                        true,
                    ),
                    Ok(_) => (
                        format!(
                            "{agent_name_task} stopped without a spoken answer for the request \
                             ({request_label_task}). Tell the person this in one short sentence."
                        ),
                        false,
                    ),
                    Err(error) => (
                        format!(
                            "{agent_name_task} could not finish the request ({request_label_task}): \
                             {}. Tell the person this in one short sentence.",
                            reconnect::daemon_error_reason(&error)
                        ),
                        false,
                    ),
                };
                shared_task.push_pending_agent_answer(PendingAgentAnswer {
                    text: spoken,
                    suppress_pane_mirror,
                });
                shared_task.agent_answer_ready.notify_one();
            });
            {
                let mut tasks = shared
                    .agent_tasks
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                tasks.retain(|existing| !existing.is_finished());
                tasks.push(handle.abort_handle());
            }
            Ok(format!(
                "Started in the background with {agent_name} for: {request_label}. The answer is \
                 NOT back yet. Right now, say one short true sentence once, in the language the \
                 person is speaking, telling them you asked {agent_name} and are still here to \
                 talk while it works. Do NOT guess the answer, do NOT invent progress, do NOT \
                 claim it is done, and do NOT repeat filler like 'one moment'. {agent_name}'s \
                 reply will be sent to you as soon as it is ready."
            ))
        })
    }
}

struct LiveConversationPlan {
    sessions: Arc<DuplexSessionManager>,
    owner_id: String,
    provider_id: String,
    room_session_id: String,
    agent_id: String,
    voice: Option<String>,
    base_instructions: String,
    vault: Option<UserCredentialVaultConfig>,
    invoker: Arc<dyn AgentToolInvoker>,
    retry_backoffs: Vec<Duration>,
}

#[derive(Default)]
struct UncommittedUserAudio {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    voiced: bool,
}

impl UncommittedUserAudio {
    fn push(&mut self, pcm: Vec<u8>, voiced: bool) {
        self.voiced |= voiced;
        self.bytes = self.bytes.saturating_add(pcm.len());
        self.chunks.push_back(pcm);
        let limit = if self.voiced {
            MAX_UNCOMMITTED_AUDIO_BYTES
        } else {
            MAX_UNVOICED_AUDIO_BYTES
        };
        while self.bytes > limit {
            if let Some(dropped) = self.chunks.pop_front() {
                self.bytes = self.bytes.saturating_sub(dropped.len());
            } else {
                break;
            }
        }
    }

    fn clear(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
        self.voiced = false;
    }
}

struct ConversationReconnectPump<'a> {
    frames_rx: &'a mut mpsc::Receiver<Vec<u8>>,
    stop_rx: &'a mut watch::Receiver<bool>,
    shared: &'a Arc<Shared>,
    uncommitted: &'a mut UncommittedUserAudio,
}

impl ReconnectPump for ConversationReconnectPump<'_> {
    fn is_ended(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst) || *self.stop_rx.borrow()
    }

    fn run_until_ended(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            loop {
                if self.is_ended() {
                    return;
                }
                tokio::select! {
                    changed = self.stop_rx.changed() => {
                        if changed.is_err() || *self.stop_rx.borrow() {
                            return;
                        }
                    }
                    frame = self.frames_rx.recv() => {
                        let Some(frame) = frame else { return };
                        let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                        self.uncommitted.push(frame, voiced);
                    }
                }
            }
        })
    }
}

async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

fn voice_reply_busy(shared: &Shared, turn_tracker: &TurnReplyTracker) -> bool {
    turn_tracker.response_active() || shared.ack_response_pending.load(Ordering::SeqCst)
}

fn advance_playout_clock(
    playout_ends_at: &mut Option<tokio::time::Instant>,
    pcm_bytes: usize,
    sample_rate_hz: u32,
) {
    let samples = pcm_bytes / 2;
    if samples == 0 || sample_rate_hz == 0 {
        return;
    }
    let duration = Duration::from_secs_f64(samples as f64 / f64::from(sample_rate_hz));
    let now = tokio::time::Instant::now();
    let start = playout_ends_at
        .filter(|&end| end > now)
        .unwrap_or(now + PLAYOUT_JITTER_LEAD);
    *playout_ends_at = Some(start + duration);
}

fn voice_still_sounding(shared: &Shared, playout_ends_at: Option<tokio::time::Instant>) -> bool {
    shared.speaker.load(Ordering::SeqCst)
        && playout_ends_at.is_some_and(|end| end > tokio::time::Instant::now())
}

async fn deliver_one_pending_agent_answer(
    plan: &LiveConversationPlan,
    session_id: &str,
    shared: &Shared,
    turn_tracker: &mut TurnReplyTracker,
    pending_resume: &mut Option<ResumePrompt>,
    readback: &mut AgentReadbackState,
    in_flight_agent_answer: &mut Option<PendingAgentAnswer>,
) -> Result<bool, String> {
    let Some(answer) = shared.pop_pending_agent_answer() else {
        return Ok(false);
    };
    let guidance = DuplexGuidance::new(answer.text.clone()).with_speak_now(true);
    match plan
        .sessions
        .send_guidance(&plan.owner_id, session_id, guidance)
        .await
    {
        Ok(()) => {
            if answer.suppress_pane_mirror {
                readback.expect_readback();
            }
            *in_flight_agent_answer = Some(answer);
            *pending_resume = None;
            turn_tracker.mark_resume_sent();
            Ok(true)
        }
        Err(error) => {
            shared.requeue_pending_agent_answer(answer);
            Err(reconnect::daemon_error_reason(&error))
        }
    }
}

async fn run_live_conversation(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    plan: LiveConversationPlan,
    mut current: crate::voice_capabilities::StartedDuplexSession,
    mut frames_rx: mpsc::Receiver<Vec<u8>>,
    mut stop_rx: watch::Receiver<bool>,
    shared: Arc<Shared>,
) {
    let mut captions = Captions::default();
    let mut history: Vec<TranscriptTurn> = Vec::new();
    let mut uncommitted = UncommittedUserAudio::default();
    let mut turn_tracker = TurnReplyTracker::default();
    let mut pending_resume: Option<ResumePrompt> = None;
    let mut policy = ReconnectPolicy::new(TurnEnd::Certain);
    let mut in_flight_agent_answer: Option<PendingAgentAnswer> = None;

    let end_reason: Option<String> = 'session: loop {
        let session_started_at = Instant::now();
        let mut session_healthy = false;
        let session_id = current.summary.session_id.clone();
        let input_rate_hz = current.summary.input_sample_rate_hz;
        let mut readback = AgentReadbackState::Mirror;
        if let Some(unheard) = in_flight_agent_answer.take() {
            shared.requeue_pending_agent_answer(unheard);
        }
        shared.ack_response_pending.store(false, Ordering::SeqCst);
        shared.set_active_session_id(Some(session_id.clone()));

        // Replay uncommitted user speech buffered before/during reconnect without discarding it
        // until the new session commits it, so an immediate setting refusal never drops words.
        let mut initial_failure: Option<String> = None;
        for chunk in &uncommitted.chunks {
            let pcm = crate::calls::resample_pcm16_linear(
                chunk,
                VOICE_CONVERSATION_INPUT_RATE_HZ,
                input_rate_hz,
            );
            if !pcm.is_empty() {
                if let Err(error) = plan
                    .sessions
                    .send_audio_pcm16(&plan.owner_id, &session_id, &pcm)
                    .await
                {
                    initial_failure = Some(reconnect::daemon_error_reason(&error));
                    break;
                }
            }
        }

        if initial_failure.is_none() && !uncommitted.voiced {
            if let Err(reason) = deliver_one_pending_agent_answer(
                &plan,
                &session_id,
                &shared,
                &mut turn_tracker,
                &mut pending_resume,
                &mut readback,
                &mut in_flight_agent_answer,
            )
            .await
            {
                initial_failure = Some(reason);
            }
        }

        if initial_failure.is_none() && shared.in_flight_agent_work.load(Ordering::SeqCst) == 0 {
            if let Some(resume) = pending_resume {
                let prompt_text = match resume {
                    ResumePrompt::UnansweredUser => {
                        "Answer the person's last message briefly and naturally."
                    }
                    ResumePrompt::InterruptedReply => {
                        "Your previous reply was interrupted mid-sentence by a brief connection drop. \
                         Briefly finish your answer naturally."
                    }
                };
                let guidance = DuplexGuidance::new(prompt_text).with_speak_now(true);
                match plan
                    .sessions
                    .send_guidance(&plan.owner_id, &session_id, guidance)
                    .await
                {
                    Ok(()) => {
                        pending_resume = None;
                        turn_tracker.mark_resume_sent();
                    }
                    Err(error) => {
                        initial_failure = Some(reconnect::daemon_error_reason(&error));
                    }
                }
            }
        }

        let drop_reason: Option<String> = if let Some(reason) = initial_failure {
            Some(reason)
        } else {
            let mut person_speaking = false;
            let mut deferred_answer_flush: Option<tokio::time::Instant> = None;
            let mut playout_ends_at: Option<tokio::time::Instant> = None;
            let mut playout_finish_deadline: Option<tokio::time::Instant> = None;
            loop {
                if shared.closed.load(Ordering::SeqCst) || *stop_rx.borrow() {
                    break None;
                }
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break None;
                        }
                    }
                    frame = frames_rx.recv() => {
                        let Some(frame) = frame else { break None };
                        let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                        if voiced && !uncommitted.voiced {
                            turn_tracker.on_user_speech_activity();
                        }
                        let pcm = crate::calls::resample_pcm16_linear(
                            &frame,
                            VOICE_CONVERSATION_INPUT_RATE_HZ,
                            input_rate_hz,
                        );
                        uncommitted.push(frame, voiced);
                        if !pcm.is_empty() {
                            if let Err(error) = plan
                                .sessions
                                .send_audio_pcm16(&plan.owner_id, &session_id, &pcm)
                                .await
                            {
                                break Some(reconnect::daemon_error_reason(&error));
                            }
                        }
                    }
                    () = shared.speaker_changed.notified() => {
                        playout_ends_at = None;
                        playout_finish_deadline = None;
                        if !voice_reply_busy(&shared, &turn_tracker) {
                            if shared.view().state == VoiceConversationState::Speaking {
                                shared.set_state(VoiceConversationState::Listening);
                            }
                            if !person_speaking && deferred_answer_flush.is_none() {
                                if let Err(reason) = deliver_one_pending_agent_answer(
                                    &plan,
                                    &session_id,
                                    &shared,
                                    &mut turn_tracker,
                                    &mut pending_resume,
                                    &mut readback,
                                    &mut in_flight_agent_answer,
                                )
                                .await
                                {
                                    break Some(reason);
                                }
                            }
                        }
                    }
                    () = shared.agent_answer_ready.notified() => {
                        if !voice_reply_busy(&shared, &turn_tracker)
                            && !voice_still_sounding(&shared, playout_ends_at)
                            && !person_speaking
                            && deferred_answer_flush.is_none()
                        {
                            if let Err(reason) = deliver_one_pending_agent_answer(
                                &plan,
                                &session_id,
                                &shared,
                                &mut turn_tracker,
                                &mut pending_resume,
                                &mut readback,
                                &mut in_flight_agent_answer,
                            )
                            .await
                            {
                                break Some(reason);
                            }
                        }
                    }
                    () = sleep_until_optional(playout_finish_deadline), if playout_finish_deadline.is_some() => {
                        playout_ends_at = None;
                        playout_finish_deadline = None;
                        if !voice_reply_busy(&shared, &turn_tracker) {
                            if shared.view().state == VoiceConversationState::Speaking {
                                shared.set_state(VoiceConversationState::Listening);
                            }
                            if !person_speaking && deferred_answer_flush.is_none() {
                                if let Err(reason) = deliver_one_pending_agent_answer(
                                    &plan,
                                    &session_id,
                                    &shared,
                                    &mut turn_tracker,
                                    &mut pending_resume,
                                    &mut readback,
                                    &mut in_flight_agent_answer,
                                )
                                .await
                                {
                                    break Some(reason);
                                }
                            }
                        }
                    }
                    () = sleep_until_optional(deferred_answer_flush), if deferred_answer_flush.is_some() => {
                        deferred_answer_flush = None;
                        if !voice_reply_busy(&shared, &turn_tracker)
                            && !voice_still_sounding(&shared, playout_ends_at)
                            && !person_speaking
                        {
                            if let Err(reason) = deliver_one_pending_agent_answer(
                                &plan,
                                &session_id,
                                &shared,
                                &mut turn_tracker,
                                &mut pending_resume,
                                &mut readback,
                                &mut in_flight_agent_answer,
                            )
                            .await
                            {
                                break Some(reason);
                            }
                        }
                    }
                    action = current.actions.recv() => {
                        let action = match action {
                            Ok(action) => action,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => {
                                break Some("The voice service closed the conversation.".to_owned());
                            }
                        };
                        match action {
                            DuplexAction::PlayAudio {
                                pcm,
                                sample_rate_hz,
                            } => {
                                session_healthy = true;
                                in_flight_agent_answer = None;
                                turn_tracker.on_audio_played(false);
                                shared.set_state(VoiceConversationState::Speaking);
                                if shared.speaker.load(Ordering::SeqCst) {
                                    advance_playout_clock(
                                        &mut playout_ends_at,
                                        pcm.len(),
                                        sample_rate_hz,
                                    );
                                    let seq = shared.audio_seq.fetch_add(1, Ordering::SeqCst);
                                    let _ = shared.feed.send(VoiceConversationFeedEvent::Audio {
                                        seq,
                                        sample_rate_hz,
                                        pcm_base64: base64::engine::general_purpose::STANDARD.encode(pcm),
                                    });
                                }
                            }
                            DuplexAction::Transcript { role, text } => {
                                session_healthy = true;
                                let is_user = role.eq_ignore_ascii_case("user");
                                let speaker = if is_user {
                                    VoiceCaptionSpeaker::Person
                                } else {
                                    VoiceCaptionSpeaker::Voice
                                };
                                let mirror_caption = is_user || readback.should_mirror_voice();
                                if let Some(caption) = captions.add(speaker, &text) {
                                    if mirror_caption {
                                        let _ = shared.history_mirror.send(caption.clone());
                                    }
                                    let _ = shared.feed.send(caption);
                                }
                                let trimmed = text.trim();
                                if !trimmed.is_empty() {
                                    history.push(TranscriptTurn {
                                        role: if is_user { "Person" } else { "Assistant" },
                                        text: trimmed.to_owned(),
                                    });
                                    if history.len() > MAX_CONVERSATION_HISTORY_TURNS {
                                        let drop_n = history.len() - MAX_CONVERSATION_HISTORY_TURNS;
                                        history.drain(..drop_n);
                                    }
                                }
                                if is_user {
                                    uncommitted.clear();
                                    turn_tracker.on_user_transcript_committed(false);
                                }
                            }
                            DuplexAction::AgentToolCompleted { .. } => {
                                session_healthy = true;
                                deferred_answer_flush = None;
                                // Sending the tool ack triggers an immediate voice reply; wait for
                                // ResponseFinished before injecting a fast background answer so we
                                // never collide with `conversation_already_has_active_response`.
                                turn_tracker.set_response_active(true);
                            }
                            DuplexAction::StopPlayback => {
                                shared.ack_response_pending.store(false, Ordering::SeqCst);
                                playout_ends_at = None;
                                playout_finish_deadline = None;
                                if let Some(unheard) = in_flight_agent_answer.take() {
                                    shared.requeue_pending_agent_answer(unheard);
                                }
                                readback.on_barge_in();
                                turn_tracker.on_stop_playback();
                                captions.close_line();
                                let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
                                shared.set_state(VoiceConversationState::Listening);
                            }
                            DuplexAction::Mark(mark) => match mark {
                                DuplexMark::CallerSpeechStarted => {
                                    person_speaking = true;
                                    deferred_answer_flush = None;
                                    if let Some(unheard) = in_flight_agent_answer.take() {
                                        shared.requeue_pending_agent_answer(unheard);
                                    }
                                    readback.on_barge_in();
                                    turn_tracker.on_user_speech_activity();
                                }
                                DuplexMark::CallerWords => {
                                    turn_tracker.on_user_speech_activity();
                                }
                                DuplexMark::CallerSpeechStopped => {
                                    person_speaking = false;
                                    if !voice_reply_busy(&shared, &turn_tracker)
                                        && !voice_still_sounding(&shared, playout_ends_at)
                                    {
                                        deferred_answer_flush = Some(
                                            tokio::time::Instant::now() + POST_SPEECH_ANSWER_QUIET,
                                        );
                                    }
                                }
                                DuplexMark::ResponseStarted => {
                                    shared.ack_response_pending.store(false, Ordering::SeqCst);
                                    playout_finish_deadline = None;
                                    person_speaking = false;
                                    deferred_answer_flush = None;
                                    readback.on_response_started();
                                    uncommitted.clear();
                                    turn_tracker.on_response_started(false);
                                }
                                DuplexMark::ResponseFinished => {
                                    shared.ack_response_pending.store(false, Ordering::SeqCst);
                                    in_flight_agent_answer = None;
                                    readback.on_response_finished();
                                    captions.close_line();
                                    turn_tracker.on_response_finished(false);
                                    if voice_still_sounding(&shared, playout_ends_at) {
                                        playout_finish_deadline = playout_ends_at;
                                    } else {
                                        playout_ends_at = None;
                                        playout_finish_deadline = None;
                                        if shared.view().state == VoiceConversationState::Speaking {
                                            shared.set_state(VoiceConversationState::Listening);
                                        }
                                        if !person_speaking && deferred_answer_flush.is_none() {
                                            if let Err(reason) = deliver_one_pending_agent_answer(
                                                &plan,
                                                &session_id,
                                                &shared,
                                                &mut turn_tracker,
                                                &mut pending_resume,
                                                &mut readback,
                                                &mut in_flight_agent_answer,
                                            )
                                            .await
                                            {
                                                break Some(reason);
                                            }
                                        }
                                    }
                                }
                                DuplexMark::CallerWordless => {}
                            },
                            DuplexAction::Closed { reason } => {
                                break Some(reason.unwrap_or_else(|| {
                                    "The voice service closed the conversation.".to_owned()
                                }));
                            }
                            _ => {}
                        }
                    }
                }
            }
        };

        let was_mid_reply = turn_tracker.response_active()
            || matches!(pending_resume, Some(ResumePrompt::InterruptedReply));
        let drop_reason = match drop_reason {
            Some(reason) => {
                Some(reconnect::resolve_drop_reason(reason, &mut current.actions).await)
            }
            None => None,
        };
        let _ = plan
            .sessions
            .stop_session(&plan.owner_id, &session_id)
            .await;
        shared.set_active_session_id(None);

        let Some(drop_reason) = drop_reason else {
            break 'session None;
        };
        if shared.closed.load(Ordering::SeqCst) || *stop_rx.borrow() {
            break 'session None;
        }

        let (turn_end, allow_setting_retry, minimal_setup) = match policy.on_drop(
            &drop_reason,
            session_healthy,
            session_started_at.elapsed(),
            "voice.conversation",
            &conversation_id,
        ) {
            DropDecision::Retry {
                turn_end,
                allow_setting_retry,
                minimal_setup,
            } => (turn_end, allow_setting_retry, minimal_setup),
            DropDecision::Stop(final_reason) => break 'session Some(final_reason),
        };

        let mut pump = ConversationReconnectPump {
            frames_rx: &mut frames_rx,
            stop_rx: &mut stop_rx,
            shared: &shared,
            uncommitted: &mut uncommitted,
        };
        let params = ReconnectParams {
            sessions: &plan.sessions,
            retry_backoffs: &plan.retry_backoffs,
            budget: reconnect::MID_SESSION_RECONNECT_BUDGET,
            attempt_timeout: reconnect::MID_SESSION_RECONNECT_ATTEMPT_TIMEOUT,
            outer_deadline: None,
            initial_reason: &drop_reason,
            allow_setting_retry,
            minimal_setup,
            log_component: "voice.conversation",
            scope_id: &conversation_id,
        };
        let outcome = reconnect::reconnect_duplex_session(
            params,
            || {
                let working_note = (shared.in_flight_agent_work.load(Ordering::SeqCst) > 0).then_some(
                    "The agent is currently working on the person's previous request; wait for its \
                     answer and do not call ask_chariox_agent again for the same request unless the \
                     person asks something new.",
                );
                let instructions = reconnect::build_reconnect_instructions(
                    &plan.base_instructions,
                    "conversation",
                    &history,
                    working_note,
                );
                StartDuplexSessionRequest {
                    owner_id: plan.owner_id.clone(),
                    provider_id: plan.provider_id.clone(),
                    room_session_id: plan.room_session_id.clone(),
                    agent_id: plan.agent_id.clone(),
                    voice: plan.voice.clone(),
                    instructions: Some(instructions),
                    tool_description: Some(TALK_AGENT_TOOL_DESCRIPTION.to_owned()),
                    vault: plan.vault.clone(),
                    invoker: Arc::clone(&plan.invoker),
                    turn_end,
                }
            },
            &mut pump,
        )
        .await;

        match outcome {
            ReconnectResult::Reconnected(next_session) => {
                current = next_session;
                let has_agent_work = shared.in_flight_agent_work.load(Ordering::SeqCst) > 0
                    || shared.has_pending_agent_answers();
                pending_resume = if has_agent_work {
                    turn_tracker.set_response_active(false);
                    None
                } else {
                    turn_tracker.plan_resume(uncommitted.voiced, was_mid_reply)
                };
                continue 'session;
            }
            ReconnectResult::Failed(final_reason) => break 'session Some(final_reason),
            ReconnectResult::Ended => break 'session None,
        }
    };

    let Some(reason) = end_reason else {
        return;
    };
    if shared.closed.load(Ordering::SeqCst) {
        return;
    }
    shared.closed.store(true, Ordering::SeqCst);
    shared.abort_agent_tasks();
    let Some(conversations) = conversations.upgrade() else {
        return;
    };
    if conversations.open().remove(&conversation_id).is_some() {
        shared.send_ended(reason);
    }
}

/// A reply that has gone quiet this long is finished: what is left unsaid is said.
const READ_ALOUD_QUIET: Duration = Duration::from_millis(1200);

async fn read_aloud(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    owner_id: String,
    voice: Arc<crate::voice::VoiceService>,
    vault: Option<UserCredentialVaultConfig>,
    mut replies: broadcast::Receiver<crate::voice::replies::ReplyText>,
    shared: Arc<Shared>,
) {
    use crate::voice::replies::ReplySignal;
    let mut splitter = crate::voice::replies::SentenceSplitter::starting_early();
    let mut captions = Captions::default();
    let mut pending = std::collections::VecDeque::new();
    let mut unsaid = false;
    let mut seen_drain_gen = shared.read_aloud_drain_gen.load(Ordering::SeqCst);
    let reason = loop {
        if shared.read_aloud_paused.load(Ordering::SeqCst) {
            unsaid = false;
            splitter.clear_unsaid();
            pending.clear();
            voice.cancel_speak(&owner_id, None);
            let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
            captions.close_line();
            shared.set_state(VoiceConversationState::Listening);
            while shared.read_aloud_paused.load(Ordering::SeqCst) {
                tokio::select! {
                    biased;
                    () = shared.read_aloud_pause_changed.notified() => {}
                    piece = replies.recv() => match piece {
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
            seen_drain_gen = shared.read_aloud_drain_gen.load(Ordering::SeqCst);
            while replies.try_recv().is_ok() {}
            continue;
        }
        let drain_gen = shared.read_aloud_drain_gen.load(Ordering::SeqCst);
        if drain_gen != seen_drain_gen {
            seen_drain_gen = drain_gen;
            unsaid = false;
            splitter.clear_unsaid();
            pending.clear();
            while replies.try_recv().is_ok() {}
        }
        let piece = if let Some(queued) = pending.pop_front() {
            Some(queued)
        } else {
            tokio::select! {
                biased;
                () = shared.read_aloud_pause_changed.notified() => continue,
                piece = replies.recv() => match piece {
                    Ok(piece) => Some(piece),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break "The agent is gone.".to_owned(),
                },
                () = tokio::time::sleep(READ_ALOUD_QUIET), if unsaid => None,
            }
        };
        let pieces = match piece {
            Some(piece) => match piece.signal {
                ReplySignal::Chunk => {
                    unsaid = true;
                    splitter.pieces(&piece)
                }
                ReplySignal::TurnComplete => {
                    unsaid = false;
                    splitter.finish_turn()
                }
                ReplySignal::TurnCancelled => {
                    unsaid = false;
                    splitter.clear_unsaid();
                    pending.clear();
                    voice.cancel_speak(&owner_id, None);
                    let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
                    captions.close_line();
                    shared.set_state(VoiceConversationState::Listening);
                    Vec::new()
                }
            },
            None => {
                unsaid = false;
                splitter.last_pieces()
            }
        };
        let mut failed = None;
        let mut cancelled = false;
        for piece in pieces {
            if shared.read_aloud_paused.load(Ordering::SeqCst) {
                cancelled = true;
                break;
            }
            while let Ok(incoming) = replies.try_recv() {
                if incoming.signal == ReplySignal::TurnCancelled {
                    cancelled = true;
                    break;
                }
                pending.push_back(incoming);
            }
            if cancelled {
                break;
            }
            let words = piece.words(crate::voice::spoken::DEFAULT_MAX_SPOKEN_CHARS);
            if words.is_empty() {
                continue;
            }
            if let Some(caption) = captions.add(VoiceCaptionSpeaker::Voice, &format!("{words} ")) {
                let _ = shared.feed.send(caption);
            }
            let say_fut = say_raw(&voice, &owner_id, &words, vault.clone(), &shared);
            tokio::pin!(say_fut);
            loop {
                tokio::select! {
                    biased;
                    () = shared.read_aloud_pause_changed.notified() => {
                        if shared.read_aloud_paused.load(Ordering::SeqCst) {
                            cancelled = true;
                            break;
                        }
                    }
                    result = &mut say_fut => {
                        if let Err(error) = result {
                            failed = Some(error.to_string());
                        }
                        break;
                    }
                    incoming = replies.recv() => match incoming {
                        Ok(incoming) if incoming.signal == ReplySignal::TurnCancelled => {
                            cancelled = true;
                            break;
                        }
                        Ok(incoming) => pending.push_back(incoming),
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => {
                            failed = Some("The agent is gone.".to_owned());
                            break;
                        }
                    }
                }
            }
            if cancelled || failed.is_some() {
                break;
            }
        }
        if cancelled {
            unsaid = false;
            splitter.clear_unsaid();
            pending.clear();
            voice.cancel_speak(&owner_id, None);
            let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
            captions.close_line();
            shared.set_state(VoiceConversationState::Listening);
            continue;
        }
        if let Some(reason) = failed {
            break reason;
        }
        if !unsaid && pending.is_empty() {
            captions.close_line();
            shared.set_state(VoiceConversationState::Listening);
        }
    };
    let Some(conversations) = conversations.upgrade() else {
        return;
    };
    if conversations.open().remove(&conversation_id).is_some() {
        shared.send_ended(reason);
    }
}

/// Synthesizes one sentence with the person's speech output service and sends its audio down the feed.
pub(super) async fn say_raw(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    sentence: &str,
    vault: Option<UserCredentialVaultConfig>,
    shared: &Shared,
) -> Result<(), DaemonError> {
    let utterance = voice.speak_text(owner_id, sentence, true, vault).await?;
    shared.set_state(VoiceConversationState::Speaking);
    let mut offset = 0;
    loop {
        let chunk = voice.read_audio_chunk(owner_id, &utterance.utterance_id, offset)?;
        offset += base64::engine::general_purpose::STANDARD
            .decode(&chunk.pcm_base64)
            .map(|pcm| pcm.len() as u64)
            .unwrap_or_default();
        if shared.speaker.load(Ordering::SeqCst) && !chunk.pcm_base64.is_empty() {
            let seq = shared.audio_seq.fetch_add(1, Ordering::SeqCst);
            let _ = shared.feed.send(VoiceConversationFeedEvent::Audio {
                seq,
                sample_rate_hz: utterance.sample_rate_hz,
                pcm_base64: chunk.pcm_base64,
            });
        }
        if chunk.eof {
            return Ok(());
        }
    }
}

/// Live captions: the person's words arrive as one line per utterance, the model's in pieces while it talks. Each
/// change carries the whole line so far under its line number, and a client replaces the line it already shows.
#[derive(Default)]
pub(super) struct Captions {
    next_line: u64,
    open: Option<(u64, VoiceCaptionSpeaker, String)>,
}

impl Captions {
    pub(super) fn add(
        &mut self,
        speaker: VoiceCaptionSpeaker,
        text: &str,
    ) -> Option<VoiceConversationFeedEvent> {
        match &mut self.open {
            Some((_, current, line))
                if *current == speaker && speaker == VoiceCaptionSpeaker::Voice =>
            {
                line.push_str(text)
            }
            _ => {
                self.open = Some((self.next_line, speaker, text.to_owned()));
                self.next_line += 1;
            }
        }
        let (line, speaker, text) = self.open.as_ref()?;
        let caption = VoiceConversationFeedEvent::Caption {
            line: *line,
            speaker: *speaker,
            text: text.trim().to_owned(),
        };
        if *speaker == VoiceCaptionSpeaker::Person {
            self.open = None;
        }
        Some(caption)
    }

    pub(super) fn close_line(&mut self) {
        self.open = None;
    }
}

#[cfg(test)]
#[path = "conversation_tests.rs"]
mod tests;
