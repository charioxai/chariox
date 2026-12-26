//! Row 1248: live voice conversations between a person and one of their agents.
//!
//! A conversation runs on the same live session engine as an agent call ([`DuplexSessionManager`]): the live model
//! talks with the person and passes each request to the agent through `ask_chariox_agent`, which the caller's invoker
//! turns into a normal prompt in the agent's pane. This module keeps the open conversations, carries the client's
//! microphone frames up and the model's state, captions and audio down the `voice_conversation` feed.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use crate::voice_capabilities::duplex::BoxFuture;
use base64::Engine as _;
use tokio::sync::broadcast;

use crate::config::UserCredentialVaultConfig;
use crate::error::DaemonError;
use crate::local::{
    VoiceCaptionSpeaker, VoiceConversationEngine, VoiceConversationFeedEvent,
    VoiceConversationState, VoiceConversationTarget, VoiceConversationView,
    VOICE_CONVERSATION_INPUT_RATE_HZ, VOICE_CONVERSATION_MAX_FRAME_BYTES,
};
use crate::voice_capabilities::duplex::{AgentToolInvoker, DuplexAction, DuplexMark};
use crate::voice_capabilities::{DuplexSessionManager, StartDuplexSessionRequest, TurnEnd};

const FEED_BUFFER: usize = 512;
/// Short honest sentence shown/spoken when Talk hands a request to the agent silently.
pub const HANDOVER_NOTICE: &str = "One moment, I am asking your agent.";
/// Sample rate of the kernel's soft waiting cues, matching live voice output.
const HANDOVER_TONE_RATE_HZ: u32 = 24_000;
/// Grace before emitting a silent-handover notice so an audio frame racing behind `ToolCall` wins.
fn handover_notice_grace() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if cfg!(test) || chariox_kernel_base::is_test_harness() {
        return Duration::from_millis(30);
    }
    Duration::from_millis(60)
}
/// Cadence of the soft waiting sound of life while the agent works on a handed-over request.
fn handover_pulse_interval() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if cfg!(test) || chariox_kernel_base::is_test_harness() {
        return Duration::from_millis(350);
    }
    Duration::from_millis(3_000)
}
/// Upper bound on local TTS for the handover sentence before falling back to the acoustic cue.
const LOCAL_HANDOVER_TTS_TIMEOUT: Duration = Duration::from_millis(1_200);
/// A conversation nobody watches ends after this long, so a closed tab never leaves a paid live session open.
pub fn unwatched_grace() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if chariox_kernel_base::is_test_harness() {
        return Duration::from_millis(400);
    }
    Duration::from_secs(15)
}

