//! Streaming dictation partial hypotheses, LocalAgreement-2 prefix stabilization,
//! and PCM16 voice activity / barge-in detection.
use std::collections::HashMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::audio::{MAX_UPLOADS, UPLOAD_TTL};
use crate::local::DICTATION_SAMPLE_RATE_HZ;

/// 0.5 s of 16 kHz mono signed 16-bit PCM (16,000 bytes) required before running
/// another local partial Whisper pass.
pub const MIN_PARTIAL_DELTA_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 / 2;

/// 1.0 s of 16 kHz mono signed 16-bit PCM (32,000 bytes) required before running
/// another remote partial transcription pass.
pub const REMOTE_MIN_PARTIAL_DELTA_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2;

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

/// Phone-call adaptive VAD onset frames (4 × 20 ms = 80 ms) to ignore line clicks/pops.
pub const CALL_MIN_SPEECH_FRAMES: usize = 4;

/// Phone-call adaptive VAD hangover frames (30 × 20 ms = 600 ms) so normal inter-word pauses
/// (up to ~550 ms) do not fragment a caller's sentence while cutting cascade endpoint latency.
pub const CALL_HANGOVER_FRAMES: usize = 30;

/// Minimum active speech frames inside a phone-call utterance (12 × 20 ms = 240 ms) before
/// handing the audio to Whisper; shorter bursts (clicks, breaths, line pops) are discarded.
pub const CALL_MIN_UTTERANCE_SPEECH_FRAMES: usize = 12;

/// Initial background noise floor estimate for adaptive phone-call VAD in dBFS.
const CALL_INITIAL_NOISE_FLOOR_DBFS: f32 = -58.0;
const CALL_MIN_NOISE_FLOOR_DBFS: f32 = -72.0;
const CALL_MAX_NOISE_FLOOR_DBFS: f32 = -36.0;
const CALL_ONSET_MARGIN_DB: f32 = 9.0;
const CALL_ONSET_MIN_DBFS: f32 = -48.0;
const CALL_ONSET_MAX_DBFS: f32 = -28.0;
const CALL_CONTINUE_HYSTERESIS_DB: f32 = 3.5;
const CALL_CONTINUE_MIN_DBFS: f32 = -52.0;
/// Quiet-room onset/continue floor used ONLY when the detector is seeded from a live pre-wake
/// room noise floor ("Hey phone"), so quiet 1 m speech (~-54 dBFS) in a -65 dBFS room is heard
/// without altering phone-call or double-press thresholds.
const HEY_PHONE_ONSET_MIN_DBFS: f32 = -56.0;
const HEY_PHONE_CONTINUE_MIN_DBFS: f32 = -59.5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialHypothesis {
    pub text: String,
    pub stable_prefix: String,
    pub language: String,
    pub processed_bytes: u64,
}

