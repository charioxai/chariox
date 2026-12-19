//! Kernel dictation: speech-to-text on the kernel the person is connected to.
//!
//! Recordings arrive as 16 kHz mono PCM and are never stored. The kernel runs
//! the selected model locally or sends a WAV to the selected speech service using the
//! authenticated user’s Vault key. The local model downloads only on first use.
mod audio;
mod catalog;
mod download;
mod engine;
pub mod languages;
mod parakeet;
mod remote;
pub mod streaming;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub(crate) use self::audio::{normalize_speech_pcm, prepare_local_samples};
#[cfg(test)]
pub(crate) use self::audio::{pcm16_to_f32, WHISPER_PAD_SAMPLES};
use self::audio::{AudioError, AudioUploads};
pub(crate) use self::catalog::ModelSpec;
pub(crate) use self::engine::Transcription;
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
    DictationStatus, DICTATION_SAMPLE_RATE_HZ,
};

pub(crate) fn phone_runtime() -> Option<PathBuf> {
    std::env::var_os("CHARIOX_PHONE_STT_RUNTIME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

const RELEASE_MODEL_AFTER: Duration = Duration::from_secs(300);
const MIN_SPEECH_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 3 / 10;
const PARTIAL_SLOW_THRESHOLD: Duration = Duration::from_millis(2500);
const SHORT_PARTIAL_AUDIO_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 3;
/// Maximum recording length (30 s, matching Whisper's encoder window) inspected for single-language
/// remote LID forcing; longer multi-sentence recordings keep all configured languages so later
/// mid-recording switches are not forced to the opening clause's language.
const MAX_REMOTE_LID_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 30;

/// Filters remote-saved language choices down to Parakeet's 25 supported languages for phone calls.
pub(crate) fn parakeet_call_languages(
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
    /// Each person's recognition languages; without an entry, the phone's language.
    recognition: HashMap<String, languages::LanguageChoice>,
}

enum Download {
    Idle,
    Running(Arc<AtomicU64>),
    Failed(String),
}

struct Inner {
    download: Download,
    settings: Settings,
    uploads: AudioUploads,
    partials: StreamingPartialTracker,
    partial_slow_threshold: Duration,
    partials_slow_until: Option<std::time::Instant>,
}

pub struct DictationService {
    dir: PathBuf,
    spec: ModelSpec,
    engine: Arc<dyn SpeechEngine>,
    services: remote::SpeechServices,
    inner: Mutex<Inner>,
    transcribing: Arc<tokio::sync::Semaphore>,
    /// Changes whenever the model is touched, so only the newest idle timer releases it.
    model_use: Arc<AtomicU64>,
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
    pub(crate) fn new(dir: PathBuf) -> Arc<Self> {
        if let Some(runtime) = phone_runtime() {
            return Self::with_parts(
                dir,
                ModelSpec::parakeet(),
                Arc::new(parakeet::Parakeet::new(runtime)),
            );
        }
        Self::with_parts(dir, ModelSpec::pinned(), Arc::new(WhisperEngine::default()))
    }

    pub(crate) fn with_parts(
        dir: PathBuf,
        spec: ModelSpec,
        engine: Arc<dyn SpeechEngine>,
    ) -> Arc<Self> {
        let settings = std::fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Arc::new(Self {
            dir,
            spec,
            engine,
            services: remote::SpeechServices::default(),
            inner: Mutex::new(Inner {
                download: Download::Idle,
                settings,
                uploads: AudioUploads::default(),
                partials: StreamingPartialTracker::default(),
                partial_slow_threshold: PARTIAL_SLOW_THRESHOLD,
                partials_slow_until: None,
            }),
            transcribing: Arc::new(tokio::sync::Semaphore::new(1)),
            model_use: Arc::new(AtomicU64::new(0)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    pub(crate) async fn handle(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
    ) -> Result<DictationResult, DaemonError> {
        self.handle_with_vault(owner, command, None).await
    }

    #[cfg(test)]
    pub(crate) async fn handle_with_vault(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
        vault: Option<crate::config::UserCredentialVaultConfig>,
    ) -> Result<DictationResult, DaemonError> {
        self.handle_with_provider(owner, command, vault, self.selected_service())
            .await
    }

    pub(crate) async fn handle_with_provider(
        self: &Arc<Self>,
        owner: &str,
        command: DictationCommand,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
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
            DictationCommand::SetService { service } => self.set_service(owner, service),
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
                    match inner.uploads.append(owner, &upload_id, offset, &pcm_base64) {
                        Ok(received) => {
                            if offset == 0 {
                                inner.partials.clear(owner, &upload_id);
                            }
                            received
                        }
                        Err(error) => {
                            if error == AudioError::TooLong {
                                inner.partials.clear(owner, &upload_id);
                            }
                            return Err(audio_refusal(error));
                        }
                    }
                };
                if offset == 0 {
                    self.prewarm_for_dictation(provider);
                }
                Ok(DictationResult::AudioAccepted {
                    upload_id,
                    received_bytes,
                })
            }
            DictationCommand::TranscribePartial { upload_id, .. } => {
                let partial = self
                    .transcribe_partial_with_provider(owner, &upload_id, vault.clone(), provider)
                    .await?;
                Ok(DictationResult::PartialTranscript {
                    text: partial.text,
                    stable_prefix: partial.stable_prefix,
                    language: partial.language,
                    processed_bytes: partial.processed_bytes,
                })
            }
            DictationCommand::Transcribe { upload_id, .. } => {
                self.transcribe_with_provider(owner, &upload_id, vault.clone(), provider)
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

    pub(crate) fn selected_service(&self) -> DictationProvider {
        self.lock().settings.service
    }

    pub(crate) fn model_path(&self) -> PathBuf {
        self.spec.path(&self.dir)
    }

    pub(crate) fn uses_parakeet(&self) -> bool {
        self.spec.id == parakeet::ID
    }

    #[cfg(test)]
    pub(crate) fn set_partial_slow_threshold(&self, threshold: Duration) {
        self.lock().partial_slow_threshold = threshold;
    }

    pub(crate) fn warm_for_call(&self) {
        if self.model_ready() {
            self.model_use.fetch_add(1, Ordering::SeqCst);
            if let Err(error) = self.engine.warm(&self.model_path()) {
                tracing::warn!(%error, "could not preload the speech model");
            }
            self.release_model_when_idle();
        }
    }

    pub(crate) async fn recognize_caller(
        self: &Arc<Self>,
        kernel: &tokio::runtime::Handle,
        samples: Vec<f32>,
        languages: languages::RecognitionLanguages,
    ) -> Result<Transcription, DaemonError> {
        if !self.model_ready() {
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
                let heard = service
                    .engine
                    .transcribe(&service.model_path(), &samples, &languages);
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

    pub(crate) fn model_ready(&self) -> bool {
        if self.uses_parakeet() {
            return parakeet::ready(&self.model_path());
        }
        std::fs::metadata(self.spec.path(&self.dir))
            .is_ok_and(|meta| meta.len() == self.spec.size_bytes)
    }

    fn status(&self, owner: &str) -> DictationStatus {
        let inner = self.lock();
        let model = if self.model_ready() {
            DictationModelState::Ready
        } else {
            match &inner.download {
                Download::Running(received) => DictationModelState::Downloading {
                    received_bytes: received.load(Ordering::Relaxed),
                    total_bytes: self.spec.size_bytes,
                },
                Download::Failed(reason) => DictationModelState::Failed {
                    reason: reason.clone(),
                },
                Download::Idle => DictationModelState::NotDownloaded,
            }
        };
        DictationStatus {
            configured: inner.settings.configured.unwrap_or_else(|| {
                inner.settings.service != DictationProvider::Local || self.model_ready()
            }),
            key_state: if inner.settings.service == DictationProvider::Local {
                DictationKeyState::NotRequired
            } else {
                DictationKeyState::Locked
            },
            service: inner.settings.service,
            vault_key: vault_key(owner, inner.settings.service),
            model_id: self.spec.id.clone(),
            model_size_bytes: self.spec.size_bytes,
            model,
            languages: match inner.settings.recognition.get(owner) {
                Some(choice) => choice.languages.clone(),
                None => vec![languages::phone_language()],
            },
            auto_detect: inner
                .settings
                .recognition
                .get(owner)
                .is_some_and(|choice| choice.auto_detect),
            languages_chosen: inner.settings.recognition.contains_key(owner),
        }
    }

    fn start_download(self: &Arc<Self>, owner: &str) -> DictationStatus {
        let received = Arc::new(AtomicU64::new(0));
        {
            let mut inner = self.lock();
            if self.model_ready() || matches!(inner.download, Download::Running(_)) {
                drop(inner);
                return self.status(owner);
            }
            inner.download = Download::Running(received.clone());
        }
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let outcome = download::download_model(&service.spec, &service.dir, &received);
            service.lock().download = match outcome {
                Ok(()) => Download::Idle,
                Err(reason) => Download::Failed(reason),
            };
        });
        self.status(owner)
    }

    fn set_languages(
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
    ) -> Result<DictationResult, DaemonError> {
        {
            let mut inner = self.lock();
            let mut next = inner.settings.clone();
            next.service = service;
            next.configured = Some(true);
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
            .map_err(|_| refuse("dictation_settings_failed", "Cannot save the dictation settings. Check the kernel's disk space and permissions, then try again.", true))
    }

    #[cfg(test)]
    async fn transcribe(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
    ) -> Result<DictationResult, DaemonError> {
        self.transcribe_with_provider(owner, upload_id, vault, self.selected_service())
            .await
    }

    async fn transcribe_with_provider(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
    ) -> Result<DictationResult, DaemonError> {
        if self.selected_service() != provider {
            return Err(refuse("dictation_service_changed", "The dictation service changed while waiting for the Vault. Record again with the selected service.", true));
        }

        if provider == DictationProvider::Local && !self.model_ready() {
            return Err(refuse(
                "dictation_model_missing",
                "The speech model is not downloaded. Download it, then dictate again.",
                false,
            ));
        }
        let (pcm, language) = {
            let mut inner = self.lock();
            inner.partials.clear(owner, upload_id);
            (
                inner
                    .uploads
                    .take(owner, upload_id)
                    .map_err(audio_refusal)?,
                languages::RecognitionLanguages::of(inner.settings.recognition.get(owner)),
            )
        };
        if pcm.len() < MIN_SPEECH_BYTES {
            return Ok(DictationResult::Transcript {
                text: String::new(),
                language: language.label(),
            });
        }
        let _permit = self.transcribing.acquire().await.map_err(|_| {
            refuse(
                "dictation_busy",
                "Dictation is shutting down. Try again.",
                true,
            )
        })?;
        if provider == DictationProvider::Local {
            self.model_use.fetch_add(1, Ordering::SeqCst);
        }
        let service = self.clone();
        let owner_owned = owner.to_owned();
        let attempt = tokio::task::spawn_blocking(move || {
            if provider == DictationProvider::Local {
                if !engine::has_local_speech_pcm(&pcm) {
                    return Ok(Transcription {
                        text: String::new(),
                        language: language.label(),
                    });
                }
                let samples = prepare_local_samples(&pcm, !service.uses_parakeet());
                return service
                    .engine
                    .transcribe(&service.spec.path(&service.dir), &samples, &language)
                    .map_err(|message| refuse("dictation_transcription_failed", &message, true));
            }
            let key = read_provider_key(&owner_owned, provider, vault.as_ref())?;
            let remote_languages = service.resolve_remote_languages(&pcm, &language);
            let text = service
                .services
                .transcribe(provider, &key, &pcm, &remote_languages)?;
            Ok(Transcription {
                text,
                language: remote_languages.label(),
            })
        })
        .await;
        if provider == DictationProvider::Local {
            self.release_model_when_idle();
        }
        let heard = attempt.map_err(|_| {
            refuse(
                "dictation_transcription_failed",
                "Transcription stopped unexpectedly. Try again.",
                true,
            )
        })??;
        Ok(DictationResult::Transcript {
            text: if provider == DictationProvider::Local {
                spoken_text(&heard.text)
            } else {
                heard.text
            },
            language: heard.language,
        })
    }

    /// Runs a bounded streaming partial transcription on the current upload snapshot
    /// without consuming the upload buffer.
    pub async fn transcribe_partial(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
    ) -> Result<PartialHypothesis, DaemonError> {
        self.transcribe_partial_with_provider(owner, upload_id, None, self.selected_service())
            .await
    }

    async fn transcribe_partial_with_provider(
        self: &Arc<Self>,
        owner: &str,
        upload_id: &str,
        vault: Option<crate::config::UserCredentialVaultConfig>,
        provider: DictationProvider,
    ) -> Result<PartialHypothesis, DaemonError> {
        let remote_key = if provider == DictationProvider::Local {
            if !self.model_ready() {
                return Err(refuse(
                    "dictation_model_missing",
                    "The speech model is not downloaded. Download it, then dictate again.",
                    false,
                ));
            }
            if !self.engine.supports_fast_partials() {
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
            let (generation, total_bytes) = inner
                .uploads
                .meta(owner, upload_id)
                .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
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
                total_bytes as u64,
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
        let (generation, total_bytes, window_pcm, language) = {
            let mut inner = self.lock();
            let (generation, total_bytes) = inner
                .uploads
                .meta(owner, upload_id)
                .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
            let language =
                languages::RecognitionLanguages::of(inner.settings.recognition.get(owner));
            if let Some(mut hypothesis) = inner.partials.cached_if_fresh_with_delta(
                owner,
                upload_id,
                generation,
                total_bytes as u64,
                min_delta,
            ) {
                if hypothesis.language.is_empty() {
                    hypothesis.language = language.label();
                }
                return Ok(hypothesis);
            }
            let (snap_gen, snap_total, window_pcm) = inner
                .uploads
                .snapshot_window(owner, upload_id, PARTIAL_WINDOW_BYTES)
                .ok_or_else(|| audio_refusal(AudioError::Unknown))?;
            (snap_gen, snap_total as u64, window_pcm, language)
        };
        let was_loaded = provider == DictationProvider::Local && self.engine.is_loaded();
        let started = std::time::Instant::now();
        let window_bytes = window_pcm.len();
        if provider == DictationProvider::Local {
            self.model_use.fetch_add(1, Ordering::SeqCst);
        }
        let service = self.clone();
        let model_language = language.clone();
        let attempt = tokio::task::spawn_blocking(move || {
            if let Some(key) = remote_key {
                let remote_languages =
                    service.resolve_remote_languages(&window_pcm, &model_language);
                let text = service.services.transcribe_partial(
                    provider,
                    &key,
                    &window_pcm,
                    &remote_languages,
                )?;
                return Ok(Transcription {
                    text,
                    language: remote_languages.label(),
                });
            }
            if !engine::has_local_speech_pcm(&window_pcm) {
                return Ok(Transcription {
                    text: String::new(),
                    language: model_language.label(),
                });
            }
            let samples = prepare_local_samples(&window_pcm, false);
            service
                .engine
                .transcribe(&service.spec.path(&service.dir), &samples, &model_language)
                .map_err(|message| refuse("dictation_transcription_failed", &message, true))
        })
        .await;
        let elapsed = started.elapsed();
        if provider == DictationProvider::Local {
            self.release_model_when_idle();
        }
        let heard = attempt.map_err(|_| {
            refuse(
                "dictation_transcription_failed",
                "Transcription stopped unexpectedly. Try again.",
                true,
            )
        })??;
        let cleaned = if provider == DictationProvider::Local {
            spoken_text(&heard.text)
        } else {
            heard.text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let mut inner = self.lock();
        let is_slow =
            provider == DictationProvider::Local && elapsed >= inner.partial_slow_threshold;
        // Only a slow warm decode trips the host-wide breaker; a cold load pauses only this upload.
        if is_slow && was_loaded && window_bytes <= SHORT_PARTIAL_AUDIO_BYTES {
            inner.partials_slow_until = Some(std::time::Instant::now() + RELEASE_MODEL_AFTER);
        }
        if inner
            .uploads
            .meta(owner, upload_id)
            .is_some_and(|(current_gen, _)| current_gen == generation)
        {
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
    /// When the person configured 2+ specific languages and local Whisper is ready, checks whether
    /// every pause-separated clause shares one language. Monolingual recordings force that exact
    /// ISO code on OpenAI/ElevenLabs; mixed-language (code-switched) recordings keep all configured
    /// languages so remote services transcribe every switch verbatim.
    fn resolve_remote_languages(
        &self,
        pcm: &[u8],
        languages: &languages::RecognitionLanguages,
    ) -> languages::RecognitionLanguages {
        if let languages::RecognitionLanguages::Only(candidates) = languages {
            if candidates.len() >= 2
                && pcm.len() <= MAX_REMOTE_LID_BYTES
                && self.model_ready()
                && !self.uses_parakeet()
            {
                let aligned = &pcm[..pcm.len() & !1];
                if engine::has_local_speech_pcm(aligned) {
                    let samples = prepare_local_samples(aligned, false);
                    let spans = audio::split_pause_segments(&samples);
                    let model_path = self.spec.path(&self.dir);
                    self.model_use.fetch_add(1, Ordering::SeqCst);
                    let detected = detect_uniform_language(&spans, |start, end| {
                        if start == 0 && end == samples.len() {
                            self.engine
                                .detect_language(&model_path, &samples, candidates)
                        } else {
                            let padded = audio::pad_segment_silence(
                                &samples[start..end],
                                audio::WHISPER_PAD_SAMPLES,
                            );
                            self.engine
                                .detect_language(&model_path, &padded, candidates)
                        }
                    });
                    self.release_model_when_idle();
                    if let Some(detected) = detected {
                        return languages::RecognitionLanguages::Only(vec![detected]);
                    }
                }
            }
        }
        languages.clone()
    }

    fn prewarm_for_dictation(self: &Arc<Self>, provider: DictationProvider) {
        if provider == DictationProvider::Local {
            if !self.model_ready() {
                return;
            }
            self.model_use.fetch_add(1, Ordering::SeqCst);
            let service = self.clone();
            tokio::spawn(async move {
                let warm_service = service.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = warm_service
                        .engine
                        .warm(&warm_service.spec.path(&warm_service.dir));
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
        let engine = self.engine.clone();
        let model_use = self.model_use.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RELEASE_MODEL_AFTER).await;
            if model_use.load(Ordering::SeqCst) == latest {
                engine.release();
            }
        });
    }
}

/// Returns `Some(lang)` only when every pause-separated span detects the same language;
/// returns `None` as soon as two spans disagree (indicating mid-utterance code-switching).
fn detect_uniform_language<F>(spans: &[(usize, usize)], mut detect: F) -> Option<String>
where
    F: FnMut(usize, usize) -> Option<String>,
{
    let mut uniform: Option<String> = None;
    for &(start, end) in spans {
        let lang = detect(start, end)?;
        match &uniform {
            None => uniform = Some(lang),
            Some(first) if *first == lang => {}
            Some(_) => return None,
        }
    }
    uniform
}

/// Different authenticated users never share a speech credential, even on one kernel.
fn vault_key(owner: &str, provider: DictationProvider) -> Option<String> {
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

/// Reads an owner-scoped remote speech key, falling back to the owner's shared Voice Vault key
/// when no dedicated dictation key is stored. Shared by Status, live partials, and final Stop.
fn read_provider_key(
    owner: &str,
    provider: DictationProvider,
    vault: Option<&crate::config::UserCredentialVaultConfig>,
) -> Result<zeroize::Zeroizing<String>, DaemonError> {
    let primary = vault_key(owner, provider).ok_or_else(|| {
        refuse(
            "dictation_no_key",
            "Add your speech service API key in Settings → Dictation, then try again.",
            false,
        )
    })?;
    match read_key(vault, &primary) {
        Ok(secret) => Ok(secret),
        Err(error)
            if matches!(
                &error,
                DaemonError::RelayTransport { code, .. } if code == "dictation_vault_locked"
            ) =>
        {
            Err(error)
        }
        Err(primary_err) => {
            let voice_provider = match provider {
                DictationProvider::Openai => crate::voice::VoiceProvider::Openai,
                DictationProvider::Elevenlabs => crate::voice::VoiceProvider::Elevenlabs,
                DictationProvider::Local => return Err(primary_err),
            };
            if let Some(shared) = crate::voice::vault_key(owner, voice_provider) {
                read_key(vault, &shared)
            } else {
                Err(primary_err)
            }
        }
    }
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

/// Drops whisper's non-speech annotations such as `[BLANK_AUDIO]` and `(music)`.
pub(crate) fn spoken_text(raw: &str) -> String {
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
        AudioError::TooLong => refuse("dictation_audio_too_long", "The recording is longer than two minutes. Dictate in shorter parts.", false),
        AudioError::Busy => refuse("dictation_busy", "Too many recordings are in progress. Try again in a moment.", true),
        AudioError::Unknown => refuse("dictation_audio_unknown", "The kernel has no recording with this id. Record again.", false),
    }
}

#[cfg(test)]
mod latency_tests;
#[cfg(test)]
mod live_dictation_tests;
#[cfg(test)]
mod streaming_tests;
#[cfg(test)]
mod tests;
