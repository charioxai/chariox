// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel-owned lifecycle manager for full-duplex voice sessions and the
//! spoken-prose tool bridge to Chariox Room agents.
//!
//! Each duplex session connects to a `duplex`-tagged realtime speech endpoint
//! using the owner's uncached Vault API key, enforces per-owner and global
//! capacity limits, isolates sessions strictly by owner, and strips code/diffs/
//! logs from agent answers before returning them to the speech front.
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use super::duplex::{
    duplex_error, parse_agent_tool_prompt, truncate_tool_output, AgentToolInvoker,
    AgentToolOutcome, BoxFuture, DuplexAction, DuplexEvent, DuplexFrontTransport, DuplexGuidance,
    DuplexMark, DuplexToolCall, DuplexUplink, OpenAiRealtimeTransport, TurnEnd,
    DUPLEX_AGENT_TOOL_NAME, MAX_TOOL_OUTPUT_CHARS, OPENAI_REALTIME_URL,
};
use super::gemini_live::{
    GeminiLiveTransport, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE, GEMINI_LIVE_URL,
};
use super::held_reply::{Admit, DroppedReply, HeldReply};
use super::{providers_matching_capabilities, voice_provider_descriptor, VoiceCapability};
use crate::config::UserCredentialVaultConfig;
use crate::device_shared::voice_spoken::{prepare_spoken_text, DEFAULT_MAX_SPOKEN_CHARS};
use crate::error::DaemonError;

/// Maximum concurrent active duplex sessions permitted per owner.
pub const MAX_SESSIONS_PER_OWNER: usize = 2;
/// Maximum concurrent active duplex sessions permitted across the whole kernel.
pub const MAX_TOTAL_SESSIONS: usize = 16;
/// Default upper bound on how long `ask_chariox_agent` may wait for a Room agent reply.
pub const DEFAULT_AGENT_TOOL_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum PCM16 audio chunk size accepted per `send_audio_pcm16` call (128 KiB).
pub const MAX_DUPLEX_AUDIO_CHUNK_BYTES: usize = 128 * 1024;
/// Default voice name sent to OpenAI Realtime when none is requested.
pub const DEFAULT_DUPLEX_VOICE: &str = "marin";
/// Default system instructions given to the duplex voice front.
pub const DEFAULT_DUPLEX_INSTRUCTIONS: &str = "You are the Chariox voice front. Speak concisely and naturally. Use ask_chariox_agent whenever the user asks about files, code, commands, tools, or technical details.";
/// Truthful fallback returned to a duplex voice front when an agent reply has nothing readable aloud.
pub const EMPTY_AGENT_REPLY_FALLBACK: &str =
    "The agent finished. Its reply has nothing that can be read aloud.";

const SESSION_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const SESSION_COMMAND_BUFFER: usize = 32;
/// A call's opening line streams in while the phone answers and opens its audio, before anyone reads the actions:
/// the buffer holds the whole line (OpenAI sends about ten audio deltas a second of speech, faster than real time).
const SESSION_ACTION_BUFFER: usize = 1024;
const SESSION_TOOL_RESULT_BUFFER: usize = 8;
const USER_ROLE: &str = "user";

/// Prompt request dispatched from a duplex voice front to a Room's Chariox agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentToolInvocation {
    pub room_session_id: String,
    pub agent_id: String,
    pub prompt: String,
}

/// Async handler that executes a prompt against a Chariox agent and returns its raw Markdown reply.
pub type AgentPromptHandler = Arc<
    dyn Fn(AgentToolInvocation) -> BoxFuture<'static, Result<String, DaemonError>> + Send + Sync,
>;

/// Async handler that executes a prompt against a Chariox agent and reports whether the reply
/// already stands in the agent's pane history.
pub type AgentPromptOutcomeHandler = Arc<
    dyn Fn(AgentToolInvocation) -> BoxFuture<'static, Result<AgentToolOutcome, DaemonError>>
        + Send
        + Sync,
>;

/// Bridges `AgentToolInvoker` to an async Chariox agent prompt handler with a
/// hard timeout and spoken-prose sanitization so code blocks, diffs, stack
/// traces, and raw logs are never read aloud by the duplex front.
pub struct SpokenAgentToolBridge {
    handler: AgentPromptOutcomeHandler,
    timeout: Duration,
    max_spoken_chars: usize,
}

impl SpokenAgentToolBridge {
    pub fn new(handler: AgentPromptHandler) -> Self {
        Self::from_outcome(Arc::new(move |invocation| {
            let handler = Arc::clone(&handler);
            Box::pin(async move { handler(invocation).await.map(AgentToolOutcome::in_pane) })
        }))
    }

    pub fn from_outcome(handler: AgentPromptOutcomeHandler) -> Self {
        Self {
            handler,
            timeout: DEFAULT_AGENT_TOOL_TIMEOUT,
            max_spoken_chars: DEFAULT_MAX_SPOKEN_CHARS,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_max_spoken_chars(mut self, max_spoken_chars: usize) -> Self {
        self.max_spoken_chars = max_spoken_chars;
        self
    }
}

impl AgentToolInvoker for SpokenAgentToolBridge {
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
        let invocation = AgentToolInvocation {
            room_session_id: session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            prompt: prompt.to_owned(),
        };
        let handler = Arc::clone(&self.handler);
        let timeout = self.timeout;
        let max_spoken_chars = self.max_spoken_chars;

        Box::pin(async move {
            let outcome = tokio::time::timeout(timeout, handler(invocation))
                .await
                .map_err(|_| {
                    duplex_error(
                        "voice_duplex_agent_timeout",
                        "The Chariox agent took too long to reply. Try asking again.",
                        true,
                    )
                })??;

            let summary = prepare_spoken_text(&outcome.text, max_spoken_chars);
            if summary.text.trim().is_empty() {
                Ok(AgentToolOutcome::spoken_only(EMPTY_AGENT_REPLY_FALLBACK))
            } else {
                Ok(AgentToolOutcome {
                    text: summary.text,
                    stored_in_pane: outcome.stored_in_pane,
                })
            }
        })
    }
}

/// Owner-scoped Vault handle for a duplex voice provider (`voice-<sha256(owner)>-<provider_id>`).
/// Matches `crate::voice::vault_key` for shared cloud voice providers (`openai`, `elevenlabs`).
pub fn duplex_vault_key(owner_id: &str, provider_id: &str) -> String {
    let owner_hash = Sha256::digest(owner_id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("voice-{owner_hash}-{provider_id}")
}

/// Resolves an owner-scoped API key for a duplex voice provider without caching secrets.
pub trait VaultKeyResolver: Send + Sync {
    fn resolve_key(
        &self,
        owner_id: &str,
        provider_id: &str,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<Zeroizing<String>, DaemonError>;
}

/// Default kernel Vault resolver: reads uncached from the owner's `CredentialVault`
/// so relock/delete takes effect immediately and secret values never leak into errors.
#[derive(Debug, Default)]
pub struct KernelVaultKeyResolver;

impl VaultKeyResolver for KernelVaultKeyResolver {
    fn resolve_key(
        &self,
        owner_id: &str,
        provider_id: &str,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<Zeroizing<String>, DaemonError> {
        let missing = || {
            duplex_error(
                "voice_no_key",
                "Add your voice service API key in Settings -> Voice, then try again.",
                false,
            )
        };
        let vault = vault.ok_or_else(missing)?;
        let key_handle = duplex_vault_key(owner_id, provider_id);
        let service = crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
            .map_err(|_| missing())?;
        service
            .vault_secret_for_dictation(&key_handle)
            .map_err(|error| {
                if crate::secret::is_chariox_vault_locked_error(&error) {
                    duplex_error(
                        "voice_vault_locked",
                        "Unlock your kernel's Vault, then try duplex voice again.",
                        false,
                    )
                } else {
                    missing()
                }
            })?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(missing)
    }
}

/// Non-secret metadata describing one active duplex voice session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexSessionSummary {
    pub session_id: String,
    pub owner_id: String,
    pub provider_id: String,
    pub room_session_id: String,
    pub agent_id: String,
    pub input_sample_rate_hz: u32,
    pub started_at_ms: u64,
    /// The session talks to a stand-in endpoint instead of the provider's own.
    pub endpoint_overridden: bool,
}

/// Request to start a managed duplex voice session.
#[derive(Clone)]
pub struct StartDuplexSessionRequest {
    pub owner_id: String,
    pub provider_id: String,
    pub room_session_id: String,
    pub agent_id: String,
    pub voice: Option<String>,
    pub instructions: Option<String>,
    /// Optional override for the `ask_chariox_agent` tool description. `None` keeps each front's
    /// default Calls description byte-for-byte unchanged.
    pub tool_description: Option<String>,
    pub vault: Option<UserCredentialVaultConfig>,
    pub invoker: Arc<dyn AgentToolInvoker>,
    /// [`TurnEnd::Early`] only when the caller of this session tells it when to release each reply. A service that
    /// has no early end keeps its own.
    pub turn_end: TurnEnd,
    /// Whether detected speech or noise interrupts an in-progress spoken reply (`true` for Calls;
    /// `false` for Talk so noise and voices never cut off the agent).
    pub interrupt_response: bool,
    /// When `true` (Talk), speak an immediate short handover sentence if the live voice invokes
    /// `ask_chariox_agent` silently and stream the agent's answer sentences as soon as each arrives.
    /// Calls keep this `false`.
    pub stream_handover_speech: bool,
}

impl fmt::Debug for StartDuplexSessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartDuplexSessionRequest")
            .field("owner_id", &self.owner_id)
            .field("provider_id", &self.provider_id)
            .field("room_session_id", &self.room_session_id)
            .field("agent_id", &self.agent_id)
            .field("voice", &self.voice)
            .field("has_tool_description", &self.tool_description.is_some())
            .field("has_vault", &self.vault.is_some())
            .field("turn_end", &self.turn_end)
            .field("interrupt_response", &self.interrupt_response)
            .field("stream_handover_speech", &self.stream_handover_speech)
            .finish_non_exhaustive()
    }
}

struct DuplexTurnSettings<'a> {
    turn_end: TurnEnd,
    interrupt_response: bool,
    tool_description: Option<&'a str>,
}

