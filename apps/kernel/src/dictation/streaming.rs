//! Streaming dictation partial hypotheses, LocalAgreement-2 prefix stabilization,
//! and PCM16 voice activity / barge-in detection.
use std::collections::HashMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::audio::{MAX_UPLOADS, UPLOAD_TTL};
use crate::local::DICTATION_SAMPLE_RATE_HZ;

/// 0.5 s of 16 kHz mono signed 16-bit PCM (16,000 bytes) required before running
/// another partial Whisper pass.
pub const MIN_PARTIAL_DELTA_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 / 2;

/// 30 s sliding tail window of 16 kHz mono signed 16-bit PCM (960,000 bytes) so
/// streaming partials stay fast on long recordings.
pub const PARTIAL_WINDOW_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 30;

/// 20 ms VAD analysis frame at 16 kHz mono signed 16-bit PCM (320 samples = 640 bytes).
pub const VAD_FRAME_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 20 / 1000;

/// Floor returned by [`pcm16_rms_dbfs`] for silence or empty input.
pub const SILENCE_DBFS: f32 = -96.0;

/// Default RMS speech detection threshold in dBFS.
pub const DEFAULT_SPEECH_THRESHOLD_DBFS: f32 = -34.0;

/// Default consecutive 20 ms speech frames required for onset (60 ms) to ignore clicks/pops.
pub const DEFAULT_MIN_SPEECH_FRAMES: usize = 3;

/// Default consecutive 20 ms silence frames held before speech ends (300 ms).
pub const DEFAULT_HANGOVER_FRAMES: usize = 15;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialHypothesis {
    pub text: String,
    pub stable_prefix: String,
    pub language: String,
    pub processed_bytes: u64,
}

#[derive(Debug, Clone)]
struct PartialState {
    last_processed_bytes: u64,
    previous_text: String,
    stable_prefix: String,
    language: String,
    touched: Instant,
}

/// Tracks per-`(owner, upload_id)` partial transcription state bounded by the same
/// TTL and entry cap as `AudioUploads`.
#[derive(Debug, Default)]
pub struct StreamingPartialTracker {
    entries: HashMap<(String, String), PartialState>,
}

impl StreamingPartialTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a cached partial hypothesis if fewer than [`MIN_PARTIAL_DELTA_BYTES`] of
    /// new audio have arrived since the last pass (or since byte 0 for a brand-new upload).
    pub fn cached_if_fresh(
        &mut self,
        owner: &str,
        upload_id: &str,
        total_bytes: u64,
    ) -> Option<PartialHypothesis> {
        self.cached_if_fresh_at(owner, upload_id, total_bytes, Instant::now())
    }

    pub(crate) fn cached_if_fresh_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        total_bytes: u64,
        now: Instant,
    ) -> Option<PartialHypothesis> {
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        if let Some(entry) = self.entries.get_mut(&key) {
            let delta = total_bytes.saturating_sub(entry.last_processed_bytes);
            if delta < MIN_PARTIAL_DELTA_BYTES as u64 {
                entry.touched = now;
                return Some(PartialHypothesis {
                    text: entry.previous_text.clone(),
                    stable_prefix: entry.stable_prefix.clone(),
                    language: entry.language.clone(),
                    processed_bytes: entry.last_processed_bytes,
                });
            }
            return None;
        }
        if total_bytes < MIN_PARTIAL_DELTA_BYTES as u64 {
            return Some(PartialHypothesis {
                text: String::new(),
                stable_prefix: String::new(),
                language: String::new(),
                processed_bytes: 0,
            });
        }
        None
    }

    /// Records a new partial Whisper result, advances `stable_prefix` via LocalAgreement-2,
    /// and returns the resulting [`PartialHypothesis`].
    pub fn record(
        &mut self,
        owner: &str,
        upload_id: &str,
        total_bytes: u64,
        text: &str,
        language: &str,
    ) -> PartialHypothesis {
        self.record_at(
            owner,
            upload_id,
            total_bytes,
            text,
            language,
            Instant::now(),
        )
    }

    pub(crate) fn record_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        total_bytes: u64,
        text: &str,
        language: &str,
        now: Instant,
    ) -> PartialHypothesis {
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");

        if let Some(entry) = self.entries.get_mut(&key) {
            let stable_prefix =
                stabilize_prefix(&entry.previous_text, &normalized, &entry.stable_prefix);
            entry.last_processed_bytes = total_bytes;
            entry.previous_text = normalized.clone();
            entry.stable_prefix = stable_prefix.clone();
            entry.language = language.to_string();
            entry.touched = now;
            return PartialHypothesis {
                text: normalized,
                stable_prefix,
                language: language.to_string(),
                processed_bytes: total_bytes,
            };
        }

        if self.entries.len() >= MAX_UPLOADS {
            if let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, state)| state.touched)
                .map(|(entry_key, _)| entry_key.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }

        let stable_prefix = stabilize_prefix("", &normalized, "");
        self.entries.insert(
            key,
            PartialState {
                last_processed_bytes: total_bytes,
                previous_text: normalized.clone(),
                stable_prefix: stable_prefix.clone(),
                language: language.to_string(),
                touched: now,
            },
        );
        PartialHypothesis {
            text: normalized,
            stable_prefix,
            language: language.to_string(),
            processed_bytes: total_bytes,
        }
    }

    pub fn clear(&mut self, owner: &str, upload_id: &str) {
        self.entries
            .remove(&(owner.to_string(), upload_id.to_string()));
    }

    fn evict_expired(&mut self, now: Instant) {
        self.entries
            .retain(|_, state| now.duration_since(state.touched) < UPLOAD_TTL);
    }
}

