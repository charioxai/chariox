//! Kernel-owned lifecycle manager for full-duplex voice sessions and the
//! spoken-prose tool bridge to Chariox Room agents.
//!
//! Each duplex session connects to a `duplex`-tagged realtime speech endpoint
//! using the owner's uncached Vault API key, enforces per-owner and global
//! capacity limits, isolates sessions strictly by owner, and strips code/diffs/
//! logs from agent answers before returning them to the speech front.
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use super::duplex::{
    duplex_error, parse_agent_tool_prompt, truncate_tool_output, AgentToolInvoker, BoxFuture,
    DuplexAction, DuplexEvent, DuplexFrontTransport, DuplexGuidance, DuplexToolCall, DuplexUplink,
    OpenAiRealtimeTransport, DUPLEX_AGENT_TOOL_NAME, MAX_TOOL_OUTPUT_CHARS, OPENAI_REALTIME_URL,
};
use super::gemini_live::{
    GeminiLiveTransport, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE, GEMINI_LIVE_URL,
};
use super::{providers_matching_capabilities, voice_provider_descriptor, VoiceCapability};
use crate::config::UserCredentialVaultConfig;
use crate::error::DaemonError;
use crate::voice::spoken::{prepare_spoken_text, DEFAULT_MAX_SPOKEN_CHARS};

/// Maximum concurrent active duplex sessions permitted per owner.
pub const MAX_SESSIONS_PER_OWNER: usize = 2;
/// Maximum concurrent active duplex sessions permitted across the whole kernel.
pub const MAX_TOTAL_SESSIONS: usize = 16;
/// Default upper bound on how long `ask_chariox_agent` may wait for a Room agent reply.
pub const DEFAULT_AGENT_TOOL_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum PCM16 audio chunk size accepted per `send_audio_pcm16` call (128 KiB).
pub const MAX_DUPLEX_AUDIO_CHUNK_BYTES: usize = 128 * 1024;
/// Default voice name sent to OpenAI Realtime when none is requested.
pub const DEFAULT_DUPLEX_VOICE: &str = "alloy";
/// Default system instructions given to the duplex voice front.
pub const DEFAULT_DUPLEX_INSTRUCTIONS: &str = "You are the Chariox voice front. Speak concisely and naturally. Use ask_chariox_agent whenever the user asks about files, code, commands, tools, or technical details.";
/// Concise spoken fallback when an agent produces an empty reply.
pub const EMPTY_AGENT_REPLY_FALLBACK: &str = "Done. The agent finished without a spoken reply.";

const SESSION_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const SESSION_COMMAND_BUFFER: usize = 32;
const SESSION_ACTION_BUFFER: usize = 64;
const SESSION_TOOL_RESULT_BUFFER: usize = 8;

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

/// Bridges `AgentToolInvoker` to an async Chariox agent prompt handler with a
/// hard timeout and spoken-prose sanitization so code blocks, diffs, stack
/// traces, and raw logs are never read aloud by the duplex front.
pub struct SpokenAgentToolBridge {
    handler: AgentPromptHandler,
    timeout: Duration,
    max_spoken_chars: usize,
}

impl SpokenAgentToolBridge {
    pub fn new(handler: AgentPromptHandler) -> Self {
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
        let invocation = AgentToolInvocation {
            room_session_id: session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            prompt: prompt.to_owned(),
        };
        let handler = Arc::clone(&self.handler);
        let timeout = self.timeout;
        let max_spoken_chars = self.max_spoken_chars;

        Box::pin(async move {
            let raw_reply = tokio::time::timeout(timeout, handler(invocation))
                .await
                .map_err(|_| {
                    duplex_error(
                        "voice_duplex_agent_timeout",
                        "The Chariox agent took too long to reply. Try asking again.",
                        true,
                    )
                })??;

            let summary = prepare_spoken_text(&raw_reply, max_spoken_chars);
            if summary.text.trim().is_empty() {
                Ok(EMPTY_AGENT_REPLY_FALLBACK.to_owned())
            } else {
                Ok(summary.text)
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
    pub vault: Option<UserCredentialVaultConfig>,
    pub invoker: Arc<dyn AgentToolInvoker>,
}

impl fmt::Debug for StartDuplexSessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartDuplexSessionRequest")
            .field("owner_id", &self.owner_id)
            .field("provider_id", &self.provider_id)
            .field("room_session_id", &self.room_session_id)
            .field("agent_id", &self.agent_id)
            .field("voice", &self.voice)
            .field("has_vault", &self.vault.is_some())
            .finish_non_exhaustive()
    }
}

/// Returned when a duplex session starts: non-secret summary plus a live action stream.
pub struct StartedDuplexSession {
    pub summary: DuplexSessionSummary,
    pub actions: broadcast::Receiver<DuplexAction>,
}

enum SessionCommand {
    SendGuidance {
        guidance: DuplexGuidance,
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
    BargeIn {
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
    Stop {
        reply: oneshot::Sender<Result<(), DaemonError>>,
    },
}

struct ToolCompletion {
    call_id: String,
    prompt: String,
    output: String,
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

/// Kernel-owned manager of active full-duplex voice sessions.
pub struct DuplexSessionManager {
    state: Arc<Mutex<ManagerState>>,
    key_resolver: Arc<dyn VaultKeyResolver>,
    ws_url_override: Option<String>,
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
        Self::with_key_resolver(Arc::new(KernelVaultKeyResolver))
    }

    pub fn with_key_resolver(key_resolver: Arc<dyn VaultKeyResolver>) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(ManagerState::default())),
            key_resolver,
            ws_url_override: None,
            max_sessions_per_owner: MAX_SESSIONS_PER_OWNER,
            max_total_sessions: MAX_TOTAL_SESSIONS,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_config(
        key_resolver: Arc<dyn VaultKeyResolver>,
        ws_url_override: Option<String>,
        max_sessions_per_owner: usize,
        max_total_sessions: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(ManagerState::default())),
            key_resolver,
            ws_url_override,
            max_sessions_per_owner,
            max_total_sessions,
        })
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

        validate_duplex_provider(provider_id)?;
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

        let default_voice = if provider_id == "gemini" {
            GEMINI_LIVE_DEFAULT_VOICE
        } else {
            DEFAULT_DUPLEX_VOICE
        };
        let voice = request
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(default_voice);
        let instructions = request
            .instructions
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_DUPLEX_INSTRUCTIONS);

