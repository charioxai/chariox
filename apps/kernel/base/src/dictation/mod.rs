// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel dictation: speech-to-text on the kernel the person is connected to.
//!
//! Recordings arrive as 16 kHz mono PCM and are never stored. The kernel runs
//! the selected model locally or sends a WAV to the selected speech service using the
//! authenticated user’s Vault key. The local model downloads only on first use.
pub mod audio;
pub mod catalog;
mod download;
pub mod engine;
pub mod hints;
pub mod languages;
pub mod models;
pub mod parakeet;
pub mod remote;
pub mod streaming;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub use self::audio::{normalize_speech_pcm, prepare_local_samples};
#[cfg(any(test, feature = "test-support"))]
pub use self::audio::{pcm16_to_f32, WHISPER_PAD_SAMPLES};
use self::audio::{AudioError, AudioUploads};
pub use self::catalog::ModelSpec;
pub use self::engine::Transcription;
use self::engine::{SpeechEngine, WhisperEngine};
pub use self::streaming::{
    partial_window, pcm16_rms_dbfs, stabilize_prefix, BargeInDetector, BargeInEvent,
    PartialHypothesis, StreamingPartialTracker, VadUtteranceStats, CALL_HANGOVER_FRAMES,
    CALL_MIN_SPEECH_FRAMES, CALL_MIN_UTTERANCE_SPEECH_FRAMES, MIN_PARTIAL_DELTA_BYTES,
    PARTIAL_WINDOW_BYTES, REMOTE_MIN_PARTIAL_DELTA_BYTES,
};
use crate::error::DaemonError;
use crate::local::{
    DictationCommand, DictationKeyState, DictationModelState, DictationProvider, DictationResult,
    DictationServiceOrigin, DictationServiceOriginKind, DictationStatus, DICTATION_SAMPLE_RATE_HZ,
};

/// The speech library a phone came with. One that was fetched later does not speak in Piper's place yet.
pub fn given_runtime() -> Option<PathBuf> {
    models::given_library()
}

/// The phone's speech library. `state_root` is the kernel's private state.
pub fn phone_runtime(state_root: &std::path::Path) -> Option<PathBuf> {
    models::library(&state_root.join("dictation"))
}

/// How long live words pause on a machine that is too slow for them.
const PARTIALS_PAUSE: Duration = Duration::from_secs(300);
pub const MIN_SPEECH_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 3 / 10;
const PARTIAL_SLOW_THRESHOLD: Duration = Duration::from_millis(2500);
const SHORT_PARTIAL_AUDIO_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 3;
/// Consecutive slow warm short-audio partials required before tripping the host-wide pause so a
/// single transient CPU spike does not silence live previews for 5 minutes.
const CONSECUTIVE_SLOW_SHORT_PARTIALS_TO_PAUSE: u8 = 2;