/// One reserved capacity slot + resolved Vault key shared across staggered reconnect dials
/// so racing tries never consume multiple owner slots or hammer the Vault, and only one
/// winning transport is ever committed as a live session.
pub(crate) struct PreparedDuplexConnect {
    sessions: Arc<DuplexSessionManager>,
    reservation: SlotReservation,
    front: DuplexFront,
    owner_id: String,
    provider_id: String,
    room_session_id: String,
    agent_id: String,
    voice: String,
    invoker: Arc<dyn AgentToolInvoker>,
    api_key: Arc<Zeroizing<String>>,
    interrupt_response: bool,
    stream_handover_speech: bool,
    tool_description: Option<String>,
}

impl PreparedDuplexConnect {
    /// Launches one independent transport handshake against the already-resolved Vault key.
    /// Safe to race several of these concurrently in a `JoinSet`; only the winning transport
    /// is committed via [`Self::commit`], and losers are closed immediately.
    pub(crate) fn dial_once(
        &self,
        instructions: String,
        turn_end: TurnEnd,
    ) -> impl std::future::Future<Output = Result<(Box<dyn DuplexFrontTransport>, bool), DaemonError>>
           + Send
           + 'static {
        let sessions = Arc::clone(&self.sessions);
        let front = self.front;
        let api_key = Arc::clone(&self.api_key);
        let voice = self.voice.clone();
        let interrupt_response = self.interrupt_response;
        let tool_description = self.tool_description.clone();
        let turn_end = front.turn_end(turn_end);
        async move {
            let instructions = {
                let trimmed = instructions.trim();
                if trimmed.is_empty() {
                    DEFAULT_DUPLEX_INSTRUCTIONS
                } else {
                    trimmed
                }
            };
            sessions
                .connect_transport(
                    front,
                    api_key.as_str(),
                    &voice,
                    instructions,
                    DuplexTurnSettings {
                        turn_end,
                        interrupt_response,
                        tool_description: tool_description.as_deref(),
                    },
                )
                .await
        }
    }

    /// Commits the single winning transport into the manager under the single reserved slot.
    pub(crate) fn commit(
        self,
        transport: Box<dyn DuplexFrontTransport>,
        endpoint_overridden: bool,
        turn_end: TurnEnd,
    ) -> StartedDuplexSession {
        let turn_end = self.front.turn_end(turn_end);
        let uplink = transport.uplink();
        let input_sample_rate_hz = uplink.input_sample_rate_hz();
        let session_id = uuid::Uuid::new_v4().to_string();
        let summary = DuplexSessionSummary {
            session_id: session_id.clone(),
            owner_id: self.owner_id,
            provider_id: self.provider_id,
            room_session_id: self.room_session_id.clone(),
            agent_id: self.agent_id.clone(),
            input_sample_rate_hz,
            started_at_ms: now_unix_ms(),
            endpoint_overridden,
        };
        let (cmd_tx, cmd_rx) = mpsc::channel(SESSION_COMMAND_BUFFER);
        let (actions_tx, actions_rx) = broadcast::channel(SESSION_ACTION_BUFFER);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let weak_state = Arc::downgrade(&self.sessions.state);
        let summary_for_entry = summary.clone();
        let room_session_id_owned = self.room_session_id;
        let agent_id_owned = self.agent_id;
        let invoker = self.invoker;

        self.reservation.commit_with(session_id.clone(), move || {
            let task = tokio::spawn(run_duplex_session(
                session_id,
                room_session_id_owned,
                agent_id_owned,
                transport,
                uplink.clone(),
                invoker,
                cmd_rx,
                actions_tx.clone(),
                cancel_rx,
                weak_state,
                HeldReply::new(turn_end == TurnEnd::Early),
                self.interrupt_response,
                self.stream_handover_speech,
            ));
            ManagedSession {
                summary: summary_for_entry,
                uplink,
                cmd_tx,
                actions_tx,
                cancel_tx: Some(cancel_tx),
                task,
            }
        });

        StartedDuplexSession {
            summary,
            actions: actions_rx,
            early_replies: turn_end == TurnEnd::Early,
        }
    }
}

/// Returned when a duplex session starts: non-secret summary plus a live action stream.
pub struct StartedDuplexSession {
    pub summary: DuplexSessionSummary,
    pub actions: broadcast::Receiver<DuplexAction>,
    /// True only when this started session actually runs with [`TurnEnd::Early`] (for example
    /// OpenAI Realtime with early replies enabled; Gemini Live always forces [`TurnEnd::Certain`]).
    pub early_replies: bool,
}

enum SessionCommand {
    SendGuidance {
        guidance: DuplexGuidance,
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
    BargeIn {
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
    /// Stops any active spoken response and drops queued out-of-band sentences (e.g. Mute).
    CancelSpeech,
    RequestResponse {
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
    ReleaseReply,
    DiscardEarlyReply,
    Stop {
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
}

struct ToolCompletion {
    call_id: String,
    prompt: String,
    output: String,
    stored_in_pane: bool,
    streamed_all: bool,
}

struct ToolProgress {
    call_id: String,
    sentence: String,
}

struct OutOfBandUtterance {
    call_id: String,
    instructions: String,
    is_answer_sentence: bool,
}

struct ManagedSession {
    summary: DuplexSessionSummary,
    uplink: DuplexUplink,
    cmd_tx: mpsc::Sender<SessionCommand>,
    actions_tx: broadcast::Sender<DuplexAction>,
    cancel_tx: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct ManagerState {
    sessions: HashMap<String, ManagedSession>,
    pending_by_owner: HashMap<String, usize>,
    pending_total: usize,
}

impl ManagerState {
    fn owner_session_count(&self, owner_id: &str) -> usize {
        let active = self
            .sessions
            .values()
            .filter(|entry| entry.summary.owner_id == owner_id)
            .count();
        let pending = self.pending_by_owner.get(owner_id).copied().unwrap_or(0);
        active + pending
    }

    fn total_session_count(&self) -> usize {
        self.sessions.len() + self.pending_total
    }

    fn release_pending(&mut self, owner_id: &str) {
        self.pending_total = self.pending_total.saturating_sub(1);
        if let Some(count) = self.pending_by_owner.get_mut(owner_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.pending_by_owner.remove(owner_id);
            }
        }
    }
}

/// RAII capacity guard so failed or cancelled `start_session` calls never leak slots.
struct SlotReservation {
    state: Arc<Mutex<ManagerState>>,
    owner_id: String,
    committed: bool,
}

impl SlotReservation {
    /// Holds the manager state lock across both spawning the session task and
    /// inserting the session entry so an immediately-exiting task can never
    /// attempt `sessions.remove(&session_id)` before insertion.
    fn commit_with<F>(mut self, session_id: String, build_managed: F)
    where
        F: FnOnce() -> ManagedSession,
    {
        let mut guard = lock_state(&self.state);
        let managed = build_managed();
        guard.release_pending(&self.owner_id);
        guard.sessions.insert(session_id, managed);
        self.committed = true;
    }
}

impl Drop for SlotReservation {
    fn drop(&mut self) {
        if !self.committed {
            let mut guard = lock_state(&self.state);
            guard.release_pending(&self.owner_id);
        }
    }
}

/// Realtime transport serving one duplex-tagged voice provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DuplexFront {
    OpenAiRealtime,
    GeminiLive,
}

impl DuplexFront {
    const ALL: [Self; 2] = [Self::OpenAiRealtime, Self::GeminiLive];

    pub fn for_provider(provider_id: &str) -> Option<Self> {
        match provider_id {
            "openai" => Some(Self::OpenAiRealtime),
            "gemini" => Some(Self::GeminiLive),
            _ => None,
        }
    }

    fn provider_id(self) -> &'static str {
        match self {
            Self::OpenAiRealtime => "openai",
            Self::GeminiLive => "gemini",
        }
    }

    fn default_endpoint(self) -> &'static str {
        match self {
            Self::OpenAiRealtime => OPENAI_REALTIME_URL,
            Self::GeminiLive => GEMINI_LIVE_URL,
        }
    }

    /// The turn end this front serves when `wanted` is asked for: only OpenAI tells when the caller stops and lets an
    /// unheard reply be taken back.
    fn turn_end(self, wanted: TurnEnd) -> TurnEnd {
        match self {
            Self::OpenAiRealtime => wanted,
            Self::GeminiLive => TurnEnd::Certain,
        }
    }

    fn default_voice(self) -> &'static str {
        match self {
            Self::OpenAiRealtime => DEFAULT_DUPLEX_VOICE,
            Self::GeminiLive => GEMINI_LIVE_DEFAULT_VOICE,
        }
    }