/// Computes the longest common case-insensitive word prefix between consecutive partial
/// hypotheses (LocalAgreement-2) while monotonically extending `existing_stable` so
/// committed words never flicker in the composer.
pub fn stabilize_prefix(prev_text: &str, next_text: &str, existing_stable: &str) -> String {
    let existing_words: Vec<&str> = existing_stable.split_whitespace().collect();
    let prev_words: Vec<&str> = prev_text.split_whitespace().collect();
    let next_words: Vec<&str> = next_text.split_whitespace().collect();

    let common_len = prev_words
        .iter()
        .zip(next_words.iter())
        .take_while(|(prev, next)| prev.to_lowercase() == next.to_lowercase())
        .count();

    if common_len <= existing_words.len() {
        return existing_words.join(" ");
    }

    let extends_existing = existing_words
        .iter()
        .zip(next_words.iter())
        .all(|(stable, next)| stable.to_lowercase() == next.to_lowercase());

    if !extends_existing {
        return existing_words.join(" ");
    }

    let mut combined = Vec::with_capacity(common_len);
    combined.extend_from_slice(&existing_words);
    combined.extend_from_slice(&next_words[existing_words.len()..common_len]);
    combined.join(" ")
}

/// Returns the trailing PCM16 slice bounded to [`PARTIAL_WINDOW_BYTES`] on a 2-byte
/// sample boundary.
pub fn partial_window(pcm: &[u8]) -> &[u8] {
    if pcm.len() <= PARTIAL_WINDOW_BYTES {
        pcm
    } else {
        let start = (pcm.len() - PARTIAL_WINDOW_BYTES) & !1;
        &pcm[start..]
    }
}