/// Filters remote-saved language choices down to Parakeet's 25 supported languages for phone calls.
pub fn parakeet_call_languages(
    languages: languages::RecognitionLanguages,
) -> languages::RecognitionLanguages {
    match languages {
        languages::RecognitionLanguages::Only(codes) => {
            let supported: Vec<String> = codes
                .into_iter()
                .filter(|code| parakeet::is_supported(code))
                .collect();
            if supported.is_empty() {
                languages::RecognitionLanguages::Auto
            } else {
                languages::RecognitionLanguages::Only(supported)
            }
        }
        languages::RecognitionLanguages::Auto => languages::RecognitionLanguages::Auto,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// None migrates an already downloaded model or remote selection from earlier releases.
    configured: Option<bool>,
    service: DictationProvider,
    /// True only when a service was chosen for dictation via `SetService`.
    service_explicit: bool,
    /// Who explicitly chose the dictation service and when; `None` if unattributed/old.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_origin: Option<DictationServiceOrigin>,
    /// Each person's recognition languages; without an entry, the phone's language.
    recognition: HashMap<String, languages::LanguageChoice>,
    /// The person wants the small model although the better one is there (or the better one is
    /// still downloading).
    small_model: bool,
    /// True ONLY when the person explicitly chose the small model via `UseBetterModel { on: false }`.
    /// `start_better_download` writes `small_model = true` while fetching without setting this,
    /// so an interrupted download is never mistaken for a person choosing the small model.
    #[serde(default)]
    small_model_explicit: bool,
}

pub enum Download {
    Idle,
    Running(Arc<AtomicU64>),
    Failed(String),
}

pub struct Inner {
    pub download: Download,
    settings: Settings,
    pub uploads: AudioUploads,
    partials: StreamingPartialTracker,
    /// Fixed per-upload local model choice (`true` = better, `false` = small), decided once on
    /// upload start so `prewarm_for_dictation`, streaming partials, and Stop use the same model.
    upload_use_better: std::collections::HashMap<(String, String), bool>,
    partial_slow_threshold: Duration,
    partials_slow_until: Option<std::time::Instant>,
    consecutive_slow_short_partials: u8,
}

/// Raw uncommitted PCM cut at a real `>= 450 ms` pause BEFORE foreground trimming,
/// carrying exact original upload byte coordinates so owner-voice filtering never trims away
/// the pause or shifts commit watermarks past 30 s.
#[derive(Debug, Clone)]
pub struct LocalPausePiece {
    pub generation: u64,
    pub total_bytes: u64,
    /// Exact `committed_bytes` watermark at the moment this piece was snapshotted.
    pub committed_start_bytes: u64,
    /// Exact byte offset in the original upload (`committed_start_bytes + cut_rel`), or `None`
    /// if no `>= 450 ms` pause has occurred yet in the uncommitted audio.
    pub cut_abs_bytes: Option<u64>,
    /// Raw PCM slice `committed_start_bytes..cut_abs_bytes` ready for optional owner-voice filtering.
    pub piece_pcm: Vec<u8>,
}

/// Pre-filtered partial audio paired with the exact `(generation, total_bytes)` upload watermark
/// from which it was snapshotted, so concurrent appends during async filtering are never marked
/// as processed.
#[derive(Debug, Clone)]
pub struct FilteredPartialWindow {
    pub generation: u64,
    pub total_bytes: u64,
    /// Exact `committed_bytes` watermark at snapshot time for local pause-cut pieces, so a
    /// concurrent partial snapshotted before an earlier partial commits can never double words.
    pub local_pause_start_bytes: Option<u64>,
    /// When `Some`, local pause detection already ran on raw uncommitted PCM before filtering:
    /// `Some(Some(cut_abs))` carries the exact original-upload commit byte offset for `pcm`,
    /// and `Some(None)` means no `>= 450 ms` pause occurred yet (skip decode).
    /// `None` is the remote rolling-window path.
    pub local_pause_cut_abs: Option<Option<u64>>,
    pub pcm: Vec<u8>,
}

/// Optional pre-filtered PCM passed by the runtime into `DictationService`.
#[derive(Debug, Clone)]
pub enum DictationPcmOverride {
    Final(Vec<u8>),
    /// Filtered uncommitted tail for local dictation (`committed_bytes` at snapshot time).
    FinalTail {
        generation: u64,
        committed_bytes: u64,
        pcm: Vec<u8>,
    },
    Partial(FilteredPartialWindow),
}

enum FinalPcmOverride {
    Full(Vec<u8>),
    Tail {
        generation: u64,
        committed_bytes: u64,
        pcm: Vec<u8>,
    },
}

pub struct DictationService {
    dir: PathBuf,
    small: models::Model,
    pub better: Option<models::Better>,
    pub services: remote::SpeechServices,
    inner: Mutex<Inner>,
    transcribing: Arc<tokio::sync::Semaphore>,
    /// Changes whenever the model is touched, so only the newest idle timer releases it.
    model_use: Arc<AtomicU64>,
    rest: Arc<crate::speech_rest::ModelRest>,
    /// Deduplicates concurrent background warm-loads of the better model.
    better_warming: Arc<AtomicBool>,
    /// Set when the better model's takeover failed (smoke error or settings save error), so the
    /// background loop retries transient pressure skips without looping on a broken model or
    /// unwritable settings directory. Cleared on restart or when settings are saved cleanly.
    better_takeover_failed: AtomicBool,
    /// Memory availability gate for pre-loading the better model (>= keep_free_bytes left after load).
    memory_allows_preload: Mutex<Arc<dyn Fn() -> bool + Send + Sync>>,
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn refuse(code: &str, message: &str, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "dictation",
        code: code.to_string(),
        message: message.to_string(),
        retryable,
    }
}

impl DictationService {
    /// Where this kernel keeps its speech model and dictation settings.
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    pub fn new(dir: PathBuf) -> Arc<Self> {
        let better = models::Better::for_this_machine(&dir);
        Self::with_models(
            dir,
            ModelSpec::pinned(),
            Arc::new(WhisperEngine::default()),
            better,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_parts(dir: PathBuf, spec: ModelSpec, engine: Arc<dyn SpeechEngine>) -> Arc<Self> {
        Self::with_models(dir, spec, engine, None)
    }

    pub fn with_models(
        dir: PathBuf,
        spec: ModelSpec,
        engine: Arc<dyn SpeechEngine>,
        better: Option<models::Better>,
    ) -> Arc<Self> {
        let mut settings: Settings = std::fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if settings.service != DictationProvider::Local
            && (!settings.service_explicit || settings.service_origin.is_none())
        {
            settings.service = DictationProvider::Local;
            settings.service_explicit = false;
            settings.configured = None;
            if let Ok(bytes) = serde_json::to_vec(&settings) {
                let _ = crate::config::write_private_file(&dir.join("settings.json"), &bytes);
            }
        }
        if let Some(better) = &better {
            better
                .unwanted
                .store(settings.small_model, Ordering::SeqCst);
        }
        Arc::new(Self {
            dir,
            small: models::Model::new(spec, engine),
            better,
            services: remote::SpeechServices::default(),
            inner: Mutex::new(Inner {
                download: Download::Idle,
                settings,
                uploads: AudioUploads::default(),
                partials: StreamingPartialTracker::default(),
                upload_use_better: std::collections::HashMap::new(),
                partial_slow_threshold: PARTIAL_SLOW_THRESHOLD,
                partials_slow_until: None,
                consecutive_slow_short_partials: 0,
            }),
            transcribing: Arc::new(tokio::sync::Semaphore::new(1)),
            model_use: Arc::new(AtomicU64::new(0)),
            rest: Arc::default(),
            better_warming: Arc::new(AtomicBool::new(false)),
            better_takeover_failed: AtomicBool::new(false),
            memory_allows_preload: Mutex::new(Arc::new(crate::speech_rest::can_preload_better)),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn handle(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
    ) -> Result<DictationResult, DaemonError> {
        self.handle_with_vault(owner, command, None).await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn handle_with_vault(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
        vault: Option<crate::config::UserCredentialVaultConfig>,
    ) -> Result<DictationResult, DaemonError> {
        let provider = self.selected_service();
        self.handle_with_provider(owner, command, vault, provider, false)
            .await
    }

    pub fn discard_device_screen_uploads(&self) -> usize {
        let mut inner = self.lock();
        let removed = inner.uploads.discard_device_screen();
        let count = removed.len();
        for (owner, upload_id) in removed {
            inner.partials.clear(&owner, &upload_id);
            inner.upload_use_better.remove(&(owner, upload_id));
        }
        count
    }

    pub async fn handle_with_provider(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
        from_device_screen: bool,
    ) -> Result<DictationResult, DaemonError> {
        self.handle_with_provider_and_hints(
            owner,
            command,
            vault,
            provider,
            from_device_screen,
            Vec::new(),
        )
        .await
    }

    pub async fn handle_with_provider_and_hints(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
        from_device_screen: bool,
        hints: Vec<String>,
    ) -> Result<DictationResult, DaemonError> {
        self.handle_with_provider_hints_and_pcm(
            owner,
            command,
            vault,
            provider,
            from_device_screen,
            hints,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn handle_with_provider_hints_and_pcm(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
        from_device_screen: bool,
        hints: Vec<String>,
        pcm_override: Option<DictationPcmOverride>,
    ) -> Result<DictationResult, DaemonError> {
        let result = match command {
            DictationCommand::Status => Ok(DictationResult::Status {
                status: self.status(owner),
            }),
            DictationCommand::DownloadModel => {
                self.set_configured(owner, true)?;
                Ok(DictationResult::Status {
                    status: self.start_download(owner),
                })
            }
            DictationCommand::DownloadBetterModel { .. } => self.start_better_download(owner),
            DictationCommand::UseBetterModel { on } => self.use_better_model(owner, on),
            DictationCommand::SetService { service, origin } => {
                self.set_service(owner, service, origin)
            }
            DictationCommand::ClearService => self.set_configured(owner, false),
            DictationCommand::SetLanguages {
                languages,
                auto_detect,
            } => self.set_languages(owner, languages, auto_detect),
            DictationCommand::AppendAudio {
                upload_id,
                offset,
                pcm_base64,
            } => {
                let received_bytes = {
                    let mut inner = self.lock();
                    match inner.uploads.append_with_origin_evicting(
                        owner,
                        &upload_id,
                        offset,
                        &pcm_base64,
                        from_device_screen,
                    ) {
                        Ok((received, evicted)) => {
                            if let Some(evicted_id) = evicted {
                                inner.partials.clear(owner, &evicted_id);
                                inner
                                    .upload_use_better
                                    .remove(&(owner.to_owned(), evicted_id));
                            }
                            if offset == 0 {
                                inner.partials.clear(owner, &upload_id);
                                inner
                                    .upload_use_better
                                    .remove(&(owner.to_owned(), upload_id.clone()));
                            }
                            received
                        }
                        Err(error) => {
                            return Err(audio_refusal(error));
                        }
                    }
                };
                if offset == 0 {
                    let selected = self.selected_service();
                    let use_better = selected == DictationProvider::Local
                        && self.local_model_for_upload(owner, &upload_id);
                    self.prewarm_for_dictation(selected, use_better);
                }
                Ok(DictationResult::AudioAccepted {
                    upload_id,
                    received_bytes,
                })
            }
            DictationCommand::DiscardAudio { upload_id } => {
                self.discard_upload(owner, &upload_id);
                Ok(DictationResult::AudioDiscarded { upload_id })
            }
            DictationCommand::TranscribePartial { upload_id, .. } => {
                let partial_override = match pcm_override {
                    Some(DictationPcmOverride::Partial(window)) => Some(window),
                    _ => None,
                };
                let partial = self
                    .transcribe_partial_with_provider_hints_and_pcm(
                        owner,
                        &upload_id,
                        vault.clone(),
                        provider,
                        hints,
                        partial_override,
                    )
                    .await?;
                Ok(DictationResult::PartialTranscript {
                    text: partial.text,
                    stable_prefix: partial.stable_prefix,
                    language: partial.language,
                    processed_bytes: partial.processed_bytes,
                })
            }
            DictationCommand::Transcribe { upload_id, .. } => {
                let final_override = match pcm_override {
                    Some(DictationPcmOverride::Final(pcm)) => Some(FinalPcmOverride::Full(pcm)),
                    Some(DictationPcmOverride::FinalTail {
                        generation,
                        committed_bytes,
                        pcm,
                    }) => Some(FinalPcmOverride::Tail {
                        generation,
                        committed_bytes,
                        pcm,
                    }),
                    _ => None,
                };
                self.transcribe_with_provider_hints_and_pcm(
                    owner,
                    &upload_id,
                    vault.clone(),
                    provider,
                    hints,
                    final_override,
                )
                .await
            }
        }?;
        Ok(match result {
            DictationResult::Status { mut status } => {
                if status.service != DictationProvider::Local {
                    status.key_state =
                        match read_provider_key(owner, status.service, vault.as_ref()) {
                            Ok(_) => DictationKeyState::Saved,
                            Err(DaemonError::RelayTransport { code, .. })
                                if code == "dictation_vault_locked" =>
                            {
                                DictationKeyState::Locked
                            }
                            Err(_) => DictationKeyState::Missing,
                        };
                }
                DictationResult::Status { status }
            }
            other => other,
        })
    }

    /// The model that works now. The better one only once all of it is there.
    fn model(&self) -> &models::Model {
        match &self.better {
            Some(better)
                if better.ready(&self.dir)
                    && !(better.unwanted.load(Ordering::SeqCst) && self.small.ready(&self.dir)) =>
            {
                &better.model
            }
            _ => &self.small,
        }
    }

    /// Fetches the better model. The caller has checked that the person agrees to the network it goes over.
    fn start_better_download(
        self: &Arc<Self>,
        owner: &str,
    ) -> Result<DictationResult, DaemonError> {
        let better = self.better_for(owner)?;
        if !better.ready(&self.dir) && !better.is_downloading() {
            // Until it is complete, and has been looked at again. Never marks `small_model_explicit`.
            self.set_choice_with_explicit(&mut self.lock(), true, Some(false))?;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let free = || crate::boundary_helpers::free_bytes(&self.dir);
        let begun = better
            .begin(&self.dir, free)
            .map_err(|message| refuse("dictation_no_space", &message, true))?;
        if let Some(received) = begun {
            let service = self.clone();
            tokio::task::spawn_blocking(move || {
                let Some(better) = &service.better else {
                    return;
                };
                better.fetch(&service.dir, &received, || service.let_better_work());
            });
        }
        Ok(DictationResult::Status {
            status: self.status(owner),
        })
    }

    /// Starts or resumes the automatic Wi-Fi download of the better model when this machine
    /// offers one and the person has not explicitly chosen the small model or an unsupported
    /// language. Never alters an explicit remote service choice (`service_origin.is_some()`),
    /// because double-press, "Hey phone", and calls still need the local better model.
    pub fn try_start_auto_better_download(self: &Arc<Self>) -> bool {
        let Some(better) = &self.better else {
            return false;
        };
        if better.ready(&self.dir) || better.is_downloading() {
            return false;
        }
        {
            let mut inner = self.lock();
            if inner.settings.small_model_explicit
                || !models::better_knows(&inner.settings.recognition)
            {
                return false;
            }
            if !inner.settings.small_model {
                if let Err(error) = self.set_choice_with_explicit(&mut inner, true, None) {
                    tracing::warn!(%error, "could not record small model fallback before auto download");
                    return false;
                }
            }
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let free = || crate::boundary_helpers::free_bytes(&self.dir);
        let Ok(Some(received)) = better.begin(&self.dir, free) else {
            return false;
        };
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let Some(better) = &service.better else {
                return;
            };
            better.fetch(&service.dir, &received, || service.let_better_work());
        });
        true
    }

    /// Who asked for the better model wants to use it. It becomes the chosen model only after
    /// verifying it can transcribe once on this device, and only if the person has not explicitly
    /// chosen the small model or an unsupported language meanwhile. Old remote service marks
    /// without an origin (`service_origin.is_none()`) switch to Local once the better model works.
    /// Whether the better model is downloaded on disk, not yet active, not explicitly opted out,
    /// and has not failed takeover (smoke check or settings save), so transient boot/download
    /// pressure retries while persistent failures stop until restart or a settings change.
    pub fn better_needs_takeover(&self) -> bool {
        if !self.better_is_ready()
            || self.better_is_chosen()
            || self.better_takeover_failed.load(Ordering::SeqCst)
        {
            return false;
        }
        let inner = self.lock();
        !inner.settings.small_model_explicit && models::better_knows(&inner.settings.recognition)
    }

    pub fn let_better_work(&self) {
        let Some(better) = &self.better else {
            return;
        };
        if !better.ready(&self.dir) || !self.memory_allows_preload() {
            return;
        }
        {
            let inner = self.lock();
            if inner.settings.small_model_explicit
                || !models::better_knows(&inner.settings.recognition)
            {
                return;
            }
        }
        let smoke = vec![0.0_f32; DICTATION_SAMPLE_RATE_HZ as usize / 2];
        if let Err(error) = better.model.engine.transcribe(
            &better.model.path(&self.dir),
            &smoke,
            &languages::RecognitionLanguages::Auto,
        ) {
            tracing::warn!(
                %error,
                "the better speech model did not pass its first-write check; keeping the small model"
            );
            self.better_takeover_failed.store(true, Ordering::SeqCst);
            better.model.engine.release();
            return;
        }
        let mut inner = self.lock();
        if inner.settings.small_model_explicit || !models::better_knows(&inner.settings.recognition)
        {
            drop(inner);
            better.model.engine.release();
            return;
        }
        let mut next = inner.settings.clone();
        next.small_model = false;
        if next.service != DictationProvider::Local && next.service_origin.is_none() {
            next.service = DictationProvider::Local;
            next.service_explicit = false;
        }
        if let Err(error) = self.save_settings(&next) {
            tracing::warn!(%error, "the better speech model could not take over");
            self.better_takeover_failed.store(true, Ordering::SeqCst);
            drop(inner);
            better.model.engine.release();
            return;
        }
        self.better_takeover_failed.store(false, Ordering::SeqCst);
        inner.settings = next;
        better.unwanted.store(false, Ordering::SeqCst);
        // Its sentence may still be worked out.
        drop(inner);
        self.small.engine.release();
        if tokio::runtime::Handle::try_current().is_ok() {
            self.release_model_when_idle();
        }
    }

    fn better_for(&self, owner: &str) -> Result<&models::Better, DaemonError> {
        let better = self.better.as_ref().ok_or_else(|| {
            refuse(
                "dictation_no_better_model",
                "This machine has one speech model; there is no better one for it.",
                false,
            )
        })?;
        models::better_knows_languages(&self.recognition_languages(owner))
            .map_err(|message| refuse("dictation_language_invalid", &message, false))?;
        Ok(better)
    }

    fn use_better_model(
        self: &Arc<Self>,
        owner: &str,
        on: bool,
    ) -> Result<DictationResult, DaemonError> {
        let there = if on {
            self.better_for(owner)?.ready(&self.dir)
        } else {
            self.small.ready(&self.dir)
        };
        if !there {
            return Err(refuse(
                "dictation_model_missing",
                "That speech model is not downloaded. Download it first.",
                false,
            ));
        }
        self.set_choice_with_explicit(&mut self.lock(), !on, Some(!on))?;
        let service = self.clone();
        // The other one gives its memory back once its sentence is done.
        tokio::task::spawn_blocking(move || {
            for model in [
                Some(&service.small),
                service.better.as_ref().map(|b| &b.model),
            ]
            .into_iter()
            .flatten()
            .filter(|model| !std::ptr::eq(*model, service.model()))
            {
                model.engine.release();
            }
        });
        Ok(DictationResult::Status {
            status: self.status(owner),
        })
    }

    pub fn keep_choice(&self, small_model: bool) -> Result<(), DaemonError> {
        self.set_choice_with_explicit(&mut self.lock(), small_model, None)
    }

    fn set_choice_with_explicit(
        &self,
        inner: &mut Inner,
        small_model: bool,
        explicit: Option<bool>,
    ) -> Result<(), DaemonError> {
        let mut next = inner.settings.clone();
        next.small_model = small_model;
        if let Some(explicit) = explicit {
            next.small_model_explicit = explicit;
        }
        self.save_settings(&next)?;
        inner.settings = next;
        if let Some(better) = &self.better {
            better.unwanted.store(small_model, Ordering::SeqCst);
        }
        Ok(())
    }

    pub fn better_is_ready(&self) -> bool {
        self.better
            .as_ref()
            .is_some_and(|better| better.ready(&self.dir))
    }

    pub fn better_is_chosen(&self) -> bool {
        self.better.as_ref().is_some_and(|better| {
            better.ready(&self.dir)
                && !(better.unwanted.load(Ordering::SeqCst) && self.small.ready(&self.dir))
        })
    }

    pub fn better_is_loaded(&self) -> bool {
        self.better
            .as_ref()
            .is_some_and(|better| better.model.engine.is_loaded())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_memory_allows_preload(&self, check: Arc<dyn Fn() -> bool + Send + Sync>) {
        *self
            .memory_allows_preload
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = check;
    }

    fn memory_allows_preload(&self) -> bool {
        let check = self
            .memory_allows_preload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        check()
    }

    /// Starts warming the better model on a background blocking thread if it is chosen, not yet
    /// loaded, and memory allows (>= 1.5 GB left after load). Deduplicated so presses during
    /// loading never stack duplicate warm-loads.
    pub fn warm_better_in_background(self: &Arc<Self>) -> bool {
        if !self.better_is_chosen() || self.better_is_loaded() || !self.memory_allows_preload() {
            return false;
        }
        if self
            .better_warming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let service = self.clone();
        let spawn = || {
            let service_inner = service.clone();
            tokio::task::spawn_blocking(move || {
                struct Reset<'a>(&'a AtomicBool);
                impl Drop for Reset<'_> {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::SeqCst);
                    }
                }
                let _reset = Reset(&service_inner.better_warming);
                let Some(better) = &service_inner.better else {
                    return;
                };
                service_inner.model_use.fetch_add(1, Ordering::SeqCst);
                if let Err(error) = better
                    .model
                    .engine
                    .warm(&better.model.path(&service_inner.dir))
                {
                    tracing::warn!(%error, "could not warm the better speech model in background");
                }
                service_inner.release_model_when_idle();
            });
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            spawn();
        } else {
            self.better_warming.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Picks ONE model for the entire duration of a press or dictation utterance:
    /// - If the better model is chosen and already loaded -> `true` (use better).
    /// - If the better model is chosen but NOT loaded (or currently loading) and the small model
    ///   is ready -> triggers `warm_better_in_background()` (when memory allows) and returns
    ///   `false` so this single press uses the small model immediately without waiting.
    /// - If memory is short, skips warming and silently uses the small model.
    pub fn select_model_for_press(self: &Arc<Self>) -> bool {
        if !self.better_is_chosen() {
            return false;
        }
        if self.better_is_loaded() {
            return true;
        }
        if !self.small.ready(&self.dir) {
            return true;
        }
        self.warm_better_in_background();
        false
    }

    pub fn better_model_is_downloading(&self) -> bool {
        self.better
            .as_ref()
            .is_some_and(models::Better::is_downloading)
    }

    pub fn stop_better_download(&self, reason: &str) {
        if let Some(better) = &self.better {
            better.stop_download(reason);
        }
    }

    /// Single authority for which dictation service is active: a remote service is used ONLY
    /// when it carries an explicit choice origin (`service_origin.is_some()`). An unattributed
    /// old mark never asks for an API key and always routes to Local (Row 3424).
    fn effective_service_locked(&self, inner: &Inner) -> DictationProvider {
        if inner.settings.service != DictationProvider::Local
            && inner.settings.service_origin.is_some()
        {
            inner.settings.service
        } else {
            DictationProvider::Local
        }
    }

    pub fn selected_service(&self) -> DictationProvider {
        let inner = self.lock();
        self.effective_service_locked(&inner)
    }

    pub fn model_path(&self) -> PathBuf {
        self.model().path(&self.dir)
    }

    /// How long the model stays loaded.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    pub fn rest(&self) -> &crate::speech_rest::ModelRest {
        &self.rest
    }

    pub fn uses_parakeet(&self) -> bool {
        self.model().is_parakeet()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_partial_slow_threshold(&self, threshold: Duration) {
        self.lock().partial_slow_threshold = threshold;
    }

    pub fn warm_for_call(&self) {
        if self.model_ready() {
            self.model_use.fetch_add(1, Ordering::SeqCst);
            let model = self.model();
            if let Err(error) = model.engine.warm(&model.path(&self.dir)) {
                tracing::warn!(%error, "could not preload the speech model");
            }
            self.release_model_when_idle();
        }
    }

    /// The phone is in use again before the model was loaded for later.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn stop_loading(&self) {
        self.model().engine.stop_loading();
    }

    pub async fn recognize_caller(
        self: &Arc<Self>,
        kernel: &tokio::runtime::Handle,
        samples: Vec<f32>,
        languages: languages::RecognitionLanguages,
    ) -> Result<Transcription, DaemonError> {
        let use_better = self.select_model_for_press();
        self.recognize_caller_with_model(kernel, samples, languages, use_better)
            .await
    }

    pub async fn recognize_caller_with_model(
        self: &Arc<Self>,
        kernel: &tokio::runtime::Handle,
        samples: Vec<f32>,
        languages: languages::RecognitionLanguages,
        use_better: bool,
    ) -> Result<Transcription, DaemonError> {
        let chosen_ready = if use_better {
            self.better_is_ready() || self.small.ready(&self.dir)
        } else {
            self.small.ready(&self.dir) || self.model_ready()
        };
        if !chosen_ready {
            return Err(refuse(
                "calls_stt_model_missing",
                "Download the local dictation model before answering by voice.",
                false,
            ));
        }
        let permit = self
            .transcribing
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| {
                refuse(
                    "calls_stt_failed",
                    "Speech recognition is shutting down.",
                    true,
                )
            })?;
        self.model_use.fetch_add(1, Ordering::SeqCst);
        let service = self.clone();
        let result = kernel
            .spawn_blocking(move || {
                // Aborting a speculative turn cannot stop native inference. Hold its permit
                // until it actually finishes so a resumed sentence never queues unbounded work.
                let _permit = permit;
                let model = if use_better {
                    service.model()
                } else if service.small.ready(&service.dir) {
                    &service.small
                } else {
                    service.model()
                };
                let heard =
                    model
                        .engine
                        .transcribe(&model.path(&service.dir), &samples, &languages);
                service.release_model_when_idle();
                heard
            })
            .await;
        result
            .map_err(|e| {
                refuse(
                    "calls_stt_failed",
                    &format!("Speech recognition stopped: {e}"),
                    true,
                )
            })?
            .map_err(|message| refuse("calls_stt_failed", &message, true))
    }

    pub fn model_ready(&self) -> bool {
        self.model().ready(&self.dir)
    }

    /// True when an active upload holds only near-digital-zero audio (`<= -85 dBFS`, e.g.
    /// `-96 dBFS` captured while PipeWire's default audio source is muted).
    pub fn upload_is_silent(&self, owner: &str, upload_id: &str) -> bool {
        const MUTED_SILENCE_DBFS: f32 = -85.0;
        self.lock()
            .uploads
            .rms_dbfs(owner, upload_id)
            .is_some_and(|rms| rms <= MUTED_SILENCE_DBFS)
    }

    /// Discards an upload whose recording came from a muted microphone so it does not linger.
    pub fn discard_upload(&self, owner: &str, upload_id: &str) {
        let mut inner = self.lock();
        inner.partials.clear(owner, upload_id);
        inner
            .upload_use_better
            .remove(&(owner.to_owned(), upload_id.to_owned()));
        let _ = inner.uploads.take(owner, upload_id);
    }

    /// Hands over a finished recording for something other than transcription; it is not kept here.
    pub fn take_recording(&self, owner: &str, upload_id: &str) -> Result<Vec<u8>, DaemonError> {
        let mut inner = self.lock();
        inner.partials.clear(owner, upload_id);
        inner
            .upload_use_better
            .remove(&(owner.to_owned(), upload_id.to_owned()));
        inner.uploads.take(owner, upload_id).map_err(audio_refusal)
    }

    fn local_model_for_upload(self: &Arc<Self>, owner: &str, upload_id: &str) -> bool {
        let key = (owner.to_owned(), upload_id.to_owned());
        if let Some(&chosen) = self.lock().upload_use_better.get(&key) {
            return chosen;
        }
        let chosen = self.select_model_for_press();
        self.lock().upload_use_better.insert(key, chosen);
        chosen
    }

    fn local_model_for_choice(&self, use_better: bool) -> &models::Model {
        if use_better {
            self.model()
        } else if self.small.ready(&self.dir) {
            &self.small
        } else {
            self.model()
        }
    }

    /// Clones the full buffered PCM for `upload_id` without consuming it (for pre-transcription filtering).
    pub fn snapshot_upload_pcm(&self, owner: &str, upload_id: &str) -> Option<Vec<u8>> {
        self.lock()
            .uploads
            .snapshot_window(owner, upload_id, usize::MAX)
            .map(|(_, _, pcm)| pcm)
    }

    /// Clones the bounded partial transcription window paired with its exact
    /// `(generation, total_bytes)` upload watermark without consuming the upload.
    pub fn snapshot_partial_window(
        &self,
        owner: &str,
        upload_id: &str,
    ) -> Option<(u64, u64, Vec<u8>)> {
        self.lock()
            .uploads
            .snapshot_window(owner, upload_id, PARTIAL_WINDOW_BYTES)
            .map(|(generation, total_bytes, pcm)| (generation, total_bytes as u64, pcm))
    }

    /// Inspects raw uncommitted PCM (from `committed_bytes` in original upload coordinates) for a
    /// `>= 450 ms` pause BEFORE foreground trimming or owner-voice filtering can shorten silence.
    pub fn snapshot_local_pause_piece(
        &self,
        owner: &str,
        upload_id: &str,
    ) -> Option<LocalPausePiece> {
        let mut inner = self.lock();
        let (generation, _) = inner.uploads.meta(owner, upload_id)?;
        let committed_start = inner.partials.committed_bytes(owner, upload_id, generation);
        let (snap_gen, snap_total, uncommitted) =
            inner
                .uploads
                .snapshot_from_offset(owner, upload_id, committed_start as usize)?;
        let cut_rel =
            audio::find_pause_commit_cut(&uncommitted).filter(|&cut| cut >= MIN_SPEECH_BYTES);
        match cut_rel {
            Some(cut) => Some(LocalPausePiece {
                generation: snap_gen,
                total_bytes: snap_total as u64,
                committed_start_bytes: committed_start,
                cut_abs_bytes: Some(committed_start + cut as u64),
                piece_pcm: uncommitted[..cut].to_vec(),
            }),
            None => {
                let preview_pcm = if uncommitted.len() >= streaming::OPEN_PREVIEW_MIN_BYTES {
                    let tail_start = uncommitted
                        .len()
                        .saturating_sub(streaming::OPEN_PREVIEW_MAX_BYTES)
                        & !1;
                    uncommitted[tail_start..].to_vec()
                } else {
                    Vec::new()
                };
                Some(LocalPausePiece {
                    generation: snap_gen,
                    total_bytes: snap_total as u64,
                    committed_start_bytes: committed_start,
                    cut_abs_bytes: None,
                    piece_pcm: preview_pcm,
                })
            }
        }
    }

    /// Snapshots only the raw uncommitted tail (from `committed_bytes`) for local `Transcribe`
    /// so device-screen owner-voice filtering runs only on the tail rather than the whole upload.
    /// Waits for any running partial (`self.transcribing`) to finish and commit its piece before
    /// freezing `committed_bytes` via `begin_finalizing`, so Stop never decodes the same sound
    /// twice while still preventing later partials from advancing the watermark during async
    /// owner-voice filtering.
    pub async fn snapshot_local_uncommitted_tail(
        &self,
        owner: &str,
        upload_id: &str,
    ) -> Option<(u64, u64, Vec<u8>)> {
        let _permit = self.transcribing.acquire().await.ok()?;
        let mut inner = self.lock();
        let (generation, _) = inner.uploads.meta(owner, upload_id)?;
        let committed_start = inner
            .partials
            .begin_finalizing(owner, upload_id, generation);
        let (snap_gen, _, tail) =
            inner
                .uploads
                .snapshot_from_offset(owner, upload_id, committed_start as usize)?;
        Some((snap_gen, committed_start, tail))
    }

    /// True if an earlier committed piece of `(owner, upload_id, generation)` matched the enrolled owner.
    pub fn is_upload_owner_matched(&self, owner: &str, upload_id: &str, generation: u64) -> bool {
        self.lock()
            .partials
            .owner_matched(owner, upload_id, generation)
    }

    /// Marks `(owner, upload_id, generation)` as having matched the enrolled owner voice.
    pub fn mark_upload_owner_matched(&self, owner: &str, upload_id: &str, generation: u64) {
        self.lock()
            .partials
            .mark_owner_matched(owner, upload_id, generation);
    }

    pub fn status(&self, owner: &str) -> DictationStatus {
        let inner = self.lock();
        let used = self.model();
        let model = if used.ready(&self.dir) {
            DictationModelState::Ready
        } else {
            inner.download.state(used.spec.size_bytes)
        };
        let service = self.effective_service_locked(&inner);
        DictationStatus {
            configured: inner
                .settings
                .configured
                .unwrap_or_else(|| service != DictationProvider::Local || self.model_ready()),
            key_state: if service == DictationProvider::Local {
                DictationKeyState::NotRequired
            } else {
                DictationKeyState::Locked
            },
            service,
            vault_key: vault_key(owner, service),
            model_id: used.spec.id.clone(),
            model_size_bytes: used.spec.size_bytes,
            model,
            better: self.better.as_ref().map(|better| {
                better.status(
                    &self.dir,
                    self.small.ready(&self.dir),
                    std::ptr::eq(used, &better.model),
                )
            }),
            languages: match inner.settings.recognition.get(owner) {
                Some(choice) => choice.languages.clone(),
                None => languages::phone_language_hint().into_iter().collect(),
            },
            auto_detect: inner
                .settings
                .recognition
                .get(owner)
                .is_none_or(|choice| choice.auto_detect),
            languages_chosen: inner.settings.recognition.contains_key(owner),
            service_origin: inner.settings.service_origin.clone(),
        }
    }

    pub fn start_download(self: &Arc<Self>, owner: &str) -> DictationStatus {
        let received = Arc::new(AtomicU64::new(0));
        {
            let mut inner = self.lock();
            if self.small.ready(&self.dir) || matches!(inner.download, Download::Running(_)) {
                drop(inner);
                return self.status(owner);
            }
            inner.download = Download::Running(received.clone());
        }
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let outcome = download::download_model(&service.small.spec, &service.dir, &received);
            service.lock().download = match outcome {
                Ok(()) => Download::Idle,
                Err(reason) => Download::Failed(reason),
            };
        });
        self.status(owner)
    }

    pub fn set_languages(
        &self,
        owner: &str,
        languages: Vec<String>,
        auto_detect: bool,
    ) -> Result<DictationResult, DaemonError> {
        let choice = languages::checked_choice(languages, auto_detect)
            .map_err(|message| refuse("dictation_language_invalid", &message, false))?;
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            if self.uses_parakeet()
                && next.service == DictationProvider::Local
                && !choice.auto_detect
            {
                parakeet::validate(&choice.languages)
                    .map_err(|message| refuse("dictation_language_invalid", &message, false))?;
            }
            next.recognition.insert(owner.to_string(), choice);
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(DictationResult::Status {
            status: self.status(owner),
        })
    }

    /// What `owner`'s speech is recognized as.
    pub fn recognition_languages(&self, owner: &str) -> languages::RecognitionLanguages {
        languages::RecognitionLanguages::of(self.lock().settings.recognition.get(owner))
    }

    fn set_configured(
        &self,
        owner: &str,
        configured: bool,
    ) -> Result<DictationResult, DaemonError> {
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            next.configured = Some(configured);
            if !configured {
                next.service = DictationProvider::Local;
                next.service_explicit = false;
                next.service_origin = None;
            }
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(DictationResult::Status {
            status: self.status(owner),
        })
    }

    fn set_service(
        &self,
        owner: &str,
        service: DictationProvider,
        origin: Option<DictationServiceOrigin>,
    ) -> Result<DictationResult, DaemonError> {
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            next.service = service;
            next.configured = Some(true);
            next.service_explicit = true;
            next.service_origin = match origin {
                Some(o) if o.by == DictationServiceOriginKind::Transfer && o.at_ms == 0 => None,
                Some(o) => Some(o),
                None => Some(DictationServiceOrigin {
                    by: DictationServiceOriginKind::Settings,
                    at_ms: now_epoch_ms(),
                }),
            };
            if next.service != DictationProvider::Local && next.service_origin.is_none() {
                next.service = DictationProvider::Local;
                next.service_explicit = false;
            }
            self.save_settings(&next)?;
            inner.settings = next;
        }
        Ok(DictationResult::Status {
            status: self.status(owner),
        })
    }

    fn save_settings(&self, settings: &Settings) -> Result<(), DaemonError> {
        let bytes = serde_json::to_vec(settings).map_err(|_| {
            refuse(
                "dictation_settings_failed",
                "Cannot encode the dictation settings. Try again.",
                false,
            )
        })?;
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| crate::config::write_private_file(&self.dir.join("settings.json"), &bytes))
            .map_err(|_| refuse("dictation_settings_failed", "Cannot save the dictation settings. Check the kernel's disk space and permissions, then try again.", true))?;
        self.better_takeover_failed.store(false, Ordering::SeqCst);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn transcribe(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
    ) -> Result<DictationResult, DaemonError> {
        let provider = self.selected_service();
        self.transcribe_with_provider_hints_and_pcm(
            owner,
            upload_id,
            vault,
            provider,
            Vec::new(),
            None,
        )
        .await
    }

    async fn transcribe_with_provider_hints_and_pcm(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
        hints: Vec<String>,
        pcm_override: Option<FinalPcmOverride>,
    ) -> Result<DictationResult, DaemonError> {
        let service_changed = {
            let inner = self.lock();
            self.effective_service_locked(&inner) != provider
        };
        if service_changed {
            return Err(refuse("dictation_service_changed", "The dictation service changed while waiting for the Vault. Record again with the selected service.", true));
        }

        if provider == DictationProvider::Local && !self.model_ready() {
            return Err(refuse(
                "dictation_model_missing",
                "The speech model is not downloaded. Download it, then dictate again.",
                false,
            ));
        }
        // Wait for any running partial to finish and commit its pause piece before taking
        // `uploads` and `committed_prefix`, so Stop never decodes the same sound twice.
        let _permit = self.transcribing.acquire().await.map_err(|_| {
            refuse(
                "dictation_busy",
                "Dictation is shutting down. Try again.",
                true,
            )
        })?;
        let (upload_generation, raw_pcm, language, committed_prefix, upload_use_better) = {
            let mut inner = self.lock();
            let (generation, pcm) = inner
                .uploads
                .take_with_generation(owner, upload_id)
                .map_err(audio_refusal)?;
            let committed = inner.partials.take_committed(owner, upload_id, generation);
            let upload_use_better = inner
                .upload_use_better
                .remove(&(owner.to_owned(), upload_id.to_owned()));
            (
                generation,
                pcm,
                languages::RecognitionLanguages::of(inner.settings.recognition.get(owner)),
                committed,
                upload_use_better,
            )
        };
        let filtered = pcm_override.is_some();
        let (
            confirmed_raw_text,
            provisional_pcm,
            provisional_pcm_sliced,
            provisional_raw_text,
            committed_text,
            committed_lang,
            pcm,
        ) = match (provider, pcm_override) {
            (
                DictationProvider::Local,
                Some(FinalPcmOverride::Tail {
                    generation: snap_gen,
                    committed_bytes: snap_committed,
                    pcm: filtered_tail,
                }),
            ) => match committed_prefix {
                Some(state)
                    if snap_gen == upload_generation && snap_committed == state.committed_bytes =>
                {
                    (
                        state.confirmed_raw_text,
                        state.provisional_pcm,
                        state.provisional_pcm_sliced,
                        state.provisional_raw_text,
                        state.committed_text,
                        state.language,
                        filtered_tail,
                    )
                }
                Some(state) => {
                    // Fail closed: never fall back to unfiltered raw_pcm when a filtered
                    // FinalTail override does not match the frozen committed watermark.
                    (
                        state.confirmed_raw_text,
                        state.provisional_pcm,
                        state.provisional_pcm_sliced,
                        state.provisional_raw_text,
                        state.committed_text,
                        state.language,
                        Vec::new(),
                    )
                }
                None if snap_gen == upload_generation && snap_committed == 0 => (
                    String::new(),
                    Vec::new(),
                    false,
                    String::new(),
                    String::new(),
                    String::new(),
                    filtered_tail,
                ),
                None => (
                    String::new(),
                    Vec::new(),
                    false,
                    String::new(),
                    String::new(),
                    String::new(),
                    Vec::new(),
                ),
            },
            (DictationProvider::Local, None) => {
                if let Some(state) = committed_prefix {
                    let offset = (state.committed_bytes as usize).min(raw_pcm.len()) & !1;
                    (
                        state.confirmed_raw_text,
                        state.provisional_pcm,
                        state.provisional_pcm_sliced,
                        state.provisional_raw_text,
                        state.committed_text,
                        state.language,
                        raw_pcm[offset..].to_vec(),
                    )
                } else {
                    (
                        String::new(),
                        Vec::new(),
                        false,
                        String::new(),
                        String::new(),
                        String::new(),
                        raw_pcm,
                    )
                }
            }
            (_, Some(FinalPcmOverride::Full(pcm))) => (
                String::new(),
                Vec::new(),
                false,
                String::new(),
                String::new(),
                String::new(),
                pcm,
            ),
            (_, Some(FinalPcmOverride::Tail { pcm, .. })) => (
                String::new(),
                Vec::new(),
                false,
                String::new(),
                String::new(),
                String::new(),
                pcm,
            ),
            (_, None) => (
                String::new(),
                Vec::new(),
                false,
                String::new(),
                String::new(),
                String::new(),
                raw_pcm,
            ),
        };
        let started = std::time::Instant::now();
        let pcm_bytes = pcm.len();
        let duration_ms = (pcm_bytes as u64 * 1000) / (DICTATION_SAMPLE_RATE_HZ as u64 * 2);
        let rms_dbfs = (pcm16_rms_dbfs(&pcm) * 10.0).round() / 10.0;
        let finalize_without_stop_decode = || -> String {
            if provider == DictationProvider::Local {
                let raw_all =
                    streaming::join_transcript_parts(&confirmed_raw_text, &provisional_raw_text);
                if raw_all.is_empty() {
                    committed_text.trim().to_owned()
                } else {
                    format_local_transcript(&raw_all)
                }
            } else {
                committed_text.trim().to_owned()
            }
        };
        let tail_silent_for_local = provider == DictationProvider::Local
            && (pcm.len() < MIN_SPEECH_BYTES || !engine::has_local_speech_pcm(&pcm));
        if pcm.len() < MIN_SPEECH_BYTES || tail_silent_for_local {
            let final_text = finalize_without_stop_decode();
            let final_lang = if committed_lang.is_empty() {
                language.label()
            } else {
                committed_lang
            };
            log_dictation_outcome(
                provider_label(provider),
                None,
                pcm_bytes,
                duration_ms,
                rms_dbfs,
                started.elapsed().as_millis() as u64,
                final_text.is_empty(),
                if !final_text.is_empty() {
                    None
                } else if filtered {
                    Some("filtered_empty")
                } else if pcm.len() < MIN_SPEECH_BYTES {
                    Some("too_short")
                } else {
                    None
                },
            );
            return Ok(DictationResult::Transcript {
                text: final_text,
                language: final_lang,
            });
        }
        let local_attempted = Arc::new(std::sync::atomic::AtomicBool::new(
            provider == DictationProvider::Local,
        ));
        let fallback_reason_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        if provider == DictationProvider::Local {
            self.model_use.fetch_add(1, Ordering::SeqCst);
        }
        // For local Stop with active tail speech, hear the open tail TOGETHER with the retained
        // provisional audio context so boundary words, numbers, and final punctuation have full
        // context on both sides.
        let stop_ctx_used = provider == DictationProvider::Local && !provisional_pcm.is_empty();
        let stop_ctx_bytes = if stop_ctx_used {
            provisional_pcm.len()
        } else {
            0
        };
        let decode_pcm = if provider == DictationProvider::Local {
            if stop_ctx_used {
                let mut combined = Vec::with_capacity(provisional_pcm.len() + pcm.len());
                combined.extend_from_slice(&provisional_pcm);
                combined.extend_from_slice(&pcm);
                combined
            } else {
                audio::trim_leading_silence_pcm(&pcm, 250).to_vec()
            }
        } else {
            pcm
        };
        let service = self.clone();
        let owner_owned = owner.to_owned();
        let local_attempted_inner = local_attempted.clone();
        let fallback_reason_inner = fallback_reason_slot.clone();
        let use_better = if provider == DictationProvider::Local {
            upload_use_better.unwrap_or_else(|| self.select_model_for_press())
        } else {
            false
        };
        let attempt = tokio::task::spawn_blocking(move || {
            if provider == DictationProvider::Local {
                let model = service.local_model_for_choice(use_better);
                let samples = prepare_local_samples(&decode_pcm, !model.is_parakeet());
                let heard = model
                    .engine
                    .transcribe_context_window(
                        &model.path(&service.dir),
                        &samples,
                        &language,
                        &hints,
                    )
                    .map_err(|message| refuse("dictation_transcription_failed", &message, true))?;
                return Ok(heard);
            }
            let key = read_provider_key(&owner_owned, provider, vault.as_ref())?;
            match service.services.transcribe_with_hints(
                provider,
                &key,
                &decode_pcm,
                &language,
                &hints,
            ) {
                Ok(text) => Ok(engine::TimedTranscription {
                    text,
                    language: language.label(),
                    words: Vec::new(),
                }),
                Err(remote_err)
                    if service.model_ready() && fallback_error_code(&remote_err).is_some() =>
                {
                    *fallback_reason_inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        error_code_of(&remote_err).map(str::to_owned);
                    local_attempted_inner.store(true, Ordering::SeqCst);
                    service.model_use.fetch_add(1, Ordering::SeqCst);
                    if !engine::has_local_speech_pcm(&decode_pcm) {
                        return Ok(engine::TimedTranscription {
                            text: String::new(),
                            language: language.label(),
                            words: Vec::new(),
                        });
                    }
                    let model = service.model();
                    let samples = prepare_local_samples(&decode_pcm, !model.is_parakeet());
                    let heard = model
                        .engine
                        .transcribe_context_window(
                            &model.path(&service.dir),
                            &samples,
                            &language,
                            &hints,
                        )
                        .map_err(|message| {
                            refuse("dictation_transcription_failed", &message, true)
                        })?;
                    Ok(heard)
                }
                Err(remote_err) => Err(remote_err),
            }
        })
        .await;
        let used_local = local_attempted.load(Ordering::SeqCst);
        if used_local {
            self.release_model_when_idle();
        }
        let fallback_reason = fallback_reason_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let actual_provider = if used_local {
            "local"
        } else {
            provider_label(provider)
        };
        let outcome = match attempt {
            Ok(Ok(heard)) => {
                let text = if used_local {
                    let final_tail = if stop_ctx_used
                        && provisional_pcm_sliced
                        && !provisional_raw_text.is_empty()
                    {
                        if !heard.words.is_empty() {
                            let split = streaming::split_context_decode(
                                stop_ctx_bytes,
                                &provisional_raw_text,
                                &heard.text,
                                &heard.words,
                            );
                            let stitched_left = if split.left.is_empty() {
                                provisional_raw_text.clone()
                            } else {
                                streaming::stitch_context_tail(
                                    &provisional_raw_text,
                                    &split.left,
                                    true,
                                )
                            };
                            streaming::join_transcript_parts(&stitched_left, &split.right)
                        } else {
                            streaming::stitch_context_tail(
                                &provisional_raw_text,
                                &heard.text,
                                false,
                            )
                        }
                    } else if heard.text.trim().is_empty() && !provisional_raw_text.is_empty() {
                        provisional_raw_text
                    } else {
                        heard.text
                    };
                    let combined_raw =
                        streaming::join_transcript_parts(&confirmed_raw_text, &final_tail);
                    if combined_raw.is_empty() {
                        String::new()
                    } else {
                        format_local_transcript(&combined_raw)
                    }
                } else {
                    streaming::join_transcript_parts(&committed_text, &heard.text)
                };
                let out_lang = if heard.language.is_empty() && !committed_lang.is_empty() {
                    committed_lang
                } else {
                    heard.language
                };
                log_dictation_outcome(
                    actual_provider,
                    fallback_reason.as_deref(),
                    pcm_bytes,
                    duration_ms,
                    rms_dbfs,
                    started.elapsed().as_millis() as u64,
                    text.is_empty(),
                    None,
                );
                Ok(DictationResult::Transcript {
                    text,
                    language: out_lang,
                })
            }
            Ok(Err(error)) => {
                log_dictation_outcome(
                    actual_provider,
                    fallback_reason.as_deref(),
                    pcm_bytes,
                    duration_ms,
                    rms_dbfs,
                    started.elapsed().as_millis() as u64,
                    true,
                    error_code_of(&error),
                );
                Err(error)
            }
            Err(_) => {
                log_dictation_outcome(
                    actual_provider,
                    fallback_reason.as_deref(),
                    pcm_bytes,
                    duration_ms,
                    rms_dbfs,
                    started.elapsed().as_millis() as u64,
                    true,
                    Some("dictation_transcription_failed"),
                );
                Err(refuse(
                    "dictation_transcription_failed",
                    "Transcription stopped unexpectedly. Try again.",
                    true,
                ))
            }
        };
        outcome
    }

    /// Runs a bounded streaming partial transcription on the current upload snapshot
    /// without consuming the upload buffer.
    pub async fn transcribe_partial(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
    ) -> Result<PartialHypothesis, DaemonError> {
        let provider = self.selected_service();
        self.transcribe_partial_with_provider(owner, upload_id, None, provider)
            .await
    }

    async fn transcribe_partial_with_provider(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
    ) -> Result<PartialHypothesis, DaemonError> {
        self.transcribe_partial_with_provider_and_hints(
            owner,
            upload_id,
            vault,
            provider,
            Vec::new(),
        )
        .await
    }

    async fn transcribe_partial_with_provider_and_hints(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
        hints: Vec<String>,
    ) -> Result<PartialHypothesis, DaemonError> {
        self.transcribe_partial_with_provider_hints_and_pcm(
            owner, upload_id, vault, provider, hints, None,
        )
        .await
    }

    async fn transcribe_partial_with_provider_hints_and_pcm(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
        hints: Vec<String>,
        partial_override: Option<FilteredPartialWindow>,
    ) -> Result<PartialHypothesis, DaemonError> {
        let mut use_better = false;
        let remote_key = if provider == DictationProvider::Local {
            if !self.model_ready() {
                return Err(refuse(
                    "dictation_model_missing",
                    "The speech model is not downloaded. Download it, then dictate again.",
                    false,
                ));
            }
            if self.lock().uploads.meta(owner, upload_id).is_none() {
                return Err(audio_refusal(AudioError::Unknown));
            }
            use_better = self.local_model_for_upload(owner, upload_id);
            if !self
                .local_model_for_choice(use_better)
                .engine
                .supports_fast_partials()
            {
                return Err(refuse(
                    "dictation_partial_unsupported",
                    "Streaming partial transcription is disabled while local speech recognition is too slow for live updates.",
                    false,
                ));
            }
            None
        } else {
            let Ok(key) = read_provider_key(owner, provider, vault.as_ref()) else {
                return Err(refuse(
                    "dictation_partial_unsupported",
                    "Live streaming partials require an unlocked Vault key or local speech model.",
                    false,
                ));
            };
            Some(key)
        };
        let min_delta = if provider == DictationProvider::Local {
            MIN_PARTIAL_DELTA_BYTES
        } else {
            REMOTE_MIN_PARTIAL_DELTA_BYTES
        };
        let (generation, language, cached) = {
            let mut inner = self.lock();
            let (current_gen, current_total_bytes) = inner
                .uploads
                .meta(owner, upload_id)
                .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
            let (generation, watermark_bytes) = match &partial_override {
                Some(window) => {
                    if current_gen != window.generation {
                        return Err(audio_refusal(AudioError::Unknown));
                    }
                    (window.generation, window.total_bytes)
                }
                None => (current_gen, current_total_bytes as u64),
            };
            if provider == DictationProvider::Local {
                let now = std::time::Instant::now();
                if inner.partials_slow_until.is_some_and(|until| now < until)
                    || inner.partials.is_slow(owner, upload_id, generation)
                {
                    return Err(refuse(
                        "dictation_partial_unsupported",
                        "Streaming partial transcription is paused because local speech recognition is slower than live updates.",
                        false,
                    ));
                }
            }
            let language =
                languages::RecognitionLanguages::of(inner.settings.recognition.get(owner));
            let cached = inner.partials.cached_if_fresh_with_delta(
                owner,
                upload_id,
                generation,
                watermark_bytes,
                min_delta,
            );
            (generation, language, cached)
        };
        if let Some(mut hypothesis) = cached {
            if hypothesis.language.is_empty() {
                hypothesis.language = language.label();
            }
            return Ok(hypothesis);
        }
        let _permit = match self.transcribing.try_acquire() {
            Ok(permit) => permit,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                let mut inner = self.lock();
                let mut hypothesis = inner.partials.latest(owner, upload_id, generation);
                if hypothesis.language.is_empty() {
                    hypothesis.language =
                        languages::RecognitionLanguages::of(inner.settings.recognition.get(owner))
                            .label();
                }
                return Ok(hypothesis);
            }
            Err(tokio::sync::TryAcquireError::Closed) => {
                return Err(refuse(
                    "dictation_busy",
                    "Dictation is shutting down. Try again.",
                    true,
                ));
            }
        };
        let (
            generation,
            total_bytes,
            prov_ctx,
            window_pcm,
            precomputed_start_bytes,
            precomputed_cut_abs,
            language,
        ) = {
            let mut inner = self.lock();
            let (current_gen, current_total_bytes) = inner
                .uploads
                .meta(owner, upload_id)
                .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
            let language =
                languages::RecognitionLanguages::of(inner.settings.recognition.get(owner));
            if inner.partials.is_finalizing(owner, upload_id, current_gen) {
                let mut existing = inner.partials.latest(owner, upload_id, current_gen);
                if existing.language.is_empty() {
                    existing.language = language.label();
                }
                return Ok(existing);
            }
            let prov_ctx = if provider == DictationProvider::Local {
                inner
                    .partials
                    .provisional_context(owner, upload_id, current_gen)
            } else {
                streaming::ProvisionalContext {
                    committed_bytes: 0,
                    pcm: Vec::new(),
                    sliced: false,
                }
            };
            if let Some(window) = partial_override {
                if current_gen != window.generation {
                    return Err(audio_refusal(AudioError::Unknown));
                }
                if let Some(start_bytes) = window.local_pause_start_bytes {
                    if start_bytes != prov_ctx.committed_bytes {
                        let mut existing =
                            inner.partials.latest(owner, upload_id, window.generation);
                        if existing.language.is_empty() {
                            existing.language = language.label();
                        }
                        return Ok(existing);
                    }
                }
                if let Some(mut hypothesis) = inner.partials.cached_if_fresh_with_delta(
                    owner,
                    upload_id,
                    window.generation,
                    window.total_bytes,
                    min_delta,
                ) {
                    if hypothesis.language.is_empty() {
                        hypothesis.language = language.label();
                    }
                    return Ok(hypothesis);
                }
                (
                    window.generation,
                    window.total_bytes,
                    prov_ctx,
                    window.pcm,
                    window.local_pause_start_bytes,
                    window.local_pause_cut_abs,
                    language,
                )
            } else {
                if let Some(mut hypothesis) = inner.partials.cached_if_fresh_with_delta(
                    owner,
                    upload_id,
                    current_gen,
                    current_total_bytes as u64,
                    min_delta,
                ) {
                    if hypothesis.language.is_empty() {
                        hypothesis.language = language.label();
                    }
                    return Ok(hypothesis);
                }
                if provider == DictationProvider::Local {
                    let (snap_gen, snap_total, uncommitted_pcm) = inner
                        .uploads
                        .snapshot_from_offset(owner, upload_id, prov_ctx.committed_bytes as usize)
                        .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
                    (
                        snap_gen,
                        snap_total as u64,
                        prov_ctx,
                        uncommitted_pcm,
                        None,
                        None,
                        language,
                    )
                } else {
                    let (snap_gen, snap_total, raw_window_pcm) = inner
                        .uploads
                        .snapshot_window(owner, upload_id, PARTIAL_WINDOW_BYTES)
                        .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
                    (
                        snap_gen,
                        snap_total as u64,
                        prov_ctx,
                        raw_window_pcm,
                        None,
                        None,
                        language,
                    )
                }
            }
        };
        let committed_start_bytes = precomputed_start_bytes.unwrap_or(prov_ctx.committed_bytes);
        // Local streaming cuts ONLY at a real pause (never by clock or mid-word).
        // When the runtime pre-cut raw uncommitted PCM before owner-voice filtering, trust that
        // exact original-upload coordinate instead of re-scanning foreground-trimmed audio.
        let (piece_pcm, local_commit_end) = if provider == DictationProvider::Local {
            match precomputed_cut_abs {
                Some(Some(cut_abs)) if cut_abs > committed_start_bytes => {
                    if window_pcm.len() < MIN_SPEECH_BYTES {
                        // Owner-voice filter dropped this non-owner piece: advance the commit
                        // watermark past the dropped segment while keeping the owner's previous
                        // provisional audio intact for context if the owner speaks again.
                        let mut inner = self.lock();
                        return Ok(inner.partials.record_context_piece(
                            owner,
                            upload_id,
                            generation,
                            committed_start_bytes,
                            cut_abs,
                            total_bytes,
                            0,
                            false,
                            &[],
                            "",
                            &[],
                            true,
                            &language.label(),
                            format_local_transcript,
                        ));
                    }
                    (window_pcm, Some(cut_abs))
                }
                Some(_) => {
                    if window_pcm.len() >= streaming::OPEN_PREVIEW_MIN_BYTES {
                        let tail_start = window_pcm
                            .len()
                            .saturating_sub(streaming::OPEN_PREVIEW_MAX_BYTES)
                            & !1;
                        (window_pcm[tail_start..].to_vec(), None)
                    } else {
                        let mut inner = self.lock();
                        return Ok(inner.partials.mark_scanned(
                            owner,
                            upload_id,
                            generation,
                            total_bytes,
                            &language.label(),
                        ));
                    }
                }
                None => match audio::find_pause_commit_cut(&window_pcm) {
                    Some(cut_rel) if cut_rel >= MIN_SPEECH_BYTES => (
                        window_pcm[..cut_rel].to_vec(),
                        Some(committed_start_bytes + cut_rel as u64),
                    ),
                    _ if window_pcm.len() >= streaming::OPEN_PREVIEW_MIN_BYTES => {
                        let tail_start = window_pcm
                            .len()
                            .saturating_sub(streaming::OPEN_PREVIEW_MAX_BYTES)
                            & !1;
                        (window_pcm[tail_start..].to_vec(), None)
                    }
                    _ => {
                        let mut inner = self.lock();
                        return Ok(inner.partials.mark_scanned(
                            owner,
                            upload_id,
                            generation,
                            total_bytes,
                            &language.label(),
                        ));
                    }
                },
            }
        } else {
            (window_pcm, None)
        };
        if piece_pcm.len() < MIN_SPEECH_BYTES {
            let mut inner = self.lock();
            if let Some(cut_abs) = local_commit_end {
                return Ok(inner.partials.record_context_piece(
                    owner,
                    upload_id,
                    generation,
                    committed_start_bytes,
                    cut_abs,
                    total_bytes,
                    0,
                    false,
                    &[],
                    "",
                    &[],
                    true,
                    &language.label(),
                    format_local_transcript,
                ));
            }
            let mut existing = inner.partials.latest(owner, upload_id, generation);
            if existing.language.is_empty() {
                existing.language = language.label();
            }
            existing.processed_bytes = total_bytes;
            return Ok(existing);
        }
        // For local pieces-with-context, decode `[provisional_pcm + new_piece]` together so the
        // previous piece gets right-hand context and the new piece gets left-hand context.
        let (ctx_bytes, ctx_sliced, stored_new_piece, decode_pcm) =
            if provider == DictationProvider::Local && local_commit_end.is_some() {
                if !prov_ctx.pcm.is_empty() {
                    let mut combined = Vec::with_capacity(prov_ctx.pcm.len() + piece_pcm.len());
                    combined.extend_from_slice(&prov_ctx.pcm);
                    combined.extend_from_slice(&piece_pcm);
                    (prov_ctx.pcm.len(), prov_ctx.sliced, piece_pcm, combined)
                } else {
                    let trimmed = audio::trim_leading_silence_pcm(&piece_pcm, 250).to_vec();
                    (0, false, trimmed.clone(), trimmed)
                }
            } else {
                (0, false, Vec::new(), piece_pcm)
            };
        let was_loaded = if provider == DictationProvider::Local {
            self.model_use.fetch_add(1, Ordering::SeqCst);
            self.local_model_for_choice(use_better).engine.is_loaded()
        } else {
            false
        };
        let local_fallback = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let local_fallback_inner = local_fallback.clone();
        let started = std::time::Instant::now();
        let window_bytes = decode_pcm.len();
        let is_commit_piece = local_commit_end.is_some();
        let service = self.clone();
        let model_language = language.clone();
        let attempt = tokio::task::spawn_blocking(move || {
            if let Some(key) = remote_key {
                match service.services.transcribe_partial_with_hints(
                    provider,
                    &key,
                    &decode_pcm,
                    &model_language,
                    &hints,
                ) {
                    Ok(text) => {
                        return Ok(engine::TimedTranscription {
                            text,
                            language: model_language.label(),
                            words: Vec::new(),
                        });
                    }
                    Err(remote_err)
                        if fallback_error_code(&remote_err).is_some() && service.model_ready() =>
                    {
                        let fallback_use_better = service.select_model_for_press();
                        if !service
                            .local_model_for_choice(fallback_use_better)
                            .engine
                            .supports_fast_partials()
                        {
                            return Err(remote_err);
                        }
                        use_better = fallback_use_better;
                        local_fallback_inner.store(true, Ordering::SeqCst);
                        service.model_use.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(remote_err) => return Err(remote_err),
                }
            }
            if !engine::has_local_speech_pcm(&decode_pcm) {
                return Ok(engine::TimedTranscription {
                    text: String::new(),
                    language: model_language.label(),
                    words: Vec::new(),
                });
            }
            let model = service.local_model_for_choice(use_better);
            let samples = prepare_local_samples(&decode_pcm, !model.is_parakeet());
            if is_commit_piece {
                model
                    .engine
                    .transcribe_context_window(
                        &model.path(&service.dir),
                        &samples,
                        &model_language,
                        &hints,
                    )
                    .map_err(|message| refuse("dictation_transcription_failed", &message, true))
            } else {
                // Open previews discard word timestamps; skip timestamp grouping on that path.
                let heard = model
                    .engine
                    .transcribe_with_hints(
                        &model.path(&service.dir),
                        &samples,
                        &model_language,
                        &hints,
                    )
                    .map_err(|message| refuse("dictation_transcription_failed", &message, true))?;
                Ok(engine::TimedTranscription {
                    text: heard.text,
                    language: heard.language,
                    words: Vec::new(),
                })
            }
        })
        .await;
        let elapsed = started.elapsed();
        let used_local =
            provider == DictationProvider::Local || local_fallback.load(Ordering::SeqCst);
        if used_local {
            self.release_model_when_idle();
        }
        let heard = attempt.map_err(|_| {
            refuse(
                "dictation_transcription_failed",
                "Transcription stopped unexpectedly. Try again.",
                true,
            )
        })??;
        let mut inner = self.lock();
        let is_short_window = window_bytes <= SHORT_PARTIAL_AUDIO_BYTES;
        let is_slow =
            provider == DictationProvider::Local && elapsed >= inner.partial_slow_threshold;
        let mut tripped_host_pause = false;
        // Only repeated slow warm short-window decodes trip the host-wide breaker; a single
        // transient CPU spike or a cold load does not silence live previews for 5 minutes.
        if provider == DictationProvider::Local && was_loaded && is_short_window {
            if is_slow {
                inner.consecutive_slow_short_partials =
                    inner.consecutive_slow_short_partials.saturating_add(1);
                if inner.consecutive_slow_short_partials >= CONSECUTIVE_SLOW_SHORT_PARTIALS_TO_PAUSE
                {
                    inner.partials_slow_until = Some(std::time::Instant::now() + PARTIALS_PAUSE);
                    inner.consecutive_slow_short_partials = 0;
                    tripped_host_pause = true;
                }
            } else {
                inner.consecutive_slow_short_partials = 0;
            }
        }
        if inner
            .uploads
            .meta(owner, upload_id)
            .is_some_and(|(current_gen, _)| current_gen == generation)
        {
            if let Some(new_committed_bytes) = local_commit_end {
                let hypothesis = inner.partials.record_context_piece(
                    owner,
                    upload_id,
                    generation,
                    committed_start_bytes,
                    new_committed_bytes,
                    total_bytes,
                    ctx_bytes,
                    ctx_sliced,
                    &stored_new_piece,
                    &heard.text,
                    &heard.words,
                    false,
                    &heard.language,
                    format_local_transcript,
                );
                if is_slow && (!was_loaded || !is_short_window || tripped_host_pause) {
                    inner.partials.mark_slow(owner, upload_id, generation);
                }
                return Ok(hypothesis);
            }
            if provider == DictationProvider::Local {
                let hypothesis = inner.partials.record_open_preview(
                    owner,
                    upload_id,
                    generation,
                    committed_start_bytes,
                    total_bytes,
                    &heard.text,
                    &heard.language,
                    format_local_transcript,
                );
                let window_audio_duration = Duration::from_millis(
                    (window_bytes as u64).saturating_mul(1000)
                        / (DICTATION_SAMPLE_RATE_HZ as u64 * 2),
                );
                let open_preview_slower_than_realtime = !is_short_window
                    && elapsed >= inner.partial_slow_threshold.max(window_audio_duration);
                if was_loaded && (tripped_host_pause || open_preview_slower_than_realtime) {
                    inner.partials.mark_slow(owner, upload_id, generation);
                }
                return Ok(hypothesis);
            }
            let cleaned = if used_local {
                format_local_transcript(&heard.text)
            } else {
                heard.text
            };
            if cleaned.is_empty() {
                let mut existing = inner.partials.latest(owner, upload_id, generation);
                if !existing.text.is_empty() {
                    if existing.language.is_empty() {
                        existing.language = heard.language;
                    }
                    return Ok(existing);
                }
            }
            let hypothesis = inner.partials.record(
                owner,
                upload_id,
                generation,
                total_bytes,
                &cleaned,
                &heard.language,
            );
            if is_slow {
                inner.partials.mark_slow(owner, upload_id, generation);
            }
            Ok(hypothesis)
        } else {
            let cleaned = if used_local {
                format_local_transcript(&heard.text)
            } else {
                heard.text
            };
            Ok(PartialHypothesis {
                text: cleaned,
                stable_prefix: String::new(),
                language: heard.language,
                processed_bytes: total_bytes,
            })
        }
    }
}

impl DictationService {
    fn prewarm_for_dictation(self: &Arc<Self>, provider: DictationProvider, use_better: bool) {
        if provider == DictationProvider::Local {
            if !self.model_ready() {
                return;
            }
            self.model_use.fetch_add(1, Ordering::SeqCst);
            if use_better {
                // Better model is already loaded for this upload; keep its idle timer fresh.
                self.release_model_when_idle();
                return;
            }
            if !self.small.ready(&self.dir) {
                return;
            }
            let service = self.clone();
            tokio::spawn(async move {
                let warm_service = service.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = warm_service
                        .small
                        .engine
                        .warm(&warm_service.small.path(&warm_service.dir));
                })
                .await;
                service.release_model_when_idle();
            });
            return;
        }
        if !self.services.claim_prewarm(provider) {
            return;
        }
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            service.services.prewarm_now(provider);
        });
    }

    /// Runs after every attempt that can have loaded the model, failed or not.
    fn release_model_when_idle(&self) {
        let latest = self.model_use.fetch_add(1, Ordering::SeqCst) + 1;
        // Both: the person may have changed the model since the last use.
        let engines = [
            Some(&self.small),
            self.better.as_ref().map(|better| &better.model),
        ]
        .map(|model| model.map(|model| model.engine.clone()));
        let model_use = self.model_use.clone();
        let rest = Arc::clone(&self.rest);
        tokio::spawn(async move {
            let unused = || model_use.load(Ordering::SeqCst) == latest;
            if rest.is_over(unused).await {
                for engine in engines.into_iter().flatten() {
                    engine.release();
                }
            }
        });
    }
}

