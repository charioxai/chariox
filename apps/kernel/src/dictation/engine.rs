// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! whisper.cpp behind a small trait so the service can be tested without a model.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use super::languages::RecognitionLanguages;
use crate::phone_cores::SpeechCores;

extern "C" {
    fn speech_processor_name() -> *const std::ffi::c_char;
}

/// Which build of the speech library's processor part this computer runs (`speech/speech-processors.c`):
/// "plain" runs everywhere, the others are faster. A kernel whose library was compiled without
/// `.cargo/config.toml`, for the build computer's processor only, does not link.
pub(super) fn speech_processor() -> &'static str {
    // SAFETY: no arguments; returns a pointer to one of a few constant strings.
    unsafe { std::ffi::CStr::from_ptr(speech_processor_name()) }
        .to_str()
        .unwrap_or("unknown")
}

/// Whisper segments at or above this no-speech probability are dropped as silence hallucinations.
const WHISPER_NO_SPEECH_PROB_THRESHOLD: f32 = 0.6;
/// Local Whisper silence gate (-46 dBFS RMS / -40 dBFS peak) so quiet room noise is not decoded
/// into phantom words.
const WHISPER_SILENCE_RMS_THRESHOLD: f32 = 0.005_012; // -46.0 dBFS
const WHISPER_SILENCE_PEAK_THRESHOLD: f32 = 0.01; // -40.0 dBFS
/// Pre-AGC silence floor (-50 dBFS RMS / -46 dBFS peak) so -55 dBFS room hiss is short-circuited
/// before +18 dB AGC while quiet -48 dBFS phone mic speech (peak >= -46 dBFS) still gets lifted.
const PRE_AGC_SILENCE_RMS_THRESHOLD: f32 = 0.003_162; // -50.0 dBFS
const PRE_AGC_SILENCE_PEAK_THRESHOLD: f32 = 0.005_012; // -46.0 dBFS
const WHISPER_FRAME_SAMPLES: usize = crate::local::DICTATION_SAMPLE_RATE_HZ as usize / 50; // 20 ms

/// Returns true when at least one 20 ms frame exceeds the local silence floor.
pub(super) fn has_whisper_speech(samples: &[f32]) -> bool {
    if samples.is_empty() {
        return false;
    }
    for frame in samples.chunks(WHISPER_FRAME_SAMPLES) {
        let mut sum_sq = 0.0_f64;
        let mut peak = 0.0_f32;
        for &sample in frame {
            let abs = sample.abs();
            if abs > peak {
                peak = abs;
            }
            sum_sq += f64::from(sample) * f64::from(sample);
        }
        let rms = (sum_sq / frame.len() as f64).sqrt() as f32;
        if rms >= WHISPER_SILENCE_RMS_THRESHOLD || peak >= WHISPER_SILENCE_PEAK_THRESHOLD {
            return true;
        }
    }
    false
}

/// Checks raw 16 kHz mono s16le PCM against the local silence floor before AGC amplification.
pub(super) fn has_local_speech_pcm(pcm: &[u8]) -> bool {
    let samples = pcm.as_chunks::<2>().0;
    if samples.is_empty() {
        return false;
    }
    for frame in samples.chunks(WHISPER_FRAME_SAMPLES) {
        let mut sum_sq = 0.0_f64;
        let mut peak = 0_u16;
        for pair in frame {
            let sample = i16::from_le_bytes(*pair);
            let abs = sample.unsigned_abs();
            if abs > peak {
                peak = abs;
            }
            let s = f64::from(sample);
            sum_sq += s * s;
        }
        let rms = ((sum_sq / frame.len() as f64).sqrt() / 32768.0) as f32;
        let peak_f = f32::from(peak) / 32768.0;
        if rms >= PRE_AGC_SILENCE_RMS_THRESHOLD || peak_f >= PRE_AGC_SILENCE_PEAK_THRESHOLD {
            return true;
        }
    }
    false
}

/// Returns true when a Whisper segment's no-speech probability is below the hallucination cutoff.
pub(super) fn should_keep_whisper_segment(no_speech_prob: f32) -> bool {
    no_speech_prob < WHISPER_NO_SPEECH_PROB_THRESHOLD
}

