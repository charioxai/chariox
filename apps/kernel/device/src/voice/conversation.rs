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

use crate::voice::spoken::DEFAULT_MAX_SPOKEN_CHARS;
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
    AgentToolInvoker, AgentToolOutcome, BoxFuture, DuplexAction, DuplexGuidance,
    ToolInvocationOutcome,
};
use crate::voice_capabilities::reconnect::{
    self, DropDecision, ReconnectParams, ReconnectPolicy, ReconnectPump, ReconnectResult,
    ResumePrompt, TranscriptTurn, TurnReplyTracker,
};
use crate::voice_capabilities::{
    DuplexMark, DuplexSessionManager, StartDuplexSessionRequest, TurnEnd,
};

const FEED_BUFFER: usize = 512;
/// Quiet beat after a reply finishes before asking OpenAI Realtime to answer a real user turn
/// spoken during that reply, cancelled if the provider auto-starts the next response.
const POST_REPLY_USER_TURN_QUIET: Duration = Duration::from_millis(350);
const LIVE_FRAME_BACKLOG: usize = 256;
/// Keep up to ~6 s of 16 kHz mono 16-bit audio while reconnecting so words spoken during a drop are heard.
const MAX_UNCOMMITTED_AUDIO_BYTES: usize = VOICE_CONVERSATION_INPUT_RATE_HZ as usize * 2 * 6;
/// Keep ~0.4 s of pre-speech audio before voice onset.
const MAX_UNVOICED_AUDIO_BYTES: usize = VOICE_CONVERSATION_INPUT_RATE_HZ as usize * 2 * 2 / 5;
const MAX_CONVERSATION_HISTORY_TURNS: usize = 32;
/// A conversation nobody watches ends after this long, so a closed tab never leaves a paid live session open.
pub fn unwatched_grace() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if chariox_kernel_base::is_test_harness() {
        return Duration::from_millis(400);
    }
    Duration::from_secs(15)
}

/// Matches `JITTER_LEAD_SECS = 0.04` in `browser-live-audio.ts` when an empty playout queue starts.
const PLAYOUT_JITTER_LEAD: Duration = Duration::from_millis(40);

/// Talk-specific `ask_chariox_agent` tool description (separate from Calls so Calls stay untouched).
pub const TALK_AGENT_TOOL_DESCRIPTION: &str =
    "Ask the person's Chariox agent to do work. Call ONLY when the request needs the person's own \
     files, data, or account context, work or status in the Room, running commands or tools, or \
     taking an action (including placing a phone call). Do NOT call for general questions, \
     explanations, math, or conversation you can answer yourself.";

/// What the live model is told before the person says anything.
pub fn conversation_instructions(agent_name: &str) -> String {
    format!(
        "You are the voice of {agent_name}, the person's Chariox agent, in a live spoken conversation with the \
         person you work for. Keep replies short and natural, in the language the person is speaking. \
         Answer simple questions directly yourself without calling any tool: general knowledge, explanations, \
         math, ideas, follow-ups, and normal conversation do not need a tool. Call ask_chariox_agent ONLY when \
         the person asks about their own files, code, data, or account context, asks for work or status in the \
         Room, or asks to run commands, use tools, or take an action (including placing a phone call). Pass \
         their request in their own words, right away without asking to confirm first, and tell them in a few \
         words in the person's language that you asked {agent_name} without claiming any result before the reply \
         arrives. Then tell them the answer briefly and naturally in the same language. Never read code, diffs, \
         logs or long lists aloud: summarize them."
    )
}

pub fn conversation_error(code: &str, message: impl Into<String>) -> DaemonError {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveResponse {
    /// Direct voice reply, handover sentence, or spoken failure reason: mirror into pane history.
    Mirror,
    /// Reading aloud an answer that already stands in pane history: suppress pane mirroring for
    /// this entire response (including any transcript flushed when the provider cancels).
    Readback,
}

/// Base sequence number for detached post-reconnect readbacks sent from `conversation.rs` so
/// they never collide with per-session tool readback IDs allocated by `DuplexSessionManager`.
const DETACHED_READBACK_ID_BASE: u64 = 1 << 62;

/// Tracks whether the live voice's current spoken reply is reading aloud an answer that already
/// stands in the agent's pane history, keyed by each answer's `readback_id` so overlapping or
/// late readbacks never collide with intervening in-band replies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AgentReadbackState {
    /// Sequence numbers of pane-stored agent answers handed to the live voice whose readback
    /// response has not yet started (bounded so stale entries cannot accumulate unboundedly).
    pending_readbacks: std::collections::BTreeSet<u64>,
    /// Mirror decision bound to the response currently in flight, if any.
    active_response: Option<ActiveResponse>,
}

impl AgentReadbackState {
    const MAX_PENDING_READBACKS: usize = 64;

    fn expect_readback(&mut self, readback_id: u64) {
        if self.pending_readbacks.len() >= Self::MAX_PENDING_READBACKS {
            let _ = self.pending_readbacks.pop_first();
        }
        self.pending_readbacks.insert(readback_id);
    }

