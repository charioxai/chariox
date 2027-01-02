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
pub fn speech_processor() -> &'static str {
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
/// Minimum Whisper encoder context (192 × 20 ms = 3.84 s) so very short clips keep clean acoustic context.
const WHISPER_MIN_AUDIO_CTX: i32 = 192;
/// Trailing silence margin added beyond trimmed speech (96 × 20 ms = 1.92 s) before rounding up.
const WHISPER_AUDIO_CTX_MARGIN_FRAMES: usize = 96;
/// Alignment quantum for dynamic Whisper encoder context (64 × 20 ms = 1.28 s).
const WHISPER_AUDIO_CTX_QUANTUM: i32 = 64;
/// Language detection only needs up to 5.12 s (256 × 20 ms) of speech from the first spoken word.
const WHISPER_LID_MAX_AUDIO_CTX: i32 = 256;
/// Minimal 100 ms silence slice used to prime `state->exp_n_audio_ctx` in `whisper_full_with_state`
/// before `lang_detect` without running an encoder pass (`duration_ms = 100` hits `seek + delta_min >= seek_end`).
const WHISPER_PRIME_SILENCE_SAMPLES: usize = crate::local::DICTATION_SAMPLE_RATE_HZ as usize / 10;

fn is_whisper_speech_frame(frame: &[f32]) -> bool {
    if frame.is_empty() {
        return false;
    }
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
    rms >= WHISPER_SILENCE_RMS_THRESHOLD || peak >= WHISPER_SILENCE_PEAK_THRESHOLD
}

/// Trims excess leading and trailing silence from 16 kHz mono samples while retaining
/// `WHISPER_PAD_SAMPLES` (250 ms) of acoustic margin on each side. Returns `None` if no 20 ms
/// frame exceeds the local silence floor.
pub fn trim_whisper_silence(samples: &[f32]) -> Option<&[f32]> {
    if samples.is_empty() {
        return None;
    }
    let first = samples
        .chunks(WHISPER_FRAME_SAMPLES)
        .position(is_whisper_speech_frame)?;
    let last = samples
        .chunks(WHISPER_FRAME_SAMPLES)
        .rposition(is_whisper_speech_frame)?;
    let start = (first * WHISPER_FRAME_SAMPLES).saturating_sub(super::audio::WHISPER_PAD_SAMPLES);
    let end = ((last + 1) * WHISPER_FRAME_SAMPLES)
        .saturating_add(super::audio::WHISPER_PAD_SAMPLES)
        .min(samples.len());
    Some(&samples[start..end])
}

/// Returns true when at least one 20 ms frame exceeds the local silence floor.
pub fn has_whisper_speech(samples: &[f32]) -> bool {
    trim_whisper_silence(samples).is_some()
}

/// Row 2556: chooses Whisper's encoder context (`audio_ctx`, in 20 ms frames) for `sample_count`
/// 16 kHz samples so short and medium utterances encode only their real length plus margin instead
/// of always running a full 30 s (`1500`-frame) pass. Returns `0` (model default) for recordings
/// near or above the full 30 s window so multi-chunk seeking stays unchanged.
pub fn whisper_audio_ctx_for_samples(sample_count: usize, max_audio_ctx: i32) -> i32 {
    if max_audio_ctx <= 0 || sample_count == 0 {
        return 0;
    }
    let max_frames = max_audio_ctx as usize;
    let needed = sample_count
        .div_ceil(WHISPER_FRAME_SAMPLES)
        .saturating_add(WHISPER_AUDIO_CTX_MARGIN_FRAMES);
    if needed >= max_frames {
        return 0;
    }
    let quantum = WHISPER_AUDIO_CTX_QUANTUM as usize;
    let rounded = needed
        .div_ceil(quantum)
        .saturating_mul(quantum)
        .max(WHISPER_MIN_AUDIO_CTX.min(max_audio_ctx) as usize);
    if rounded >= max_frames {
        0
    } else {
        rounded as i32
    }
}

/// Encoder context (`audio_ctx`) used for the language-detection pass: capped at 5.12 s so LID
/// never pays for a full 30 s encoder pass even on long recordings.
pub fn whisper_lid_audio_ctx(decode_ctx: i32, max_audio_ctx: i32) -> i32 {
    if max_audio_ctx <= 0 {
        return 0;
    }
    if decode_ctx > 0 {
        decode_ctx.min(WHISPER_LID_MAX_AUDIO_CTX).min(max_audio_ctx)
    } else {
        WHISPER_LID_MAX_AUDIO_CTX.min(max_audio_ctx)
    }
}

/// Checks raw 16 kHz mono s16le PCM against the local silence floor before AGC amplification.
pub fn has_local_speech_pcm(pcm: &[u8]) -> bool {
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
pub fn should_keep_whisper_segment(no_speech_prob: f32) -> bool {
    no_speech_prob < WHISPER_NO_SPEECH_PROB_THRESHOLD
}

pub struct Transcription {
    pub text: String,
    pub language: String,
}

/// One whitespace-delimited word with its emission span (`start_secs..=end_secs`) in seconds
/// relative to the start of the decoded audio buffer (populated by timestamp-capable local
/// engines). `end_secs` records the last content (alphanumeric) subword token so trailing
/// punctuation emitted inside a silence gap does not shift a completed word across a pause cut,
/// while a word whose content subwords span the cut stays provisional.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedWord {
    pub text: String,
    pub start_secs: f32,
    pub end_secs: f32,
}