/// What the live model is told before the person says anything.
pub fn conversation_instructions(agent_name: &str) -> String {
    format!(
        "You are the voice of {agent_name}, the person's Chariox agent, in a live spoken conversation with the \
         person you work for. Keep replies short and natural and stop when the person talks. \
         Answer directly at once when you already know the answer yourself (general knowledge, math, \
         explanations, definitions, translations, or casual conversation) — do not call ask_chariox_agent \
         for those. Call ask_chariox_agent only when you need the agent: actions, files, code, commands, \
         tools, apps, messages, calendar, machine state, plans, or personal or current facts you do not know. \
         Never guess, invent, or state anything that is not true about the person's files, accounts, \
         schedule, tools, or actions: if you do not know, ask the agent instead of guessing. \
         Before calling ask_chariox_agent, say one short truthful sentence at once (for example, \
         \"{HANDOVER_NOTICE}\"), then pass their request in their own words. \
         When the agent replies, tell the person the answer briefly. Never read code, diffs, logs or long \
         lists aloud: summarize them."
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
    me: Weak<VoiceConversations>,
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
    /// The live session the person talks with.
    Live {
        session_id: String,
        input_rate_hz: u32,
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

/// What the feed, the invoker and the action pump share.
pub struct Shared {
    view: Mutex<VoiceConversationView>,
    pub feed: broadcast::Sender<VoiceConversationFeedEvent>,
    captions: Mutex<Captions>,
    speaker: AtomicBool,
    audio_seq: AtomicU64,
    last_pushed_seq: Mutex<Option<u64>>,
    watchers: AtomicUsize,
    thinking_calls: AtomicUsize,
    spoken_in_turn: AtomicBool,
    caller_speaking: AtomicBool,
    ended: AtomicBool,
    interrupt_tx: tokio::sync::watch::Sender<u64>,
}

impl Shared {
    pub fn new(
        conversation_id: &str,
        target: VoiceConversationTarget,
        agent_name: String,
        engine: VoiceConversationEngine,
    ) -> Arc<Self> {
        let (interrupt_tx, _) = tokio::sync::watch::channel(0u64);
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
            captions: Mutex::new(Captions::default()),
            speaker: AtomicBool::new(true),
            audio_seq: AtomicU64::new(0),
            last_pushed_seq: Mutex::new(None),
            watchers: AtomicUsize::new(0),
            thinking_calls: AtomicUsize::new(0),
            spoken_in_turn: AtomicBool::new(false),
            caller_speaking: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            interrupt_tx,
        })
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
            let _ = self.feed.send(VoiceConversationFeedEvent::State { state });
        }
    }

    fn send_audio(&self, sample_rate_hz: u32, pcm: &[u8]) {
        if pcm.is_empty()
            || !self.speaker.load(Ordering::SeqCst)
            || self.ended.load(Ordering::SeqCst)
        {
            return;
        }
        let seq = self.audio_seq.fetch_add(1, Ordering::SeqCst);
        let _ = self.feed.send(VoiceConversationFeedEvent::Audio {
            seq,
            sample_rate_hz,
            pcm_base64: base64::engine::general_purpose::STANDARD.encode(pcm),
        });
    }

    pub(super) fn add_caption(&self, speaker: VoiceCaptionSpeaker, text: &str) {
        let caption = self
            .captions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .add(speaker, text);
        if let Some(caption) = caption {
            let _ = self.feed.send(caption);
        }
    }

    pub(super) fn close_caption_line(&self) {
        self.captions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .close_line();
    }

    fn bump_interrupt(&self) {
        let next = self.interrupt_tx.borrow().wrapping_add(1);
        let _ = self.interrupt_tx.send(next);
    }

    fn note_voice_spoke(&self) {
        self.spoken_in_turn.store(true, Ordering::SeqCst);
    }

    fn note_caller_speech_started(&self) {
        self.caller_speaking.store(true, Ordering::SeqCst);
        self.spoken_in_turn.store(false, Ordering::SeqCst);
        self.bump_interrupt();
    }

    fn note_caller_speech_stopped(&self) {
        self.caller_speaking.store(false, Ordering::SeqCst);
        self.bump_interrupt();
    }

    fn note_barge_in(&self) {
        self.caller_speaking.store(true, Ordering::SeqCst);
        self.spoken_in_turn.store(false, Ordering::SeqCst);
        self.close_caption_line();
        self.bump_interrupt();
    }

    fn mark_ended(&self) {
        self.ended.store(true, Ordering::SeqCst);
        self.bump_interrupt();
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
    /// Optional local speech service for speaking a silent handover notice without paid TTS calls.
    pub voice_service: Option<Arc<crate::voice::VoiceService>>,
    /// Passes the live model's requests to the agent as normal prompts and returns the agent's answer.
    pub invoker: Arc<dyn AgentToolInvoker>,
}

impl VoiceConversations {
    pub fn new(
        sessions: Arc<DuplexSessionManager>,
        device: Arc<crate::device::DeviceServices>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            sessions,
            device,
            open: Mutex::new(HashMap::new()),
            me: me.clone(),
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
        let started = self
            .sessions
            .start_session(StartDuplexSessionRequest {
                owner_id: new.owner_id.clone(),
                provider_id: new.provider_id.clone(),
                room_session_id: new.target.session_id.clone(),
                agent_id: new.target.agent_id.clone(),
                voice: new.voice,
                instructions: Some(conversation_instructions(&new.agent_name)),
                vault: new.vault,
                invoker: Arc::new(ThinkingInvoker {
                    inner: new.invoker,
                    shared: Arc::clone(&shared),
                    local_voice: new
                        .voice_service
                        .map(|service| (service, new.owner_id.clone())),
                }),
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
        let conversation = Arc::new(Conversation {
            owner_id: new.owner_id,
            from_device_screen: new.from_device_screen,
            lock_guard: Mutex::new(None),
            engine: Engine::Live {
                session_id: started.summary.session_id,
                input_rate_hz: started.summary.input_sample_rate_hz,
            },
            shared: Arc::clone(&shared),
        });
        self.keep(conversation_id.clone(), Arc::clone(&conversation));
        tokio::spawn(pump_actions(
            self.me.clone(),
            conversation_id,
            started.actions,
            shared,
        ));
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
                local_voice: Some((Arc::clone(&voice), new.owner_id.clone())),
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
            Engine::Live {
                session_id,
                input_rate_hz,
            } => {
                let pcm = crate::calls::resample_pcm16_linear(
                    &pcm,
                    VOICE_CONVERSATION_INPUT_RATE_HZ,
                    *input_rate_hz,
                );
                self.sessions
                    .send_audio_pcm16(owner_id, session_id, &pcm)
                    .await
            }
            // A full backlog drops this frame: the endpointer hears a short gap, the kernel holds no more audio.
            Engine::StepByStep { frames, .. } => {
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
        conversation.shared.mark_ended();
        self.open().remove(conversation_id);
        let stopped = match &conversation.engine {
            Engine::Live { session_id, .. } => self
                .sessions
                .stop_session(owner_id, session_id)
                .await
                .map(|_| ()),
            Engine::StepByStep { task, .. } | Engine::ReadAloud { task, .. } => {
                task.abort();
                Ok(())
            }
        };
        let _ = conversation
            .shared
            .feed
            .send(VoiceConversationFeedEvent::Ended {
                reason: reason.to_owned(),
            });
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

/// Shows "thinking", guarantees an immediate truthful handover notice when the live voice called
/// `ask_chariox_agent` silently, and sends a gentle periodic sound of life until the agent answers.
struct ThinkingInvoker {
    inner: Arc<dyn AgentToolInvoker>,
    shared: Arc<Shared>,
    local_voice: Option<(Arc<crate::voice::VoiceService>, String)>,
}

struct ThinkingGuard {
    shared: Arc<Shared>,
}

impl ThinkingGuard {
    fn enter(shared: Arc<Shared>) -> Self {
        shared.thinking_calls.fetch_add(1, Ordering::SeqCst);
        // A new handover means the voice service already ended the caller's turn; clear any prior
        // barge-in flag (e.g. Gemini Live never emits SpeechStopped) so only a barge-in during this
        // handover suppresses its feedback.
        shared.note_caller_speech_stopped();
        shared.set_state(VoiceConversationState::Thinking);
        Self { shared }
    }
}

impl Drop for ThinkingGuard {
    fn drop(&mut self) {
        if self.shared.thinking_calls.fetch_sub(1, Ordering::SeqCst) == 1
            && self.shared.view().state == VoiceConversationState::Thinking
        {
            self.shared.set_state(VoiceConversationState::Listening);
        }
    }
}

impl AgentToolInvoker for ThinkingInvoker {
    fn invoke_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        Box::pin(async move {
            let _guard = ThinkingGuard::enter(Arc::clone(&self.shared));
            let agent = self.inner.invoke_agent(session_id, agent_id, prompt);
            let feedback =
                handover_wait_feedback(Arc::clone(&self.shared), self.local_voice.clone());
            tokio::select! {
                biased;
                answer = agent => answer,
                () = feedback => unreachable!("handover feedback runs until cancelled"),
            }
        })
    }
}

/// While a slow agent turn runs:
/// 1. If the live voice did not speak before calling `ask_chariox_agent`, emits the truthful caption
///    [`HANDOVER_NOTICE`] and either local on-device TTS or a soft acoustic acknowledgement cue at once.
/// 2. Emits a gentle periodic sound-of-life pulse while waiting, stopping immediately on barge-in,
///    speaker mute, conversation end, or when the agent finishes.
async fn handover_wait_feedback(
    shared: Arc<Shared>,
    local_voice: Option<(Arc<crate::voice::VoiceService>, String)>,
) {
    let mut interrupt_rx = shared.interrupt_tx.subscribe();
    let can_play =
        |s: &Shared| !s.ended.load(Ordering::SeqCst) && !s.caller_speaking.load(Ordering::SeqCst);

    if !shared.spoken_in_turn.load(Ordering::SeqCst) {
        // Brief grace so a live voice AudioDelta arriving right next to ToolCall wins without duplication.
        tokio::select! {
            () = tokio::time::sleep(handover_notice_grace()) => {}
            _ = interrupt_rx.changed() => {}
        }
        if !shared.spoken_in_turn.load(Ordering::SeqCst) && can_play(&shared) {
            shared.add_caption(VoiceCaptionSpeaker::Voice, HANDOVER_NOTICE);
            shared.close_caption_line();
            let spoke_locally = match &local_voice {
                Some((voice, owner_id))
                    if shared.speaker.load(Ordering::SeqCst)
                        && voice.selected_service() == crate::voice::VoiceProvider::Local =>
                {
                    let tts = say_local_handover_notice(voice, owner_id, &shared);
                    tokio::select! {
                        spoke = tokio::time::timeout(LOCAL_HANDOVER_TTS_TIMEOUT, tts) => {
                            spoke.unwrap_or(false)
                        }
                        _ = interrupt_rx.changed() => false,
                    }
                }
                _ => false,
            };
            if !spoke_locally && can_play(&shared) {
                shared.send_audio(HANDOVER_TONE_RATE_HZ, &handover_ack_pcm());
            }
        }
    }

    let pulse = handover_pulse_pcm();
    let interval = handover_pulse_interval();
    loop {
        if shared.ended.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if shared.caller_speaking.load(Ordering::SeqCst) {
            if interrupt_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
            continue;
        }
        tokio::select! {
            () = tokio::time::sleep(interval) => {
                if can_play(&shared) {
                    shared.send_audio(HANDOVER_TONE_RATE_HZ, &pulse);
                }
            }
            changed = interrupt_rx.changed() => {
                if changed.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        }
    }
}

/// Speaks [`HANDOVER_NOTICE`] using only the local on-device speech engine (never cloud/paid TTS).
/// Returns `true` if at least one audio chunk was sent.
async fn say_local_handover_notice(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    shared: &Shared,
) -> bool {
    let Ok(utterance) = voice
        .speak_text_with_provider(
            owner_id,
            HANDOVER_NOTICE,
            false,
            None,
            crate::voice::VoiceProvider::Local,
        )
        .await
    else {
        return false;
    };
    let mut offset = 0u64;
    let mut sent_any = false;
    loop {
        if shared.ended.load(Ordering::SeqCst) || shared.caller_speaking.load(Ordering::SeqCst) {
            return sent_any;
        }
        let Ok(chunk) = voice.read_audio_chunk(owner_id, &utterance.utterance_id, offset) else {
            return sent_any;
        };
        let pcm = base64::engine::general_purpose::STANDARD
            .decode(&chunk.pcm_base64)
            .unwrap_or_default();
        offset += pcm.len() as u64;
        if !pcm.is_empty() {
            shared.send_audio(utterance.sample_rate_hz, &pcm);
            sent_any = true;
        }
        if chunk.eof {
            return sent_any;
        }
    }
}

/// Soft warm ascending two-note cue (24 kHz mono PCM16LE, -20 dBFS peak) for silent handovers when local TTS is unavailable.
fn handover_ack_pcm() -> Vec<u8> {
    let mut pcm = soft_sine_tone_pcm(440.0, 85, 0.10);
    pcm.extend_from_slice(&soft_sine_tone_pcm(554.37, 105, 0.10));
    pcm
}

/// Subtle soft single-note sound-of-life pulse (24 kHz mono PCM16LE, -22 dBFS peak) during a slow agent wait.
fn handover_pulse_pcm() -> Vec<u8> {
    soft_sine_tone_pcm(523.25, 115, 0.08)
}

fn soft_sine_tone_pcm(freq_hz: f32, duration_ms: u32, peak_gain: f32) -> Vec<u8> {
    let samples = (HANDOVER_TONE_RATE_HZ as usize * duration_ms as usize) / 1_000;
    let mut out = Vec::with_capacity(samples * 2);
    let denom = samples.saturating_sub(1).max(1) as f32;
    for i in 0..samples {
        // Smooth Hann envelope so there are no onset/offset clicks and low echo energy.
        let phase = i as f32 / denom;
        let env = 0.5 * (1.0 - (std::f32::consts::TAU * phase).cos());
        let t = i as f32 / HANDOVER_TONE_RATE_HZ as f32;
        let wave = (std::f32::consts::TAU * freq_hz * t).sin();
        let sample = (wave * env * peak_gain * i16::MAX as f32)
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

async fn pump_actions(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    mut actions: broadcast::Receiver<DuplexAction>,
    shared: Arc<Shared>,
) {
    // FIFO count of dispatched tool calls observed on `actions` so `ResponseFinished` arriving
    // right after `AgentToolStarted` never clears `spoken_in_turn` before the spawned invoker runs.
    let mut pending_tools = 0usize;
    let reason = loop {
        let action = match actions.recv().await {
            Ok(action) => action,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => {
                break "The voice service closed the conversation.".to_owned()
            }
        };
        match action {
            DuplexAction::PlayAudio {
                pcm,
                sample_rate_hz,
            } => {
                shared.note_voice_spoke();
                if shared.view().state != VoiceConversationState::Thinking {
                    shared.set_state(VoiceConversationState::Speaking);
                }
                shared.send_audio(sample_rate_hz, &pcm);
            }
            DuplexAction::Transcript { role, text } => {
                let speaker = if role == "user" {
                    shared.spoken_in_turn.store(false, Ordering::SeqCst);
                    VoiceCaptionSpeaker::Person
                } else {
                    VoiceCaptionSpeaker::Voice
                };
                shared.add_caption(speaker, &text);
            }
            DuplexAction::Mark(DuplexMark::CallerSpeechStarted) => {
                shared.note_caller_speech_started();
            }
            DuplexAction::Mark(DuplexMark::CallerSpeechStopped) => {
                shared.note_caller_speech_stopped();
            }
            DuplexAction::Mark(DuplexMark::ResponseStarted) => {
                shared.note_caller_speech_stopped();
                if pending_tools == 0 && shared.thinking_calls.load(Ordering::SeqCst) == 0 {
                    shared.spoken_in_turn.store(false, Ordering::SeqCst);
                }
            }
            DuplexAction::Mark(DuplexMark::ResponseFinished) => {
                shared.close_caption_line();
                if pending_tools == 0 && shared.thinking_calls.load(Ordering::SeqCst) == 0 {
                    shared.spoken_in_turn.store(false, Ordering::SeqCst);
                }
            }
            DuplexAction::AgentToolStarted { .. } => {
                pending_tools += 1;
            }
            DuplexAction::AgentToolCompleted { .. } => {
                pending_tools = pending_tools.saturating_sub(1);
                if pending_tools == 0 {
                    shared.spoken_in_turn.store(false, Ordering::SeqCst);
                }
            }
            DuplexAction::StopPlayback => {
                shared.note_barge_in();
                let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
                shared.set_state(VoiceConversationState::Listening);
            }
            DuplexAction::Closed { reason } => {
                break reason
                    .unwrap_or_else(|| "The voice service closed the conversation.".to_owned());
            }
            _ => {}
        }
    };
    shared.mark_ended();
    let Some(conversations) = conversations.upgrade() else {
        return;
    };
    if conversations.open().remove(&conversation_id).is_some() {
        let _ = shared
            .feed
            .send(VoiceConversationFeedEvent::Ended { reason });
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
    let mut splitter = crate::voice::replies::SentenceSplitter::default();
    let mut captions = Captions::default();
    let mut unsaid = false;
    let reason = loop {
        let sentences = tokio::select! {
            piece = replies.recv() => match piece {
                Ok(piece) => { unsaid = true; splitter.push(&piece) }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break "The agent is gone.".to_owned(),
            },
            () = tokio::time::sleep(READ_ALOUD_QUIET), if unsaid => {
                unsaid = false;
                splitter.flush()
            }
        };
        let mut failed = None;
        for sentence in sentences {
            if let Some(caption) = captions.add(VoiceCaptionSpeaker::Voice, &format!("{sentence} "))
            {
                let _ = shared.feed.send(caption);
            }
            if let Err(error) = say(&voice, &owner_id, &sentence, vault.clone(), &shared).await {
                failed = Some(error.to_string());
                break;
            }
        }
        if let Some(reason) = failed {
            break reason;
        }
        if !unsaid {
            captions.close_line();
            shared.set_state(VoiceConversationState::Listening);
        }
    };
    let Some(conversations) = conversations.upgrade() else {
        return;
    };
    if conversations.open().remove(&conversation_id).is_some() {
        let _ = shared
            .feed
            .send(VoiceConversationFeedEvent::Ended { reason });
    }
}

/// Synthesizes one sentence with the person's speech output service and sends its audio down the feed.
pub async fn say(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    sentence: &str,
    vault: Option<UserCredentialVaultConfig>,
    shared: &Shared,
) -> Result<(), DaemonError> {
    let utterance = voice.speak_text(owner_id, sentence, false, vault).await?;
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
