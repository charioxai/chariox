//! Row 1248: live voice conversations between a person and one of their agents.
//!
//! A conversation runs on the same live session engine as an agent call ([`DuplexSessionManager`]): the live model
//! talks with the person and passes each request to the agent through `ask_chariox_agent`, which the caller's invoker
//! turns into a normal prompt in the agent's pane. This module keeps the open conversations, carries the client's
//! microphone frames up and the model's state, captions and audio down the `voice_conversation` feed.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::voice_capabilities::duplex::BoxFuture;
use base64::Engine as _;
use tokio::sync::broadcast;

use crate::config::UserCredentialVaultConfig;
use crate::error::DaemonError;
use crate::local::{
    VoiceCaptionSpeaker, VoiceConversationEngine, VoiceConversationFeedEvent,
    VoiceConversationStarter, VoiceConversationState, VoiceConversationTarget,
    VoiceConversationView, VOICE_CONVERSATION_INPUT_RATE_HZ, VOICE_CONVERSATION_MAX_FRAME_BYTES,
};
use crate::voice_capabilities::duplex::{AgentToolInvoker, DuplexAction};
use crate::voice_capabilities::{DuplexSessionManager, StartDuplexSessionRequest};

const FEED_BUFFER: usize = 512;
/// A conversation nobody watches ends after this long, so a closed tab never leaves a paid live session open.
pub const UNWATCHED_GRACE: Duration = Duration::from_secs(15);