/// Local dictation recognition result paired with optional word start timestamps so pause-bounded
/// pieces can confirm words heard with context on both sides without mid-word slicing.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedTranscription {
    pub text: String,
    pub language: String,
    pub words: Vec<TimedWord>,
}

pub trait SpeechEngine: Send + Sync {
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

    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String>;
    fn transcribe_with_hints(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
        _hints: &[String],
    ) -> Result<Transcription, String> {
        self.transcribe(model, samples, languages)
    }

    /// Decodes a bounded local dictation context window (`[provisional_context + new_piece]`)
    /// as a single span without re-splitting internal pauses, returning word start timestamps
    /// when the underlying engine produces them.
    fn transcribe_context_window(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
        hints: &[String],
    ) -> Result<TimedTranscription, String> {
        let heard = self.transcribe_with_hints(model, samples, languages, hints)?;
        Ok(TimedTranscription {
            text: heard.text,
            language: heard.language,
            words: Vec::new(),
        })
    }
    /// Frees the loaded model; the caller decides when the engine has been idle long enough.
    fn release(&self);
}

struct Loaded {
    model: PathBuf,
    context: Arc<WhisperContext>,
}

#[derive(Default)]
pub struct WhisperEngine {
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

    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String> {
        self.transcribe_with_hints(model, samples, languages, &[])
    }

    fn transcribe_with_hints(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
        hints: &[String],
    ) -> Result<Transcription, String> {
        let Some(trimmed) = trim_whisper_silence(samples) else {
            return Ok(Transcription {
                text: String::new(),
                language: languages.label(),
            });
        };
        let initial_prompt = super::hints::whisper_initial_prompt(hints);
        let context = self.context(model)?;
        let _held = self.cores.hold_this_thread();
        let threads = self
            .cores
            .threads()
            .min(std::thread::available_parallelism().map_or(2, |count| count.get()))
            .max(1);
        let max_audio_ctx = context.model_n_audio_ctx();
        let decode_audio_ctx = whisper_audio_ctx_for_samples(trimmed.len(), max_audio_ctx);
        let lid_audio_ctx = whisper_lid_audio_ctx(decode_audio_ctx, max_audio_ctx);
        let mut state = context
            .create_state()
            .map_err(|error| format!("cannot start the speech model: {error}"))?;
        // Row 2446 / Row 2556: detect language at most once using a bounded encoder window
        // (<= 5.12 s). In whisper.cpp, `whisper_full_with_state` runs auto LID before applying
        // `params.audio_ctx`, so running short-context LID here avoids a full 30 s encoder pass on
        // both `Auto` and `Only(2+)` recordings.
        let mut language = if context.is_multilingual() {
            resolve_whisper_language(languages, |candidates| {
                detect_whisper_language(
                    &mut state,
                    trimmed,
                    Some(candidates),
                    lid_audio_ctx,
                    threads,
                )
            })?
        } else {
            Some("en".to_string())
        };
        if language.is_none() && lid_audio_ctx > 0 && context.is_multilingual() {
            language = Some(detect_whisper_language(
                &mut state,
                trimmed,
                None,
                lid_audio_ctx,
                threads,
            )?);
        }
        transcribe_whisper_span(
            &mut state,
            trimmed,
            language.as_deref(),
            threads,
            decode_audio_ctx,
            initial_prompt.as_deref(),
            hints,
        )
    }

    fn release(&self) {
        *self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// Row 2446: resolves the single Whisper decode language for a whole recording so Whisper runs at
/// most one language-detection pass per recording (0 for forced single language, 1 inside
/// `whisper_full(None)` for `Auto`, 1 whole-recording `most_likely` for `Only(2+)`).
pub fn resolve_whisper_language<D>(
    languages: &RecognitionLanguages,
    mut detect_among: D,
) -> Result<Option<String>, String>
where
    D: FnMut(&[String]) -> Result<String, String>,
{
    match languages {
        RecognitionLanguages::Auto => Ok(None),
        RecognitionLanguages::Only(candidates) => match languages.forced() {
            Some(forced) => Ok(Some(forced.to_string())),
            None => detect_among(candidates).map(Some),
        },
    }
}

fn transcribe_whisper_span(
    state: &mut WhisperState,
    samples: &[f32],
    language: Option<&str>,
    threads: usize,
    audio_ctx: i32,
    initial_prompt: Option<&str>,
    hints: &[String],
) -> Result<Transcription, String> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(language);
    // Always set `audio_ctx` explicitly (`0` restores the model's full 30 s multi-chunk window
    // after a short-context language-detection pass on the same `WhisperState`).
    params.set_audio_ctx(audio_ctx);
    // When `audio_ctx > 0`, the entire trimmed utterance fits inside one encoder window with margin;
    // `single_segment` prevents a second wasted encoder pass on trailing silence padding while
    // keeping multi-chunk timestamp seeking intact for >=28 s (`audio_ctx == 0`) recordings.
    params.set_single_segment(audio_ctx > 0);
    if let Some(prompt) = initial_prompt {
        params.set_initial_prompt(prompt);
    }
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
        text: super::hints::strip_prompt_echo(&text, hints),
        language: language.unwrap_or(detected).to_string(),
    })
}