    fn on_response_started(&mut self) {
        self.active_response = Some(ActiveResponse::Mirror);
    }

    fn on_readback_response_started(&mut self, readback_id: u64) {
        if self.pending_readbacks.remove(&readback_id) {
            self.active_response = Some(ActiveResponse::Readback);
        } else {
            self.active_response = Some(ActiveResponse::Mirror);
        }
    }

    fn on_out_of_band_response_started(&mut self) {
        self.active_response = Some(ActiveResponse::Readback);
    }

    fn on_response_finished(&mut self) {
        self.active_response = None;
    }

    fn should_mirror_voice(&mut self) -> bool {
        let active = self.active_response.get_or_insert(ActiveResponse::Mirror);
        matches!(active, ActiveResponse::Mirror)
    }
}

/// What the feed, the invoker and the action pump share.
pub struct Shared {
    view: Mutex<VoiceConversationView>,
    pub feed: broadcast::Sender<VoiceConversationFeedEvent>,
    history_mirror: broadcast::Sender<VoiceConversationFeedEvent>,
    speaker: AtomicBool,
    speaker_changed: tokio::sync::Notify,
    audio_seq: AtomicU64,
    last_pushed_seq: Mutex<Option<u64>>,
    watchers: AtomicUsize,
    read_aloud_paused: AtomicBool,
    read_aloud_pause_changed: tokio::sync::Notify,
    read_aloud_drain_gen: AtomicU64,
    active_session_id: Mutex<Option<String>>,
    in_flight_agent_work: AtomicUsize,
    pending_agent_answers: Mutex<VecDeque<AgentToolOutcome>>,
    agent_answer_ready: Notify,
    next_detached_readback_id: AtomicU64,
    agent_tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    closed: AtomicBool,
}