    /// Environment variable that points this front at a stand-in endpoint for drills.
    fn endpoint_override_env(self) -> &'static str {
        match self {
            Self::OpenAiRealtime => "CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI",
            Self::GeminiLive => "CHARIOX_DUPLEX_VOICE_ENDPOINT_GEMINI",
        }
    }
}

/// Reads the stand-in endpoint of every duplex front from `lookup` (the environment in production).
pub fn endpoint_overrides_from(
    lookup: impl Fn(&str) -> Option<String>,
) -> HashMap<DuplexFront, String> {
    DuplexFront::ALL
        .into_iter()
        .filter_map(|front| {
            let url = lookup(front.endpoint_override_env())?.trim().to_owned();
            (!url.is_empty()).then_some((front, url))
        })
        .collect()
}

/// Kernel-owned manager of active full-duplex voice sessions.
pub struct DuplexSessionManager {
    state: Arc<Mutex<ManagerState>>,
    key_resolver: Arc<dyn VaultKeyResolver>,
    endpoint_overrides: HashMap<DuplexFront, String>,
    max_sessions_per_owner: usize,
    max_total_sessions: usize,
}

/// Result of inspecting owner-scoped Vault keys for registered duplex providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredDuplexProviders {
    pub provider_ids: Vec<&'static str>,
    pub vault_locked: bool,
}

