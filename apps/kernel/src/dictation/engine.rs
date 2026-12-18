//! whisper.cpp behind a small trait so the service can be tested without a model.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use super::languages::RecognitionLanguages;

pub(crate) struct Transcription {
    pub text: String,
    pub language: String,
}

pub(crate) trait SpeechEngine: Send + Sync {
    /// Pre-loads the model into memory before final transcription starts.
    fn warm(&self, _model: &Path) -> Result<(), String> {
        Ok(())
    }

    /// Whether streaming partials finish fast enough not to stall final transcription on Stop.
    fn supports_fast_partials(&self) -> bool {
        true
    }

    /// Whether the model or worker is already warm in memory (a cold load must not trip the
    /// host-wide slow-partial circuit breaker).
    fn is_loaded(&self) -> bool {
        true
    }
    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String>;
    /// Frees the loaded model; the caller decides when the engine has been idle long enough.
    fn release(&self);
}

struct Loaded {
    model: PathBuf,
    context: Arc<WhisperContext>,
}

#[derive(Default)]
pub(crate) struct WhisperEngine {
    loaded: Mutex<Option<Loaded>>,
}

impl WhisperEngine {
    fn context(&self, model: &Path) -> Result<Arc<WhisperContext>, String> {
        let mut loaded = self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current) = loaded.as_ref().filter(|current| current.model == model) {
            return Ok(current.context.clone());
        }
        let path = model.to_str().ok_or("the model path is not valid UTF-8")?;
        let context = Arc::new(
            WhisperContext::new_with_params(path, WhisperContextParameters::default())
                .map_err(|error| format!("cannot load the speech model: {error}"))?,
        );
        *loaded = Some(Loaded {
            model: model.to_path_buf(),
            context: context.clone(),
        });
        Ok(context)
    }
}

impl SpeechEngine for WhisperEngine {
    fn warm(&self, model: &Path) -> Result<(), String> {
        self.context(model).map(|_| ())
    }

    fn supports_fast_partials(&self) -> bool {
        // On ARM64 Linux phones, Whisper base takes ~5 s per 30 s mel pass regardless of
        // utterance length, so live partials hold the single decode permit across Stop.
        !cfg!(all(target_os = "linux", target_arch = "aarch64"))
    }

    fn is_loaded(&self) -> bool {
        self.loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String> {
        let context = self.context(model)?;
        let mut state = context
            .create_state()
            .map_err(|error| format!("cannot start the speech model: {error}"))?;
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().min(4));
        let language = match languages {
            RecognitionLanguages::Auto => None,
            RecognitionLanguages::Only(candidates) => Some(match languages.forced() {
                Some(forced) => forced.to_string(),
                None => most_likely(&mut state, samples, candidates, threads)?,
            }),
        };
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(language.as_deref());
        params.set_n_threads(threads as i32);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_no_context(true);
        // Keep timestamp tokens enabled so whisper.cpp advances its 30 s seek window accurately
        // after inter-sentence pauses instead of skipping mid-recording audio on >30 s dictations.
        params.set_no_timestamps(false);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        state
            .full(params, samples)
            .map_err(|error| format!("transcription failed: {error}"))?;
        let mut text = String::new();
        for index in 0..state.full_n_segments() {
            if let Some(segment) = state.get_segment(index) {
                text.push_str(
                    &segment
                        .to_str_lossy()
                        .map_err(|error| format!("transcription failed: {error}"))?,
                );
            }
        }
        let detected = whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or("en");
        Ok(Transcription {
            text,
            language: language.as_deref().unwrap_or(detected).to_string(),
        })
    }

    fn release(&self) {
        *self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// The person's language Whisper finds most likely in `samples`, among their languages only.
fn most_likely(
    state: &mut WhisperState,
    samples: &[f32],
    candidates: &[String],
    threads: usize,
) -> Result<String, String> {
    state
        .pcm_to_mel(samples, threads)
        .map_err(|error| format!("language detection failed: {error}"))?;
    let (_, probabilities) = state
        .lang_detect(0, threads)
        .map_err(|error| format!("language detection failed: {error}"))?;
    candidates
        .iter()
        .max_by(|a, b| {
            let p = |code: &str| {
                whisper_rs::get_lang_id(code)
                    .and_then(|id| probabilities.get(id as usize).copied())
                    .unwrap_or(0.0)
            };
            p(a).total_cmp(&p(b))
        })
        .cloned()
        .ok_or_else(|| "no language to detect among".to_string())
}

pub(crate) fn is_language_code(code: &str) -> bool {
    whisper_rs::get_lang_id(code).is_some()
}