/// Computes RMS energy in dBFS for 16-bit signed little-endian PCM.
/// Returns `-96.0` for silence or empty input and `0.0` for full-scale audio.
pub fn pcm16_rms_dbfs(pcm: &[u8]) -> f32 {
    let samples = pcm.as_chunks::<2>().0;
    if samples.is_empty() {
        return SILENCE_DBFS;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|pair| {
            let normalized = f64::from(i16::from_le_bytes(*pair)) / 32768.0;
            normalized * normalized
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt();
    if rms <= 0.0 {
        return SILENCE_DBFS;
    }
    ((20.0 * rms.log10()) as f32).clamp(SILENCE_DBFS, 0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BargeInEvent {
    Silent,
    SpeechOnset,
    Speaking,
    SpeechEnded,
}

/// Frame-based energy VAD for barge-in detection on 16 kHz mono signed 16-bit PCM.
#[derive(Debug, Clone)]
pub struct BargeInDetector {
    speech_threshold_dbfs: f32,
    min_speech_frames: usize,
    hangover_frames: usize,
    speaking: bool,
    speech_streak: usize,
    silence_streak: usize,
    pending: Vec<u8>,
}

impl Default for BargeInDetector {
    fn default() -> Self {
        Self::with_config(
            DEFAULT_SPEECH_THRESHOLD_DBFS,
            DEFAULT_MIN_SPEECH_FRAMES,
            DEFAULT_HANGOVER_FRAMES,
        )
    }
}

impl BargeInDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(
        speech_threshold_dbfs: f32,
        min_speech_frames: usize,
        hangover_frames: usize,
    ) -> Self {
        Self {
            speech_threshold_dbfs,
            min_speech_frames: min_speech_frames.max(1),
            hangover_frames,
            speaking: false,
            speech_streak: 0,
            silence_streak: 0,
            pending: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.speaking = false;
        self.speech_streak = 0;
        self.silence_streak = 0;
        self.pending.clear();
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Feeds 16 kHz mono signed 16-bit little-endian PCM bytes in any chunk size and
    /// returns the barge-in state transition observed across the completed 20 ms frames.
    pub fn feed_pcm(&mut self, pcm_16khz_s16le: &[u8]) -> BargeInEvent {
        let mut saw_onset = false;
        let mut saw_ended = false;
        let mut input = pcm_16khz_s16le;

        if !self.pending.is_empty() {
            let needed = VAD_FRAME_BYTES - self.pending.len();
            if input.len() < needed {
                self.pending.extend_from_slice(input);
                return if self.speaking {
                    BargeInEvent::Speaking
                } else {
                    BargeInEvent::Silent
                };
            }
            self.pending.extend_from_slice(&input[..needed]);
            input = &input[needed..];
            let frame = std::mem::take(&mut self.pending);
            match self.step_frame(&frame) {
                BargeInEvent::SpeechOnset => saw_onset = true,
                BargeInEvent::SpeechEnded => saw_ended = true,
                BargeInEvent::Silent | BargeInEvent::Speaking => {}
            }
        }

        let mut frames = input.chunks_exact(VAD_FRAME_BYTES);
        for frame in &mut frames {
            match self.step_frame(frame) {
                BargeInEvent::SpeechOnset => saw_onset = true,
                BargeInEvent::SpeechEnded => saw_ended = true,
                BargeInEvent::Silent | BargeInEvent::Speaking => {}
            }
        }
        if !frames.remainder().is_empty() {
            self.pending.extend_from_slice(frames.remainder());
        }

        if saw_onset {
            BargeInEvent::SpeechOnset
        } else if saw_ended {
            BargeInEvent::SpeechEnded
        } else if self.speaking {
            BargeInEvent::Speaking
        } else {
            BargeInEvent::Silent
        }
    }

    fn step_frame(&mut self, frame: &[u8]) -> BargeInEvent {
        let is_speech = pcm16_rms_dbfs(frame) >= self.speech_threshold_dbfs;
        if !self.speaking {
            if is_speech {
                self.speech_streak += 1;
                if self.speech_streak >= self.min_speech_frames {
                    self.speaking = true;
                    self.silence_streak = 0;
                    return BargeInEvent::SpeechOnset;
                }
            } else {
                self.speech_streak = 0;
            }
            BargeInEvent::Silent
        } else if is_speech {
            self.silence_streak = 0;
            BargeInEvent::Speaking
        } else {
            self.silence_streak += 1;
            if self.silence_streak >= self.hangover_frames {
                self.speaking = false;
                self.speech_streak = 0;
                self.silence_streak = 0;
                BargeInEvent::SpeechEnded
            } else {
                BargeInEvent::Speaking
            }
        }
    }
}