/// Different authenticated users never share a speech credential, even on one kernel.
pub fn vault_key(owner: &str, provider: DictationProvider) -> Option<String> {
    use sha2::{Digest, Sha256};
    let name = match provider {
        DictationProvider::Local => return None,
        DictationProvider::Openai => "openai",
        DictationProvider::Elevenlabs => "elevenlabs",
    };
    let owner = Sha256::digest(owner.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Some(format!("dictation-{owner}-{name}"))
}

fn read_provider_key(
    owner: &str,
    provider: DictationProvider,
    vault: Option<&crate::config::UserCredentialVaultConfig>,
) -> Result<zeroize::Zeroizing<String>, DaemonError> {
    // Only a key saved specifically for dictation is read here; Voice/Talk keys never power dictation.
    let key = vault_key(owner, provider).ok_or_else(|| {
        refuse(
            "dictation_no_key",
            "Add your speech service API key in Settings → Dictation, then try again.",
            false,
        )
    })?;
    read_key(vault, &key)
}

fn provider_label(provider: DictationProvider) -> &'static str {
    match provider {
        DictationProvider::Local => "local",
        DictationProvider::Openai => "openai",
        DictationProvider::Elevenlabs => "elevenlabs",
    }
}

fn error_code_of(error: &DaemonError) -> Option<&str> {
    match error {
        DaemonError::RelayTransport { code, .. } => Some(code.as_str()),
        _ => None,
    }
}