impl Shared {
    pub fn new(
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
            speaker_changed: tokio::sync::Notify::new(),
            audio_seq: AtomicU64::new(0),
            last_pushed_seq: Mutex::new(None),
            watchers: AtomicUsize::new(0),
            read_aloud_paused: AtomicBool::new(false),
            read_aloud_pause_changed: tokio::sync::Notify::new(),
            read_aloud_drain_gen: AtomicU64::new(0),
            active_session_id: Mutex::new(None),
            in_flight_agent_work: AtomicUsize::new(0),
            pending_agent_answers: Mutex::new(VecDeque::new()),
            agent_answer_ready: Notify::new(),
            next_detached_readback_id: AtomicU64::new(1),
            agent_tasks: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        })
    }

    fn allocate_detached_readback_id(&self) -> u64 {
        DETACHED_READBACK_ID_BASE
            + self
                .next_detached_readback_id
                .fetch_add(1, Ordering::SeqCst)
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

    fn pop_pending_agent_answer(&self) -> Option<AgentToolOutcome> {
        self.pending_agent_answers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pop_front()
    }

    fn requeue_pending_agent_answer(&self, answer: AgentToolOutcome) {
        self.pending_agent_answers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push_front(answer);
    }

    fn view(&self) -> MutexGuard<'_, VoiceConversationView> {
        self.view.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn set_state(&self, state: VoiceConversationState) {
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

    /// Enters `Speaking` unless the agent is currently `Thinking` (or already `Speaking`).
    pub fn enter_speaking(&self) {
        let changed = {
            let mut view = self.view();
            if view.state != VoiceConversationState::Thinking
                && view.state != VoiceConversationState::Speaking
            {
                view.state = VoiceConversationState::Speaking;
                true
            } else {
                false
            }
        };
        if changed {
            let _ = self.feed.send(VoiceConversationFeedEvent::State {
                state: VoiceConversationState::Speaking,
            });
        }
    }

    /// Leaves `Speaking` for `Listening` when a reply finishes cleanly, without disturbing `Thinking`.
    pub fn leave_speaking(&self) -> bool {
        let changed = {
            let mut view = self.view();
            if view.state == VoiceConversationState::Speaking {
                view.state = VoiceConversationState::Listening;
                true
            } else {
                false
            }
        };
        if changed {
            let _ = self.feed.send(VoiceConversationFeedEvent::State {
                state: VoiceConversationState::Listening,
            });
        }
        changed
    }

    /// Stops playback and leaves `Speaking` when a reply is cut short by a drop, error, cancellation,
    /// or conversation end, without disturbing `Thinking`.
    pub fn stop_speaking(&self) -> bool {
        let was_speaking = {
            let mut view = self.view();
            if view.state == VoiceConversationState::Speaking {
                view.state = VoiceConversationState::Listening;
                true
            } else {
                false
            }
        };
        if was_speaking {
            let _ = self.feed.send(VoiceConversationFeedEvent::StopPlayback);
            let _ = self.feed.send(VoiceConversationFeedEvent::State {
                state: VoiceConversationState::Listening,
            });
        }
        was_speaking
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
                interrupt_response: false,
                stream_handover_speech: true,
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
            invoker: Arc::new(ThinkingInvoker {
                inner: new.invoker,
                shared: Arc::clone(&shared),
            }),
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
            follower.stop_speaking();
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
        if !speaker {
            conversation.shared.speaker_changed.notify_one();
            if let Some(session_id) = conversation.shared.active_session_id() {
                self.sessions.cancel_speech(owner_id, &session_id);
            }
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
        conversation.shared.stop_speaking();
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
        tokio::time::sleep(unwatched_grace()).await;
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

/// Delay before the first soft waiting chime while the agent is still thinking with no sentence yet.
const WAITING_CHIME_FIRST_DELAY: Duration = Duration::from_millis(4500);
/// Interval between subsequent soft waiting chimes until the first sentence arrives.
const WAITING_CHIME_INTERVAL: Duration = Duration::from_secs(5);
const WAITING_CHIME_RATE_HZ: u32 = 24_000;

/// Synthesizes a quiet, short warm tone (120 ms, 24 kHz PCM16LE) so the person hears a gentle
/// sound of life during a long handover wait without colliding with spoken replies.
fn waiting_chime_pcm_base64() -> String {
    let samples = (WAITING_CHIME_RATE_HZ as usize * 120) / 1000;
    let mut pcm = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let t = i as f32 / WAITING_CHIME_RATE_HZ as f32;
        let progress = i as f32 / samples as f32;
        let envelope = (std::f32::consts::PI * progress).sin();
        let wave = (2.0 * std::f32::consts::PI * 523.25 * t).sin() * 0.65
            + (2.0 * std::f32::consts::PI * 659.25 * t).sin() * 0.35;
        let sample = (wave * envelope * 1600.0).clamp(-32767.0, 32767.0) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(pcm)
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn spawn_waiting_chime(shared: Arc<Shared>) -> Option<AbortOnDrop> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    let handle = runtime.spawn(async move {
        let chime = waiting_chime_pcm_base64();
        tokio::time::sleep(WAITING_CHIME_FIRST_DELAY).await;
        loop {
            if shared.speaker.load(Ordering::SeqCst)
                && shared.view().state == VoiceConversationState::Thinking
            {
                let seq = shared.audio_seq.fetch_add(1, Ordering::SeqCst);
                let _ = shared.feed.send(VoiceConversationFeedEvent::Audio {
                    seq,
                    sample_rate_hz: WAITING_CHIME_RATE_HZ,
                    pcm_base64: chime.clone(),
                });
            }
            tokio::time::sleep(WAITING_CHIME_INTERVAL).await;
        }
    });
    Some(AbortOnDrop(handle.abort_handle()))
}

/// Shows "thinking" while the agent works on a request the live model passed to it, plays a gentle
/// sound-of-life chime during long waits before the first answer sentence streams, and keeps
/// in-flight pane-agent work alive across a mid-conversation live-voice WebSocket drop so the
/// finished answer is still spoken on the reconnected session.
struct ThinkingInvoker {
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
        Box::pin(async move {
            self.invoke_agent_outcome(session_id, agent_id, prompt)
                .await
                .map(|outcome| outcome.text)
        })
    }

    fn invoke_agent_outcome<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<AgentToolOutcome, DaemonError>> {
        let inner = Arc::clone(&self.inner);
        let shared = Arc::clone(&self.shared);
        let session_id = session_id.to_owned();
        let agent_id = agent_id.to_owned();
        let prompt = prompt.to_owned();
        Box::pin(async move {
            shared.in_flight_agent_work.fetch_add(1, Ordering::SeqCst);
            shared.set_state(VoiceConversationState::Thinking);
            let _chime = spawn_waiting_chime(Arc::clone(&shared));
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            let shared_task = Arc::clone(&shared);
            let handle = tokio::spawn(async move {
                let result = inner
                    .invoke_agent_outcome(&session_id, &agent_id, &prompt)
                    .await;
                let remaining = shared_task
                    .in_flight_agent_work
                    .fetch_sub(1, Ordering::SeqCst)
                    .saturating_sub(1);
                if shared_task.closed.load(Ordering::SeqCst) {
                    return;
                }
                match reply_tx.send(result) {
                    Ok(()) => {
                        if remaining == 0
                            && !shared_task.has_pending_agent_answers()
                            && shared_task.view().state == VoiceConversationState::Thinking
                        {
                            shared_task.set_state(VoiceConversationState::Listening);
                        }
                    }
                    Err(detached_result) => {
                        let stored_in_pane = detached_result.as_ref().is_ok_and(|answer| {
                            answer.stored_in_pane && !answer.text.trim().is_empty()
                        });
                        let spoken = match detached_result {
                            Ok(answer) if !answer.text.trim().is_empty() => format!(
                                "The agent finished working on the person's request and replied:\n{}\n\
                                 Tell the person this answer briefly and naturally.",
                                answer.text.trim()
                            ),
                            Ok(_) => "The agent finished working on the person's request. \
                                      Let the person know briefly."
                                .to_owned(),
                            Err(error) => format!(
                                "The agent could not finish the request: {}. Tell the person briefly.",
                                reconnect::daemon_error_reason(&error)
                            ),
                        };
                        shared_task
                            .pending_agent_answers
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .push_back(AgentToolOutcome {
                                text: spoken,
                                stored_in_pane,
                            });
                        shared_task.agent_answer_ready.notify_one();
                        if remaining == 0
                            && !shared_task.has_pending_agent_answers()
                            && shared_task.view().state == VoiceConversationState::Thinking
                        {
                            shared_task.set_state(VoiceConversationState::Listening);
                        }
                    }
                }
            });
            {
                let mut tasks = shared
                    .agent_tasks
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                tasks.retain(|existing| !existing.is_finished());
                tasks.push(handle.abort_handle());
            }
            match reply_rx.await {
                Ok(result) => result,
                Err(_) => Err(conversation_error(
                    "voice_conversation_ended",
                    "The voice conversation ended before the agent finished.",
                )),
            }
        })
    }

    fn invoke_agent_streaming<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
        on_sentence: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> BoxFuture<'a, Result<ToolInvocationOutcome, DaemonError>> {
        let inner = Arc::clone(&self.inner);
        let shared = Arc::clone(&self.shared);
        let session_id = session_id.to_owned();
        let agent_id = agent_id.to_owned();
        let prompt = prompt.to_owned();
        Box::pin(async move {
            shared.in_flight_agent_work.fetch_add(1, Ordering::SeqCst);
            shared.set_state(VoiceConversationState::Thinking);
            let chime = Arc::new(Mutex::new(spawn_waiting_chime(Arc::clone(&shared))));
            let (inner_tx, mut inner_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let chime_for_forwarder = Arc::clone(&chime);
            let shared_for_forwarder = Arc::clone(&shared);
            let forwarder = tokio::spawn(async move {
                while let Some(sentence) = inner_rx.recv().await {
                    // Stop the waiting chime as soon as the first real answer sentence arrives.
                    let _ = chime_for_forwarder
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if shared_for_forwarder.view().state == VoiceConversationState::Thinking {
                        shared_for_forwarder.set_state(VoiceConversationState::Speaking);
                    }
                    if on_sentence.send(sentence).is_err() {
                        break;
                    }
                }
            });
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            let shared_task = Arc::clone(&shared);
            let chime_for_task = Arc::clone(&chime);
            let handle = tokio::spawn(async move {
                let result = inner
                    .invoke_agent_streaming(&session_id, &agent_id, &prompt, inner_tx)
                    .await;
                let _ = forwarder.await;
                let _ = chime_for_task
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                let remaining = shared_task
                    .in_flight_agent_work
                    .fetch_sub(1, Ordering::SeqCst)
                    .saturating_sub(1);
                if shared_task.closed.load(Ordering::SeqCst) {
                    return;
                }
                match reply_tx.send(result) {
                    Ok(()) => {
                        if remaining == 0
                            && !shared_task.has_pending_agent_answers()
                            && shared_task.view().state == VoiceConversationState::Thinking
                        {
                            shared_task.set_state(VoiceConversationState::Listening);
                        }
                    }
                    Err(detached_result) => {
                        let stored_in_pane = detached_result.as_ref().is_ok_and(|answer| {
                            answer.stored_in_pane && !answer.reply.trim().is_empty()
                        });
                        let spoken = match detached_result {
                            Ok(answer) if !answer.reply.trim().is_empty() => format!(
                                "The agent finished working on the person's request and replied:\n{}\n\
                                 Tell the person this answer briefly and naturally.",
                                answer.reply.trim()
                            ),
                            Ok(_) => "The agent finished working on the person's request. \
                                      Let the person know briefly."
                                .to_owned(),
                            Err(error) => format!(
                                "The agent could not finish the request: {}. Tell the person briefly.",
                                reconnect::daemon_error_reason(&error)
                            ),
                        };
                        shared_task
                            .pending_agent_answers
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .push_back(AgentToolOutcome {
                                text: spoken,
                                stored_in_pane,
                            });
                        shared_task.agent_answer_ready.notify_one();
                        if remaining == 0
                            && !shared_task.has_pending_agent_answers()
                            && shared_task.view().state == VoiceConversationState::Thinking
                        {
                            shared_task.set_state(VoiceConversationState::Listening);
                        }
                    }
                }
            });
            {
                let mut tasks = shared
                    .agent_tasks
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                tasks.retain(|existing| !existing.is_finished());
                tasks.push(handle.abort_handle());
            }
            match reply_rx.await {
                Ok(result) => result,
                Err(_) => Err(conversation_error(
                    "voice_conversation_ended",
                    "The voice conversation ended before the agent finished.",
                )),
            }
        })
    }
}

async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Tracks committed user turns against responses so late input transcriptions for an already-answered
/// turn (or an automatically started follow-up) never trigger an unsolicited `response.create`.
#[derive(Default)]
struct PendingFollowUpTurns {
    /// Committed user `item_id`s not yet covered by a `ResponseStarted`.
    unserved_items: std::collections::BTreeSet<String>,
    /// Committed user `item_id`s already covered by a `ResponseStarted` (bounded FIFO).
    served_items: std::collections::VecDeque<String>,
    /// Speech bursts during an active response without a committed `item_id` (fallback for frames
    /// or transports that omit `input_audio_buffer.committed`).
    unserved_unidentified_speech: usize,
    /// Whether the current speech burst was already counted against the active response.
    speech_counted_during_reply: bool,
    /// True once a genuinely unserved user turn has a final transcript with words.
    has_unanswered_words: bool,
}

impl PendingFollowUpTurns {
    const MAX_SERVED_ITEMS: usize = 64;

    fn on_speech_started(&mut self, response_active: bool) {
        self.speech_counted_during_reply = response_active;
        if response_active {
            self.unserved_unidentified_speech += 1;
        }
    }

    fn on_speech_stopped(&mut self, response_active: bool) {
        if response_active && !self.speech_counted_during_reply {
            self.unserved_unidentified_speech += 1;
        }
        self.speech_counted_during_reply = false;
    }

    fn on_turn_committed(&mut self, item_id: String) {
        self.unserved_unidentified_speech = self.unserved_unidentified_speech.saturating_sub(1);
        if !self.served_items.iter().any(|seen| seen == &item_id) {
            self.unserved_items.insert(item_id);
        }
    }

    fn on_response_started(&mut self) {
        for item_id in std::mem::take(&mut self.unserved_items) {
            if !self.served_items.iter().any(|seen| seen == &item_id) {
                self.served_items.push_back(item_id);
                if self.served_items.len() > Self::MAX_SERVED_ITEMS {
                    self.served_items.pop_front();
                }
            }
        }
        self.unserved_unidentified_speech = 0;
        self.speech_counted_during_reply = false;
        self.has_unanswered_words = false;
    }

    fn on_user_transcribed(&mut self, item_id: Option<&str>, has_words: bool) -> bool {
        match item_id {
            Some(id) => {
                if self.served_items.iter().any(|seen| seen == id) {
                    return self.has_unanswered_words;
                }
                if self.unserved_items.contains(id) {
                    if has_words {
                        self.has_unanswered_words = true;
                    } else {
                        self.unserved_items.remove(id);
                    }
                } else if self.unserved_unidentified_speech > 0 {
                    self.unserved_unidentified_speech -= 1;
                    if has_words {
                        self.has_unanswered_words = true;
                    }
                }
            }
            None => {
                if self.unserved_unidentified_speech > 0 {
                    self.unserved_unidentified_speech -= 1;
                    if has_words {
                        self.has_unanswered_words = true;
                    }
                } else if !self.unserved_items.is_empty() && has_words {
                    self.has_unanswered_words = true;
                }
            }
        }
        self.has_unanswered_words
    }

    fn has_unanswered_words(&self) -> bool {
        self.has_unanswered_words
    }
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

#[derive(Default)]
struct TalkReplies {
    playout_ends_at: Option<tokio::time::Instant>,
    captions: Captions,
    response_active: bool,
    person_speaking: bool,
    pending_turns: PendingFollowUpTurns,
    deferred_user_reply: Option<tokio::time::Instant>,
    readback: AgentReadbackState,
}

impl TalkReplies {
    fn finish_playout(&mut self, shared: &Shared) {
        self.playout_ends_at = None;
        if self.response_active {
            return;
        }
        if shared.in_flight_agent_work.load(Ordering::SeqCst) == 0 {
            shared.leave_speaking();
        }
        if self.pending_turns.has_unanswered_words()
            && !self.person_speaking
            && self.deferred_user_reply.is_none()
        {
            self.deferred_user_reply =
                Some(tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET);
        }
    }

    fn end_playback(&mut self, shared: &Shared) {
        self.playout_ends_at = None;
        self.captions.close_line();
        shared.stop_speaking();
    }

    fn apply(&mut self, shared: &Shared, action: DuplexAction) {
        match action {
            DuplexAction::PlayAudio {
                pcm,
                sample_rate_hz,
            } => {
                self.response_active = true;
                shared.enter_speaking();
                if shared.speaker.load(Ordering::SeqCst) {
                    advance_playout_clock(&mut self.playout_ends_at, pcm.len(), sample_rate_hz);
                    let seq = shared.audio_seq.fetch_add(1, Ordering::SeqCst);
                    let _ = shared.feed.send(VoiceConversationFeedEvent::Audio {
                        seq,
                        sample_rate_hz,
                        pcm_base64: base64::engine::general_purpose::STANDARD.encode(pcm),
                    });
                }
            }
            DuplexAction::Transcript { role, text } => {
                let is_user = role.eq_ignore_ascii_case("user");
                let speaker = if is_user {
                    VoiceCaptionSpeaker::Person
                } else {
                    VoiceCaptionSpeaker::Voice
                };
                let mirror_caption = is_user || self.readback.should_mirror_voice();
                if let Some(caption) = self.captions.add(speaker, &text) {
                    if mirror_caption {
                        let _ = shared.history_mirror.send(caption.clone());
                    }
                    let _ = shared.feed.send(caption);
                }
            }
            DuplexAction::AgentToolCompleted {
                stored_in_pane,
                readback_id,
                ..
            } => {
                if stored_in_pane {
                    if let Some(readback_id) = readback_id {
                        self.readback.expect_readback(readback_id);
                    }
                }
            }
            DuplexAction::UserTurnCommitted { item_id } => {
                self.pending_turns.on_turn_committed(item_id);
            }
            DuplexAction::UserTurnTranscribed { item_id, has_words } => {
                if self
                    .pending_turns
                    .on_user_transcribed(item_id.as_deref(), has_words)
                    && !self.response_active
                    && !self.person_speaking
                    && self.deferred_user_reply.is_none()
                {
                    self.deferred_user_reply =
                        Some(tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET);
                }
            }
            DuplexAction::ReplyDropped(_) => {
                self.response_active = false;
                self.readback.on_response_finished();
                self.end_playback(shared);
                if self.pending_turns.has_unanswered_words() && !self.person_speaking {
                    self.deferred_user_reply =
                        Some(tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET);
                }
            }
            DuplexAction::StopPlayback => {
                self.playout_ends_at = None;
                self.response_active = false;
                self.captions.close_line();
                let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
                if shared.in_flight_agent_work.load(Ordering::SeqCst) == 0 {
                    shared.set_state(VoiceConversationState::Listening);
                }
            }
            DuplexAction::Mark(mark) => match mark {
                DuplexMark::CallerSpeechStarted => {
                    self.person_speaking = true;
                    self.deferred_user_reply = None;
                    self.pending_turns.on_speech_started(self.response_active);
                }
                DuplexMark::CallerSpeechStopped => {
                    self.person_speaking = false;
                    self.pending_turns.on_speech_stopped(self.response_active);
                    if !self.response_active && self.pending_turns.has_unanswered_words() {
                        self.deferred_user_reply =
                            Some(tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET);
                    }
                }
                DuplexMark::CallerWordless => {}
                DuplexMark::ResponseStarted => {
                    self.readback.on_response_started();
                    self.response_active = true;
                    self.deferred_user_reply = None;
                    self.pending_turns.on_response_started();
                }
                DuplexMark::ReadbackResponseStarted { readback_id } => {
                    self.readback.on_readback_response_started(readback_id);
                    self.response_active = true;
                    self.deferred_user_reply = None;
                    self.pending_turns.on_response_started();
                }
                DuplexMark::OutOfBandResponseStarted => {
                    // Out-of-band speech (handover ack or streamed answer sentence) reads back
                    // pane-owned handover progress without consuming pending readback or serving
                    // pending caller follow-ups.
                    self.readback.on_out_of_band_response_started();
                    self.response_active = true;
                    self.deferred_user_reply = None;
                }
                DuplexMark::ResponseFinished => {
                    self.readback.on_response_finished();
                    self.response_active = false;
                    self.captions.close_line();
                    if !voice_still_sounding(shared, self.playout_ends_at) {
                        self.finish_playout(shared);
                    }
                }
                DuplexMark::CallerWords => {}
            },
            _ => {}
        }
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

    async fn next_frame(
        &mut self,
        frames: &mut mpsc::Receiver<Vec<u8>>,
        holding: bool,
    ) -> Option<Vec<u8>> {
        if !holding {
            if let Some(frame) = self.chunks.pop_front() {
                self.bytes -= frame.len();
                if self.chunks.is_empty() {
                    self.voiced = false;
                }
                return Some(frame);
            }
        }
        frames.recv().await
    }

    fn clear(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
        self.voiced = false;
    }
}

fn clear_thinking_if_idle(shared: &Shared) {
    if shared.in_flight_agent_work.load(Ordering::SeqCst) == 0
        && !shared.has_pending_agent_answers()
        && shared.view().state == VoiceConversationState::Thinking
    {
        shared.set_state(VoiceConversationState::Listening);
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

async fn run_live_conversation(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    plan: LiveConversationPlan,
    mut current: crate::voice_capabilities::StartedDuplexSession,
    mut frames_rx: mpsc::Receiver<Vec<u8>>,
    mut stop_rx: watch::Receiver<bool>,
    shared: Arc<Shared>,
) {
    let mut replies = TalkReplies::default();
    let mut history: Vec<TranscriptTurn> = Vec::new();
    let mut uncommitted = UncommittedUserAudio::default();
    let mut turn_tracker = TurnReplyTracker::default();
    let mut pending_resume: Option<ResumePrompt> = None;
    let mut resumed_readback_id: Option<u64> = None;
    let mut policy = ReconnectPolicy::new(TurnEnd::Certain);

    let end_reason: Option<String> = 'session: loop {
        let session_started_at = Instant::now();
        let mut session_healthy = false;
        let session_id = current.summary.session_id.clone();
        let input_rate_hz = current.summary.input_sample_rate_hz;
        shared.set_active_session_id(Some(session_id.clone()));
        if shared.closed.load(Ordering::SeqCst) || *stop_rx.borrow() {
            let _ = plan
                .sessions
                .stop_session(&plan.owner_id, &session_id)
                .await;
            shared.set_active_session_id(None);
            break 'session None;
        }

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

        if initial_failure.is_none() {
            while let Some(answer) = shared.pop_pending_agent_answer() {
                let readback_id = answer
                    .stored_in_pane
                    .then(|| shared.allocate_detached_readback_id());
                let mut guidance = DuplexGuidance::new(answer.text.clone()).with_speak_now(true);
                if let Some(id) = readback_id {
                    guidance = guidance.with_readback_id(id);
                }
                match plan
                    .sessions
                    .send_guidance(&plan.owner_id, &session_id, guidance)
                    .await
                {
                    Ok(()) => {
                        if let Some(id) = readback_id {
                            replies.readback.expect_readback(id);
                        }
                        pending_resume = None;
                        resumed_readback_id = None;
                        turn_tracker.mark_resume_sent();
                        clear_thinking_if_idle(&shared);
                    }
                    Err(error) => {
                        shared.requeue_pending_agent_answer(answer);
                        initial_failure = Some(reconnect::daemon_error_reason(&error));
                        break;
                    }
                }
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
                let mut guidance = DuplexGuidance::new(prompt_text).with_speak_now(true);
                if let Some(id) = resumed_readback_id {
                    guidance = guidance.with_readback_id(id);
                }
                match plan
                    .sessions
                    .send_guidance(&plan.owner_id, &session_id, guidance)
                    .await
                {
                    Ok(()) => {
                        if let Some(id) = resumed_readback_id.take() {
                            replies.readback.expect_readback(id);
                        }
                        pending_resume = None;
                        turn_tracker.mark_resume_sent();
                        clear_thinking_if_idle(&shared);
                    }
                    Err(error) => {
                        initial_failure = Some(reconnect::daemon_error_reason(&error));
                    }
                }
            }
        }

        let mut held_audio = UncommittedUserAudio::default();
        let drop_reason: Option<String> = if let Some(reason) = initial_failure {
            Some(reason)
        } else {
            loop {
                if shared.closed.load(Ordering::SeqCst) || *stop_rx.borrow() {
                    break None;
                }
                // Minimal setup omits turn_detection when the service rejects it. Its default
                // VAD may interrupt a reply, so defer microphone audio until that reply finishes.
                let sounding = voice_still_sounding(&shared, replies.playout_ends_at);
                let holding = policy.minimal_setup() && (replies.response_active || sounding);
                tokio::select! {
                    () = shared.speaker_changed.notified() => replies.finish_playout(&shared),
                    () = sleep_until_optional(replies.playout_ends_at), if !replies.response_active && replies.playout_ends_at.is_some() => {
                        replies.finish_playout(&shared);
                    }
                    () = sleep_until_optional(replies.deferred_user_reply), if replies.deferred_user_reply.is_some() => {
                        replies.deferred_user_reply = None;
                        if !voice_still_sounding(&shared, replies.playout_ends_at)
                            && !replies.person_speaking && !replies.response_active && replies.pending_turns.has_unanswered_words() {
                            if let Err(error) = plan.sessions.request_response(&plan.owner_id, &session_id).await {
                                break Some(reconnect::daemon_error_reason(&error));
                            }
                            replies.pending_turns.has_unanswered_words = false;
                        }
                    }
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break None;
                        }
                    }
                    frame = held_audio.next_frame(&mut frames_rx, holding) => {
                        let Some(frame) = frame else { break None };
                        let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                        if holding {
                            held_audio.push(frame, voiced);
                            continue;
                        }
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
                    () = shared.agent_answer_ready.notified() => {
                        let mut send_err = None;
                        while let Some(answer) = shared.pop_pending_agent_answer() {
                            let readback_id = answer
                                .stored_in_pane
                                .then(|| shared.allocate_detached_readback_id());
                            let mut guidance =
                                DuplexGuidance::new(answer.text.clone()).with_speak_now(true);
                            if let Some(id) = readback_id {
                                guidance = guidance.with_readback_id(id);
                            }
                            match plan
                                .sessions
                                .send_guidance(&plan.owner_id, &session_id, guidance)
                                .await
                            {
                                Ok(()) => {
                                    if let Some(id) = readback_id {
                                        replies.readback.expect_readback(id);
                                    }
                                    turn_tracker.mark_resume_sent();
                                    clear_thinking_if_idle(&shared);
                                }
                                Err(error) => {
                                    shared.requeue_pending_agent_answer(answer);
                                    send_err = Some(reconnect::daemon_error_reason(&error));
                                    break;
                                }
                            }
                        }
                        if let Some(reason) = send_err {
                            break Some(reason);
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
                        match &action {
                            DuplexAction::PlayAudio { .. } => {
                                session_healthy = true;
                                turn_tracker.on_audio_played(false);
                            }
                            DuplexAction::Transcript { role, text } => {
                                session_healthy = true;
                                let is_user = role.eq_ignore_ascii_case("user");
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
                            DuplexAction::UserTurnCommitted { .. } => uncommitted.clear(),
                            DuplexAction::StopPlayback => turn_tracker.on_stop_playback(),
                            DuplexAction::Mark(DuplexMark::CallerSpeechStarted | DuplexMark::CallerWords) => turn_tracker.on_user_speech_activity(),
                            DuplexAction::Mark(
                                DuplexMark::ResponseStarted
                                | DuplexMark::ReadbackResponseStarted { .. },
                            ) => {
                                uncommitted.clear();
                                turn_tracker.on_response_started(false);
                            }
                            DuplexAction::Mark(DuplexMark::ResponseFinished) => turn_tracker.on_response_finished(false),
                            DuplexAction::Closed { reason } => break Some(reason.clone().unwrap_or_else(|| "The voice service closed the conversation.".to_owned())),
                            _ => {}
                        }
                        replies.apply(&shared, action);
                    }
                }
            }
        };

        replies.end_playback(&shared);
        for frame in held_audio.chunks {
            let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
            uncommitted.push(frame, voiced);
        }
        let was_mid_reply = replies.response_active
            || turn_tracker.response_active()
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

        shared.set_state(VoiceConversationState::Reconnecting);
        let mut pump = ConversationReconnectPump {
            frames_rx: &mut frames_rx,
            stop_rx: &mut stop_rx,
            shared: &shared,
            uncommitted: &mut uncommitted,
        };
        let params = ReconnectParams {
            sessions: &plan.sessions,
            retry_backoffs: &plan.retry_backoffs,
            budget: Some(reconnect::TALK_NO_NETWORK_TIMEOUT),
            stagger: reconnect::MID_SESSION_RECONNECT_STAGGER,
            outer_deadline: None,
            initial_reason: &drop_reason,
            timeout_reason: Some(reconnect::TALK_NO_NETWORK_END_REASON),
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
                    interrupt_response: false,
                    stream_handover_speech: true,
                }
            },
            &mut pump,
        )
        .await;

        match outcome {
            ReconnectResult::Reconnected(next_session) => {
                if shared.closed.load(Ordering::SeqCst) || *stop_rx.borrow() {
                    let _ = plan
                        .sessions
                        .stop_session(&plan.owner_id, &next_session.summary.session_id)
                        .await;
                    break 'session None;
                }
                current = next_session;
                let has_agent_work = shared.in_flight_agent_work.load(Ordering::SeqCst) > 0
                    || shared.has_pending_agent_answers();
                shared.set_state(if has_agent_work {
                    VoiceConversationState::Thinking
                } else {
                    VoiceConversationState::Listening
                });
                // A committed follow-up can arrive during an earlier reply. The tracker sees
                // that reply finish, but the follow-up still needs an answer on the new session.
                pending_resume = if has_agent_work {
                    turn_tracker.set_response_active(false);
                    None
                } else {
                    let resume = turn_tracker.plan_resume(uncommitted.voiced, was_mid_reply);
                    if !uncommitted.voiced && replies.pending_turns.has_unanswered_words() {
                        Some(ResumePrompt::UnansweredUser)
                    } else {
                        resume
                    }
                };
                // Provider item IDs and the quiet timer belong to the disconnected session.
                replies.pending_turns = PendingFollowUpTurns::default();
                replies.deferred_user_reply = None;
                replies.person_speaking = false;
                replies.response_active = false;
                replies.captions.close_line();
                if matches!(pending_resume, Some(ResumePrompt::InterruptedReply))
                    && replies.readback.active_response == Some(ActiveResponse::Readback)
                {
                    resumed_readback_id = Some(shared.allocate_detached_readback_id());
                } else if !matches!(pending_resume, Some(ResumePrompt::InterruptedReply)) {
                    resumed_readback_id = None;
                }
                replies.readback.on_response_finished();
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
                ReplySignal::BlockBoundary => splitter.flush_finished_sentences(),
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
            let words = piece.words(DEFAULT_MAX_SPOKEN_CHARS);
            if words.is_empty() {
                continue;
            }
            if let Some(caption) = captions.add(VoiceCaptionSpeaker::Voice, &format!("{} ", words))
            {
                let _ = shared.feed.send(caption);
            }
            let say_fut = say(&voice, &owner_id, &words, vault.clone(), &shared);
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
    captions.close_line();
    shared.stop_speaking();
    let Some(conversations) = conversations.upgrade() else {
        return;
    };
    if conversations.open().remove(&conversation_id).is_some() {
        let _ = shared
            .feed
            .send(VoiceConversationFeedEvent::Ended { reason });
    }
}

/// Synthesizes `words`, already without Markdown and code, with the person's speech output service and sends the audio
/// down the feed.
pub async fn say(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    words: &str,
    vault: Option<UserCredentialVaultConfig>,
    shared: &Shared,
) -> Result<(), DaemonError> {
    let utterance = voice.speak_text(owner_id, words, true, vault).await?;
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
pub struct Captions {
    next_line: u64,
    open: Option<(u64, VoiceCaptionSpeaker, String)>,
}

impl Captions {
    pub fn add(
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

    pub fn close_line(&mut self) {
        self.open = None;
    }
}

#[cfg(test)]
#[path = "conversation_tests.rs"]
mod tests;