#[derive(Debug, Clone)]
struct PartialState {
    generation: u64,
    last_processed_bytes: u64,
    window_start_bytes: u64,
    previous_text: String,
    stable_prefix: String,
    language: String,
    slow: bool,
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
        generation: u64,
        total_bytes: u64,
    ) -> Option<PartialHypothesis> {
        self.cached_if_fresh_with_delta(
            owner,
            upload_id,
            generation,
            total_bytes,
            MIN_PARTIAL_DELTA_BYTES,
        )
    }

    /// Returns a cached partial hypothesis if fewer than `min_delta_bytes` of new audio have
    /// arrived since the last pass (or since byte 0 for a brand-new upload).
    pub fn cached_if_fresh_with_delta(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        total_bytes: u64,
        min_delta_bytes: usize,
    ) -> Option<PartialHypothesis> {
        self.cached_if_fresh_with_delta_at(
            owner,
            upload_id,
            generation,
            total_bytes,
            min_delta_bytes,
            Instant::now(),
        )
    }

    #[cfg(test)]
    pub(crate) fn cached_if_fresh_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        total_bytes: u64,
        now: Instant,
    ) -> Option<PartialHypothesis> {
        self.cached_if_fresh_with_delta_at(
            owner,
            upload_id,
            generation,
            total_bytes,
            MIN_PARTIAL_DELTA_BYTES,
            now,
        )
    }

    pub(crate) fn cached_if_fresh_with_delta_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        total_bytes: u64,
        min_delta_bytes: usize,
        now: Instant,
    ) -> Option<PartialHypothesis> {
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        let stale = self.entries.get(&key).is_some_and(|entry| {
            entry.generation != generation || total_bytes < entry.last_processed_bytes
        });
        if stale {
            self.entries.remove(&key);
        }
        if let Some(entry) = self.entries.get_mut(&key) {
            let delta = total_bytes - entry.last_processed_bytes;
            if delta < min_delta_bytes as u64 {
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
        if total_bytes < min_delta_bytes as u64 {
            return Some(PartialHypothesis {
                text: String::new(),
                stable_prefix: String::new(),
                language: String::new(),
                processed_bytes: 0,
            });
        }
        None
    }

    /// Returns the most recent cached hypothesis for `(owner, upload_id, generation)`
    /// without enforcing [`MIN_PARTIAL_DELTA_BYTES`], or an empty hypothesis if none exists.
    pub fn latest(&mut self, owner: &str, upload_id: &str, generation: u64) -> PartialHypothesis {
        self.latest_at(owner, upload_id, generation, Instant::now())
    }

    pub(crate) fn latest_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        now: Instant,
    ) -> PartialHypothesis {
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.generation == generation {
                entry.touched = now;
                return PartialHypothesis {
                    text: entry.previous_text.clone(),
                    stable_prefix: entry.stable_prefix.clone(),
                    language: entry.language.clone(),
                    processed_bytes: entry.last_processed_bytes,
                };
            }
            if entry.generation < generation {
                self.entries.remove(&key);
            }
        }
        PartialHypothesis {
            text: String::new(),
            stable_prefix: String::new(),
            language: String::new(),
            processed_bytes: 0,
        }
    }

    /// Records a new partial Whisper result, stitches rolling 30 s windows, advances
    /// `stable_prefix` via LocalAgreement-2, and returns the resulting [`PartialHypothesis`].
    pub fn record(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        total_bytes: u64,
        text: &str,
        language: &str,
    ) -> PartialHypothesis {
        self.record_at(
            owner,
            upload_id,
            (generation, total_bytes),
            text,
            language,
            Instant::now(),
        )
    }

    pub(crate) fn record_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        (generation, total_bytes): (u64, u64),
        text: &str,
        language: &str,
        now: Instant,
    ) -> PartialHypothesis {
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let window_start_bytes = total_bytes.saturating_sub(PARTIAL_WINDOW_BYTES as u64) & !1;

        if let Some(entry) = self.entries.get_mut(&key) {
            if generation < entry.generation {
                return PartialHypothesis {
                    text: entry.previous_text.clone(),
                    stable_prefix: entry.stable_prefix.clone(),
                    language: entry.language.clone(),
                    processed_bytes: entry.last_processed_bytes,
                };
            }
            if entry.generation == generation {
                if total_bytes <= entry.last_processed_bytes {
                    entry.touched = now;
                    return PartialHypothesis {
                        text: entry.previous_text.clone(),
                        stable_prefix: entry.stable_prefix.clone(),
                        language: entry.language.clone(),
                        processed_bytes: entry.last_processed_bytes,
                    };
                }
                let raw_full_text = if window_start_bytes == 0 && entry.window_start_bytes == 0 {
                    normalized
                } else {
                    stitch_window_transcript(
                        &entry.previous_text,
                        &entry.stable_prefix,
                        &normalized,
                    )
                };
                let aligned_text = ensure_starts_with_stable(&raw_full_text, &entry.stable_prefix);
                let stable_prefix =
                    stabilize_prefix(&entry.previous_text, &aligned_text, &entry.stable_prefix);
                let full_text = ensure_starts_with_stable(&aligned_text, &stable_prefix);
                entry.last_processed_bytes = total_bytes;
                entry.window_start_bytes = window_start_bytes;
                entry.previous_text = full_text.clone();
                entry.stable_prefix = stable_prefix.clone();
                entry.language = language.to_string();
                entry.touched = now;
                return PartialHypothesis {
                    text: full_text,
                    stable_prefix,
                    language: language.to_string(),
                    processed_bytes: total_bytes,
                };
            }
            self.entries.remove(&key);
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
                generation,
                last_processed_bytes: total_bytes,
                window_start_bytes,
                previous_text: normalized.clone(),
                stable_prefix: stable_prefix.clone(),
                language: language.to_string(),
                slow: false,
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

    pub(crate) fn is_slow(&mut self, owner: &str, upload_id: &str, generation: u64) -> bool {
        self.evict_expired(Instant::now());
        self.entries
            .get(&(owner.to_string(), upload_id.to_string()))
            .is_some_and(|entry| entry.generation == generation && entry.slow)
    }

    pub(crate) fn mark_slow(&mut self, owner: &str, upload_id: &str, generation: u64) {
        if let Some(entry) = self
            .entries
            .get_mut(&(owner.to_string(), upload_id.to_string()))
            .filter(|entry| entry.generation == generation)
        {
            entry.slow = true;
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

/// Normalizes a whitespace-delimited token for overlap alignment: lowercased with
/// leading/trailing non-alphanumeric punctuation stripped (falling back to the lowercased
/// token when it contains only punctuation).
fn normalize_match_token(word: &str) -> String {
    let trimmed = word.trim_matches(|ch: char| !ch.is_alphanumeric());
    if trimmed.is_empty() {
        word.to_lowercase()
    } else {
        trimmed.to_lowercase()
    }
}

/// Returns true when two normalized tokens are identical or share a >= 4-char prefix
/// (covering minor inflectional revisions such as "minute"/"minutes" or "partial"/"partials").
fn tokens_roughly_match(a: &str, b: &str) -> bool {
    a == b || (a.len() >= 4 && b.len() >= 4 && (a.starts_with(b) || b.starts_with(a)))
}

/// Estimates how many tokens at the start of `win_tail_norm` correspond to the already-committed
/// tail `prev_tail_norm` (handling +/- 2 word insertions or contractions so revised tail words
/// are neither leaked nor duplicated while truly new speech after the tail is preserved).
fn advance_past_revised_tail(prev_tail_norm: &[String], win_tail_norm: &[String]) -> usize {
    if prev_tail_norm.is_empty() || win_tail_norm.is_empty() {
        return 0;
    }
    for p_idx in (0..prev_tail_norm.len()).rev() {
        let lo = p_idx.saturating_sub(2);
        let hi = (p_idx + 2).min(win_tail_norm.len() - 1);
        if lo <= hi {
            for w_idx in (lo..=hi).rev() {
                if tokens_roughly_match(&prev_tail_norm[p_idx], &win_tail_norm[w_idx]) {
                    let remaining = prev_tail_norm.len() - 1 - p_idx;
                    return (w_idx + 1 + remaining).min(win_tail_norm.len());
                }
            }
        }
    }
    prev_tail_norm.len().min(win_tail_norm.len())
}

/// Ordered-subsequence fallback when Whisper jitters adjacent words across the same 30 s window
/// so no 2-word contiguous run survives. Returns `(prev_end, win_end)` only when at least 3 words
/// align in order and cover at least half of `window_norm[..win_end]`.
fn ordered_subsequence_anchor(
    prev_tail_norm: &[String],
    window_norm: &[String],
) -> Option<(usize, usize)> {
    let m = prev_tail_norm.len();
    let n = window_norm.len();
    if m < 3 || n < 4 {
        return None;
    }
    let mut prev_row = vec![0usize; n + 1];
    let mut curr_row = vec![0usize; n + 1];
    let mut best: Option<(usize, usize, usize)> = None;
    for (i, prev_tok) in prev_tail_norm.iter().enumerate() {
        curr_row[0] = 0;
        let prev_end = i + 1;
        for (j, win_tok) in window_norm.iter().enumerate() {
            let win_end = j + 1;
            if prev_tok == win_tok {
                let len = prev_row[j] + 1;
                curr_row[win_end] = len;
                if len >= 3
                    && len * 2 >= win_end
                    && best.is_none_or(|(best_len, best_i, best_j)| {
                        len > best_len
                            || (len == best_len
                                && (prev_end > best_i || (prev_end == best_i && win_end < best_j)))
                    })
                {
                    best = Some((len, prev_end, win_end));
                }
            } else {
                curr_row[win_end] = prev_row[win_end].max(curr_row[j]);
            }
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
    }
    best.map(|(_, prev_end, win_end)| (prev_end, win_end))
}

/// Aligns a trailing 30 s window transcript against the previously stitched full
/// transcript using case-insensitive, edge-punctuation-normalized interior word overlap
/// so committed leading words are never dropped or duplicated past [`PARTIAL_WINDOW_BYTES`].
fn stitch_window_transcript(prev_text: &str, stable_prefix: &str, window_text: &str) -> String {
    let prev_words: Vec<&str> = prev_text.split_whitespace().collect();
    let window_words: Vec<&str> = window_text.split_whitespace().collect();
    if window_words.is_empty() {
        return ensure_starts_with_stable(prev_text, stable_prefix);
    }
    if prev_words.is_empty() {
        return ensure_starts_with_stable(window_text, stable_prefix);
    }

    let prev_norm: Vec<String> = prev_words
        .iter()
        .map(|word| normalize_match_token(word))
        .collect();
    let window_norm: Vec<String> = window_words
        .iter()
        .map(|word| normalize_match_token(word))
        .collect();
    let stable_len = stable_prefix
        .split_whitespace()
        .count()
        .min(prev_words.len());
    let max_overlap = prev_norm.len().min(window_norm.len());
    let tail_search_limit = (window_norm.len() + 8).min(prev_norm.len());
    let mut best_match: Option<(usize, usize)> = None;

    // 1. Align the longest contiguous >= 2-word overlap within the trailing window region of
    //    prev_words against any interior position in window_words (handles truncated left-edge
    //    words at the 30 s cut and multi-word tail/punctuation revisions).
    if max_overlap >= 2 {
        'search: for overlap in (2..=max_overlap).rev() {
            let max_discard = if overlap >= 3 {
                tail_search_limit.saturating_sub(overlap)
            } else {
                (prev_norm.len() - overlap).min(6)
            };
            for discarded_tail in 0..=max_discard {
                let anchor = prev_norm.len() - overlap - discarded_tail;
                for win_start in (0..=(window_norm.len() - overlap)).rev() {
                    if prev_norm[anchor..anchor + overlap]
                        == window_norm[win_start..win_start + overlap]
                    {
                        best_match = Some((anchor + overlap, win_start + overlap));
                        break 'search;
                    }
                }
            }
        }
    }

    // 2. Fall back to a 1-word normalized suffix match strictly at the leading edge of
    //    window_words (win_start == 0) so common words appearing later in newly spoken
    //    speech never truncate the rolling window.
    if best_match.is_none() {
        let last_anchor = prev_norm.len() - 1;
        if window_norm[0] == prev_norm[last_anchor] {
            best_match = Some((last_anchor + 1, 1));
        }
    }

    // 3. Fall back to ordered-subsequence alignment over the trailing window region when heavy
    //    lexical jitter breaks every 2-word contiguous run inside the same 30 s window.
    if best_match.is_none() {
        let prev_offset = prev_norm.len().saturating_sub(tail_search_limit);
        if let Some((rel_prev_end, win_end)) =
            ordered_subsequence_anchor(&prev_norm[prev_offset..], &window_norm)
        {
            best_match = Some((prev_offset + rel_prev_end, win_end));
        }
    }

    let (prev_keep, win_resume) = if let Some((matched_prev_end, matched_win_end)) = best_match {
        // Preserve any already-committed stable_prefix words if Whisper lexically revised or
        // expanded the committed tail, advancing past the revised span in window_words instead
        // of duplicating the 30 s window or leaking revised tail words.
        let prev_keep = matched_prev_end.max(stable_len);
        let skip = if prev_keep > matched_prev_end {
            advance_past_revised_tail(
                &prev_norm[matched_prev_end..prev_keep],
                &window_norm[matched_win_end..],
            )
        } else {
            0
        };
        (prev_keep, (matched_win_end + skip).min(window_words.len()))
    } else {
        (prev_words.len(), 0)
    };

    let mut combined =
        Vec::with_capacity(prev_keep + window_words.len().saturating_sub(win_resume));
    combined.extend_from_slice(&prev_words[..prev_keep]);
    combined.extend_from_slice(&window_words[win_resume..]);
    ensure_starts_with_stable(&combined.join(" "), stable_prefix)
}

/// Ensures `text` starts case-insensitively with `stable_prefix` on word boundaries, aligning
/// against punctuation jitter or word insertions/contractions inside `stable_prefix` so
/// committed clauses are never replayed.
fn ensure_starts_with_stable(text: &str, stable_prefix: &str) -> String {
    let stable_words: Vec<&str> = stable_prefix.split_whitespace().collect();
    if stable_words.is_empty() {
        return text.to_string();
    }
    let text_words: Vec<&str> = text.split_whitespace().collect();
    let starts_with_stable = text_words.len() >= stable_words.len()
        && stable_words
            .iter()
            .zip(text_words.iter())
            .all(|(stable, word)| stable.to_lowercase() == word.to_lowercase());
    if starts_with_stable {
        return text.to_string();
    }

    let stable_norm: Vec<String> = stable_words
        .iter()
        .map(|word| normalize_match_token(word))
        .collect();
    let text_norm: Vec<String> = text_words
        .iter()
        .map(|word| normalize_match_token(word))
        .collect();

    if text_norm.len() >= stable_norm.len() && text_norm[..stable_norm.len()] == stable_norm[..] {
        let mut combined = Vec::with_capacity(text_words.len());
        combined.extend_from_slice(&stable_words);
        combined.extend_from_slice(&text_words[stable_words.len()..]);
        return combined.join(" ");
    }

    let min_overlap = if stable_norm.len() == 1 { 1 } else { 2 };
    let search_end = (stable_norm.len() + 8).min(text_norm.len());
    let max_overlap = stable_norm.len().min(search_end);
    let mut aligned_resume: Option<usize> = None;

    if max_overlap >= min_overlap {
        'align: for overlap in (min_overlap..=max_overlap).rev() {
            let max_discard = if overlap >= 3 {
                (stable_norm.len() - overlap).min(6)
            } else {
                (stable_norm.len() - overlap).min(3)
            };
            for discarded_tail in 0..=max_discard {
                let anchor = stable_norm.len() - overlap - discarded_tail;
                if let Some(text_start) = (0..=(search_end - overlap))
                    .filter(|&text_start| {
                        stable_norm[anchor..anchor + overlap]
                            == text_norm[text_start..text_start + overlap]
                    })
                    .min_by_key(|&text_start| {
                        (
                            text_start.abs_diff(anchor),
                            usize::from(text_start < anchor),
                        )
                    })
                {
                    let matched_stable_end = anchor + overlap;
                    let matched_text_end = text_start + overlap;
                    let skip = if matched_stable_end < stable_norm.len() {
                        advance_past_revised_tail(
                            &stable_norm[matched_stable_end..],
                            &text_norm[matched_text_end..],
                        )
                    } else {
                        0
                    };
                    aligned_resume = Some((matched_text_end + skip).min(text_words.len()));
                    break 'align;
                }
            }
        }
    }

    let resume = aligned_resume.unwrap_or_else(|| stable_words.len().min(text_words.len()));
    let mut combined = Vec::with_capacity(stable_words.len() + text_words.len() - resume);
    combined.extend_from_slice(&stable_words);
    combined.extend_from_slice(&text_words[resume..]);
    combined.join(" ")
}

/// Computes the longest common case-insensitive, edge-punctuation-normalized word prefix
/// between consecutive partial hypotheses (LocalAgreement-2) while monotonically extending
/// `existing_stable` so committed words never flicker in the composer.
pub fn stabilize_prefix(prev_text: &str, next_text: &str, existing_stable: &str) -> String {
    let existing_words: Vec<&str> = existing_stable.split_whitespace().collect();
    let prev_words: Vec<&str> = prev_text.split_whitespace().collect();
    let next_words: Vec<&str> = next_text.split_whitespace().collect();

    let common_len = prev_words
        .iter()
        .zip(next_words.iter())
        .take_while(|(prev, next)| normalize_match_token(prev) == normalize_match_token(next))
        .count();

    if common_len <= existing_words.len() {
        return existing_words.join(" ");
    }

    let extends_existing = existing_words
        .iter()
        .zip(next_words.iter())
        .all(|(stable, next)| normalize_match_token(stable) == normalize_match_token(next));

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

/// Per-utterance VAD diagnostics captured for the call-scoped audio debug switch (row 1083).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadUtteranceStats {
    pub speech_frames: usize,
    pub total_frames: usize,
    pub noise_floor_dbfs: f32,
    pub threshold_dbfs: f32,
}

/// Frame-based energy VAD for barge-in detection on 16 kHz mono signed 16-bit PCM.
#[derive(Debug, Clone)]
pub struct BargeInDetector {
    speech_threshold_dbfs: f32,
    min_speech_frames: usize,
    hangover_frames: usize,
    adaptive: bool,
    onset_min_dbfs: f32,
    continue_min_dbfs: f32,
    noise_floor_dbfs: f32,
    observed_idle: bool,
    steady_level: Option<(f32, usize)>,
    speaking: bool,
    speech_streak: usize,
    silence_streak: usize,
    utterance_speech_frames: usize,
    utterance_total_frames: usize,
    last_stats: Option<VadUtteranceStats>,
    pending_speech_ended: bool,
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
            adaptive: false,
            onset_min_dbfs: CALL_ONSET_MIN_DBFS,
            continue_min_dbfs: CALL_CONTINUE_MIN_DBFS,
            noise_floor_dbfs: CALL_INITIAL_NOISE_FLOOR_DBFS,
            observed_idle: false,
            steady_level: None,
            speaking: false,
            speech_streak: 0,
            silence_streak: 0,
            utterance_speech_frames: 0,
            utterance_total_frames: 0,
            last_stats: None,
            pending_speech_ended: false,
            pending: Vec::new(),
        }
    }

    /// Call-tuned adaptive VAD (row 1083): tracks the cellular line noise floor dynamically with
    /// onset/continuation hysteresis and a 600 ms hangover so quiet speakerphone voices and
    /// natural inter-word pauses stay intact as one utterance without extra endpoint delay.
    pub fn for_phone_call() -> Self {
        Self {
            speech_threshold_dbfs: CALL_ONSET_MIN_DBFS,
            min_speech_frames: CALL_MIN_SPEECH_FRAMES,
            hangover_frames: CALL_HANGOVER_FRAMES,
            adaptive: true,
            onset_min_dbfs: CALL_ONSET_MIN_DBFS,
            continue_min_dbfs: CALL_CONTINUE_MIN_DBFS,
            noise_floor_dbfs: CALL_INITIAL_NOISE_FLOOR_DBFS,
            observed_idle: false,
            steady_level: None,
            speaking: false,
            speech_streak: 0,
            silence_streak: 0,
            utterance_speech_frames: 0,
            utterance_total_frames: 0,
            last_stats: None,
            pending_speech_ended: false,
            pending: Vec::new(),
        }
    }

    /// Ends an utterance only after this many silent 20 ms frames.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) fn ending_after(mut self, frames: usize) -> Self {
        self.hangover_frames = frames;
        self
    }

    /// How many 20 ms frames the pause within the current utterance has lasted.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) fn pause_frames(&self) -> usize {
        self.silence_streak
    }

    pub fn onset_threshold_dbfs(&self) -> f32 {
        if self.adaptive {
            (self.noise_floor_dbfs + CALL_ONSET_MARGIN_DB)
                .clamp(self.onset_min_dbfs, CALL_ONSET_MAX_DBFS)
        } else {
            self.speech_threshold_dbfs
        }
    }

    pub fn continue_threshold_dbfs(&self) -> f32 {
        if self.adaptive {
            (self.onset_threshold_dbfs() - CALL_CONTINUE_HYSTERESIS_DB).max(self.continue_min_dbfs)
        } else {
            self.speech_threshold_dbfs
        }
    }

    pub fn noise_floor_dbfs(&self) -> f32 {
        self.noise_floor_dbfs
    }

    pub fn observed_idle(&self) -> bool {
        self.observed_idle
    }

    /// Seeds the adaptive noise floor from an already-open microphone stream (such as the
    /// wake-word listener) so post-wake speech starting at byte 0 is detected immediately,
    /// including quiet 1 m speech in a quiet room, without affecting phone calls or double press.
    pub fn with_initial_noise_floor(mut self, floor_dbfs: f32) -> Self {
        if self.adaptive {
            self.noise_floor_dbfs =
                floor_dbfs.clamp(CALL_MIN_NOISE_FLOOR_DBFS, CALL_MAX_NOISE_FLOOR_DBFS);
            self.onset_min_dbfs = HEY_PHONE_ONSET_MIN_DBFS;
            self.continue_min_dbfs = HEY_PHONE_CONTINUE_MIN_DBFS;
            self.observed_idle = true;
        }
        self
    }

    pub fn last_utterance_stats(&self) -> Option<VadUtteranceStats> {
        self.last_stats
    }

    pub fn reset(&mut self) {
        self.speaking = false;
        self.speech_streak = 0;
        self.silence_streak = 0;
        self.utterance_speech_frames = 0;
        self.utterance_total_frames = 0;
        self.last_stats = None;
        self.noise_floor_dbfs = CALL_INITIAL_NOISE_FLOOR_DBFS;
        self.pending_speech_ended = false;
        self.steady_level = None;
        self.observed_idle = false;
        self.pending.clear();
    }

    pub(crate) fn voiced_frame(&self) -> bool {
        self.speaking && self.silence_streak == 0
    }

    /// A pause within an active turn. Keep waiting for the normal endpoint before publishing text.
    pub(crate) fn ready_for_early_decode(&self, minimum: usize) -> bool {
        self.speaking && self.silence_streak >= 8 && self.utterance_speech_frames >= minimum
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Feeds 16 kHz mono signed 16-bit little-endian PCM bytes in any chunk size and
    /// returns all ordered barge-in transitions (`SpeechOnset`, `SpeechEnded`) observed
    /// across the completed 20 ms frames in this chunk.
    pub fn feed_pcm_events(&mut self, pcm_16khz_s16le: &[u8]) -> Vec<BargeInEvent> {
        self.pending_speech_ended = false;
        self.step_pcm_events(pcm_16khz_s16le)
    }

    /// Feeds 16 kHz mono signed 16-bit little-endian PCM bytes in any chunk size and
    /// returns the barge-in state transition observed across the completed 20 ms frames.
    ///
    /// If a single chunk triggers both `SpeechOnset` and `SpeechEnded` (ending silent),
    /// this call returns `SpeechOnset` and defers `SpeechEnded` to the next `feed_pcm`
    /// call unless speech starts again first.
    pub fn feed_pcm(&mut self, pcm_16khz_s16le: &[u8]) -> BargeInEvent {
        let events = self.step_pcm_events(pcm_16khz_s16le);
        let saw_onset = events.contains(&BargeInEvent::SpeechOnset);
        let saw_ended = events.contains(&BargeInEvent::SpeechEnded);

        if saw_onset {
            self.pending_speech_ended = !self.speaking;
            BargeInEvent::SpeechOnset
        } else if saw_ended || self.pending_speech_ended {
            self.pending_speech_ended = false;
            BargeInEvent::SpeechEnded
        } else if self.speaking {
            BargeInEvent::Speaking
        } else {
            BargeInEvent::Silent
        }
    }

    fn step_pcm_events(&mut self, pcm_16khz_s16le: &[u8]) -> Vec<BargeInEvent> {
        let mut events = Vec::new();
        let mut input = pcm_16khz_s16le;

        if !self.pending.is_empty() {
            let needed = VAD_FRAME_BYTES - self.pending.len();
            if input.len() < needed {
                self.pending.extend_from_slice(input);
                return events;
            }
            self.pending.extend_from_slice(&input[..needed]);
            input = &input[needed..];
            let frame = std::mem::take(&mut self.pending);
            match self.step_frame(&frame) {
                transition @ (BargeInEvent::SpeechOnset | BargeInEvent::SpeechEnded) => {
                    events.push(transition);
                }
                BargeInEvent::Silent | BargeInEvent::Speaking => {}
            }
        }

        let (frames, remainder) = input.as_chunks::<VAD_FRAME_BYTES>();
        for frame in frames {
            match self.step_frame(frame) {
                transition @ (BargeInEvent::SpeechOnset | BargeInEvent::SpeechEnded) => {
                    events.push(transition);
                }
                BargeInEvent::Silent | BargeInEvent::Speaking => {}
            }
        }
        if !remainder.is_empty() {
            self.pending.extend_from_slice(remainder);
        }

        events
    }

    // A line already above onset cannot reach the idle estimator. Only learn a
    // low, steady band here so the peaks and pauses of speech do not raise it.
    fn recover_line_noise(&mut self, rms: f32) {
        if rms > CALL_MAX_NOISE_FLOOR_DBFS || rms < self.continue_threshold_dbfs() {
            self.steady_level = None;
            return;
        }
        let (level, frames) = match self.steady_level {
            Some((level, frames)) if (rms - level).abs() <= 2.0 => (level, frames + 1),
            _ => (rms, 1),
        };
        // At startup a steady line can mask all idle frames. Once idle has
        // been observed, allow sustained vowels and require two seconds of
        // steady energy before adapting to a change in background noise.
        let required = if self.observed_idle { 100 } else { 25 };
        if frames < required {
            self.steady_level = Some((level, frames));
            return;
        }
        self.steady_level = None;
        self.noise_floor_dbfs = level;
        // Only discount an uninterrupted noise bed present from startup.
        // Never retroactively remove speech from an established turn.
        if !self.observed_idle && self.utterance_total_frames == frames - 1 {
            self.utterance_speech_frames = 0;
            self.silence_streak = frames - 1;
        }
        self.observed_idle = true;
    }

    fn step_frame(&mut self, frame: &[u8]) -> BargeInEvent {
        let rms = pcm16_rms_dbfs(frame);
        if self.adaptive {
            self.recover_line_noise(rms);
        }
        let onset_threshold = self.onset_threshold_dbfs();
        let continue_threshold = self.continue_threshold_dbfs();
        if !self.speaking {
            if rms >= onset_threshold {
                self.speech_streak += 1;
                if self.speech_streak >= self.min_speech_frames {
                    self.speaking = true;
                    self.silence_streak = 0;
                    self.utterance_speech_frames = self.speech_streak;
                    self.utterance_total_frames = self.speech_streak;
                    return BargeInEvent::SpeechOnset;
                }
            } else {
                self.speech_streak = 0;
                if self.adaptive {
                    self.observed_idle = true;
                    let clamped_rms =
                        rms.clamp(CALL_MIN_NOISE_FLOOR_DBFS, CALL_MAX_NOISE_FLOOR_DBFS);
                    let alpha = if clamped_rms < self.noise_floor_dbfs {
                        0.15
                    } else {
                        0.03
                    };
                    self.noise_floor_dbfs = (self.noise_floor_dbfs * (1.0 - alpha)
                        + clamped_rms * alpha)
                        .clamp(CALL_MIN_NOISE_FLOOR_DBFS, CALL_MAX_NOISE_FLOOR_DBFS);
                }
            }
            BargeInEvent::Silent
        } else {
            self.utterance_total_frames += 1;
            if rms >= continue_threshold {
                self.utterance_speech_frames += 1;
                self.silence_streak = 0;
                BargeInEvent::Speaking
            } else {
                self.silence_streak += 1;
                if self.silence_streak >= self.hangover_frames {
                    self.last_stats = Some(VadUtteranceStats {
                        speech_frames: self.utterance_speech_frames,
                        total_frames: self.utterance_total_frames,
                        noise_floor_dbfs: self.noise_floor_dbfs,
                        threshold_dbfs: onset_threshold,
                    });
                    self.speaking = false;
                    self.speech_streak = 0;
                    self.silence_streak = 0;
                    self.utterance_speech_frames = 0;
                    self.utterance_total_frames = 0;
                    BargeInEvent::SpeechEnded
                } else {
                    BargeInEvent::Speaking
                }
            }
        }
    }
}
