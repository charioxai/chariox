// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
use crate::voice_capabilities::duplex::{AgentToolInvoker, DuplexAction};
use crate::voice_capabilities::{
    DuplexMark, DuplexSessionManager, StartDuplexSessionRequest, TurnEnd,
};

const FEED_BUFFER: usize = 512;
/// Quiet beat after a reply finishes before asking OpenAI Realtime to answer a real user turn
/// spoken during that reply, cancelled if the provider auto-starts the next response.
const POST_REPLY_USER_TURN_QUIET: Duration = Duration::from_millis(350);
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
         person you work for. Keep replies short and natural. You do not do the work \
         yourself: whenever the person asks for anything, or asks about files, code, commands, tools, plans or \
         facts, say in a few words that you are on it and call ask_chariox_agent with their request in their own \
         words. Then tell them the answer briefly. Never read code, diffs, logs or long lists aloud: summarize them."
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
    speaker: AtomicBool,
    audio_seq: AtomicU64,
    last_pushed_seq: Mutex<Option<u64>>,
    watchers: AtomicUsize,
    read_aloud_paused: AtomicBool,
    read_aloud_pause_changed: tokio::sync::Notify,
    read_aloud_drain_gen: AtomicU64,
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
            speaker: AtomicBool::new(true),
            audio_seq: AtomicU64::new(0),
            last_pushed_seq: Mutex::new(None),
            watchers: AtomicUsize::new(0),
            read_aloud_paused: AtomicBool::new(false),
            read_aloud_pause_changed: tokio::sync::Notify::new(),
            read_aloud_drain_gen: AtomicU64::new(0),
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
        Arc::new_cyclic(|me| Self {
            sessions,
            device,
            open: Mutex::new(HashMap::new()),
            read_aloud_pauses: Mutex::new(HashMap::new()),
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
                }),
                turn_end: TurnEnd::Certain,
                interrupt_response: false,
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
        let owner_for_pump = new.owner_id.clone();
        let session_id_for_pump = started.summary.session_id.clone();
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
        tokio::spawn(pump_actions_with_session(
            self.me.clone(),
            conversation_id,
            started.actions,
            shared,
            Some((
                Arc::clone(&self.sessions),
                owner_for_pump,
                session_id_for_pump,
            )),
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
        conversation.shared.stop_speaking();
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

/// Shows "thinking" while the agent works on a request the live model passed to it.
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
            self.shared.set_state(VoiceConversationState::Thinking);
            let answer = self.inner.invoke_agent(session_id, agent_id, prompt).await;
            self.shared.set_state(VoiceConversationState::Listening);
            answer
        })
    }
}

async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
async fn pump_actions(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    actions: broadcast::Receiver<DuplexAction>,
    shared: Arc<Shared>,
) {
    pump_actions_with_session(conversations, conversation_id, actions, shared, None).await;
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

    fn take_ready_to_request(&mut self) -> bool {
        if self.has_unanswered_words {
            self.has_unanswered_words = false;
            true
        } else {
            false
        }
    }
}

async fn pump_actions_with_session(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    mut actions: broadcast::Receiver<DuplexAction>,
    shared: Arc<Shared>,
    session: Option<(Arc<DuplexSessionManager>, String, String)>,
) {
    let mut captions = Captions::default();
    let reason = pump_session_actions(&mut captions, &mut actions, &shared, session).await;
    let Some(conversations) = conversations.upgrade() else {
        return;
    };
    if conversations.open().remove(&conversation_id).is_some() {
        let _ = shared
            .feed
            .send(VoiceConversationFeedEvent::Ended { reason });
    }
}