        let transport = self
            .connect_transport(provider_id, &api_key, voice, instructions)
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

    async fn connect_transport(
        &self,
        provider_id: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Box<dyn DuplexFrontTransport>, DaemonError> {
        match provider_id {
            "openai" => {
                let url = self
                    .ws_url_override
                    .as_deref()
                    .unwrap_or(OPENAI_REALTIME_URL);
                let transport =
                    OpenAiRealtimeTransport::connect_to_url(url, api_key, voice, instructions)
                        .await?;
                Ok(Box::new(transport))
            }
            "gemini" => {
                let url = self.ws_url_override.as_deref().unwrap_or(GEMINI_LIVE_URL);
                let transport = GeminiLiveTransport::connect_to_url(
                    url,
                    GEMINI_LIVE_DEFAULT_MODEL,
                    api_key,
                    voice,
                    instructions,
                )
                .await?;
                Ok(Box::new(transport))
            }
            other => {
                if let Some(url) = self.ws_url_override.as_deref() {
                    let transport =
                        OpenAiRealtimeTransport::connect_to_url(url, api_key, voice, instructions)
                            .await?;
                    Ok(Box::new(transport))
                } else {
                    Err(duplex_error(
                        "voice_duplex_transport_unavailable",
                        &format!(
                            "Realtime duplex transport for provider '{other}' is not wired yet. Select 'openai' or 'gemini' in Settings -> Voice."
                        ),
                        false,
                    ))
                }
            }
        }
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

fn validate_duplex_provider(provider_id: &str) -> Result<(), DaemonError> {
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
    if !descriptor.supports(VoiceCapability::Duplex) {
        return Err(duplex_error(
            "voice_duplex_provider_unsupported",
            &format!(
                "Voice provider '{provider_id}' does not support full-duplex voice sessions. Choose a duplex-capable provider: {eligible_list}."
            ),
            false,
        ));
    }
    Ok(())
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
) {
    let (tool_tx, mut tool_rx) = mpsc::channel::<ToolCompletion>(SESSION_TOOL_RESULT_BUFFER);
    let mut tool_tasks: JoinSet<()> = JoinSet::new();
    let mut response_active = false;
    let mut interrupted = false;

    loop {
        tokio::select! {
            biased;

            _ = &mut cancel_rx => {
                tool_tasks.abort_all();
                let _ = uplink.close().await;
                let _ = actions_tx.send(DuplexAction::Closed {
                    reason: Some("Duplex session stopped.".to_owned()),
                });
                break;
            }

            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionCommand::SendGuidance { guidance, reply }) => {
                        let result = uplink.send_guidance(&guidance).await;
                        if result.is_ok() {
                            let _ = actions_tx.send(DuplexAction::GuidanceApplied {
                                text: guidance.text,
                            });
                        }
                        let _ = reply.send(result);
                    }
                    Some(SessionCommand::BargeIn { reply }) => {
                        let result = uplink.cancel_response().await;
                        if result.is_ok() {
                            interrupted = true;
                            response_active = false;
                            let _ = actions_tx.send(DuplexAction::StopPlayback);
                        }
                        let _ = reply.send(result);
                    }
                    Some(SessionCommand::Stop { reply }) => {
                        tool_tasks.abort_all();
                        let result = uplink.close().await;
                        let _ = actions_tx.send(DuplexAction::Closed {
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

            Some(completion) = tool_rx.recv() => {
                while tool_tasks.try_join_next().is_some() {}
                let send_res = uplink
                    .send_tool_result(&completion.call_id, &completion.output)
                    .await;
                if send_res.is_ok() {
                    let _ = actions_tx.send(DuplexAction::AgentToolCompleted {
                        call_id: completion.call_id,
                        prompt: completion.prompt,
                        reply: completion.output,
                    });
                } else {
                    tool_tasks.abort_all();
                    let _ = uplink.close().await;
                    let _ = actions_tx.send(DuplexAction::Closed {
                        reason: Some(
                            "Could not return the Chariox agent reply to the duplex speech service."
                                .to_owned(),
                        ),
                    });
                    break;
                }
            }

            event_res = transport.next_event() => {
                match event_res {
                    Ok(Some(DuplexEvent::ResponseStarted)) => {
                        response_active = true;
                        interrupted = false;
                    }
                    Ok(Some(DuplexEvent::ResponseFinished)) => {
                        response_active = false;
                        interrupted = false;
                    }
                    Ok(Some(DuplexEvent::RecoverableError { code, .. })) => {
                        if code == "response_cancel_not_active" {
                            interrupted = false;
                            response_active = false;
                        }
                    }
                    Ok(Some(DuplexEvent::AudioDelta { pcm, sample_rate_hz })) => {
                        if !interrupted {
                            response_active = true;
                            let _ = actions_tx.send(DuplexAction::PlayAudio { pcm, sample_rate_hz });
                        }
                    }
                    Ok(Some(DuplexEvent::TranscriptDelta { role, text })) => {
                        let _ = actions_tx.send(DuplexAction::Transcript { role, text });
                    }
                    Ok(Some(DuplexEvent::BargeIn)) => {
                        if response_active {
                            if uplink.cancel_response().await.is_err() {
                                tool_tasks.abort_all();
                                let _ = uplink.close().await;
                                let _ = actions_tx.send(DuplexAction::Closed {
                                    reason: Some(
                                        "Could not interrupt the duplex speech service.".to_owned(),
                                    ),
                                });
                                break;
                            }
                            interrupted = true;
                            response_active = false;
                        }
                        let _ = actions_tx.send(DuplexAction::StopPlayback);
                    }
                    Ok(Some(DuplexEvent::ToolCall(call))) => {
                        if let Err(()) = dispatch_tool_call(
                            call,
                            &room_session_id,
                            &agent_id,
                            &uplink,
                            &invoker,
                            &tool_tx,
                            &mut tool_tasks,
                            &actions_tx,
                        ).await {
                            tool_tasks.abort_all();
                            let _ = uplink.close().await;
                            let _ = actions_tx.send(DuplexAction::Closed {
                                reason: Some("The duplex speech connection was interrupted.".to_owned()),
                            });
                            break;
                        }
                    }
                    Ok(Some(DuplexEvent::SessionClosed { reason })) => {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        let _ = actions_tx.send(DuplexAction::Closed { reason });
                        break;
                    }
                    Ok(None) => {
                        tool_tasks.abort_all();
                        let _ = actions_tx.send(DuplexAction::Closed { reason: None });
                        break;
                    }
                    Err(err) => {
                        tool_tasks.abort_all();
                        let _ = uplink.close().await;
                        let _ = actions_tx.send(DuplexAction::Closed {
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

#[allow(clippy::too_many_arguments)]
async fn dispatch_tool_call(
    call: DuplexToolCall,
    room_session_id: &str,
    agent_id: &str,
    uplink: &DuplexUplink,
    invoker: &Arc<dyn AgentToolInvoker>,
    tool_tx: &mpsc::Sender<ToolCompletion>,
    tool_tasks: &mut JoinSet<()>,
    actions_tx: &broadcast::Sender<DuplexAction>,
) -> Result<(), ()> {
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
        });
        return Ok(());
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
            });
            return Ok(());
        }
    };

    let invoker = Arc::clone(invoker);
    let room_session_id = room_session_id.to_owned();
    let agent_id = agent_id.to_owned();
    let call_id = call.call_id;
    let tool_tx = tool_tx.clone();
    tool_tasks.spawn(async move {
        let output = match invoker
            .invoke_agent(&room_session_id, &agent_id, &prompt)
            .await
        {
            Ok(reply) => truncate_tool_output(&reply, MAX_TOOL_OUTPUT_CHARS),
            Err(err) => user_facing_error_message(&err),
        };
        let _ = tool_tx
            .send(ToolCompletion {
                call_id,
                prompt,
                output,
            })
            .await;
    });
    Ok(())
}

fn user_facing_error_message(error: &DaemonError) -> String {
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