/// What the live model is told before the person says anything.
pub fn conversation_instructions(agent_name: &str) -> String {
    format!(
        "You are the voice of {agent_name}, the person's Chariox agent, in a live spoken conversation with the \
         person you work for. Keep replies short and natural and stop when the person talks. You do not do the work \
         yourself: whenever the person asks for anything, or asks about files, code, commands, tools, plans or \
         facts, say in a few words that you are on it and call ask_chariox_agent with their request in their own \
         words. Then tell them the answer briefly. Never read code, diffs, logs or long lists aloud: summarize them."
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
    open: Mutex<HashMap<String, Arc<Conversation>>>,
    /// Agents whose offer to talk the person accepted, until that person's client starts the conversation.
    accepted_offers: Mutex<HashMap<(String, String), Instant>>,
    me: Weak<VoiceConversations>,
}

/// An accepted offer starts its conversation within this time or counts as the person's own start.
const ACCEPTED_OFFER_TTL: Duration = Duration::from_secs(120);

/// One open conversation.
pub struct Conversation {
    owner_id: String,
    engine: Engine,
    shared: Arc<Shared>,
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
pub(super) struct Shared {
    view: Mutex<VoiceConversationView>,
    pub(super) feed: broadcast::Sender<VoiceConversationFeedEvent>,
    speaker: AtomicBool,
    audio_seq: AtomicU64,
    last_pushed_seq: Mutex<Option<u64>>,
    watchers: AtomicUsize,
}

impl Shared {
    fn new(
        conversation_id: &str,
        target: VoiceConversationTarget,
        agent_name: String,
        engine: VoiceConversationEngine,
        started_by: VoiceConversationStarter,
    ) -> Arc<Self> {
        Arc::new(Self {
            view: Mutex::new(VoiceConversationView {
                conversation_id: conversation_id.to_owned(),
                target,
                agent_name,
                engine,
                state: VoiceConversationState::Listening,
                speaker: true,
                started_by,
                started_at_unix_ms: crate::session::unix_epoch_ms(),
            }),
            feed: broadcast::channel(FEED_BUFFER).0,
            speaker: AtomicBool::new(true),
            audio_seq: AtomicU64::new(0),
            last_pushed_seq: Mutex::new(None),
            watchers: AtomicUsize::new(0),
        })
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
            let _ = self.feed.send(VoiceConversationFeedEvent::State { state });
        }
    }
}

/// Everything a new conversation needs; the target was already checked against the caller.
pub struct NewConversation {
    pub owner_id: String,
    pub target: VoiceConversationTarget,
    pub agent_name: String,
    pub started_by: VoiceConversationStarter,
    pub provider_id: String,
    pub voice: Option<String>,
    pub vault: Option<UserCredentialVaultConfig>,
    /// Passes the live model's requests to the agent as normal prompts and returns the agent's answer.
    pub invoker: Arc<dyn AgentToolInvoker>,
}

impl VoiceConversations {
    pub fn new(sessions: Arc<DuplexSessionManager>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            sessions,
            open: Mutex::new(HashMap::new()),
            accepted_offers: Mutex::new(HashMap::new()),
            me: me.clone(),
        })
    }

    pub fn sessions(&self) -> &Arc<DuplexSessionManager> {
        &self.sessions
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
            new.started_by,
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
            })
            .await?;
        if started.summary.endpoint_overridden {
            if let VoiceConversationEngine::Live { stand_in, .. } = &mut shared.view().engine {
                *stand_in = true;
            }
        }
        let conversation = Arc::new(Conversation {
            owner_id: new.owner_id,
            engine: Engine::Live {
                session_id: started.summary.session_id,
                input_rate_hz: started.summary.input_sample_rate_hz,
            },
            shared: Arc::clone(&shared),
        });
        self.open()
            .insert(conversation_id.clone(), Arc::clone(&conversation));
        tokio::spawn(pump_actions(
            self.me.clone(),
            conversation_id,
            started.actions,
            shared,
        ));
        let view = conversation.shared.view().clone();
        Ok(view)
    }

    /// The person accepted `target`'s offer to talk; the conversation their client starts next is the agent's.
    pub fn accept_offer(&self, target: &VoiceConversationTarget) {
        self.accepted_offers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                (target.session_id.clone(), target.agent_id.clone()),
                Instant::now(),
            );
    }

    /// Who starts a conversation with `target` now: the agent when it asked and the person accepted, else the person.
    pub fn starter_for(&self, target: &VoiceConversationTarget) -> VoiceConversationStarter {
        let accepted = self
            .accepted_offers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&(target.session_id.clone(), target.agent_id.clone()))
            .is_some_and(|at| at.elapsed() < ACCEPTED_OFFER_TTL);
        if accepted {
            VoiceConversationStarter::Agent {
                session_id: target.session_id.clone(),
                agent_id: target.agent_id.clone(),
            }
        } else {
            VoiceConversationStarter::Person
        }
    }

    /// Ends the open conversation with `target`, whoever's it is; false when none is open.
    pub async fn end_for_target(&self, target: &VoiceConversationTarget, reason: &str) -> bool {
        let open = self
            .open()
            .iter()
            .find(|(_, conversation)| conversation.shared.view().target == *target)
            .map(|(id, conversation)| (id.clone(), conversation.owner_id.clone()));
        match open {
            Some((conversation_id, owner_id)) => {
                self.end(&owner_id, &conversation_id, reason).await.is_ok()
            }
            None => false,
        }
    }

    /// Talk without a live voice: `reason` says why (no key saved, live voice off).
    pub async fn start_step_by_step(
        &self,
        new: NewConversation,
        reason: String,
        transcriber: Arc<dyn crate::calls::CallTranscriber>,
        voice: Arc<crate::voice::VoiceService>,
    ) -> Result<VoiceConversationView, DaemonError> {
        self.make_room_for_talk(&new.owner_id).await?;
        let conversation_id = format!("voice-{}", uuid::Uuid::new_v4().simple());
        let shared = Shared::new(
            &conversation_id,
            new.target.clone(),
            new.agent_name.clone(),
            VoiceConversationEngine::StepByStep { reason },
            new.started_by,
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
            if let Some(conversations) = conversations.upgrade() {
                if conversations.open().remove(&id).is_some() {
                    let _ = follower
                        .feed
                        .send(VoiceConversationFeedEvent::Ended { reason });
                }
            }
        });
        self.open().insert(
            conversation_id,
            Arc::new(Conversation {
                owner_id: new.owner_id,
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
        owner_id: &str,
        target: VoiceConversationTarget,
        agent_name: String,
        voice: Arc<crate::voice::VoiceService>,
        vault: Option<UserCredentialVaultConfig>,
        vault_open: Option<Box<dyn std::any::Any + Send + Sync>>,
    ) -> Result<VoiceConversationView, DaemonError> {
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
                    owner_id,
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
            VoiceConversationStarter::Person,
        );
        let replies = voice.replies().listen(&target.session_id, &target.agent_id);
        let task = tokio::spawn(read_aloud(
            self.me.clone(),
            conversation_id.clone(),
            owner_id.to_owned(),
            voice,
            vault,
            replies,
            Arc::clone(&shared),
        ));
        self.open().insert(
            conversation_id,
            Arc::new(Conversation {
                owner_id: owner_id.to_owned(),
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
        if self.shared.watchers.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        let (conversations, owner_id, conversation_id, shared) = (
            self.conversations.clone(),
            self.owner_id.clone(),
            self.conversation_id.clone(),
            Arc::clone(&self.shared),
        );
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

async fn pump_actions(
    conversations: Weak<VoiceConversations>,
    conversation_id: String,
    mut actions: broadcast::Receiver<DuplexAction>,
    shared: Arc<Shared>,
) {
    let mut captions = Captions::default();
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
                if shared.view().state != VoiceConversationState::Thinking {
                    shared.set_state(VoiceConversationState::Speaking);
                }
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
            DuplexAction::StopPlayback => {
                captions.close_line();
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
pub(super) async fn say(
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