impl DuplexSessionManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(ManagerState::default())),
            key_resolver: Arc::new(KernelVaultKeyResolver),
            endpoint_overrides: endpoint_overrides_from(|name| std::env::var(name).ok()),
            max_sessions_per_owner: MAX_SESSIONS_PER_OWNER,
            max_total_sessions: MAX_TOTAL_SESSIONS,
        })
    }

    /// Test manager whose duplex fronts use explicit per-kernel overrides instead of process env.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_endpoint_overrides(endpoint_overrides: HashMap<DuplexFront, String>) -> Arc<Self> {
        let endpoint_overrides = endpoint_overrides
            .into_iter()
            .filter_map(|(front, url)| {
                let trimmed = url.trim().to_owned();
                (!trimmed.is_empty()).then_some((front, trimmed))
            })
            .collect();
        Arc::new(Self {
            state: Arc::new(Mutex::new(ManagerState::default())),
            key_resolver: Arc::new(KernelVaultKeyResolver),
            endpoint_overrides,
            max_sessions_per_owner: MAX_SESSIONS_PER_OWNER,
            max_total_sessions: MAX_TOTAL_SESSIONS,
        })
    }

    /// Test manager whose every duplex front connects to `endpoint_override` when set.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_test_config(
        key_resolver: Arc<dyn VaultKeyResolver>,
        endpoint_override: Option<String>,
        max_sessions_per_owner: usize,
        max_total_sessions: usize,
    ) -> Arc<Self> {
        let endpoint_overrides: HashMap<DuplexFront, String> = endpoint_override
            .map(|url| {
                DuplexFront::ALL
                    .into_iter()
                    .map(|front| (front, url.clone()))
                    .collect()
            })
            .unwrap_or_default();
        Arc::new(Self {
            state: Arc::new(Mutex::new(ManagerState::default())),
            key_resolver,
            endpoint_overrides,
            max_sessions_per_owner,
            max_total_sessions,
        })
    }

    /// Whether this service's sessions run against a stand-in (drills).
    pub fn endpoint_overridden(&self, provider_id: &str) -> bool {
        validate_duplex_provider(provider_id)
            .is_ok_and(|front| self.endpoint_overrides.contains_key(&front))
    }

    /// Starts a new owner-scoped duplex voice session after validating provider
    /// capabilities, capacity bounds, and the owner's uncached Vault API key.
    pub async fn start_session(
        &self,
        request: StartDuplexSessionRequest,
    ) -> Result<StartedDuplexSession, DaemonError> {
        let owner_id = request.owner_id.trim();
        let provider_id = request.provider_id.trim();
        let room_session_id = request.room_session_id.trim();
        let agent_id = request.agent_id.trim();

        if owner_id.is_empty() || room_session_id.is_empty() || agent_id.is_empty() {
            return Err(duplex_error(
                "voice_duplex_invalid_request",
                "Duplex voice sessions require a non-empty owner, room session, and agent id.",
                false,
            ));
        }

        let front = validate_duplex_provider(provider_id)?;
        let reservation = self.reserve_slot(owner_id)?;

        // Resolve the Vault key off the async runtime thread and never cache it.
        let resolver = Arc::clone(&self.key_resolver);
        let owner_for_vault = owner_id.to_owned();
        let provider_for_vault = provider_id.to_owned();
        let vault = request.vault;
        let api_key = tokio::task::spawn_blocking(move || {
            resolver.resolve_key(&owner_for_vault, &provider_for_vault, vault.as_ref())
        })
        .await
        .map_err(|_| {
            duplex_error(
                "voice_duplex_vault_failed",
                "Could not read the voice service API key from the Vault. Try again.",
                true,
            )
        })??;

        let voice = request
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(front.default_voice());
        let instructions = request
            .instructions
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_DUPLEX_INSTRUCTIONS);

        let tool_description = request
            .tool_description
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());

        let turn_end = front.turn_end(request.turn_end);
        let interrupt_response = request.interrupt_response;
        let stream_handover_speech = request.stream_handover_speech;
        let (transport, endpoint_overridden) = self
            .connect_transport(
                front,
                &api_key,
                voice,
                instructions,
                DuplexTurnSettings {
                    turn_end,
                    interrupt_response,
                    tool_description,
                },
            )
            .await?;
        let uplink = transport.uplink();
        let input_sample_rate_hz = uplink.input_sample_rate_hz();
        drop(api_key);

        let session_id = uuid::Uuid::new_v4().to_string();
        let summary = DuplexSessionSummary {
            session_id: session_id.clone(),
            owner_id: owner_id.to_owned(),
            provider_id: provider_id.to_owned(),
            room_session_id: room_session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            input_sample_rate_hz,
            started_at_ms: now_unix_ms(),
            endpoint_overridden,
        };

        let (cmd_tx, cmd_rx) = mpsc::channel(SESSION_COMMAND_BUFFER);
        let (actions_tx, actions_rx) = broadcast::channel(SESSION_ACTION_BUFFER);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let weak_state = Arc::downgrade(&self.state);
        let summary_for_entry = summary.clone();
        let room_session_id_owned = room_session_id.to_owned();
        let agent_id_owned = agent_id.to_owned();
        let invoker = request.invoker;

        reservation.commit_with(session_id.clone(), move || {
            let task = tokio::spawn(run_duplex_session(
                session_id,
                room_session_id_owned,
                agent_id_owned,
                transport,
                uplink.clone(),
                invoker,
                cmd_rx,
                actions_tx.clone(),
                cancel_rx,
                weak_state,
                HeldReply::new(turn_end == TurnEnd::Early),
                interrupt_response,
                stream_handover_speech,
            ));
            ManagedSession {
                summary: summary_for_entry,
                uplink,
                cmd_tx,
                actions_tx,
                cancel_tx: Some(cancel_tx),
                task,
            }
        });

        Ok(StartedDuplexSession {
            summary,
            actions: actions_rx,
            early_replies: turn_end == TurnEnd::Early,
        })
    }

    /// Reserves one capacity slot and resolves the owner's Vault key once so staggered
    /// mid-session reconnect tries can race without taking extra slots or re-reading the Vault.
    pub(crate) async fn prepare_reconnect(
        self: &Arc<Self>,
        request: StartDuplexSessionRequest,
    ) -> Result<PreparedDuplexConnect, DaemonError> {
        let owner_id = request.owner_id.trim();
        let provider_id = request.provider_id.trim();
        let room_session_id = request.room_session_id.trim();
        let agent_id = request.agent_id.trim();

        if owner_id.is_empty() || room_session_id.is_empty() || agent_id.is_empty() {
            return Err(duplex_error(
                "voice_duplex_invalid_request",
                "Duplex voice sessions require a non-empty owner, room session, and agent id.",
                false,
            ));
        }

        let front = validate_duplex_provider(provider_id)?;
        let reservation = self.reserve_slot(owner_id)?;

        let resolver = Arc::clone(&self.key_resolver);
        let owner_for_vault = owner_id.to_owned();
        let provider_for_vault = provider_id.to_owned();
        let vault = request.vault;
        let api_key = tokio::task::spawn_blocking(move || {
            resolver.resolve_key(&owner_for_vault, &provider_for_vault, vault.as_ref())
        })
        .await
        .map_err(|_| {
            duplex_error(
                "voice_duplex_vault_failed",
                "Could not read the voice service API key from the Vault. Try again.",
                true,
            )
        })??;

        let voice = request
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(front.default_voice())
            .to_owned();

        Ok(PreparedDuplexConnect {
            sessions: Arc::clone(self),
            reservation,
            front,
            owner_id: owner_id.to_owned(),
            provider_id: provider_id.to_owned(),
            room_session_id: room_session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            voice,
            invoker: request.invoker,
            api_key: Arc::new(api_key),
            interrupt_response: request.interrupt_response,
            stream_handover_speech: request.stream_handover_speech,
            tool_description: request.tool_description,
        })
    }

    /// Lists active duplex sessions owned by `owner_id` (never includes other owners).
    pub fn list_sessions(&self, owner_id: &str) -> Vec<DuplexSessionSummary> {
        let mut list: Vec<DuplexSessionSummary> = {
            let guard = lock_state(&self.state);
            guard
                .sessions
                .values()
                .filter(|entry| entry.summary.owner_id == owner_id)
                .map(|entry| entry.summary.clone())
                .collect()
        };
        list.sort_by(|a, b| {
            a.started_at_ms
                .cmp(&b.started_at_ms)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        list
    }

    /// Returns metadata for a single active session owned by `owner_id`.
    pub fn get_session(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Result<DuplexSessionSummary, DaemonError> {
        let guard = lock_state(&self.state);
        let entry = guard
            .sessions
            .get(session_id)
            .filter(|entry| entry.summary.owner_id == owner_id)
            .ok_or_else(session_unknown)?;
        Ok(entry.summary.clone())
    }

    /// Subscribes to live `DuplexAction` events for a session owned by `owner_id`.
    pub fn subscribe_actions(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Result<broadcast::Receiver<DuplexAction>, DaemonError> {
        let guard = lock_state(&self.state);
        let entry = guard
            .sessions
            .get(session_id)
            .filter(|entry| entry.summary.owner_id == owner_id)
            .ok_or_else(session_unknown)?;
        Ok(entry.actions_tx.subscribe())
    }

    /// Streams one PCM16 audio chunk from `owner_id` to their active duplex session
    /// over the split write-only uplink without blocking downlink reads or tool turns.
    pub async fn send_audio_pcm16(
        &self,
        owner_id: &str,
        session_id: &str,
        pcm16: &[u8],
    ) -> Result<(), DaemonError> {
        let uplink = self.owner_uplink(owner_id, session_id)?;
        if pcm16.is_empty() {
            return Ok(());
        }
        if !pcm16.len().is_multiple_of(2) {
            return Err(duplex_error(
                "voice_duplex_invalid_audio",
                "PCM16 audio chunks must contain an even number of bytes.",
                false,
            ));
        }
        if pcm16.len() > MAX_DUPLEX_AUDIO_CHUNK_BYTES {
            return Err(duplex_error(
                "voice_duplex_audio_too_large",
                "PCM16 audio chunk exceeds the 128 KiB limit.",
                false,
            ));
        }
        uplink.send_user_audio(pcm16).await
    }

    /// Injects mid-call supervision guidance from the supervising Call Agent into
    /// the live duplex voice front so what it says next changes without interrupting the link.
    pub async fn send_guidance(
        &self,
        owner_id: &str,
        session_id: &str,
        guidance: DuplexGuidance,
    ) -> Result<(), DaemonError> {
        let validated = guidance.validated()?;
        let cmd_tx = self.owner_command_tx(owner_id, session_id)?;
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(SessionCommand::SendGuidance {
                guidance: validated,
                reply: reply_tx,
            })
            .await
            .map_err(|_| session_unknown())?;
        reply_rx.await.map_err(|_| session_unknown())?
    }

    /// Interrupts the duplex front's in-progress spoken response (`response.cancel`).
    pub async fn barge_in(&self, owner_id: &str, session_id: &str) -> Result<(), DaemonError> {
        let cmd_tx = self.owner_command_tx(owner_id, session_id)?;
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(SessionCommand::BargeIn { reply: reply_tx })
            .await
            .map_err(|_| session_unknown())?;
        reply_rx.await.map_err(|_| session_unknown())?
    }

    /// Stops any active spoken reply and drops queued handover/streamed sentences (best-effort,
    /// non-blocking, used by Mute so playback stops immediately).
    pub fn cancel_speech(&self, owner_id: &str, session_id: &str) {
        if let Ok(cmd_tx) = self.owner_command_tx(owner_id, session_id) {
            let _ = cmd_tx.try_send(SessionCommand::CancelSpeech);
        }
    }

    /// Triggers a spoken reply for an already-committed user turn (`response.create` on OpenAI).
    pub async fn request_response(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        let cmd_tx = self.owner_command_tx(owner_id, session_id)?;
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(SessionCommand::RequestResponse { reply: reply_tx })
            .await
            .map_err(|_| session_unknown())?;
        reply_rx.await.map_err(|_| session_unknown())?
    }

    /// The caller has finished: the reply that waited since the service ended their turn is heard now
    /// ([`TurnEnd::Early`]).
    pub async fn release_reply(&self, owner_id: &str, session_id: &str) -> Result<(), DaemonError> {
        self.owner_command_tx(owner_id, session_id)?
            .send(SessionCommand::ReleaseReply)
            .await
            .map_err(|_| session_unknown())
    }

    /// Discards a held early reply without playing it (for example when a short mid-sentence
    /// backchannel like "Mm." or "Yes." is not a real interruption).
    pub async fn discard_early_reply(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        self.owner_command_tx(owner_id, session_id)?
            .send(SessionCommand::DiscardEarlyReply)
            .await
            .map_err(|_| session_unknown())
    }

    /// Stops one duplex session owned by `owner_id`, closing its WebSocket and
    /// releasing its capacity slot immediately.
    pub async fn stop_session(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Result<DuplexSessionSummary, DaemonError> {
        let managed = {
            let mut guard = lock_state(&self.state);
            let is_owner = guard
                .sessions
                .get(session_id)
                .is_some_and(|entry| entry.summary.owner_id == owner_id);
            if !is_owner {
                return Err(session_unknown());
            }
            guard
                .sessions
                .remove(session_id)
                .ok_or_else(session_unknown)?
        };
        let summary = managed.summary.clone();
        shutdown_managed_session(managed).await;
        Ok(summary)
    }

    /// Stops every active duplex session owned by `owner_id`, leaving other
    /// owners' sessions untouched.
    pub async fn stop_owner_sessions(&self, owner_id: &str) -> Vec<DuplexSessionSummary> {
        let removed: Vec<ManagedSession> = {
            let mut guard = lock_state(&self.state);
            let ids: Vec<String> = guard
                .sessions
                .iter()
                .filter(|(_, entry)| entry.summary.owner_id == owner_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| guard.sessions.remove(&id))
                .collect()
        };
        let mut summaries = Vec::with_capacity(removed.len());
        for managed in removed {
            summaries.push(managed.summary.clone());
            shutdown_managed_session(managed).await;
        }
        summaries
    }

    /// Total number of currently active duplex sessions across all owners.
    pub fn active_session_count(&self) -> usize {
        lock_state(&self.state).sessions.len()
    }

    /// Inspects owner-scoped Vault key availability for every registered duplex
    /// provider without caching or returning any secret values.
    pub async fn configured_duplex_providers(
        &self,
        owner_id: &str,
        vault: Option<UserCredentialVaultConfig>,
    ) -> Result<ConfiguredDuplexProviders, DaemonError> {
        let resolver = Arc::clone(&self.key_resolver);
        let owner = owner_id.trim().to_owned();
        tokio::task::spawn_blocking(move || {
            let mut provider_ids = Vec::new();
            let mut vault_locked = false;
            for descriptor in providers_matching_capabilities(&[VoiceCapability::Duplex]) {
                match resolver.resolve_key(&owner, descriptor.id, vault.as_ref()) {
                    Ok(key) => {
                        drop(key);
                        provider_ids.push(descriptor.id);
                    }
                    Err(DaemonError::RelayTransport { code, .. })
                        if code == "voice_vault_locked" =>
                    {
                        vault_locked = true;
                        break;
                    }
                    Err(_) => {}
                }
            }
            ConfiguredDuplexProviders {
                provider_ids,
                vault_locked,
            }
        })
        .await
        .map_err(|_| {
            duplex_error(
                "voice_duplex_vault_failed",
                "Could not inspect voice service keys in the Vault. Try again.",
                true,
            )
        })
    }

    fn reserve_slot(&self, owner_id: &str) -> Result<SlotReservation, DaemonError> {
        let mut guard = lock_state(&self.state);
        if guard.owner_session_count(owner_id) >= self.max_sessions_per_owner {
            return Err(duplex_error(
                "voice_duplex_owner_limit",
                &format!(
                    "You already have {} active duplex voice sessions. Stop one before starting another.",
                    self.max_sessions_per_owner
                ),
                false,
            ));
        }
        if guard.total_session_count() >= self.max_total_sessions {
            return Err(duplex_error(
                "voice_duplex_capacity",
                "This kernel has reached its maximum number of active duplex voice sessions. Try again after another session stops.",
                true,
            ));
        }
        guard.pending_total += 1;
        *guard
            .pending_by_owner
            .entry(owner_id.to_owned())
            .or_insert(0) += 1;
        Ok(SlotReservation {
            state: Arc::clone(&self.state),
            owner_id: owner_id.to_owned(),
            committed: false,
        })
    }

    fn owner_uplink(&self, owner_id: &str, session_id: &str) -> Result<DuplexUplink, DaemonError> {
        let guard = lock_state(&self.state);
        let entry = guard
            .sessions
            .get(session_id)
            .filter(|entry| entry.summary.owner_id == owner_id)
            .ok_or_else(session_unknown)?;
        Ok(entry.uplink.clone())
    }

    fn owner_command_tx(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Result<mpsc::Sender<SessionCommand>, DaemonError> {
        let guard = lock_state(&self.state);
        let entry = guard
            .sessions
            .get(session_id)
            .filter(|entry| entry.summary.owner_id == owner_id)
            .ok_or_else(session_unknown)?;
        Ok(entry.cmd_tx.clone())
    }

    /// Connects `front` to its provider endpoint, or to the configured stand-in;
    /// the flag tells whether a stand-in was used.
    async fn connect_transport(
        &self,
        front: DuplexFront,
        api_key: &str,
        voice: &str,
        instructions: &str,
        settings: DuplexTurnSettings<'_>,
    ) -> Result<(Box<dyn DuplexFrontTransport>, bool), DaemonError> {
        let DuplexTurnSettings {
            turn_end,
            interrupt_response,
            tool_description,
        } = settings;
        let override_url = self.endpoint_overrides.get(&front);
        if let Some(url) = override_url {
            tracing::info!(
                provider = front.provider_id(),
                endpoint = %endpoint_for_log(url),
                "duplex voice session uses a stand-in endpoint"
            );
        }
        let url = override_url.map_or(front.default_endpoint(), String::as_str);
        let transport: Box<dyn DuplexFrontTransport> = match front {
            DuplexFront::OpenAiRealtime => Box::new(
                OpenAiRealtimeTransport::connect_to_url(
                    url,
                    api_key,
                    voice,
                    instructions,
                    turn_end,
                    interrupt_response,
                    tool_description,
                )
                .await?,
            ),
            DuplexFront::GeminiLive => Box::new(
                GeminiLiveTransport::connect_to_url(
                    url,
                    GEMINI_LIVE_DEFAULT_MODEL,
                    api_key,
                    voice,
                    instructions,
                    interrupt_response,
                    tool_description,
                )
                .await?,
            ),
        };
        Ok((transport, override_url.is_some()))
    }
}

/// Origin and path only: a stand-in URL's query may carry credentials.
fn endpoint_for_log(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => format!("{}{}", parsed.origin().ascii_serialization(), parsed.path()),
        Err(_) => "<invalid URL>".to_owned(),
    }
}

impl Drop for DuplexSessionManager {
    fn drop(&mut self) {
        let drained: Vec<ManagedSession> = {
            let mut guard = lock_state(&self.state);
            guard.sessions.drain().map(|(_, entry)| entry).collect()
        };
        for mut managed in drained {
            if let Some(cancel_tx) = managed.cancel_tx.take() {
                let _ = cancel_tx.send(());
            }
            managed.task.abort();
        }
    }
}

fn validate_duplex_provider(provider_id: &str) -> Result<DuplexFront, DaemonError> {
    let eligible: Vec<&str> = providers_matching_capabilities(&[VoiceCapability::Duplex])
        .into_iter()
        .map(|provider| provider.id)
        .collect();
    let eligible_list = eligible.join(", ");

    let Some(descriptor) = voice_provider_descriptor(provider_id) else {
        return Err(duplex_error(
            "voice_duplex_provider_unsupported",
            &format!(
                "Voice provider '{provider_id}' is not registered. Choose a duplex-capable provider: {eligible_list}."
            ),
            false,
        ));
    };
    DuplexFront::for_provider(provider_id)
        .filter(|_| descriptor.supports(VoiceCapability::Duplex))
        .ok_or_else(|| {
            duplex_error(
                "voice_duplex_provider_unsupported",
                &format!(
                    "Voice provider '{provider_id}' does not support full-duplex voice sessions. Choose a duplex-capable provider: {eligible_list}."
                ),
                false,
            )
        })
}

async fn shutdown_managed_session(mut managed: ManagedSession) {
    let (reply_tx, reply_rx) = oneshot::channel();
    let sent_stop = managed
        .cmd_tx
        .send(SessionCommand::Stop { reply: reply_tx })
        .await
        .is_ok();
    if sent_stop {
        let _ = tokio::time::timeout(SESSION_STOP_TIMEOUT, reply_rx).await;
    }
    if let Some(cancel_tx) = managed.cancel_tx.take() {
        let _ = cancel_tx.send(());
    }
    if tokio::time::timeout(SESSION_STOP_TIMEOUT, &mut managed.task)
        .await
        .is_err()
    {
        managed.task.abort();
        let _ = managed.task.await;
    }
}

/// Carries a trailing odd byte across streamed PCM16LE `AudioDelta` chunks at the single kernel
/// entry point (`run_duplex_session`), resetting on every reply start, finish, or interruption so
/// a leftover byte can never shift subsequent samples into byte-swapped white noise.
#[derive(Default)]
struct Pcm16ByteAligner {
    pending_byte: Option<u8>,
}

impl Pcm16ByteAligner {
    fn reset(&mut self) {
        self.pending_byte = None;
    }

    fn align(&mut self, pcm: Vec<u8>) -> Vec<u8> {
        if pcm.is_empty() {
            return pcm;
        }
        let mut out = if let Some(lo) = self.pending_byte.take() {
            let mut combined = Vec::with_capacity(pcm.len() + 1);
            combined.push(lo);
            combined.extend_from_slice(&pcm);
            combined
        } else {
            pcm
        };
        if !out.len().is_multiple_of(2) {
            self.pending_byte = out.pop();
        }
        out
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_duplex_session(
    session_id: String,
    room_session_id: String,
    agent_id: String,
    mut transport: Box<dyn DuplexFrontTransport>,
    uplink: DuplexUplink,
    invoker: Arc<dyn AgentToolInvoker>,
    mut cmd_rx: mpsc::Receiver<SessionCommand>,
    actions_tx: broadcast::Sender<DuplexAction>,
    mut cancel_rx: oneshot::Receiver<()>,
    manager_state: Weak<Mutex<ManagerState>>,
    mut held: HeldReply,
    interrupt_response: bool,
    stream_handover_speech: bool,
) {
    enum InFlightRequest {
        OutOfBand(OutOfBandUtterance),
        ResponseRequest { readback_id: Option<u64> },
        ToolResultResponse { readback_id: Option<u64> },
    }

    fn record_expected_metadata(
        expected: &mut HashSet<u64>,
        supports_metadata: bool,
        readback_id: Option<u64>,
    ) {
        if !supports_metadata {
            return;
        }
        if let Some(id) = readback_id {
            if expected.len() >= 64 {
                if let Some(&oldest) = expected.iter().min() {
                    expected.remove(&oldest);
                }
            }
            expected.insert(id);
        }
    }

    let (tool_tx, mut tool_rx) = mpsc::channel::<ToolCompletion>(SESSION_TOOL_RESULT_BUFFER);
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel::<ToolProgress>();
    let mut tool_tasks: JoinSet<()> = JoinSet::new();
    let mut response_active = false;
    let mut response_emitted_audio = false;
    let mut in_flight_request: Option<InFlightRequest> = None;
    let mut active_response_readback_id: Option<u64> = None;
    let mut out_of_band_response_pending = false;
    let mut interrupted = false;
    let mut pcm_aligner = Pcm16ByteAligner::default();
    let mut next_readback_id: u64 = 1;
    let mut lines = TranscriptLines::default();
    let mut active_tool_calls: HashSet<String> = HashSet::new();
    let mut muted_calls: HashSet<String> = HashSet::new();
    let mut out_of_band_queue: VecDeque<OutOfBandUtterance> = VecDeque::new();
    let mut pending_tool_completions: VecDeque<ToolCompletion> = VecDeque::new();
    let mut pending_response_requests: VecDeque<Option<u64>> = VecDeque::new();
    let mut pending_spoken_guidance: VecDeque<DuplexGuidance> = VecDeque::new();
    let mut expected_metadata_readbacks: HashSet<u64> = HashSet::new();
    // A released reply's events, handled before anything newer from the service.
    let mut released: VecDeque<DuplexEvent> = VecDeque::new();
    let send = |action: DuplexAction| {
        let _ = actions_tx.send(action);
    };

    macro_rules! flush_out_of_band_and_completions {
        () => {
            if !response_active && in_flight_request.is_none() {
                if let Some(next) = out_of_band_queue.pop_front() {
                    match uplink.speak_out_of_band(&next.instructions).await {
                        Ok(true) => {
                            in_flight_request = Some(InFlightRequest::OutOfBand(next));
                            out_of_band_response_pending = true;
                        }
                        Ok(false) => {}
                        Err(_) => {
                            tool_tasks.abort_all();
                            let _ = uplink.close().await;
                            lines.flush_all().into_iter().for_each(send);
                            send(DuplexAction::Closed {
                                reason: Some(
                                    "Could not speak handover update on live voice.".to_owned(),
                                ),
                            });
                            break;
                        }
                    }
                } else if let Some(readback_id) = pending_response_requests.pop_front() {
                    if uplink
                        .request_response_with_readback(readback_id)
                        .await
                        .is_ok()
                    {
                        record_expected_metadata(
                            &mut expected_metadata_readbacks,
                            uplink.supports_response_metadata(),
                            readback_id,
                        );
                        in_flight_request = Some(InFlightRequest::ResponseRequest { readback_id });
                    } else {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some("Could not ask live voice to answer.".to_owned()),
                        });
                        break;
                    }
                } else if let Some(pending) = pending_tool_completions.pop_front() {
                    let is_muted = muted_calls.contains(&pending.call_id);
                    let stored_in_pane = pending.stored_in_pane && !is_muted;
                    let readback_id = if stored_in_pane {
                        let id = next_readback_id;
                        next_readback_id += 1;
                        Some(id)
                    } else {
                        None
                    };
                    let send_res = if is_muted {
                        uplink
                            .send_tool_result_only(&pending.call_id, &pending.output)
                            .await
                    } else {
                        uplink
                            .send_tool_result_with_readback(
                                &pending.call_id,
                                &pending.output,
                                readback_id,
                            )
                            .await
                    };
                    if send_res.is_ok() {
                        if !is_muted {
                            record_expected_metadata(
                                &mut expected_metadata_readbacks,
                                uplink.supports_response_metadata(),
                                readback_id,
                            );
                            in_flight_request =
                                Some(InFlightRequest::ToolResultResponse { readback_id });
                        }
                        send(DuplexAction::AgentToolCompleted {
                            call_id: pending.call_id,
                            prompt: pending.prompt,
                            reply: pending.output,
                            stored_in_pane,
                            readback_id,
                        });
                    } else {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some("Could not send the reply to live voice.".to_owned()),
                        });
                        break;
                    }
                } else if let Some(guidance) = pending_spoken_guidance.pop_front() {
                    if uplink.send_guidance(&guidance).await.is_ok() {
                        held.open_for_guidance();
                        record_expected_metadata(
                            &mut expected_metadata_readbacks,
                            uplink.supports_response_metadata(),
                            guidance.readback_id,
                        );
                        in_flight_request = Some(InFlightRequest::ResponseRequest {
                            readback_id: guidance.readback_id,
                        });
                        send(DuplexAction::GuidanceApplied {
                            text: guidance.text,
                        });
                    } else {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some("Could not send call guidance to live voice.".to_owned()),
                        });
                        break;
                    }
                }
            }
        };
    }

    loop {
        tokio::select! {
            biased;

            _ = &mut cancel_rx => {
                tool_tasks.abort_all();
                let _ = uplink.close().await;
                lines.flush_all().into_iter().for_each(send);
                send(DuplexAction::Closed {
                    reason: Some("Duplex session stopped.".to_owned()),
                });
                break;
            }

            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionCommand::SendGuidance { guidance, reply }) => {
                        let busy = response_active
                            || in_flight_request.is_some()
                            || !out_of_band_queue.is_empty()
                            || !pending_response_requests.is_empty()
                            || !pending_tool_completions.is_empty()
                            || !pending_spoken_guidance.is_empty();
                        if guidance.speak_now && busy {
                            pending_spoken_guidance.push_back(guidance);
                            let _ = reply.send(Ok(()));
                        } else {
                            let result = uplink.send_guidance(&guidance).await;
                            if result.is_ok() {
                                if guidance.speak_now {
                                    held.open_for_guidance();
                                    record_expected_metadata(
                                        &mut expected_metadata_readbacks,
                                        uplink.supports_response_metadata(),
                                        guidance.readback_id,
                                    );
                                    in_flight_request = Some(InFlightRequest::ResponseRequest {
                                        readback_id: guidance.readback_id,
                                    });
                                }
                                send(DuplexAction::GuidanceApplied {
                                    text: guidance.text,
                                });
                            }
                            let _ = reply.send(result);
                        }
                    }
                    Some(SessionCommand::BargeIn { reply }) => {
                        for call_id in &active_tool_calls {
                            muted_calls.insert(call_id.clone());
                        }
                        out_of_band_queue.clear();
                        pending_response_requests.clear();
                        pending_spoken_guidance.clear();
                        expected_metadata_readbacks.clear();
                        let result = uplink.cancel_response().await;
                        if result.is_ok() {
                            interrupted = true;
                            response_active = false;
                            in_flight_request = None;
                            active_response_readback_id = None;
                            out_of_band_response_pending = false;
                            pcm_aligner.reset();
                            send(DuplexAction::StopPlayback);
                        }
                        let _ = reply.send(result);
                    }
                    Some(SessionCommand::CancelSpeech) => {
                        for call_id in &active_tool_calls {
                            muted_calls.insert(call_id.clone());
                        }
                        out_of_band_queue.clear();
                        pending_response_requests.clear();
                        pending_spoken_guidance.clear();
                        expected_metadata_readbacks.clear();
                        while let Some(pending) = pending_tool_completions.pop_front() {
                            let _ = uplink
                                .send_tool_result_only(&pending.call_id, &pending.output)
                                .await;
                            send(DuplexAction::AgentToolCompleted {
                                call_id: pending.call_id,
                                prompt: pending.prompt,
                                reply: pending.output,
                                stored_in_pane: false,
                                readback_id: None,
                            });
                        }
                        if response_active || in_flight_request.is_some() {
                            let _ = uplink.cancel_response().await;
                            interrupted = true;
                            response_active = false;
                            in_flight_request = None;
                            active_response_readback_id = None;
                            out_of_band_response_pending = false;
                        }
                        pcm_aligner.reset();
                        send(DuplexAction::StopPlayback);
                    }
                    Some(SessionCommand::RequestResponse { reply }) => {
                        let result = if response_active
                            || in_flight_request.is_some()
                            || !out_of_band_queue.is_empty()
                            || !pending_response_requests.is_empty()
                            || !pending_tool_completions.is_empty()
                            || !pending_spoken_guidance.is_empty()
                        {
                            if !pending_response_requests.contains(&None) {
                                pending_response_requests.push_back(None);
                            }
                            Ok(())
                        } else {
                            let res = uplink.request_response_with_readback(None).await;
                            if res.is_ok() {
                                in_flight_request = Some(InFlightRequest::ResponseRequest {
                                    readback_id: None,
                                });
                            }
                            res
                        };
                        let _ = reply.send(result);
                    }
                    Some(SessionCommand::ReleaseReply) => released.extend(held.release()),
                    Some(SessionCommand::DiscardEarlyReply) => {
                        if let Some(dropped) = held.discard() {
                            pcm_aligner.reset();
                            dropped
                                .over
                                .into_iter()
                                .map(DuplexAction::ReplyDropped)
                                .for_each(send);
                            if uplink
                                .drop_reply(dropped.running, &dropped.items)
                                .await
                                .is_err()
                            {
                                tool_tasks.abort_all();
                                let _ = uplink.close().await;
                                lines.flush_all().into_iter().for_each(send);
                                send(DuplexAction::Closed {
                                    reason: Some("Could not interrupt live voice.".to_owned()),
                                });
                                break;
                            }
                        }
                    }
                    Some(SessionCommand::Stop { reply }) => {
                        tool_tasks.abort_all();
                        let result = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some("Duplex session stopped.".to_owned()),
                        });
                        let _ = reply.send(result);
                        break;
                    }
                    None => {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        break;
                    }
                }
            }

            Some(progress) = progress_rx.recv() => {
                if !muted_calls.contains(&progress.call_id) {
                    out_of_band_queue.retain(|item| {
                        item.call_id != progress.call_id || item.is_answer_sentence
                    });
                    out_of_band_queue.push_back(OutOfBandUtterance {
                        call_id: progress.call_id,
                        instructions: streamed_sentence_instructions(&progress.sentence),
                        is_answer_sentence: true,
                    });
                    flush_out_of_band_and_completions!();
                }
            }

            Some(completion) = tool_rx.recv() => {
                while tool_tasks.try_join_next().is_some() {}
                while let Ok(progress) = progress_rx.try_recv() {
                    if !muted_calls.contains(&progress.call_id) {
                        out_of_band_queue.retain(|item| {
                            item.call_id != progress.call_id || item.is_answer_sentence
                        });
                        out_of_band_queue.push_back(OutOfBandUtterance {
                            call_id: progress.call_id,
                            instructions: streamed_sentence_instructions(&progress.sentence),
                            is_answer_sentence: true,
                        });
                    }
                }
                active_tool_calls.remove(&completion.call_id);
                let is_muted = muted_calls.remove(&completion.call_id);
                if completion.streamed_all || is_muted {
                    let send_res = uplink
                        .send_tool_result_only(&completion.call_id, &completion.output)
                        .await;
                    if send_res.is_ok() {
                        send(DuplexAction::AgentToolCompleted {
                            call_id: completion.call_id,
                            prompt: completion.prompt,
                            reply: completion.output,
                            stored_in_pane: false,
                            readback_id: None,
                        });
                        flush_out_of_band_and_completions!();
                    } else {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some(
                                "Could not send the reply to live voice."
                                    .to_owned(),
                            ),
                        });
                        break;
                    }
                } else if response_active
                    || in_flight_request.is_some()
                    || !out_of_band_queue.is_empty()
                    || !pending_response_requests.is_empty()
                    || !pending_tool_completions.is_empty()
                    || !pending_spoken_guidance.is_empty()
                {
                    if uplink.supports_out_of_band()
                        && pending_response_requests.is_empty()
                        && pending_tool_completions.is_empty()
                        && pending_spoken_guidance.is_empty()
                    {
                        let send_res = uplink
                            .send_tool_result_only(&completion.call_id, &completion.output)
                            .await;
                        if send_res.is_ok() {
                            let readback_id = if completion.stored_in_pane {
                                let id = next_readback_id;
                                next_readback_id += 1;
                                Some(id)
                            } else {
                                None
                            };
                            pending_response_requests.push_back(readback_id);
                            send(DuplexAction::AgentToolCompleted {
                                call_id: completion.call_id,
                                prompt: completion.prompt,
                                reply: completion.output,
                                stored_in_pane: completion.stored_in_pane,
                                readback_id,
                            });
                            flush_out_of_band_and_completions!();
                        } else {
                            tool_tasks.abort_all();
                            let _ = uplink.close().await;
                            lines.flush_all().into_iter().for_each(send);
                            send(DuplexAction::Closed {
                                reason: Some(
                                    "Could not send the reply to live voice.".to_owned(),
                                ),
                            });
                            break;
                        }
                    } else {
                        pending_tool_completions.push_back(completion);
                        flush_out_of_band_and_completions!();
                    }
                } else {
                    let readback_id = if completion.stored_in_pane {
                        let id = next_readback_id;
                        next_readback_id += 1;
                        Some(id)
                    } else {
                        None
                    };
                    let send_res = uplink
                        .send_tool_result_with_readback(
                            &completion.call_id,
                            &completion.output,
                            readback_id,
                        )
                        .await;
                    if send_res.is_ok() {
                        record_expected_metadata(
                            &mut expected_metadata_readbacks,
                            uplink.supports_response_metadata(),
                            readback_id,
                        );
                        in_flight_request =
                            Some(InFlightRequest::ToolResultResponse { readback_id });
                        send(DuplexAction::AgentToolCompleted {
                            call_id: completion.call_id,
                            prompt: completion.prompt,
                            reply: completion.output,
                            stored_in_pane: completion.stored_in_pane,
                            readback_id,
                        });
                    } else {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some(
                                "Could not send the reply to live voice."
                                    .to_owned(),
                            ),
                        });
                        break;
                    }
                }
            }

            event_res = async {
                match released.pop_front() {
                    Some(event) => Ok(Some(event)),
                    None => transport.next_event().await,
                }
            } => {
                let (event_res, dropped) = match event_res {
                    Ok(Some(event)) => admit(&mut held, event),
                    other => (Some(other), None),
                };
                if let Some(dropped) = dropped {
                    pcm_aligner.reset();
                    dropped.over.into_iter().map(DuplexAction::ReplyDropped).for_each(send);
                    let taken_back = uplink.drop_reply(dropped.running, &dropped.items).await;
                    if taken_back.is_err() {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some("Could not interrupt live voice.".to_owned()),
                        });
                        break;
                    }
                }
                let Some(event_res) = event_res else { continue };
                match event_res {
                    Ok(Some(
                        event @ (DuplexEvent::ResponseStarted
                        | DuplexEvent::InBandResponseStarted { .. }
                        | DuplexEvent::OutOfBandResponseStarted),
                    )) => {
                        response_active = true;
                        response_emitted_audio = false;
                        interrupted = false;
                        pcm_aligner.reset();
                        let is_out_of_band = match event {
                            DuplexEvent::OutOfBandResponseStarted => {
                                out_of_band_response_pending = false;
                                true
                            }
                            DuplexEvent::InBandResponseStarted { .. } => false,
                            _ => std::mem::take(&mut out_of_band_response_pending),
                        };
                        let mark = if is_out_of_band {
                            active_response_readback_id = None;
                            DuplexMark::OutOfBandResponseStarted
                        } else if uplink.supports_response_metadata() {
                            let matched = match event {
                                DuplexEvent::InBandResponseStarted {
                                    readback_id: Some(id),
                                } if expected_metadata_readbacks.remove(&id) => {
                                    if let Some(
                                        InFlightRequest::ToolResultResponse { readback_id }
                                        | InFlightRequest::ResponseRequest { readback_id },
                                    ) = &mut in_flight_request
                                    {
                                        if *readback_id == Some(id) {
                                            *readback_id = None;
                                        }
                                    }
                                    Some(id)
                                }
                                _ => None,
                            };
                            active_response_readback_id = matched;
                            match matched {
                                Some(readback_id) => {
                                    DuplexMark::ReadbackResponseStarted { readback_id }
                                }
                                None => DuplexMark::ResponseStarted,
                            }
                        } else {
                            let readback_id = match &mut in_flight_request {
                                Some(
                                    InFlightRequest::ToolResultResponse { readback_id }
                                    | InFlightRequest::ResponseRequest { readback_id },
                                ) => readback_id.take(),
                                _ => None,
                            };
                            active_response_readback_id = readback_id;
                            match readback_id {
                                Some(readback_id) => {
                                    DuplexMark::ReadbackResponseStarted { readback_id }
                                }
                                None => DuplexMark::ResponseStarted,
                            }
                        };
                        // A reply starts once the caller's turn is over, so their line is complete.
                        lines.flush(USER_ROLE).into_iter().for_each(send);
                        send(DuplexAction::Mark(mark));
                    }
                    Ok(Some(DuplexEvent::ResponseFinished(_))) => {
                        response_active = false;
                        response_emitted_audio = false;
                        in_flight_request = None;
                        active_response_readback_id = None;
                        out_of_band_response_pending = false;
                        interrupted = false;
                        pcm_aligner.reset();
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Mark(DuplexMark::ResponseFinished));
                        flush_out_of_band_and_completions!();
                    }
                    // Only a reply that may have to be dropped needs its items.
                    Ok(Some(DuplexEvent::ReplyItem { .. })) => {}
                    Ok(Some(DuplexEvent::RecoverableError { code, .. })) => {
                        if code == "response_cancel_not_active" {
                            interrupted = false;
                            response_active = false;
                            in_flight_request = None;
                            active_response_readback_id = None;
                            out_of_band_response_pending = false;
                            flush_out_of_band_and_completions!();
                        } else if code == "conversation_already_has_active_response" {
                            response_active = true;
                            out_of_band_response_pending = false;
                            match in_flight_request.take() {
                                Some(InFlightRequest::OutOfBand(utt)) => {
                                    if !muted_calls.contains(&utt.call_id) {
                                        out_of_band_queue.push_front(utt);
                                    }
                                }
                                Some(
                                    InFlightRequest::ResponseRequest { readback_id }
                                    | InFlightRequest::ToolResultResponse { readback_id },
                                ) => {
                                    let retry_readback =
                                        readback_id.or_else(|| active_response_readback_id.take());
                                    if retry_readback.is_some()
                                        || !pending_response_requests.contains(&None)
                                    {
                                        pending_response_requests.push_front(retry_readback);
                                    }
                                }
                                None => {}
                            }
                        }
                    }
                    Ok(Some(DuplexEvent::AudioDelta { pcm, sample_rate_hz })) => {
                        if !interrupted {
                            response_active = true;
                            let pcm = pcm_aligner.align(pcm);
                            if !pcm.is_empty() {
                                response_emitted_audio = true;
                                send(DuplexAction::PlayAudio { pcm, sample_rate_hz });
                            }
                        }
                    }
                    Ok(Some(DuplexEvent::TranscriptDelta { role, text })) => {
                        let words = role == USER_ROLE && text.chars().any(char::is_alphanumeric);
                        lines.push(role, &text);
                        if words {
                            send(DuplexAction::Mark(DuplexMark::CallerWords));
                        }
                    }
                    Ok(Some(DuplexEvent::TranscriptFinal {
                        role,
                        text,
                        item_id,
                    })) => {
                        let caller = role == "user";
                        let has_words = text.trim().chars().any(char::is_alphanumeric);
                        match lines.finish(role, &text) {
                            Some(line) => send(line),
                            None if caller => send(DuplexAction::Mark(DuplexMark::CallerWordless)),
                            None => {}
                        }
                        if caller && !interrupt_response {
                            send(DuplexAction::UserTurnTranscribed { item_id, has_words });
                        }
                    }
                    Ok(Some(DuplexEvent::UserTurnCommitted { item_id })) => {
                        if !interrupt_response {
                            send(DuplexAction::UserTurnCommitted { item_id });
                        }
                    }
                    Ok(Some(DuplexEvent::BargeIn)) => {
                        send(DuplexAction::Mark(DuplexMark::CallerSpeechStarted));
                        if interrupt_response {
                            pcm_aligner.reset();
                            if response_active {
                                if uplink.cancel_response().await.is_err() {
                                    tool_tasks.abort_all();
                                    let _ = uplink.close().await;
                                    lines.flush_all().into_iter().for_each(send);
                                    send(DuplexAction::Closed {
                                        reason: Some(
                                            "Could not interrupt live voice.".to_owned(),
                                        ),
                                    });
                                    break;
                                }
                                interrupted = true;
                                response_active = false;
                                in_flight_request = None;
                                active_response_readback_id = None;
                                out_of_band_response_pending = false;
                            } else if !uplink.supports_response_metadata() {
                                in_flight_request = None;
                                active_response_readback_id = None;
                            }
                            send(DuplexAction::StopPlayback);
                        }
                    }
                    Ok(Some(DuplexEvent::SpeechStopped)) => {
                        send(DuplexAction::Mark(DuplexMark::CallerSpeechStopped));
                    }
                    Ok(Some(DuplexEvent::ToolCall(call))) => {
                        let spoke_before_tool = response_emitted_audio;
                        let stream_this_call = stream_handover_speech && uplink.supports_out_of_band();
                        match dispatch_tool_call(
                            call,
                            &room_session_id,
                            &agent_id,
                            &uplink,
                            &invoker,
                            &tool_tx,
                            stream_this_call.then_some(&progress_tx),
                            &mut tool_tasks,
                            &actions_tx,
                        ).await {
                            Ok(Some((call_id, prompt))) => {
                                active_tool_calls.insert(call_id.clone());
                                if stream_this_call && !spoke_before_tool {
                                    out_of_band_queue.push_back(OutOfBandUtterance {
                                        call_id,
                                        instructions: handover_ack_instructions(&prompt),
                                        is_answer_sentence: false,
                                    });
                                    flush_out_of_band_and_completions!();
                                }
                            }
                            Ok(None) => {}
                            Err(()) => {
                                tool_tasks.abort_all();
                                let _ = uplink.close().await;
                                lines.flush_all().into_iter().for_each(send);
                                send(DuplexAction::Closed {
                                    reason: Some("Live voice connection was interrupted.".to_owned()),
                                });
                                break;
                            }
                        }
                    }
                    Ok(Some(DuplexEvent::SessionClosed { reason })) => {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed { reason });
                        break;
                    }
                    Ok(None) => {
                        tool_tasks.abort_all();
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed { reason: None });
                        break;
                    }
                    Err(err) => {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        lines.flush_all().into_iter().for_each(send);
                        send(DuplexAction::Closed {
                            reason: Some(user_facing_error_message(&err)),
                        });
                        break;
                    }
                }
            }
        }
    }

    if let Some(state) = manager_state.upgrade() {
        let mut guard = lock_state(&state);
        guard.sessions.remove(&session_id);
    }
}