async fn pump_session_actions(
    captions: &mut Captions,
    actions: &mut broadcast::Receiver<DuplexAction>,
    shared: &Shared,
    session: Option<(Arc<DuplexSessionManager>, String, String)>,
) -> String {
    let mut response_active = false;
    let mut person_speaking = false;
    let mut pending_turns = PendingFollowUpTurns::default();
    let mut deferred_user_reply: Option<tokio::time::Instant> = None;
    let reason = loop {
        tokio::select! {
            () = sleep_until_optional(deferred_user_reply), if deferred_user_reply.is_some() => {
                deferred_user_reply = None;
                if !person_speaking && !response_active && pending_turns.take_ready_to_request() {
                    if let Some((ref sessions, ref owner_id, ref session_id)) = session {
                        let _ = sessions.request_response(owner_id, session_id).await;
                    }
                }
            }
            action = actions.recv() => {
                let action = match action {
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
                        response_active = true;
                        shared.enter_speaking();
                        if shared.speaker.load(Ordering::SeqCst) {
                            let seq = shared.audio_seq.fetch_add(1, Ordering::SeqCst);
                            let _ = shared.feed.send(VoiceConversationFeedEvent::Audio {
                                seq,
                                sample_rate_hz,
                                pcm_base64: base64::engine::general_purpose::STANDARD.encode(pcm),
                            });
                        }
                    }
                    DuplexAction::Transcript { role, text } => {
                        let speaker = if role == "user" {
                            VoiceCaptionSpeaker::Person
                        } else {
                            VoiceCaptionSpeaker::Voice
                        };
                        if let Some(caption) = captions.add(speaker, &text) {
                            let _ = shared.feed.send(caption);
                        }
                    }
                    DuplexAction::UserTurnCommitted { item_id } => {
                        pending_turns.on_turn_committed(item_id);
                    }
                    DuplexAction::UserTurnTranscribed { item_id, has_words } => {
                        if pending_turns.on_user_transcribed(item_id.as_deref(), has_words)
                            && !response_active
                            && !person_speaking
                            && deferred_user_reply.is_none()
                        {
                            deferred_user_reply = Some(
                                tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET,
                            );
                        }
                    }
                    DuplexAction::StopPlayback => {
                        response_active = false;
                        captions.close_line();
                        let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
                        shared.set_state(VoiceConversationState::Listening);
                    }
                    DuplexAction::ReplyDropped(_) => {
                        response_active = false;
                        captions.close_line();
                        shared.stop_speaking();
                        if pending_turns.has_unanswered_words() && !person_speaking {
                            deferred_user_reply = Some(tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET);
                        }
                    }
                    DuplexAction::Mark(mark) => match mark {
                        DuplexMark::CallerSpeechStarted => {
                            person_speaking = true;
                            deferred_user_reply = None;
                            pending_turns.on_speech_started(response_active);
                        }
                        DuplexMark::CallerSpeechStopped => {
                            person_speaking = false;
                            pending_turns.on_speech_stopped(response_active);
                            if !response_active && pending_turns.has_unanswered_words() {
                                deferred_user_reply = Some(
                                    tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET,
                                );
                            }
                        }
                        DuplexMark::CallerWordless => {}
                        DuplexMark::ResponseStarted => {
                            response_active = true;
                            deferred_user_reply = None;
                            pending_turns.on_response_started();
                        }
                        DuplexMark::ResponseFinished => {
                            response_active = false;
                            captions.close_line();
                            shared.leave_speaking();
                            if pending_turns.has_unanswered_words()
                                && !person_speaking
                                && deferred_user_reply.is_none()
                            {
                                deferred_user_reply = Some(
                                    tokio::time::Instant::now() + POST_REPLY_USER_TURN_QUIET,
                                );
                            }
                        }
                        DuplexMark::CallerWords => {}
                    },
                    DuplexAction::Closed { reason } => {
                        break reason.unwrap_or_else(|| {
                            "The voice service closed the conversation.".to_owned()
                        });
                    }
                    DuplexAction::AgentToolCompleted { .. } | DuplexAction::GuidanceApplied { .. } => {}
                }
            }
        }
    };
    captions.close_line();
    shared.stop_speaking();
    reason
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
        let sentences = match piece {
            Some(piece) => match piece.signal {
                ReplySignal::Chunk => {
                    unsaid = true;
                    splitter.push(&piece)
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
                splitter.flush()
            }
        };
        let mut failed = None;
        let mut cancelled = false;
        for sentence in sentences {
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
            let prose = crate::voice::spoken::prepare_spoken_prose(
                &sentence,
                crate::voice::spoken::DEFAULT_MAX_SPOKEN_CHARS,
            );
            if prose.text.is_empty() {
                continue;
            }
            if let Some(caption) =
                captions.add(VoiceCaptionSpeaker::Voice, &format!("{} ", prose.text))
            {
                let _ = shared.feed.send(caption);
            }
            let say_fut = say_raw(&voice, &owner_id, &prose.text, vault.clone(), &shared);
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

/// Synthesizes one sentence with the person's speech output service and sends its audio down the feed.
pub async fn say(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    sentence: &str,
    vault: Option<UserCredentialVaultConfig>,
    shared: &Shared,
) -> Result<(), DaemonError> {
    say_with_mode(voice, owner_id, sentence, false, vault, shared).await
}

async fn say_raw(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    sentence: &str,
    vault: Option<UserCredentialVaultConfig>,
    shared: &Shared,
) -> Result<(), DaemonError> {
    say_with_mode(voice, owner_id, sentence, true, vault, shared).await
}

async fn say_with_mode(
    voice: &Arc<crate::voice::VoiceService>,
    owner_id: &str,
    sentence: &str,
    raw: bool,
    vault: Option<UserCredentialVaultConfig>,
    shared: &Shared,
) -> Result<(), DaemonError> {
    let utterance = voice.speak_text(owner_id, sentence, raw, vault).await?;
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