/// Shared list of remote speech-service failures that automatically fall back to a ready
/// on-device model across dictation, live partials, and caller / double-press speech.
pub fn fallback_error_code(error: &DaemonError) -> Option<&'static str> {
    match error_code_of(error) {
        Some("dictation_quota") => Some("dictation_quota"),
        Some("dictation_network") => Some("dictation_network"),
        Some("dictation_bad_key") => Some("dictation_bad_key"),
        Some("dictation_transcription_failed") => Some("dictation_transcription_failed"),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn log_dictation_outcome(
    provider: &str,
    fallback_reason: Option<&str>,
    pcm_bytes: usize,
    duration_ms: u64,
    rms_dbfs: f32,
    elapsed_ms: u64,
    empty: bool,
    error_code: Option<&str>,
) {
    // Metadata only: never log audio, transcript text, or credentials.
    crate::logging::info_with_fields(
        "dictation",
        "transcribe",
        serde_json::json!({
            "provider": provider,
            "auto_selected": false,
            "fallback_reason": fallback_reason,
            "pcm_bytes": pcm_bytes,
            "duration_ms": duration_ms,
            "rms_dbfs": rms_dbfs,
            "elapsed_ms": elapsed_ms,
            "empty": empty,
            "error_code": error_code,
        }),
    );
}

fn read_key(
    vault: Option<&crate::config::UserCredentialVaultConfig>,
    key: &str,
) -> Result<zeroize::Zeroizing<String>, DaemonError> {
    let missing = || {
        refuse(
            "dictation_no_key",
            "Add your speech service API key in Settings → Dictation, then try again.",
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
                    "dictation_vault_locked",
                    "Unlock your kernel's Vault, then try dictation again.",
                    false,
                )
            } else {
                missing()
            }
        })?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(missing)
}

