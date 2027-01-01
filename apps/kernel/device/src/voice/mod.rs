// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel voice: spoken output (text-to-speech) on the kernel the person is connected to.
//!
//! Raw agent replies are converted into concise spoken prose in the kernel and
//! synthesized either locally with out-of-process Piper (Public Domain voices) or
//! via an optional cloud voice service using the authenticated user's Vault key.
//! Synthesized PCM lives only in bounded in-memory buffers until read, cancelled,
//! or expired.
// Only a phone has a locked screen that answers.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod answer_voice;
pub mod catalog;
pub mod conversation;
pub mod download;
pub mod engine;
pub mod owner_segment_filter;
pub mod pipewire;
// A phone alone has the power key, and only the Linux device services know it.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod press_to_talk;
pub mod remote;
pub mod replies;
pub mod spoken;
mod step_by_step;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod wake_word;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use self::catalog::{RuntimeSpec, VoiceCatalog, VoiceSpec};
use self::engine::TtsEngine;
use self::remote::CloudVoiceServices;
use crate::config::UserCredentialVaultConfig;
use crate::error::DaemonError;
use crate::voice_capabilities::LiveVoiceSettings;

/// Maximum decoded PCM bytes returned per `read_audio_chunk` call (128 KiB).
pub const VOICE_MAX_CHUNK_BYTES: usize = 128 * 1024;
/// How long an unread synthesized utterance remains buffered in memory.
pub const VOICE_UTTERANCE_TTL: Duration = Duration::from_secs(120);
/// Maximum concurrent buffered utterances held by the kernel across all owners.
pub const VOICE_MAX_CONCURRENT_UTTERANCES: usize = 4;
/// Maximum character count accepted when `raw` bypasses spoken-text summarization.
pub const MAX_RAW_SPEAK_CHARS: usize = 4_096;

pub use crate::device_shared::voice_types::{
    vault_key, AudioChunk, OwnerVoiceStatus, UtteranceReady, VoiceKeyState, VoiceModelState,
    VoiceProvider, VoiceStatus,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    configured: Option<bool>,
    service: VoiceProvider,
    voices: HashMap<String, BTreeMap<VoiceProvider, String>>,
    languages: HashMap<String, String>,
    live_voices: HashMap<String, LiveVoiceSettings>,
    talk_live_voices: HashMap<String, LiveVoiceSettings>,
    /// The live voice services that already talked on a call of each owner (row 1965).
    live_voices_used: HashMap<String, std::collections::BTreeSet<String>>,
}

impl Settings {
    fn voice_for(&self, owner: &str, provider: VoiceProvider) -> Option<String> {
        self.voices
            .get(owner)
            .and_then(|by_provider| by_provider.get(&provider))
            .cloned()
    }

    fn set_voice_for(&mut self, owner: &str, provider: VoiceProvider, voice: Option<String>) {
        match voice {
            Some(id) => {
                self.voices
                    .entry(owner.to_string())
                    .or_default()
                    .insert(provider, id);
            }
            None => {
                if let Some(by_provider) = self.voices.get_mut(owner) {
                    by_provider.remove(&provider);
                    if by_provider.is_empty() {
                        self.voices.remove(owner);
                    }
                }
            }
        }
    }
}

enum Download {
    Idle,
    Running {
        received: Arc<AtomicU64>,
        total_bytes: u64,
    },
    Failed(String),
}

struct Utterance {
    pcm: Vec<u8>,
    created: Instant,
}

#[derive(Default)]
struct UtteranceStore {
    utterances: HashMap<(String, String), Utterance>,
}

impl UtteranceStore {
    fn prune_expired(&mut self, now: Instant) {
        self.utterances
            .retain(|_, utterance| now.duration_since(utterance.created) < VOICE_UTTERANCE_TTL);
    }

    fn insert(
        &mut self,
        owner: &str,
        utterance_id: String,
        pcm: Vec<u8>,
    ) -> Result<(), DaemonError> {
        let now = Instant::now();
        self.prune_expired(now);
        if self.utterances.len() >= VOICE_MAX_CONCURRENT_UTTERANCES {
            return Err(refuse(
                "voice_busy",
                "Too many spoken replies are buffered. Try again in a moment.",
                true,
            ));
        }
        self.utterances.insert(
            (owner.to_string(), utterance_id),
            Utterance { pcm, created: now },
        );
        Ok(())
    }

    fn read_chunk(
        &mut self,
        owner: &str,
        utterance_id: &str,
        offset: u64,
    ) -> Result<AudioChunk, DaemonError> {
        self.prune_expired(Instant::now());
        let key = (owner.to_string(), utterance_id.to_string());
        let Some(utterance) = self.utterances.get(&key) else {
            return Err(refuse(
                "voice_utterance_unknown",
                "The kernel has no spoken audio with this id.",
                false,
            ));
        };
        let total = utterance.pcm.len() as u64;
        if offset > total {
            return Err(refuse(
                "voice_audio_out_of_order",
                &format!("Requested offset {offset} exceeds spoken audio length {total}."),
                false,
            ));
        }
        let start = offset as usize;
        let end = start
            .saturating_add(VOICE_MAX_CHUNK_BYTES)
            .min(utterance.pcm.len());
        let slice = &utterance.pcm[start..end];
        let eof = end >= utterance.pcm.len();
        let pcm_base64 = base64::engine::general_purpose::STANDARD.encode(slice);
        if eof {
            self.utterances.remove(&key);
        }
        Ok(AudioChunk {
            utterance_id: utterance_id.to_string(),
            offset,
            pcm_base64,
            eof,
        })
    }