pub(crate) struct Transcription {
    pub text: String,
    pub language: String,
}

pub(crate) trait SpeechEngine: Send + Sync {
    fn warm(&self, _model: &Path) -> Result<(), String> {
        Ok(())
    }

    /// Ends a load that has begun; whoever waits for it gets an error.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn stop_loading(&self) {}

    /// Whether streaming partials finish fast enough not to stall final transcription on Stop.
    fn supports_fast_partials(&self) -> bool {
        true
    }

    /// Whether the model or worker is already warm in memory (a cold load must not trip the
    /// host-wide slow-partial circuit breaker).
    fn is_loaded(&self) -> bool {
        true
    }

    /// Picks the most likely language among `candidates` when this engine supports fast local
    /// language identification; returns `None` when unsupported (e.g. Parakeet).
    fn detect_language(
        &self,
        _model: &Path,
        _samples: &[f32],
        _candidates: &[String],
    ) -> Option<String> {
        None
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
    cores: SpeechCores,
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
        let _held = self.cores.hold_this_thread();
        let path = model.to_str().ok_or("the model path is not valid UTF-8")?;
        tracing::info!(processor = speech_processor(), "loading the speech model");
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

    fn detect_language(
        &self,
        model: &Path,
        samples: &[f32],
        candidates: &[String],
    ) -> Option<String> {
        if candidates.is_empty() || !has_whisper_speech(samples) {
            return None;
        }
        let context = self.context(model).ok()?;
        let _held = self.cores.hold_this_thread();
        let mut state = context.create_state().ok()?;
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().min(4));
        most_likely(&mut state, samples, candidates, threads).ok()
    }

    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String> {
        if !has_whisper_speech(samples) {
            return Ok(Transcription {
                text: String::new(),
                language: languages.label(),
            });
        }
        let context = self.context(model)?;
        let _held = self.cores.hold_this_thread();
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().min(4));
        match whisper_pass_strategy(samples, languages, self.cores.are_few()) {
            WhisperPassStrategy::MultilangSpans(spans) => {
                // Fresh WhisperState per LID/decode call: reusing a single state across
                // short-span `pcm_to_mel` + `lang_detect` and a subsequent `full` decode can
                // leak stale mel/no-speech state in whisper.cpp and drop the next span.
                let mut ctx = context.as_ref();
                transcribe_multilang_spans(
                    &mut ctx,
                    samples,
                    &spans,
                    |ctx, span| {
                        let mut lid_state = ctx
                            .create_state()
                            .map_err(|error| format!("cannot start the speech model: {error}"))?;
                        let padded = super::audio::pad_segment_silence(
                            span,
                            super::audio::WHISPER_PAD_SAMPLES,
                        );
                        detect_whisper_span_language(&mut lid_state, &padded, languages, threads)
                    },
                    |ctx, span, lang| {
                        let mut decode_state = ctx
                            .create_state()
                            .map_err(|error| format!("cannot start the speech model: {error}"))?;
                        if span.len() == samples.len() {
                            transcribe_whisper_span(&mut decode_state, span, Some(lang), threads)
                        } else {
                            let padded = super::audio::pad_segment_silence(
                                span,
                                super::audio::WHISPER_PAD_SAMPLES,
                            );
                            transcribe_whisper_span(&mut decode_state, &padded, Some(lang), threads)
                        }
                    },
                )
            }
            WhisperPassStrategy::DetectAmongCandidates => {
                let RecognitionLanguages::Only(candidates) = languages else {
                    unreachable!("DetectAmongCandidates only returned for Only(2+)");
                };
                let mut lid_state = context
                    .create_state()
                    .map_err(|error| format!("cannot start the speech model: {error}"))?;
                let language = most_likely(&mut lid_state, samples, candidates, threads)?;
                let mut decode_state = context
                    .create_state()
                    .map_err(|error| format!("cannot start the speech model: {error}"))?;
                transcribe_whisper_span(&mut decode_state, samples, Some(&language), threads)
            }
            WhisperPassStrategy::SinglePass(language) => {
                let mut decode_state = context
                    .create_state()
                    .map_err(|error| format!("cannot start the speech model: {error}"))?;
                transcribe_whisper_span(&mut decode_state, samples, language.as_deref(), threads)
            }
        }
    }

    fn release(&self) {
        *self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// How many Whisper encoder passes to run for one utterance. On phone small cores (`few_cores`),
/// each extra 30 s encoder pass adds ~12.5 s of wall-clock latency, so bilingual/auto utterances
/// run a single `state.full(language = None)` pass instead of per-span language-detection passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WhisperPassStrategy {
    MultilangSpans(Vec<(usize, usize)>),
    DetectAmongCandidates,
    SinglePass(Option<String>),
}