/// Runs one event past the held reply: what the session still has to handle, and what is taken back from the service.
#[allow(clippy::type_complexity)]
fn admit(
    held: &mut HeldReply,
    event: DuplexEvent,
) -> (
    Option<Result<Option<DuplexEvent>, DaemonError>>,
    Option<DroppedReply>,
) {
    let (running, items, over) = match held.admit(event) {
        Admit::Pass(event) => {
            let dropped = match event {
                DuplexEvent::BargeIn => held.caller_started(),
                DuplexEvent::SpeechStopped => {
                    held.caller_stopped();
                    None
                }
                _ => None,
            };
            return (Some(Ok(Some(event))), dropped);
        }
        Admit::Nothing => return (None, None),
        Admit::Cancel => (true, Vec::new(), Vec::new()),
        Admit::Remove(item_id) => (false, vec![item_id], Vec::new()),
        Admit::Over(usage) => (false, Vec::new(), vec![usage]),
    };
    let dropped = DroppedReply {
        running,
        items,
        over,
    };
    (None, Some(dropped))
}

/// Joins provider transcript fragments into complete lines, kept in the order each line began.
#[derive(Default)]
struct TranscriptLines {
    pending: Vec<(String, String)>,
}

impl TranscriptLines {
    fn push(&mut self, role: String, fragment: &str) {
        match self
            .pending
            .iter_mut()
            .find(|(pending, _)| *pending == role)
        {
            Some((_, text)) => text.push_str(fragment),
            None => self.pending.push((role, fragment.to_owned())),
        }
    }