    fn cancel(&mut self, owner: &str, utterance_id: Option<&str>) -> Option<String> {
        self.prune_expired(Instant::now());
        match utterance_id {
            Some(id) => {
                self.utterances.remove(&(owner.to_string(), id.to_string()));
                Some(id.to_string())
            }
            None => {
                self.utterances
                    .retain(|(entry_owner, _), _| entry_owner != owner);
                None
            }
        }
    }
}

struct Inner {
    download: Download,
    settings: Settings,
    utterances: UtteranceStore,
    cancel_generations: HashMap<String, u64>,
    /// Why the locked phone spoke with its own voice, once the person was told.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    own_voice_told: Option<String>,
}

/// One PCM audio chunk emitted by [`SpeakStream`].
pub struct SpeakStreamChunk {
    pub sample_rate_hz: u32,
    pub pcm: Vec<u8>,
}

/// Active streaming speech synthesis handle; dropping it cancels in-flight HTTP or local synthesis.
pub struct SpeakStream {
    rx: tokio::sync::mpsc::Receiver<Result<SpeakStreamChunk, DaemonError>>,
    cancelled: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl SpeakStream {
    pub async fn next_chunk(&mut self) -> Option<Result<SpeakStreamChunk, DaemonError>> {
        self.rx.recv().await
    }

    pub fn try_next_chunk(
        &mut self,
    ) -> Result<Result<SpeakStreamChunk, DaemonError>, tokio::sync::mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for SpeakStream {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.task.abort();
    }
}

/// Bounded in-memory queue for one streamed/prefetched sentence.
const SPEAK_STREAM_CHANNEL_CAPACITY: usize = 256;
/// Concurrent cloud TTS HTTP requests (active sentence + one N+1 prefetch).
const CLOUD_SYNTH_CONCURRENCY: usize = 2;

/// Kernel-owned text-to-speech service for local Piper and optional cloud voice providers.
pub struct VoiceService {
    dir: PathBuf,
    catalog: VoiceCatalog,
    engine: Arc<dyn TtsEngine>,
    services: CloudVoiceServices,
    inner: Mutex<Inner>,
    synthesizing: Arc<tokio::sync::Semaphore>,
    cloud_synthesizing: Arc<tokio::sync::Semaphore>,
    model_use: Arc<AtomicU64>,
    rest: Arc<crate::speech_rest::ModelRest>,
    app_bindings: Arc<crate::voice_capabilities::AppVoiceBindings>,
    replies: Arc<replies::ReplyListeners>,
}

/// Which voice says a text.
enum Speaks {
    /// The active service. It tells when its first sound is there.
    Chosen(Option<tokio::sync::oneshot::Sender<()>>),
    /// Another one in its place.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    InPlaceOfChosen,
}

pub fn refuse(code: &str, message: &str, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice",
        code: code.to_string(),
        message: message.to_string(),
        retryable,
    }
}