pub(super) fn whisper_pass_strategy(
    samples: &[f32],
    languages: &RecognitionLanguages,
    few_cores: bool,
) -> WhisperPassStrategy {
    if let Some(forced) = languages.forced() {
        return WhisperPassStrategy::SinglePass(Some(forced.to_owned()));
    }
    if few_cores {
        return WhisperPassStrategy::SinglePass(None);
    }
    let spans = super::audio::split_pause_segments(samples);
    if spans.len() > 1 {
        return WhisperPassStrategy::MultilangSpans(spans);
    }
    match languages {
        RecognitionLanguages::Auto => WhisperPassStrategy::SinglePass(None),
        RecognitionLanguages::Only(_) => WhisperPassStrategy::DetectAmongCandidates,
    }
}

/// Detects per-span languages, merges consecutive same-language spans so monolingual recordings
/// decode whole-utterance in one pass, and decodes each language run separately when code-switching
/// occurs.
pub(super) fn transcribe_multilang_spans<C, D, T>(
    ctx: &mut C,
    samples: &[f32],
    spans: &[(usize, usize)],
    mut detect_lang: D,
    mut decode_run: T,
) -> Result<Transcription, String>
where
    D: FnMut(&mut C, &[f32]) -> Result<String, String>,
    T: FnMut(&mut C, &[f32], &str) -> Result<Transcription, String>,
{
    let mut span_langs = Vec::with_capacity(spans.len());
    for &(start, end) in spans {
        span_langs.push(detect_lang(ctx, &samples[start..end])?);
    }
    let runs = super::audio::merge_same_language_spans(spans, &span_langs);
    if runs.len() <= 1 {
        let lang = runs.first().map(|r| r.2.as_str()).unwrap_or("en");
        return decode_run(ctx, samples, lang);
    }
    let mut parts = Vec::with_capacity(runs.len());
    let mut primary_lang = String::new();
    let mut longest_samples = 0usize;
    for (start, end, lang) in runs {
        let slice = &samples[start..end];
        if !has_whisper_speech(slice) {
            continue;
        }
        let heard = decode_run(ctx, slice, &lang)?;
        let trimmed = heard.text.trim();
        if !trimmed.is_empty() {
            if slice.len() > longest_samples {
                longest_samples = slice.len();
                primary_lang = if heard.language.is_empty() {
                    lang
                } else {
                    heard.language
                };
            }
            parts.push(trimmed.to_string());
        }
    }
    Ok(Transcription {
        text: parts.join(" "),
        language: primary_lang,
    })
}

fn detect_whisper_span_language(
    state: &mut WhisperState,
    samples: &[f32],
    languages: &RecognitionLanguages,
    threads: usize,
) -> Result<String, String> {
    match languages {
        RecognitionLanguages::Only(candidates) => most_likely(state, samples, candidates, threads),
        RecognitionLanguages::Auto => {
            state
                .pcm_to_mel(samples, threads)
                .map_err(|error| format!("language detection failed: {error}"))?;
            let (lang_id, _) = state
                .lang_detect(0, threads)
                .map_err(|error| format!("language detection failed: {error}"))?;
            Ok(whisper_rs::get_lang_str(lang_id)
                .unwrap_or("en")
                .to_string())
        }
    }
}

fn transcribe_whisper_span(
    state: &mut WhisperState,
    samples: &[f32],
    language: Option<&str>,
    threads: usize,
) -> Result<Transcription, String> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(language);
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
            if !should_keep_whisper_segment(segment.no_speech_probability()) {
                continue;
            }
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
        language: language.unwrap_or(detected).to_string(),
    })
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