/// Sets `state->exp_n_audio_ctx` before calling `lang_detect`: `duration_ms = 100` reaches
/// `state->exp_n_audio_ctx = params.audio_ctx` inside `whisper_full_with_state` and exits at
/// `seek + delta_min >= seek_end` without running the encoder.
fn prime_audio_ctx(state: &mut WhisperState, audio_ctx: i32, threads: usize) -> Result<(), String> {
    if audio_ctx <= 0 {
        return Ok(());
    }
    let silence = [0.0_f32; WHISPER_PRIME_SILENCE_SAMPLES];
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("en"));
    params.set_duration_ms(100);
    params.set_audio_ctx(audio_ctx);
    params.set_n_threads(threads as i32);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    state
        .full(params, &silence)
        .map_err(|error| format!("language detection setup failed: {error}"))
}

/// Detects the spoken language in `samples` using a bounded encoder window (`lid_audio_ctx`),
/// restricting to `candidates` when provided.
fn detect_whisper_language(
    state: &mut WhisperState,
    samples: &[f32],
    candidates: Option<&[String]>,
    lid_audio_ctx: i32,
    threads: usize,
) -> Result<String, String> {
    prime_audio_ctx(state, lid_audio_ctx, threads)?;
    let lid_samples = if lid_audio_ctx > 0 {
        let cap = (lid_audio_ctx as usize).saturating_mul(WHISPER_FRAME_SAMPLES);
        &samples[..samples.len().min(cap)]
    } else {
        samples
    };
    state
        .pcm_to_mel(lid_samples, threads)
        .map_err(|error| format!("language detection failed: {error}"))?;
    let (best_lang_id, probabilities) = state
        .lang_detect(0, threads)
        .map_err(|error| format!("language detection failed: {error}"))?;
    match candidates {
        Some(candidates) => candidates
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
            .ok_or_else(|| "no language to detect among".to_string()),
        None => Ok(whisper_rs::get_lang_str(best_lang_id)
            .unwrap_or("en")
            .to_string()),
    }
}

pub fn is_language_code(code: &str) -> bool {
    whisper_rs::get_lang_id(code).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_2556_audio_ctx_scales_with_real_utterance_length_and_falls_back_near_30s() {
        let sr = crate::local::DICTATION_SAMPLE_RATE_HZ as usize;
        assert_eq!(whisper_audio_ctx_for_samples(0, 1500), 0);
        assert_eq!(whisper_audio_ctx_for_samples(sr, 1500), 192); // 1 s -> 3.84 s ctx
        assert_eq!(whisper_audio_ctx_for_samples(3 * sr, 1500), 256); // 3 s -> 5.12 s ctx
        assert_eq!(whisper_audio_ctx_for_samples(5 * sr, 1500), 384); // 5 s -> 7.68 s ctx
        assert_eq!(whisper_audio_ctx_for_samples(13 * sr, 1500), 768); // 13 s -> 15.36 s ctx
        assert_eq!(whisper_audio_ctx_for_samples(28 * sr, 1500), 0); // >=28 s -> full 30 s default
        assert_eq!(whisper_audio_ctx_for_samples(45 * sr, 1500), 0); // >30 s -> full 30 s multi-chunk
        assert!(
            whisper_audio_ctx_for_samples(3 * sr, 1500)
                < whisper_audio_ctx_for_samples(13 * sr, 1500)
        );
    }

    #[test]
    fn row_2556_lid_audio_ctx_caps_at_short_window() {
        assert_eq!(whisper_lid_audio_ctx(192, 1500), 192);
        assert_eq!(whisper_lid_audio_ctx(256, 1500), 256);
        assert_eq!(whisper_lid_audio_ctx(768, 1500), 256);
        assert_eq!(whisper_lid_audio_ctx(0, 1500), 256);
    }

    #[test]
    fn row_2556_trim_whisper_silence_removes_excess_leading_and_trailing_silence() {
        let sr = crate::local::DICTATION_SAMPLE_RATE_HZ as usize;
        // 1 s leading silence + 2 s tone + 1.5 s trailing silence (as after endpointer stop).
        let mut pcm = vec![0.0_f32; sr];
        pcm.extend((0..(2 * sr)).map(|i| (i as f32 * 0.1).sin() * 0.1));
        pcm.extend(vec![0.0_f32; sr + sr / 2]);
        let trimmed = trim_whisper_silence(&pcm).expect("speech must be found");
        // Kept: 0.25 s pre-pad + 2.0 s speech + 0.25 s post-pad = 2.5 s.
        assert_eq!(
            trimmed.len(),
            2 * sr + 2 * super::super::audio::WHISPER_PAD_SAMPLES
        );
        assert!(trim_whisper_silence(&vec![0.0_f32; sr]).is_none());
    }
}