impl VoiceService {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        Self::with_replies(dir, Arc::default())
    }

    pub fn with_replies(dir: PathBuf, replies: Arc<replies::ReplyListeners>) -> Arc<Self> {
        Self::with_parts_and_replies(
            dir,
            VoiceCatalog::pinned(),
            Arc::new(crate::calls::PersistentPiperEngine::new()),
            CloudVoiceServices::default(),
            replies,
        )
    }

    pub fn with_parts(
        dir: PathBuf,
        catalog: VoiceCatalog,
        engine: Arc<dyn TtsEngine>,
        services: CloudVoiceServices,
    ) -> Arc<Self> {
        Self::with_parts_and_replies(dir, catalog, engine, services, Arc::default())
    }

    pub fn with_parts_and_replies(
        dir: PathBuf,
        catalog: VoiceCatalog,
        engine: Arc<dyn TtsEngine>,
        services: CloudVoiceServices,
        replies: Arc<replies::ReplyListeners>,
    ) -> Arc<Self> {
        let settings = std::fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let app_bindings = crate::voice_capabilities::AppVoiceBindings::new(dir.clone());
        Arc::new(Self {
            dir,
            catalog,
            engine,
            services,
            inner: Mutex::new(Inner {
                download: Download::Idle,
                settings,
                utterances: UtteranceStore::default(),
                cancel_generations: HashMap::new(),
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                own_voice_told: None,
            }),
            synthesizing: Arc::new(tokio::sync::Semaphore::new(1)),
            cloud_synthesizing: Arc::new(tokio::sync::Semaphore::new(CLOUD_SYNTH_CONCURRENCY)),
            model_use: Arc::new(AtomicU64::new(0)),
            rest: Arc::default(),
            app_bindings,
            replies,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn selected_service(&self) -> VoiceProvider {
        self.lock().settings.service
    }

    pub fn local_model_ready(&self, owner: &str) -> bool {
        matches!(
            self.status_without_vault(owner).model,
            VoiceModelState::Ready
        )
    }

    /// Expected PCM sample rate for the owner's active voice service, used to pre-start the
    /// phone speaker at press time before the first sentence arrives.
    pub fn expected_sample_rate_hz(&self, owner: &str) -> Option<u32> {
        let (configured, provider, active_voice) = {
            let inner = self.lock();
            let provider = inner.settings.service;
            let voice_override = inner.settings.voice_for(owner, VoiceProvider::Local);
            let language = inner.settings.languages.get(owner).cloned();
            let active_voice = self
                .catalog
                .resolve_voice(voice_override.as_deref(), language.as_deref());
            (inner.settings.configured, provider, active_voice)
        };
        if configured == Some(false) {
            return None;
        }
        if provider != VoiceProvider::Local {
            return Some(remote::CLOUD_TTS_SAMPLE_RATE_HZ);
        }
        self.model_ready_for(&active_voice)
            .then_some(active_voice.sample_rate_hz)
    }

    /// How long the local voice stays loaded.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    pub fn rest(&self) -> &crate::speech_rest::ModelRest {
        &self.rest
    }

    /// Where this kernel keeps its voices and voice settings.
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// Agents' reply text while it streams, for reading it aloud (row 1248).
    pub fn replies(&self) -> &replies::ReplyListeners {
        &self.replies
    }

    pub fn app_bindings(&self) -> &Arc<crate::voice_capabilities::AppVoiceBindings> {
        &self.app_bindings
    }

    pub fn voice_for(&self, owner: &str, provider: VoiceProvider) -> Option<String> {
        self.lock().settings.voice_for(owner, provider)
    }

    pub fn status(&self, owner: &str, vault: Option<&UserCredentialVaultConfig>) -> VoiceStatus {
        let mut status = self.status_without_vault(owner);
        if let Some(key) = status.vault_key.as_deref() {
            status.key_state = match read_key(vault, key) {
                Ok(_) => VoiceKeyState::Saved,
                Err(DaemonError::RelayTransport { code, .. }) if code == "voice_vault_locked" => {
                    VoiceKeyState::Locked
                }
                Err(_) => VoiceKeyState::Missing,
            };
        }
        status
    }

    fn status_without_vault(&self, owner: &str) -> VoiceStatus {
        let inner = self.lock();
        let service = inner.settings.service;
        let voice_override = inner.settings.voice_for(owner, service);
        let local_voice_override = inner.settings.voice_for(owner, VoiceProvider::Local);
        let language = inner.settings.languages.get(owner).cloned();
        let active_voice = self
            .catalog
            .resolve_voice(local_voice_override.as_deref(), language.as_deref());
        let runtime_size = self
            .catalog
            .runtime
            .as_ref()
            .map_or(0, |runtime| runtime.archive.size_bytes);
        let ready = self.model_ready_for(&active_voice);
        let model = if ready {
            VoiceModelState::Ready
        } else {
            match &inner.download {
                Download::Running {
                    received,
                    total_bytes,
                } => VoiceModelState::Downloading {
                    received_bytes: received.load(Ordering::Relaxed),
                    total_bytes: *total_bytes,
                },
                Download::Failed(reason) => VoiceModelState::Failed {
                    reason: reason.clone(),
                },
                Download::Idle => VoiceModelState::NotDownloaded,
            }
        };
        VoiceStatus {
            configured: inner
                .settings
                .configured
                .unwrap_or_else(|| inner.settings.service != VoiceProvider::Local || ready),
            key_state: if inner.settings.service == VoiceProvider::Local {
                VoiceKeyState::NotRequired
            } else {
                VoiceKeyState::Locked
            },
            service: inner.settings.service,
            vault_key: vault_key(owner, inner.settings.service),
            model_id: active_voice.id.clone(),
            model_size_bytes: runtime_size + active_voice.total_size_bytes(),
            model,
            voice: voice_override,
            language,
            local_supported: self.catalog.runtime.is_some(),
            live_voice: inner
                .settings
                .live_voices
                .get(owner)
                .cloned()
                .unwrap_or_default(),
            talk_live_voice: inner
                .settings
                .talk_live_voices
                .get(owner)
                .cloned()
                .unwrap_or_default(),
            owner_voice: None,
        }
    }

    fn model_ready_for(&self, voice: &VoiceSpec) -> bool {
        let runtime_ok = self
            .catalog
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.is_installed(&self.dir));
        runtime_ok && voice.is_installed(&self.dir)
    }

    /// Starts or resumes the pinned Piper runtime + active voice model download.
    pub fn download_model(
        self: &Arc<Self>,
        owner: &str,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        let runtime = self.catalog.runtime.clone().ok_or_else(|| {
            refuse(
                "voice_platform_unsupported",
                "Local neural voice is not available on this platform. Choose a cloud voice in Settings -> Voice.",
                false,
            )
        })?;
        self.set_configured(true)?;

        let active_voice = {
            let inner = self.lock();
            let local_voice = inner.settings.voice_for(owner, VoiceProvider::Local);
            self.catalog.resolve_voice(
                local_voice.as_deref(),
                inner.settings.languages.get(owner).map(String::as_str),
            )
        };

        let need_runtime = !runtime.is_installed(&self.dir);
        let need_model = !std::fs::metadata(active_voice.model_path(&self.dir))
            .is_ok_and(|meta| meta.len() == active_voice.model.size_bytes);
        let need_config = !std::fs::metadata(active_voice.config_path(&self.dir))
            .is_ok_and(|meta| meta.len() == active_voice.config.size_bytes);

        if !need_runtime && !need_model && !need_config {
            return Ok(self.status(owner, vault));
        }

        let total_bytes = (if need_runtime {
            runtime.archive.size_bytes
        } else {
            0
        }) + (if need_model {
            active_voice.model.size_bytes
        } else {
            0
        }) + (if need_config {
            active_voice.config.size_bytes
        } else {
            0
        });

        let received = Arc::new(AtomicU64::new(0));
        {
            let mut inner = self.lock();
            if matches!(inner.download, Download::Running { .. }) {
                drop(inner);
                return Ok(self.status(owner, vault));
            }
            inner.download = Download::Running {
                received: received.clone(),
                total_bytes,
            };
        }

        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let outcome = run_download(&runtime, &active_voice, &service.dir, &received);
            service.lock().download = match outcome {
                Ok(()) => Download::Idle,
                Err(reason) => Download::Failed(reason),
            };
        });

        Ok(self.status(owner, vault))
    }

    pub fn set_service(
        &self,
        owner: &str,
        service: VoiceProvider,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            next.service = service;
            next.configured = Some(true);
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(self.status(owner, vault))
    }

    pub fn clear_service(
        &self,
        owner: &str,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        self.set_configured(false)?;
        Ok(self.status(owner, vault))
    }

    pub fn set_voice(
        &self,
        owner: &str,
        voice: Option<String>,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        let normalized = match voice {
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty()
                    || trimmed.len() > 64
                    || !trimmed
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
                {
                    return Err(refuse(
                        "voice_invalid",
                        "Voice identifiers may only contain letters, digits, hyphens, and underscores.",
                        false,
                    ));
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        {
            let mut inner = self.lock();
            if inner.settings.configured == Some(false) {
                return Err(refuse(
                    "voice_not_configured",
                    "Choose a voice service before selecting a voice.",
                    false,
                ));
            }
            let mut next = inner.settings.clone();
            let provider = next.service;
            next.set_voice_for(owner, provider, normalized);
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(self.status(owner, vault))
    }

    /// The person's live voice choice for phone calls (the default when they made none).
    pub fn live_voice(&self, owner: &str) -> LiveVoiceSettings {
        self.lock()
            .settings
            .live_voices
            .get(owner)
            .cloned()
            .unwrap_or_default()
    }

    /// The person's live voice choice for Talk conversations (the default when they made none).
    pub fn talk_live_voice(&self, owner: &str) -> LiveVoiceSettings {
        self.lock()
            .settings
            .talk_live_voices
            .get(owner)
            .cloned()
            .unwrap_or_default()
    }

    /// A live voice talked on a call of this owner before.
    pub fn live_voice_was_used(&self, owner: &str) -> bool {
        self.lock().settings.live_voices_used.contains_key(owner)
    }

    /// Remembers that `service` talks on a call of this owner; true the first time.
    pub fn note_live_voice_used(&self, owner: &str, service: &str) -> Result<bool, DaemonError> {
        let mut inner = self.lock();
        let mut next = inner.settings.clone();
        let first = next
            .live_voices_used
            .entry(owner.to_string())
            .or_default()
            .insert(service.to_string());
        if first {
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(first)
    }

    pub fn set_live_voice(
        &self,
        owner: &str,
        live_voice: LiveVoiceSettings,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        let live_voice = live_voice
            .normalized()
            .map_err(|reason| refuse("voice_live_provider_invalid", &reason, false))?;
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            next.live_voices.insert(owner.to_string(), live_voice);
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(self.status(owner, vault))
    }

    pub fn set_talk_live_voice(
        &self,
        owner: &str,
        live_voice: LiveVoiceSettings,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        let live_voice = live_voice
            .normalized()
            .map_err(|reason| refuse("voice_live_provider_invalid", &reason, false))?;
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            next.talk_live_voices.insert(owner.to_string(), live_voice);
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(self.status(owner, vault))
    }

    /// Returns the owner's configured spoken language code (defaults to `"en"`).
    pub fn owner_language(&self, owner: &str) -> String {
        self.lock()
            .settings
            .languages
            .get(owner)
            .cloned()
            .unwrap_or_else(|| "en".to_owned())
    }

    pub fn set_language(
        &self,
        owner: &str,
        language: Option<String>,
        vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<VoiceStatus, DaemonError> {
        if language
            .as_deref()
            .is_some_and(|code| !is_valid_language_code(code))
        {
            return Err(refuse(
                "voice_language_invalid",
                "Choose a two-letter language code such as `en` or `es`, or none for the default.",
                false,
            ));
        }
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            match language {
                Some(code) => {
                    next.languages.insert(owner.to_string(), code);
                }
                None => {
                    next.languages.remove(owner);
                }
            }
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(self.status(owner, vault))
    }

    /// Prepares spoken text (unless `raw` is true), synthesizes PCM audio, and buffers
    /// the utterance for chunked reading via `read_audio_chunk`.
    pub async fn speak_text(
        self: &Arc<Self>,
        owner: &str,
        text: &str,
        raw: bool,
        vault: Option<UserCredentialVaultConfig>,
    ) -> Result<UtteranceReady, DaemonError> {
        let provider = self.selected_service();
        self.speak_text_with_provider(owner, text, raw, vault, provider)
            .await
    }

    /// Loads the local voice while the person still talks, so that the answer starts at once. Also with a cloud voice: the
    /// local one speaks when that fails.
    pub fn prepare_to_speak(self: &Arc<Self>, owner: &str) {
        let voice = {
            let inner = self.lock();
            if inner.settings.configured == Some(false) {
                return;
            }
            let chosen = inner.settings.voice_for(owner, VoiceProvider::Local);
            let language = inner.settings.languages.get(owner).cloned();
            self.catalog
                .resolve_voice(chosen.as_deref(), language.as_deref())
        };
        if !self.model_ready_for(&voice) {
            return;
        }
        self.model_use.fetch_add(1, Ordering::SeqCst);
        let service = self.clone();
        tokio::spawn(async move {
            let speaker = service.clone();
            let _ = tokio::task::spawn_blocking(move || {
                speaker.engine.prepare(&speaker.dir, &voice);
            })
            .await;
            service.release_model_when_idle();
        });
    }

    /// Synthesizes text with a pre-selected provider, refusing cleanly if the active
    /// service changed while waiting for Vault unlock.
    pub async fn speak_text_with_provider(
        self: &Arc<Self>,
        owner: &str,
        text: &str,
        raw: bool,
        vault: Option<UserCredentialVaultConfig>,
        provider: VoiceProvider,
    ) -> Result<UtteranceReady, DaemonError> {
        self.synthesize(owner, text, raw, vault, provider, Speaks::Chosen(None))
            .await
    }

    async fn synthesize(
        self: &Arc<Self>,
        owner: &str,
        text: &str,
        raw: bool,
        vault: Option<UserCredentialVaultConfig>,
        provider: VoiceProvider,
        speaks: Speaks,
    ) -> Result<UtteranceReady, DaemonError> {
        let (instead, first_sound) = match speaks {
            Speaks::Chosen(first_sound) => (false, first_sound),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Speaks::InPlaceOfChosen => (true, None),
        };
        {
            let inner = self.lock();
            if inner.settings.configured == Some(false) {
                return Err(refuse(
                    "voice_not_configured",
                    "No voice service is configured. Choose a voice service in Settings -> Voice, then try again.",
                    false,
                ));
            }
            if !instead && inner.settings.service != provider {
                return Err(refuse(
                    "voice_service_changed",
                    "The voice service changed while waiting for the Vault. Try speaking again.",
                    true,
                ));
            }
        }

        let summary = if raw {
            let trimmed = text.trim();
            if trimmed.chars().count() > MAX_RAW_SPEAK_CHARS {
                return Err(refuse(
                    "voice_text_too_long",
                    "The spoken text exceeds the maximum length. Shorten the text and try again.",
                    false,
                ));
            }
            spoken::SpokenSummary {
                text: trimmed.to_string(),
                truncated: false,
            }
        } else {
            spoken::prepare_spoken_text(text, spoken::DEFAULT_MAX_SPOKEN_CHARS)
        };
        if summary.text.is_empty() {
            return Err(refuse(
                "voice_empty_text",
                "There is no spoken text in that reply.",
                false,
            ));
        }

        let (active_voice, voice_override, start_generation) = {
            let inner = self.lock();
            let voice_override = inner.settings.voice_for(owner, provider);
            let language = inner.settings.languages.get(owner).cloned();
            let active_voice = self
                .catalog
                .resolve_voice(voice_override.as_deref(), language.as_deref());
            let generation = inner.cancel_generations.get(owner).copied().unwrap_or(0);
            (active_voice, voice_override, generation)
        };

        if provider == VoiceProvider::Local && !self.model_ready_for(&active_voice) {
            return Err(refuse(
                "voice_model_missing",
                "The local voice model is not downloaded. Download it, then try again.",
                false,
            ));
        }

        let _permit = self.synthesizing.acquire().await.map_err(|_| {
            refuse(
                "voice_busy",
                "Voice synthesis is shutting down. Try again.",
                true,
            )
        })?;

        {
            let inner = self.lock();
            let current_generation = inner.cancel_generations.get(owner).copied().unwrap_or(0);
            if current_generation != start_generation {
                return Err(refuse(
                    "voice_cancelled",
                    "Speech synthesis was cancelled.",
                    false,
                ));
            }
            if (!instead && inner.settings.service != provider)
                || inner.settings.configured == Some(false)
            {
                return Err(refuse(
                    "voice_service_changed",
                    "The voice service changed while speech synthesis was queued. Try speaking again.",
                    true,
                ));
            }
        }

        if provider == VoiceProvider::Local {
            self.model_use.fetch_add(1, Ordering::SeqCst);
        }

        let service = self.clone();
        let spoken_for_engine = summary.text.clone();
        let key_handle = vault_key(owner, provider);
        let attempt = tokio::task::spawn_blocking(move || {
            if provider == VoiceProvider::Local {
                return service
                    .engine
                    .synthesize(&service.dir, &active_voice, &spoken_for_engine);
            }
            let key = read_key(
                vault.as_ref(),
                key_handle
                    .as_deref()
                    .expect("cloud voice provider has a Vault handle"),
            )?;
            service.services.synthesize(
                provider,
                &key,
                &spoken_for_engine,
                voice_override.as_deref(),
                || {
                    if let Some(first_sound) = first_sound {
                        // Nobody waits for it any more.
                        let _ = first_sound.send(());
                    }
                },
            )
        })
        .await;

        if provider == VoiceProvider::Local {
            self.release_model_when_idle();
        }

        let audio = attempt.map_err(|_| {
            refuse(
                "voice_synthesis_failed",
                "Voice synthesis stopped unexpectedly. Try again.",
                true,
            )
        })??;

        let total_bytes = audio.pcm.len() as u64;
        let utterance_id = uuid::Uuid::new_v4().to_string();
        {
            let mut inner = self.lock();
            let current_generation = inner.cancel_generations.get(owner).copied().unwrap_or(0);
            if current_generation != start_generation {
                return Err(refuse(
                    "voice_cancelled",
                    "Speech synthesis was cancelled.",
                    false,
                ));
            }
            inner
                .utterances
                .insert(owner, utterance_id.clone(), audio.pcm)?;
        }

        Ok(UtteranceReady {
            utterance_id,
            spoken_text: summary.text,
            sample_rate_hz: audio.sample_rate_hz,
            total_bytes,
            truncated: summary.truncated,
        })
    }

    /// Starts streaming speech synthesis for one sentence using the owner's selected voice service.
    ///
    /// Cloud providers stream raw 24 kHz PCM chunks directly as they arrive over HTTP and allow
    /// up to two concurrent requests so callers can prefetch sentence N+1 while sentence N plays.
    /// Local Piper synthesis runs one sentence at a time and yields chunks once synthesized.
    pub fn start_speak_stream(
        self: &Arc<Self>,
        owner: &str,
        text: &str,
        raw: bool,
        vault: Option<UserCredentialVaultConfig>,
    ) -> Result<SpeakStream, DaemonError> {
        let provider = self.selected_service();
        self.start_speak_stream_with_provider(
            owner,
            text,
            raw,
            vault,
            provider,
            Speaks::Chosen(None),
        )
    }

    fn start_speak_stream_with_provider(
        self: &Arc<Self>,
        owner: &str,
        text: &str,
        raw: bool,
        vault: Option<UserCredentialVaultConfig>,
        provider: VoiceProvider,
        speaks: Speaks,
    ) -> Result<SpeakStream, DaemonError> {
        let (instead, first_sound) = match speaks {
            Speaks::Chosen(first_sound) => (false, first_sound),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Speaks::InPlaceOfChosen => (true, None),
        };
        let (active_voice, voice_override, start_generation) = {
            let inner = self.lock();
            if inner.settings.configured == Some(false) {
                return Err(refuse(
                    "voice_not_configured",
                    "No voice service is configured. Choose a voice service in Settings -> Voice, then try again.",
                    false,
                ));
            }
            if !instead && inner.settings.service != provider {
                return Err(refuse(
                    "voice_service_changed",
                    "The voice service changed while waiting for the Vault. Try speaking again.",
                    true,
                ));
            }
            let voice_override = inner.settings.voice_for(owner, provider);
            let language = inner.settings.languages.get(owner).cloned();
            let active_voice = self
                .catalog
                .resolve_voice(voice_override.as_deref(), language.as_deref());
            let generation = inner.cancel_generations.get(owner).copied().unwrap_or(0);
            (active_voice, voice_override, generation)
        };

        let summary = if raw {
            let trimmed = text.trim();
            if trimmed.chars().count() > MAX_RAW_SPEAK_CHARS {
                return Err(refuse(
                    "voice_text_too_long",
                    "The spoken text exceeds the maximum length. Shorten the text and try again.",
                    false,
                ));
            }
            spoken::SpokenSummary {
                text: trimmed.to_string(),
                truncated: false,
            }
        } else {
            spoken::prepare_spoken_text(text, spoken::DEFAULT_MAX_SPOKEN_CHARS)
        };
        if summary.text.is_empty() {
            return Err(refuse(
                "voice_empty_text",
                "There is no spoken text in that reply.",
                false,
            ));
        }

        if provider == VoiceProvider::Local && !self.model_ready_for(&active_voice) {
            return Err(refuse(
                "voice_model_missing",
                "The local voice model is not downloaded. Download it, then try again.",
                false,
            ));
        }

        let (tx, rx) = tokio::sync::mpsc::channel(SPEAK_STREAM_CHANNEL_CAPACITY);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_bg = Arc::clone(&cancelled);
        let service = Arc::clone(self);
        let owner_owned = owner.to_owned();
        let spoken_for_engine = summary.text;

        let task = tokio::spawn(async move {
            let permit = if provider == VoiceProvider::Local {
                Arc::clone(&service.synthesizing).acquire_owned().await
            } else {
                Arc::clone(&service.cloud_synthesizing)
                    .acquire_owned()
                    .await
            };
            let permit = match permit {
                Ok(permit) => permit,
                Err(_) => {
                    let _ = tx
                        .send(Err(refuse(
                            "voice_busy",
                            "Voice synthesis is shutting down. Try again.",
                            true,
                        )))
                        .await;
                    return;
                }
            };

            let check_live = |service: &VoiceService| -> Result<(), DaemonError> {
                if cancelled_bg.load(Ordering::SeqCst) {
                    return Err(refuse(
                        "voice_cancelled",
                        "Speech synthesis was cancelled.",
                        false,
                    ));
                }
                let inner = service.lock();
                let current_generation = inner
                    .cancel_generations
                    .get(&owner_owned)
                    .copied()
                    .unwrap_or(0);
                if current_generation != start_generation {
                    return Err(refuse(
                        "voice_cancelled",
                        "Speech synthesis was cancelled.",
                        false,
                    ));
                }
                if (!instead && inner.settings.service != provider)
                    || inner.settings.configured == Some(false)
                {
                    return Err(refuse(
                        "voice_service_changed",
                        "The voice service changed while speech synthesis was queued. Try speaking again.",
                        true,
                    ));
                }
                Ok(())
            };

            if let Err(err) = check_live(&service) {
                let _ = tx.send(Err(err)).await;
                return;
            }

            if provider == VoiceProvider::Local {
                service.model_use.fetch_add(1, Ordering::SeqCst);
                let synth_service = Arc::clone(&service);
                // Keep the local Piper semaphore permit inside the blocking task so aborting the
                // async wrapper can never overlap two CPU-heavy Piper syntheses.
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    struct ReleaseOnDrop(Arc<VoiceService>);
                    impl Drop for ReleaseOnDrop {
                        fn drop(&mut self) {
                            self.0.release_model_when_idle();
                        }
                    }
                    let _release = ReleaseOnDrop(Arc::clone(&synth_service));
                    synth_service.engine.synthesize(
                        &synth_service.dir,
                        &active_voice,
                        &spoken_for_engine,
                    )
                })
                .await;

                let audio = match result {
                    Ok(Ok(audio)) => audio,
                    Ok(Err(err)) => {
                        let _ = tx.send(Err(err)).await;
                        return;
                    }
                    Err(_) => {
                        let _ = tx
                            .send(Err(refuse(
                                "voice_synthesis_failed",
                                "Voice synthesis stopped unexpectedly. Try again.",
                                true,
                            )))
                            .await;
                        return;
                    }
                };
                if let Err(err) = check_live(&service) {
                    let _ = tx.send(Err(err)).await;
                    return;
                }
                if let Some(first_sound) = first_sound {
                    let _ = first_sound.send(());
                }
                for chunk in audio.pcm.chunks(VOICE_MAX_CHUNK_BYTES) {
                    if cancelled_bg.load(Ordering::SeqCst) {
                        return;
                    }
                    if tx
                        .send(Ok(SpeakStreamChunk {
                            sample_rate_hz: audio.sample_rate_hz,
                            pcm: chunk.to_vec(),
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                return;
            }

            let _permit = permit;
            let key_handle = vault_key(&owner_owned, provider);
            let stream_service = Arc::clone(&service);
            let stream_tx = tx.clone();
            let stream_cancelled = Arc::clone(&cancelled_bg);
            let stream_owner = owner_owned.clone();
            let result = tokio::task::spawn_blocking(move || {
                let is_cancelled = || {
                    if stream_cancelled.load(Ordering::SeqCst) {
                        return true;
                    }
                    let current_generation = stream_service
                        .lock()
                        .cancel_generations
                        .get(&stream_owner)
                        .copied()
                        .unwrap_or(0);
                    current_generation != start_generation
                };
                if is_cancelled() {
                    return Err(refuse(
                        "voice_cancelled",
                        "Speech synthesis was cancelled.",
                        false,
                    ));
                }
                let key = read_key(
                    vault.as_ref(),
                    key_handle
                        .as_deref()
                        .expect("cloud voice provider has a Vault handle"),
                )?;
                if is_cancelled() {
                    return Err(refuse(
                        "voice_cancelled",
                        "Speech synthesis was cancelled.",
                        false,
                    ));
                }
                stream_service.services.synthesize_streaming(
                    provider,
                    &key,
                    &spoken_for_engine,
                    voice_override.as_deref(),
                    || {
                        if let Some(first_sound) = first_sound {
                            let _ = first_sound.send(());
                        }
                    },
                    |pcm| {
                        if is_cancelled() {
                            return false;
                        }
                        stream_tx
                            .blocking_send(Ok(SpeakStreamChunk {
                                sample_rate_hz: remote::CLOUD_TTS_SAMPLE_RATE_HZ,
                                pcm,
                            }))
                            .is_ok()
                    },
                )
            })
            .await;

            match result {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    if !cancelled_bg.load(Ordering::SeqCst) {
                        let _ = tx.send(Err(err)).await;
                    }
                }
                Err(_) => {
                    if !cancelled_bg.load(Ordering::SeqCst) {
                        let _ = tx
                            .send(Err(refuse(
                                "voice_synthesis_failed",
                                "Voice synthesis stopped unexpectedly. Try again.",
                                true,
                            )))
                            .await;
                    }
                }
            }
        });

        Ok(SpeakStream {
            rx,
            cancelled,
            task,
        })
    }

    /// Reads up to 128 KiB of buffered PCM audio for `(owner, utterance_id)` at `offset`,
    /// discarding the utterance automatically when `eof` is reached.
    pub fn read_audio_chunk(
        &self,
        owner: &str,
        utterance_id: &str,
        offset: u64,
    ) -> Result<AudioChunk, DaemonError> {
        self.lock()
            .utterances
            .read_chunk(owner, utterance_id, offset)
    }

    /// Cancels a specific utterance or all utterances belonging to `owner`.
    pub fn cancel_speak(&self, owner: &str, utterance_id: Option<&str>) -> Option<String> {
        let mut inner = self.lock();
        if utterance_id.is_none() {
            let entry = inner
                .cancel_generations
                .entry(owner.to_string())
                .or_insert(0);
            *entry = entry.wrapping_add(1);
        }
        inner.utterances.cancel(owner, utterance_id)
    }

    fn set_configured(&self, configured: bool) -> Result<(), DaemonError> {
        let mut inner = self.lock();
        let mut next = inner.settings.clone();
        next.configured = Some(configured);
        if !configured {
            next.service = VoiceProvider::Local;
        }
        self.save_settings(&next)?;
        inner.settings = next;
        Ok(())
    }

    fn save_settings(&self, settings: &Settings) -> Result<(), DaemonError> {
        let bytes = serde_json::to_vec(settings).map_err(|_| {
            refuse(
                "voice_settings_failed",
                "Cannot encode the voice settings. Try again.",
                false,
            )
        })?;
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| {
                crate::config::write_private_file(&self.dir.join("settings.json"), &bytes)
            })
            .map_err(|_| {
                refuse(
                    "voice_settings_failed",
                    "Cannot save the voice settings. Check the kernel's disk space and permissions, then try again.",
                    true,
                )
            })
    }

    fn release_model_when_idle(&self) {
        let latest = self.model_use.fetch_add(1, Ordering::SeqCst) + 1;
        let engine = self.engine.clone();
        let model_use = self.model_use.clone();
        let rest = Arc::clone(&self.rest);
        tokio::spawn(async move {
            let unused = || model_use.load(Ordering::SeqCst) == latest;
            if rest.is_over(unused).await {
                // Stopping the voice waits for its process, so it never holds up other work.
                let _ = tokio::task::spawn_blocking(move || engine.release()).await;
            }
        });
    }
}

fn run_download(
    runtime: &RuntimeSpec,
    voice: &VoiceSpec,
    dir: &std::path::Path,
    received: &AtomicU64,
) -> Result<(), String> {
    let mut base_received = 0_u64;
    if !runtime.is_installed(dir) {
        download::download_and_install_runtime(runtime, dir, received, base_received)?;
        base_received += runtime.archive.size_bytes;
    }
    download::download_voice_model(voice, dir, received, base_received)
}

// `vault_key` is re-exported above from `crate::device_shared::voice_types::vault_key`.

fn read_key(
    vault: Option<&UserCredentialVaultConfig>,
    key: &str,
) -> Result<zeroize::Zeroizing<String>, DaemonError> {
    let missing = || {
        refuse(
            "voice_no_key",
            "Add your voice service API key in Settings -> Voice, then try again.",
            false,
        )
    };
    let vault = vault.ok_or_else(missing)?;
    let service = crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
        .map_err(|_| missing())?;
    service
        .vault_secret_for_dictation(key)
        .map_err(|error| {
            if crate::secret::is_chariox_vault_locked_error(&error) {
                refuse(
                    "voice_vault_locked",
                    "Unlock your kernel's Vault, then try voice again.",
                    false,
                )
            } else {
                missing()
            }
        })?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(missing)
}

fn is_valid_language_code(code: &str) -> bool {
    whisper_rs::get_lang_id(code).is_some()
}

#[cfg(test)]
mod tests;