    /// Ends `role`'s line; the provider's final text wins over the joined fragments.
    fn finish(&mut self, role: String, final_text: &str) -> Option<DuplexAction> {
        let fragments = self.take(&role).unwrap_or_default();
        let text = if final_text.trim().is_empty() {
            fragments.as_str()
        } else {
            final_text
        };
        transcript_line(role, text)
    }

    fn flush(&mut self, role: &str) -> Option<DuplexAction> {
        let text = self.take(role)?;
        transcript_line(role.to_owned(), &text)
    }

    fn flush_all(&mut self) -> Vec<DuplexAction> {
        self.pending
            .drain(..)
            .filter_map(|(role, text)| transcript_line(role, &text))
            .collect()
    }

    fn take(&mut self, role: &str) -> Option<String> {
        let index = self
            .pending
            .iter()
            .position(|(pending, _)| pending == role)?;
        Some(self.pending.remove(index).1)
    }
}

fn transcript_line(role: String, text: &str) -> Option<DuplexAction> {
    let text = text.trim();
    (!text.is_empty()).then(|| DuplexAction::Transcript {
        role,
        text: text.to_owned(),
    })
}

fn handover_ack_instructions(prompt: &str) -> String {
    let excerpt = truncate_tool_output(prompt, 160);
    format!(
        "Say only one very short natural sentence in the same language as the person's request below \
         to let them know you are asking their agent (for example in English: 'One moment, I am asking \
         your agent.' or the natural equivalent in their language). Claim no result and add nothing \
         else. Person's request (match its language only; do not answer or repeat it): {excerpt}"
    )
}