/// Single entry point for local post-decode text cleanup over cumulative raw words.
pub(crate) fn format_local_transcript(raw: &str) -> String {
    spoken_text(raw)
}

/// Drops whisper's non-speech annotations such as `[BLANK_AUDIO]` and `(music)`.
pub fn spoken_text(raw: &str) -> String {
    let mut text = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find(['[', '(']) {
        let closer = if rest.as_bytes()[start] == b'[' {
            ']'
        } else {
            ')'
        };
        match rest[start..].find(closer) {
            Some(end) => {
                text.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            None => break,
        }
    }
    text.push_str(rest);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn audio_refusal(error: AudioError) -> DaemonError {
    match error {
        AudioError::InvalidId => refuse("dictation_audio_invalid", "The recording id is invalid.", false),
        AudioError::InvalidChunk => refuse("dictation_audio_invalid", "The recording chunk is not 16 kHz 16-bit PCM or is too large.", false),
        AudioError::OutOfOrder { held } => refuse("dictation_audio_out_of_order", &format!("The kernel holds {held} bytes of this recording; send the next chunk at that offset."), false),
        AudioError::TooLong => refuse("dictation_audio_too_long", "The recording reached the two-minute limit. Transcribe what was captured or dictate in shorter parts.", false),
        AudioError::Busy => refuse("dictation_busy", "Too many recordings are in progress. Try again in a moment.", true),
        AudioError::Unknown => refuse("dictation_audio_unknown", "The kernel has no recording with this id. Record again.", false),
    }
}

#[cfg(test)]
mod hints_tests;
#[cfg(test)]
mod latency_tests;
#[cfg(test)]
mod live_dictation_tests;
#[cfg(test)]
mod streaming_tests;