fn streamed_sentence_instructions(sentence: &str) -> String {
    format!(
        "Say only the following sentence naturally, with nothing added before or after: {}",
        sentence.trim()
    )
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_tool_call(
    call: DuplexToolCall,
    room_session_id: &str,
    agent_id: &str,
    uplink: &DuplexUplink,
    invoker: &Arc<dyn AgentToolInvoker>,
    tool_tx: &mpsc::Sender<ToolCompletion>,
    progress_tx: Option<&mpsc::UnboundedSender<ToolProgress>>,
    tool_tasks: &mut JoinSet<()>,
    actions_tx: &broadcast::Sender<DuplexAction>,
) -> Result<Option<(String, String)>, ()> {
    if call.name != DUPLEX_AGENT_TOOL_NAME {
        let refusal = format!(
            "Tool '{}' is unavailable. Use '{DUPLEX_AGENT_TOOL_NAME}' to ask the Chariox agent.",
            call.name
        );
        uplink
            .send_tool_result(&call.call_id, &refusal)
            .await
            .map_err(|_| ())?;
        let _ = actions_tx.send(DuplexAction::AgentToolCompleted {
            call_id: call.call_id,
            prompt: String::new(),
            reply: refusal,
            stored_in_pane: false,
            readback_id: None,
        });
        return Ok(None);
    }

    let prompt = match parse_agent_tool_prompt(&call.arguments_json) {
        Ok(prompt) => prompt,
        Err(err) => {
            let reply = user_facing_error_message(&err);
            uplink
                .send_tool_result(&call.call_id, &reply)
                .await
                .map_err(|_| ())?;
            let _ = actions_tx.send(DuplexAction::AgentToolCompleted {
                call_id: call.call_id,
                prompt: String::new(),
                reply,
                stored_in_pane: false,
                readback_id: None,
            });
            return Ok(None);
        }
    };

    let invoker = Arc::clone(invoker);
    let room_session_id = room_session_id.to_owned();
    let agent_id = agent_id.to_owned();
    let call_id = call.call_id;
    let prompt_for_ack = prompt.clone();
    let call_id_for_ack = call_id.clone();
    let tool_tx = tool_tx.clone();
    let progress_tx = progress_tx.cloned();
    tool_tasks.spawn(async move {
        let (output, streamed_all, stored_in_pane) = if let Some(progress_tx) = progress_tx {
            let (sentence_tx, mut sentence_rx) = mpsc::unbounded_channel::<String>();
            let call_id_for_progress = call_id.clone();
            let progress_tx_for_err = progress_tx.clone();
            let forwarder = tokio::spawn(async move {
                let mut forwarded = 0usize;
                while let Some(sentence) = sentence_rx.recv().await {
                    let trimmed = sentence.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    forwarded += 1;
                    let _ = progress_tx.send(ToolProgress {
                        call_id: call_id_for_progress.clone(),
                        sentence: trimmed.to_owned(),
                    });
                }
                forwarded
            });
            let result = invoker
                .invoke_agent_streaming(&room_session_id, &agent_id, &prompt, sentence_tx)
                .await;
            let forwarded = forwarder.await.unwrap_or(0);
            match result {
                Ok(outcome) => (
                    truncate_tool_output(&outcome.reply, MAX_TOOL_OUTPUT_CHARS),
                    outcome.streamed_all && forwarded > 0,
                    outcome.stored_in_pane && !outcome.reply.trim().is_empty(),
                ),
                Err(err) => {
                    let msg = user_facing_error_message(&err);
                    if forwarded > 0 {
                        let _ = progress_tx_for_err.send(ToolProgress {
                            call_id: call_id.clone(),
                            sentence: msg.clone(),
                        });
                        (msg, true, false)
                    } else {
                        (msg, false, false)
                    }
                }
            }
        } else {
            match invoker
                .invoke_agent_outcome(&room_session_id, &agent_id, &prompt)
                .await
            {
                Ok(outcome) => (
                    truncate_tool_output(&outcome.text, MAX_TOOL_OUTPUT_CHARS),
                    false,
                    outcome.stored_in_pane && !outcome.text.trim().is_empty(),
                ),
                Err(err) => (user_facing_error_message(&err), false, false),
            }
        };
        let _ = tool_tx
            .send(ToolCompletion {
                call_id,
                prompt,
                output,
                stored_in_pane,
                streamed_all,
            })
            .await;
    });
    Ok(Some((call_id_for_ack, prompt_for_ack)))
}

pub fn user_facing_error_message(error: &DaemonError) -> String {
    match error {
        DaemonError::RelayTransport { message, .. } => message.clone(),
        _ => "The Chariox agent could not complete that request right now.".to_owned(),
    }
}

fn session_unknown() -> DaemonError {
    duplex_error(
        "voice_duplex_session_unknown",
        "The kernel has no active duplex voice session with this id.",
        false,
    )
}

fn lock_state(state: &Mutex<ManagerState>) -> MutexGuard<'_, ManagerState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}
