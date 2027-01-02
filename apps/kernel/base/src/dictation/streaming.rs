// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Streaming dictation partial hypotheses, LocalAgreement-2 prefix stabilization,
//! and PCM16 voice activity / barge-in detection.
use std::collections::HashMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::audio::{MAX_UPLOADS, UPLOAD_TTL};
use super::engine::TimedWord;
use crate::local::DICTATION_SAMPLE_RATE_HZ;

/// Maximum duration of a pause-bounded piece kept whole as left acoustic context for the
/// next piece (`3.5 s` at 16 kHz mono s16le = `112,000` bytes). Clauses up to this length always
/// re-decode from a clean silence pause boundary with zero mid-clause splicing.
pub const MAX_WHOLE_PIECE_CONTEXT_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 35 / 10;

/// Trailing audio overlap retained as acoustic context when a single continuous clause exceeds
/// [`MAX_WHOLE_PIECE_CONTEXT_BYTES`] (`2.0 s` = `64,000` bytes), keeping per-upload context
/// memory strictly O(1) (`<= 112 KB`) even on multi-minute recordings.
pub const OVERLAP_CONTEXT_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 2;

/// 0.5 s of 16 kHz mono signed 16-bit PCM (16,000 bytes) required before running
/// another local partial Whisper pass.
pub const MIN_PARTIAL_DELTA_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 / 2;

/// Minimum uncommitted speech duration (`0.5 s` = `16,000` bytes) before running a
/// non-committing open-clause live preview when no `>= 450 ms` pause has occurred yet.
pub const OPEN_PREVIEW_MIN_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 / 2;

/// Maximum uncommitted audio window (`15 s` = `480,000` bytes) decoded for a non-committing
/// open-clause live preview so continuous speech stays fast on long clauses.
pub const OPEN_PREVIEW_MAX_BYTES: usize = DICTATION_SAMPLE_RATE_HZ as usize * 2 * 15;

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

#[derive(Debug, Clone, Copy)]
struct AdaptiveProfile {
    initial_noise_floor_dbfs: f32,
    min_noise_floor_dbfs: f32,
    max_noise_floor_dbfs: f32,
    onset_margin_db: f32,
    onset_min_dbfs: f32,
    onset_max_dbfs: f32,
    continue_hysteresis_db: f32,
    continue_min_dbfs: f32,
    fast_down_alpha: f32,
    /// Number of initial idle frames that settle downward faster so a quiet room
    /// reaches its true noise floor within ~200 ms of opening the microphone.
    fast_init_frames: usize,
    fast_init_down_alpha: f32,
    /// When set to `Some((min_utterance_frames, short_hangover_frames))`, bursts
    /// shorter than `min_utterance_frames` (such as a start chime or knock) end
    /// after `short_hangover_frames` instead of holding a long utterance hangover.
    short_burst_hangover: Option<(usize, usize)>,
    /// Optional 2-stage cascaded 1-pole high-pass pole `a` (~215 Hz, -12 dB/oct) so
    /// phone microphones with DC offset or 50/100/150 Hz rumble measure voice-band energy.
    high_pass_alpha: Option<f64>,
    /// When non-zero, ignore exact digital zeros (`rms <= SILENCE_DBFS`) and skip this many
    /// initial non-zero idle frames before updating `noise_floor_dbfs` or `observed_idle`, so
    /// PipeWire/ALSA startup zeros and ADC ramp-up do not plunge the floor while quiet rooms
    /// still settle cleanly once warmup finishes.
    startup_warmup_frames: usize,
    /// Frame-to-level tolerance (dB) for `recover_line_noise`.
    steady_tolerance_db: f32,
    /// When set, `recover_line_noise` uses an EMA-smoothed steady level and while
    /// `speaking && observed_idle` tracks any steady elevated band `>= floor + margin`,
    /// breaking straddle deadlocks when room noise fluctuates across `continue_threshold`.
    straddle_recover_margin_db: Option<f32>,
}

const CALL_ADAPTIVE_PROFILE: AdaptiveProfile = AdaptiveProfile {
    initial_noise_floor_dbfs: CALL_INITIAL_NOISE_FLOOR_DBFS,
    min_noise_floor_dbfs: CALL_MIN_NOISE_FLOOR_DBFS,
    max_noise_floor_dbfs: CALL_MAX_NOISE_FLOOR_DBFS,
    onset_margin_db: CALL_ONSET_MARGIN_DB,
    onset_min_dbfs: CALL_ONSET_MIN_DBFS,
    onset_max_dbfs: CALL_ONSET_MAX_DBFS,
    continue_hysteresis_db: CALL_CONTINUE_HYSTERESIS_DB,
    continue_min_dbfs: CALL_CONTINUE_MIN_DBFS,
    fast_down_alpha: 0.15,
    fast_init_frames: 0,
    fast_init_down_alpha: 0.15,
    short_burst_hangover: None,
    high_pass_alpha: None,
    startup_warmup_frames: 0,
    steady_tolerance_db: 2.0,
    straddle_recover_margin_db: None,
};

/// Adaptive VAD profile for the phone's own microphone (double press): strips DC/low-frequency
/// microphone rumble (2-stage cascaded 1-pole high-pass, ~215 Hz, -12 dB/oct), ignores
/// PipeWire/ALSA startup zeros and a bounded 100 ms ADC ramp-up warmup, tracks quiet room floors
/// down to -82 dBFS without clamping at telephone-line bounds, sheds short start chimes quickly,
/// and recovers from rising/fluctuating room noise.
const PHONE_MIC_INITIAL_NOISE_FLOOR_DBFS: f32 = -48.0;
const PHONE_MIC_MIN_NOISE_FLOOR_DBFS: f32 = -82.0;
const PHONE_MIC_MAX_NOISE_FLOOR_DBFS: f32 = -36.0;
const PHONE_MIC_ONSET_MARGIN_DB: f32 = 7.5;
const PHONE_MIC_ONSET_MIN_DBFS: f32 = -68.0;
const PHONE_MIC_ONSET_MAX_DBFS: f32 = -28.0;
const PHONE_MIC_CONTINUE_HYSTERESIS_DB: f32 = 1.5;
const PHONE_MIC_CONTINUE_MIN_DBFS: f32 = -72.0;
const PHONE_MIC_SHORT_BURST_HANGOVER_FRAMES: usize = 25;
const PHONE_MIC_HIGH_PASS_ALPHA: f64 = 0.92;
const PHONE_MIC_STARTUP_WARMUP_FRAMES: usize = 5;

const PHONE_MIC_ADAPTIVE_PROFILE: AdaptiveProfile = AdaptiveProfile {
    initial_noise_floor_dbfs: PHONE_MIC_INITIAL_NOISE_FLOOR_DBFS,
    min_noise_floor_dbfs: PHONE_MIC_MIN_NOISE_FLOOR_DBFS,
    max_noise_floor_dbfs: PHONE_MIC_MAX_NOISE_FLOOR_DBFS,
    onset_margin_db: PHONE_MIC_ONSET_MARGIN_DB,
    onset_min_dbfs: PHONE_MIC_ONSET_MIN_DBFS,
    onset_max_dbfs: PHONE_MIC_ONSET_MAX_DBFS,
    continue_hysteresis_db: PHONE_MIC_CONTINUE_HYSTERESIS_DB,
    continue_min_dbfs: PHONE_MIC_CONTINUE_MIN_DBFS,
    fast_down_alpha: 0.04,
    fast_init_frames: 10,
    fast_init_down_alpha: 0.25,
    short_burst_hangover: Some((
        CALL_MIN_UTTERANCE_SPEECH_FRAMES,
        PHONE_MIC_SHORT_BURST_HANGOVER_FRAMES,
    )),
    high_pass_alpha: Some(PHONE_MIC_HIGH_PASS_ALPHA),
    startup_warmup_frames: PHONE_MIC_STARTUP_WARMUP_FRAMES,
    steady_tolerance_db: 4.0,
    straddle_recover_margin_db: Some(1.5),
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialHypothesis {
    pub text: String,
    pub stable_prefix: String,
    pub language: String,
    pub processed_bytes: u64,
}

/// Confirmed and provisional state carried across local pause-bounded pieces for one upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommittedLocalState {
    pub committed_bytes: u64,
    pub confirmed_raw_text: String,
    pub provisional_pcm: Vec<u8>,
    pub provisional_pcm_sliced: bool,
    pub provisional_raw_text: String,
    pub committed_text: String,
    pub language: String,
}

/// Snapshot of the current unconfirmed provisional audio context held before `committed_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProvisionalContext {
    pub committed_bytes: u64,
    pub pcm: Vec<u8>,
    pub sliced: bool,
}

/// Joins two non-empty transcript spans with a single ASCII space.
pub(crate) fn join_transcript_parts(left: &str, right: &str) -> String {
    match (left.trim(), right.trim()) {
        ("", right) => right.to_owned(),
        (left, "") => left.to_owned(),
        (left, right) => format!("{left} {right}"),
    }
}

/// Withholds a tentative sentence-final `.` at the end of an unconfirmed provisional piece while
/// the person is still speaking (preserving `...`, `?`, `!`). Finalization on Stop restores it.
pub(crate) fn strip_tentative_end_period(text: &str) -> String {
    let trimmed = text.trim_end();
    if trimmed.ends_with('.') && !trimmed.ends_with("...") {
        trimmed[..trimmed.len() - 1].trim_end().to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Bounds retained provisional context PCM to O(1) memory: keeps the full piece when
/// `<= MAX_WHOLE_PIECE_CONTEXT_BYTES` (3.5 s, clean pause boundary), otherwise retains only
/// the trailing `OVERLAP_CONTEXT_BYTES` (2.0 s) and marks `sliced = true`.
fn retain_provisional_pcm(pcm: &[u8]) -> (Vec<u8>, bool) {
    if pcm.len() <= MAX_WHOLE_PIECE_CONTEXT_BYTES {
        (pcm.to_vec(), false)
    } else {
        let start = (pcm.len() - OVERLAP_CONTEXT_BYTES) & !1;
        (pcm[start..].to_vec(), true)
    }
}

/// Merges a right-context re-decode (`overlap_text`) onto the previous provisional clause
/// (`prev_raw`) when the previous clause exceeded `3.5 s` and only its trailing `2.0 s` was
/// re-decoded, preserving early words intact while letting updated right-context wording/punctuation
/// win cleanly with zero doubled words at the seam.
///
/// Searches `overlap_text` forward from index 0 bounded to the leading overlap prefix (`ws <= 4`)
/// so a repeated phrase later in a new clause or Stop tail can never delete intervening words.
/// When `overlap_only` is true (the caller already split off post-cut tail words), failing to find
/// an anchor keeps `prev_raw` intact instead of duplicating the 2 s overlap.
pub(crate) fn stitch_context_tail(
    prev_raw: &str,
    overlap_text: &str,
    overlap_only: bool,
) -> String {
    let prev_words: Vec<&str> = prev_raw.split_whitespace().collect();
    let win_words: Vec<&str> = overlap_text.split_whitespace().collect();
    if prev_words.is_empty() {
        return win_words.join(" ");
    }
    if win_words.is_empty() {
        return prev_words.join(" ");
    }
    let pn: Vec<String> = prev_words
        .iter()
        .map(|w| normalize_match_token(w))
        .collect();
    let wn: Vec<String> = win_words.iter().map(|w| normalize_match_token(w)).collect();
    let max_ov = pn.len().min(wn.len());
    let mut best: Option<(usize, usize)> = None;
    if max_ov >= 2 {
        'search: for ov in (2..=max_ov).rev() {
            let max_disc = if ov >= 3 {
                (pn.len() - ov).min(12)
            } else {
                (pn.len() - ov).min(6)
            };
            let max_ws = (wn.len() - ov).min(4);
            for disc in 0..=max_disc {
                let anc = pn.len() - ov - disc;
                for ws in 0..=max_ws {
                    if pn[anc..anc + ov] == wn[ws..ws + ov] {
                        best = Some((anc, ws));
                        break 'search;
                    }
                }
            }
        }
    }
    if best.is_none() && wn[0] == pn[pn.len() - 1] {
        best = Some((pn.len() - 1, 0));
    }
    if let Some((anc, ws)) = best {
        let mut out = Vec::with_capacity(anc + win_words.len() - ws);
        out.extend_from_slice(&prev_words[..anc]);
        out.extend_from_slice(&win_words[ws..]);
        out.join(" ")
    } else if overlap_only {
        prev_words.join(" ")
    } else {
        join_transcript_parts(prev_raw, overlap_text)
    }
}

pub(crate) struct ContextSplit {
    pub(crate) left: String,
    pub(crate) right: String,
    /// When the first word kept provisional in `right` started inside `ctx_pcm` (a word whose
    /// content tokens span the acoustic cut, e.g. `"1.5."` with `"1"` before `cut_s` and `"5"`
    /// after), the even byte offset inside `ctx_pcm` from which provisional audio must be
    /// retained so the next pause or Stop hears the full cross-cut word without duplicating or
    /// dropping either half. `None` when all `right` words started at or after `cut_s`.
    pub(crate) right_ctx_start_byte: Option<usize>,
}

/// Splits a combined `[context + new_piece]` decode into confirmed left text and provisional
/// right text. Uses word content spans (`end_secs < cut_s`) when timestamps are available so
/// trailing punctuation emitted inside the silence gap never strands a completed word while a
/// word whose content tokens span `cut_s` stays provisional, falling back to suffix/prefix
/// alignment for engines without word timestamps.
pub(crate) fn split_context_decode(
    ctx_bytes: usize,
    prev_raw: &str,
    heard_raw: &str,
    heard_words: &[TimedWord],
) -> ContextSplit {
    if !heard_words.is_empty() {
        let cut_s = ctx_bytes as f32 / (DICTATION_SAMPLE_RATE_HZ as f32 * 2.0);
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut last_left_end_secs: Option<f32> = None;
        let mut first_right_start_secs: Option<f32> = None;
        for w in heard_words {
            let word_end = w.end_secs.max(w.start_secs);
            if right.is_empty() && word_end < cut_s {
                left.push(w.text.as_str());
                last_left_end_secs = Some(word_end);
            } else {
                if first_right_start_secs.is_none() {
                    first_right_start_secs = Some(w.start_secs);
                }
                right.push(w.text.as_str());
            }
        }
        let right_ctx_start_byte = first_right_start_secs
            .filter(|&start_s| start_s < cut_s)
            .map(|start_s| {
                let lead_s = match last_left_end_secs {
                    Some(prev_end) if prev_end < start_s => {
                        ((prev_end + start_s) * 0.5).max(start_s - 0.16)
                    }
                    _ => (start_s - 0.16).max(0.0),
                };
                let byte = ((lead_s.max(0.0) * DICTATION_SAMPLE_RATE_HZ as f32 * 2.0).floor()
                    as usize)
                    & !1;
                byte.min(ctx_bytes & !1)
            });
        return ContextSplit {
            left: left.join(" "),
            right: right.join(" "),
            right_ctx_start_byte,
        };
    }
    let prev_words: Vec<&str> = prev_raw.split_whitespace().collect();
    let win_words: Vec<&str> = heard_raw.split_whitespace().collect();
    if prev_words.is_empty() || win_words.is_empty() {
        return ContextSplit {
            left: String::new(),
            right: win_words.join(" "),
            right_ctx_start_byte: None,
        };
    }
    let pn: Vec<String> = prev_words
        .iter()
        .map(|w| normalize_match_token(w))
        .collect();
    let wn: Vec<String> = win_words.iter().map(|w| normalize_match_token(w)).collect();
    if wn.len() > pn.len() && wn.starts_with(&pn) {
        return ContextSplit {
            left: win_words[..pn.len()].join(" "),
            right: win_words[pn.len()..].join(" "),
            right_ctx_start_byte: None,
        };
    }
    // Align the suffix of `prev_raw` near the expected boundary (`pn.len() +/- 2`) so a
    // contraction/expansion inside `prev_raw` (e.g. "I will" -> "I'll", "don't" -> "do not")
    // places the split right after the actual final word of `prev_raw` rather than at `ws + pn.len()`.
    let min_end = pn.len().saturating_sub(2).max(1);
    let max_end = (pn.len() + 2).min(wn.len().saturating_sub(1));
    if min_end <= max_end {
        let max_suf = pn.len().min(max_end);
        for suf in (2..=max_suf).rev() {
            let p_suf = &pn[pn.len() - suf..];
            let mut best_end: Option<usize> = None;
            for end in min_end..=max_end {
                if end >= suf && wn[end - suf..end] == *p_suf {
                    let dist = end.abs_diff(pn.len());
                    if best_end.is_none_or(|b| dist < b.abs_diff(pn.len())) {
                        best_end = Some(end);
                    }
                }
            }
            if let Some(end) = best_end {
                return ContextSplit {
                    left: win_words[..end].join(" "),
                    right: win_words[end..].join(" "),
                    right_ctx_start_byte: None,
                };
            }
        }
        // Single-word suffix match if prefix also anchors `prev_raw` (including contractions/expansions
        // like "I will" -> "I'll" or "we are" -> "we're" where the first token shares a prefix).
        let p_last = &pn[pn.len() - 1];
        let prefix_compatible = !pn[0].is_empty()
            && !wn[0].is_empty()
            && (wn[0] == pn[0] || wn[0].starts_with(&pn[0]) || pn[0].starts_with(&wn[0]));
        if !p_last.is_empty() && pn.len() >= 2 && prefix_compatible {
            let mut best_end: Option<usize> = None;
            for end in min_end..=max_end {
                if wn[end - 1] == *p_last {
                    let dist = end.abs_diff(pn.len());
                    if best_end.is_none_or(|b| dist < b.abs_diff(pn.len())) {
                        best_end = Some(end);
                    }
                }
            }
            if let Some(end) = best_end {
                return ContextSplit {
                    left: win_words[..end].join(" "),
                    right: win_words[end..].join(" "),
                    right_ctx_start_byte: None,
                };
            }
        }
    }
    // Fallback: tolerate a 1-word revision at the very end of `prev_raw` when prefix matches at index 0.
    if pn.len() >= 2 && wn.len() > pn.len() {
        let ov = pn.len() - 1;
        if pn[..ov] == wn[..ov] {
            return ContextSplit {
                left: win_words[..pn.len()].join(" "),
                right: win_words[pn.len()..].join(" "),
                right_ctx_start_byte: None,
            };
        }
    }
    ContextSplit {
        left: String::new(),
        right: win_words.join(" "),
        right_ctx_start_byte: None,
    }
}

#[derive(Debug, Clone)]
struct PartialState {
    generation: u64,
    last_processed_bytes: u64,
    window_start_bytes: u64,
    committed_bytes: u64,
    confirmed_raw_text: String,
    provisional_pcm: Vec<u8>,
    provisional_pcm_sliced: bool,
    provisional_raw_text: String,
    committed_text: String,
    open_preview_prev: String,
    open_preview_stable: String,
    open_preview_window_start: u64,
    owner_matched: bool,
    finalizing: bool,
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn cached_if_fresh_at(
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

    pub fn cached_if_fresh_with_delta_at(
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
                    processed_bytes: if entry.committed_bytes > 0 {
                        entry.committed_bytes
                    } else {
                        entry.last_processed_bytes
                    },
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

    pub fn latest_at(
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
                    processed_bytes: if entry.committed_bytes > 0 {
                        entry.committed_bytes
                    } else {
                        entry.last_processed_bytes
                    },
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

    pub fn record_at(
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
                committed_bytes: 0,
                confirmed_raw_text: String::new(),
                provisional_pcm: Vec::new(),
                provisional_pcm_sliced: false,
                provisional_raw_text: String::new(),
                committed_text: String::new(),
                open_preview_prev: String::new(),
                open_preview_stable: String::new(),
                open_preview_window_start: 0,
                owner_matched: false,
                finalizing: false,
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

    /// Returns the committed byte watermark for `(owner, upload_id, generation)` (0 if none).
    pub fn committed_bytes(&mut self, owner: &str, upload_id: &str, generation: u64) -> u64 {
        self.evict_expired(Instant::now());
        self.entries
            .get(&(owner.to_string(), upload_id.to_string()))
            .filter(|entry| entry.generation == generation)
            .map_or(0, |entry| entry.committed_bytes)
    }

    /// Returns the current unconfirmed provisional audio context held before `committed_bytes`.
    pub(crate) fn provisional_context(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
    ) -> ProvisionalContext {
        self.evict_expired(Instant::now());
        self.entries
            .get(&(owner.to_string(), upload_id.to_string()))
            .filter(|entry| entry.generation == generation)
            .map_or(
                ProvisionalContext {
                    committed_bytes: 0,
                    pcm: Vec::new(),
                    sliced: false,
                },
                |entry| ProvisionalContext {
                    committed_bytes: entry.committed_bytes,
                    pcm: entry.provisional_pcm.clone(),
                    sliced: entry.provisional_pcm_sliced,
                },
            )
    }

    /// Returns true when an earlier piece in `(owner, upload_id, generation)` matched the owner voice.
    pub fn owner_matched(&mut self, owner: &str, upload_id: &str, generation: u64) -> bool {
        self.evict_expired(Instant::now());
        self.entries
            .get(&(owner.to_string(), upload_id.to_string()))
            .is_some_and(|entry| entry.generation == generation && entry.owner_matched)
    }

    /// Records that `(owner, upload_id, generation)` matched the enrolled owner voice so later
    /// pieces and the final uncommitted tail continue dropping `AnotherVoice` segments.
    pub fn mark_owner_matched(&mut self, owner: &str, upload_id: &str, generation: u64) {
        let now = Instant::now();
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.generation == generation {
                entry.owner_matched = true;
                entry.touched = now;
                return;
            }
            if generation < entry.generation {
                return;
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
        self.entries.insert(
            key,
            PartialState {
                generation,
                last_processed_bytes: 0,
                window_start_bytes: 0,
                committed_bytes: 0,
                confirmed_raw_text: String::new(),
                provisional_pcm: Vec::new(),
                provisional_pcm_sliced: false,
                provisional_raw_text: String::new(),
                committed_text: String::new(),
                open_preview_prev: String::new(),
                open_preview_stable: String::new(),
                open_preview_window_start: 0,
                owner_matched: true,
                finalizing: false,
                previous_text: String::new(),
                stable_prefix: String::new(),
                language: String::new(),
                slow: false,
                touched: now,
            },
        );
    }

    /// Returns true once `begin_finalizing` has frozen `(owner, upload_id, generation)` for Stop.
    pub fn is_finalizing(&mut self, owner: &str, upload_id: &str, generation: u64) -> bool {
        self.evict_expired(Instant::now());
        self.entries
            .get(&(owner.to_string(), upload_id.to_string()))
            .is_some_and(|entry| entry.generation == generation && entry.finalizing)
    }

    /// Freezes `committed_bytes` for `(owner, upload_id, generation)` when Stop begins
    /// final owner-voice filtering, so in-flight partials can never advance `committed_bytes`
    /// while async filtering awaits. Returns the frozen `committed_bytes`.
    pub fn begin_finalizing(&mut self, owner: &str, upload_id: &str, generation: u64) -> u64 {
        let now = Instant::now();
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.generation == generation {
                entry.finalizing = true;
                entry.open_preview_prev.clear();
                entry.open_preview_stable.clear();
                entry.open_preview_window_start = 0;
                entry.touched = now;
                return entry.committed_bytes;
            }
            if generation < entry.generation {
                return entry.committed_bytes;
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
        self.entries.insert(
            key,
            PartialState {
                generation,
                last_processed_bytes: 0,
                window_start_bytes: 0,
                committed_bytes: 0,
                confirmed_raw_text: String::new(),
                provisional_pcm: Vec::new(),
                provisional_pcm_sliced: false,
                provisional_raw_text: String::new(),
                committed_text: String::new(),
                open_preview_prev: String::new(),
                open_preview_stable: String::new(),
                open_preview_window_start: 0,
                owner_matched: false,
                finalizing: true,
                previous_text: String::new(),
                stable_prefix: String::new(),
                language: String::new(),
                slow: false,
                touched: now,
            },
        );
        0
    }

    /// Advances the scan watermark when uncommitted audio has no `>= 450 ms` pause yet,
    /// returning the already-committed text without running a redundant decode.
    pub fn mark_scanned(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        scanned_bytes: u64,
        fallback_language: &str,
    ) -> PartialHypothesis {
        let now = Instant::now();
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.generation == generation {
                if !entry.finalizing {
                    entry.last_processed_bytes = entry.last_processed_bytes.max(scanned_bytes);
                }
                entry.touched = now;
                let lang = if entry.language.is_empty() {
                    fallback_language.to_string()
                } else {
                    entry.language.clone()
                };
                let (text, stable_prefix) = if entry.committed_text.is_empty()
                    && entry.open_preview_stable.is_empty()
                {
                    (entry.open_preview_prev.clone(), String::new())
                } else {
                    let display =
                        join_transcript_parts(&entry.committed_text, &entry.open_preview_stable);
                    (display.clone(), display)
                };
                return PartialHypothesis {
                    text,
                    stable_prefix,
                    language: lang,
                    processed_bytes: entry.committed_bytes,
                };
            }
            if generation < entry.generation {
                return PartialHypothesis {
                    text: entry.committed_text.clone(),
                    stable_prefix: entry.committed_text.clone(),
                    language: entry.language.clone(),
                    processed_bytes: entry.committed_bytes,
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
        self.entries.insert(
            key,
            PartialState {
                generation,
                last_processed_bytes: scanned_bytes,
                window_start_bytes: 0,
                committed_bytes: 0,
                confirmed_raw_text: String::new(),
                provisional_pcm: Vec::new(),
                provisional_pcm_sliced: false,
                provisional_raw_text: String::new(),
                committed_text: String::new(),
                open_preview_prev: String::new(),
                open_preview_stable: String::new(),
                open_preview_window_start: 0,
                owner_matched: false,
                finalizing: false,
                previous_text: String::new(),
                stable_prefix: String::new(),
                language: fallback_language.to_string(),
                slow: false,
                touched: now,
            },
        );
        PartialHypothesis {
            text: String::new(),
            stable_prefix: String::new(),
            language: fallback_language.to_string(),
            processed_bytes: 0,
        }
    }

    /// Records one pause-ended local piece decoded together with the previous provisional
    /// audio context (`ctx_bytes`). Words whose content end timestamp precedes `ctx_bytes` now have
    /// context on both sides and become final (`confirmed_raw_text`); the newly ended piece stays
    /// provisional (`provisional_pcm`/`provisional_raw_text`) with any tentative trailing `.`
    /// withheld while still listening.
    ///
    /// Requires `entry.committed_bytes == expected_committed_start` and `!entry.finalizing` so a
    /// concurrent partial snapshotted before an earlier partial committed (or after Stop began
    /// finalizing) can never double words or shift the finalization offset.
    #[allow(clippy::too_many_arguments)]
    pub fn record_context_piece<F>(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        expected_committed_start: u64,
        new_committed_bytes: u64,
        scanned_bytes: u64,
        ctx_bytes: usize,
        ctx_was_sliced: bool,
        new_piece_pcm: &[u8],
        raw_window_text: &str,
        heard_words: &[TimedWord],
        piece_dropped: bool,
        language: &str,
        format_raw: F,
    ) -> PartialHypothesis
    where
        F: FnOnce(&str) -> String,
    {
        let now = Instant::now();
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        let raw = raw_window_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        if let Some(entry) = self.entries.get_mut(&key) {
            if generation < entry.generation {
                return PartialHypothesis {
                    text: entry.committed_text.clone(),
                    stable_prefix: entry.stable_prefix.clone(),
                    language: entry.language.clone(),
                    processed_bytes: entry.committed_bytes,
                };
            }
            if entry.generation == generation {
                if entry.finalizing || entry.committed_bytes != expected_committed_start {
                    entry.touched = now;
                    return PartialHypothesis {
                        text: entry.committed_text.clone(),
                        stable_prefix: entry.stable_prefix.clone(),
                        language: entry.language.clone(),
                        processed_bytes: entry.committed_bytes,
                    };
                }
                if new_committed_bytes > entry.committed_bytes {
                    if !piece_dropped && !raw.is_empty() {
                        if ctx_bytes > 0 {
                            let split = split_context_decode(
                                ctx_bytes,
                                &entry.provisional_raw_text,
                                &raw,
                                heard_words,
                            );
                            if !split.left.is_empty() {
                                let confirmed_chunk =
                                    if ctx_was_sliced && !entry.provisional_raw_text.is_empty() {
                                        stitch_context_tail(
                                            &entry.provisional_raw_text,
                                            &split.left,
                                            true,
                                        )
                                    } else {
                                        split.left
                                    };
                                entry.confirmed_raw_text = join_transcript_parts(
                                    &entry.confirmed_raw_text,
                                    &confirmed_chunk,
                                );
                                let (kept_pcm, kept_sliced) = match split.right_ctx_start_byte {
                                    Some(start_byte)
                                        if start_byte < entry.provisional_pcm.len() =>
                                    {
                                        let ctx_tail = &entry.provisional_pcm[start_byte..];
                                        let mut combined = Vec::with_capacity(
                                            ctx_tail.len() + new_piece_pcm.len(),
                                        );
                                        combined.extend_from_slice(ctx_tail);
                                        combined.extend_from_slice(new_piece_pcm);
                                        retain_provisional_pcm(&combined)
                                    }
                                    _ => retain_provisional_pcm(new_piece_pcm),
                                };
                                entry.provisional_pcm = kept_pcm;
                                entry.provisional_pcm_sliced = kept_sliced;
                                entry.provisional_raw_text = split.right;
                            } else {
                                // Phrase fused across the pause (e.g. "425" spanning pause):
                                // keep the combined phrase provisional until the next pause or Stop.
                                entry.provisional_raw_text = if ctx_was_sliced
                                    && !entry.provisional_raw_text.is_empty()
                                {
                                    stitch_context_tail(&entry.provisional_raw_text, &raw, false)
                                } else {
                                    raw
                                };
                                let mut combined_pcm = Vec::with_capacity(
                                    entry.provisional_pcm.len() + new_piece_pcm.len(),
                                );
                                combined_pcm.extend_from_slice(&entry.provisional_pcm);
                                combined_pcm.extend_from_slice(new_piece_pcm);
                                let (kept_pcm, kept_sliced) = retain_provisional_pcm(&combined_pcm);
                                entry.provisional_pcm = kept_pcm;
                                entry.provisional_pcm_sliced = kept_sliced;
                            }
                        } else {
                            let (kept_pcm, kept_sliced) = retain_provisional_pcm(new_piece_pcm);
                            entry.provisional_pcm = kept_pcm;
                            entry.provisional_pcm_sliced = kept_sliced;
                            entry.provisional_raw_text = raw;
                        }
                        let combined_raw = join_transcript_parts(
                            &entry.confirmed_raw_text,
                            &entry.provisional_raw_text,
                        );
                        let display_raw = strip_tentative_end_period(&combined_raw);
                        entry.committed_text = if display_raw.is_empty() {
                            String::new()
                        } else {
                            format_raw(&display_raw)
                        };
                    }
                    entry.committed_bytes = new_committed_bytes;
                }
                entry.last_processed_bytes = entry
                    .last_processed_bytes
                    .max(scanned_bytes)
                    .max(new_committed_bytes);
                entry.previous_text = entry.committed_text.clone();
                entry.stable_prefix = entry.committed_text.clone();
                if !language.is_empty() {
                    entry.language = language.to_string();
                }
                entry.open_preview_prev.clear();
                entry.open_preview_stable.clear();
                entry.open_preview_window_start = 0;
                entry.touched = now;
                return PartialHypothesis {
                    text: entry.committed_text.clone(),
                    stable_prefix: entry.stable_prefix.clone(),
                    language: entry.language.clone(),
                    processed_bytes: entry.committed_bytes,
                };
            }
            self.entries.remove(&key);
        }

        if expected_committed_start != 0 {
            return PartialHypothesis {
                text: String::new(),
                stable_prefix: String::new(),
                language: language.to_string(),
                processed_bytes: 0,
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
        let processed_bytes = scanned_bytes.max(new_committed_bytes);
        let (provisional_pcm, provisional_pcm_sliced, provisional_raw_text, formatted) =
            if piece_dropped || raw.is_empty() {
                (Vec::new(), false, String::new(), String::new())
            } else {
                let (kept_pcm, kept_sliced) = retain_provisional_pcm(new_piece_pcm);
                let display_raw = strip_tentative_end_period(&raw);
                let formatted = if display_raw.is_empty() {
                    String::new()
                } else {
                    format_raw(&display_raw)
                };
                (kept_pcm, kept_sliced, raw, formatted)
            };
        self.entries.insert(
            key,
            PartialState {
                generation,
                last_processed_bytes: processed_bytes,
                window_start_bytes: 0,
                committed_bytes: new_committed_bytes,
                confirmed_raw_text: String::new(),
                provisional_pcm,
                provisional_pcm_sliced,
                provisional_raw_text,
                committed_text: formatted.clone(),
                open_preview_prev: String::new(),
                open_preview_stable: String::new(),
                open_preview_window_start: 0,
                owner_matched: false,
                finalizing: false,
                previous_text: formatted.clone(),
                stable_prefix: formatted.clone(),
                language: language.to_string(),
                slow: false,
                touched: now,
            },
        );
        PartialHypothesis {
            text: formatted.clone(),
            stable_prefix: formatted,
            language: language.to_string(),
            processed_bytes: new_committed_bytes,
        }
    }

    /// Records a non-committing open-clause live preview while the user is still speaking without
    /// a `>= 450 ms` pause. Stabilizes words via LocalAgreement-2 with a 1-word right-edge
    /// holdback so single-pass fragments never flicker, and appends the stable preview onto
    /// `committed_text` without advancing `committed_bytes` or touching `provisional_pcm`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_open_preview<F>(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
        expected_committed_start: u64,
        scanned_bytes: u64,
        raw_preview_text: &str,
        language: &str,
        format_raw: F,
    ) -> PartialHypothesis
    where
        F: FnOnce(&str) -> String,
    {
        let now = Instant::now();
        self.evict_expired(now);
        let key = (owner.to_string(), upload_id.to_string());
        let normalized = raw_preview_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let display_raw = strip_tentative_end_period(&normalized);
        let formatted = if display_raw.is_empty() {
            String::new()
        } else {
            format_raw(&display_raw)
        };

        let uncommitted_bytes = scanned_bytes.saturating_sub(expected_committed_start);
        let open_window_start =
            uncommitted_bytes.saturating_sub(OPEN_PREVIEW_MAX_BYTES as u64) & !1;

        if let Some(entry) = self.entries.get_mut(&key) {
            if generation < entry.generation {
                let display =
                    join_transcript_parts(&entry.committed_text, &entry.open_preview_stable);
                return PartialHypothesis {
                    text: display.clone(),
                    stable_prefix: display,
                    language: entry.language.clone(),
                    processed_bytes: entry.committed_bytes,
                };
            }
            if entry.generation == generation {
                if entry.finalizing || entry.committed_bytes != expected_committed_start {
                    entry.touched = now;
                    return PartialHypothesis {
                        text: entry.committed_text.clone(),
                        stable_prefix: entry.stable_prefix.clone(),
                        language: entry.language.clone(),
                        processed_bytes: entry.committed_bytes,
                    };
                }
                if !formatted.is_empty() {
                    let raw_aligned =
                        if open_window_start == 0 && entry.open_preview_window_start == 0 {
                            formatted
                        } else {
                            stitch_window_transcript(
                                &entry.open_preview_prev,
                                &entry.open_preview_stable,
                                &formatted,
                            )
                        };
                    let aligned =
                        ensure_starts_with_stable(&raw_aligned, &entry.open_preview_stable);
                    let prev_words: Vec<&str> =
                        entry.open_preview_prev.split_whitespace().collect();
                    let next_words: Vec<&str> = aligned.split_whitespace().collect();
                    let common_len = prev_words
                        .iter()
                        .zip(next_words.iter())
                        .take_while(|(p, n)| normalize_match_token(p) == normalize_match_token(n))
                        .count();
                    let safe_len = common_len.saturating_sub(1);
                    let existing_words: Vec<&str> =
                        entry.open_preview_stable.split_whitespace().collect();
                    if safe_len > existing_words.len()
                        && existing_words
                            .iter()
                            .zip(next_words.iter())
                            .all(|(s, n)| normalize_match_token(s) == normalize_match_token(n))
                    {
                        let mut combined = Vec::with_capacity(safe_len);
                        combined.extend_from_slice(&existing_words);
                        combined.extend_from_slice(&next_words[existing_words.len()..safe_len]);
                        entry.open_preview_stable = combined.join(" ");
                    }
                    entry.open_preview_prev = aligned;
                    entry.open_preview_window_start = open_window_start;
                }
                entry.last_processed_bytes = entry.last_processed_bytes.max(scanned_bytes);
                if !language.is_empty() {
                    entry.language = language.to_string();
                }
                let (text, stable_prefix) = if entry.committed_text.is_empty()
                    && entry.open_preview_stable.is_empty()
                {
                    (entry.open_preview_prev.clone(), String::new())
                } else {
                    let display =
                        join_transcript_parts(&entry.committed_text, &entry.open_preview_stable);
                    (display.clone(), display)
                };
                entry.previous_text = text.clone();
                entry.stable_prefix = stable_prefix.clone();
                entry.touched = now;
                return PartialHypothesis {
                    text,
                    stable_prefix,
                    language: entry.language.clone(),
                    processed_bytes: entry.committed_bytes,
                };
            }
            self.entries.remove(&key);
        }

        if expected_committed_start != 0 {
            return PartialHypothesis {
                text: String::new(),
                stable_prefix: String::new(),
                language: language.to_string(),
                processed_bytes: 0,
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
        self.entries.insert(
            key,
            PartialState {
                generation,
                last_processed_bytes: scanned_bytes,
                window_start_bytes: 0,
                committed_bytes: 0,
                confirmed_raw_text: String::new(),
                provisional_pcm: Vec::new(),
                provisional_pcm_sliced: false,
                provisional_raw_text: String::new(),
                committed_text: String::new(),
                open_preview_prev: formatted.clone(),
                open_preview_stable: String::new(),
                open_preview_window_start: open_window_start,
                owner_matched: false,
                finalizing: false,
                previous_text: formatted.clone(),
                stable_prefix: String::new(),
                language: language.to_string(),
                slow: false,
                touched: now,
            },
        );
        PartialHypothesis {
            text: formatted,
            stable_prefix: String::new(),
            language: language.to_string(),
            processed_bytes: 0,
        }
    }

    /// Consumes and returns the committed & provisional local state for `generation` when final
    /// `Transcribe` runs on Stop.
    pub(crate) fn take_committed(
        &mut self,
        owner: &str,
        upload_id: &str,
        generation: u64,
    ) -> Option<CommittedLocalState> {
        let entry = self
            .entries
            .remove(&(owner.to_string(), upload_id.to_string()))?;
        if entry.generation == generation && entry.committed_bytes > 0 {
            Some(CommittedLocalState {
                committed_bytes: entry.committed_bytes,
                confirmed_raw_text: entry.confirmed_raw_text,
                provisional_pcm: entry.provisional_pcm,
                provisional_pcm_sliced: entry.provisional_pcm_sliced,
                provisional_raw_text: entry.provisional_raw_text,
                committed_text: entry.committed_text,
                language: entry.language,
            })
        } else {
            None
        }
    }

    pub fn is_slow(&mut self, owner: &str, upload_id: &str, generation: u64) -> bool {
        self.evict_expired(Instant::now());
        self.entries
            .get(&(owner.to_string(), upload_id.to_string()))
            .is_some_and(|entry| entry.generation == generation && entry.slow)
    }

    pub fn mark_slow(&mut self, owner: &str, upload_id: &str, generation: u64) {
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

/// Computes RMS energy in dBFS after a 2-stage cascaded 1-pole high-pass filter
/// (`y1[n] = a*(y1[n-1]+x[n]-x[n-1])`, `y2[n] = a*(y2[n-1]+y1[n]-y1[n-1])`, ~215 Hz, -12 dB/oct)
/// so phone microphones with DC offset or 50/100/150 Hz hum report voice-band loudness.
fn pcm16_high_pass_rms_dbfs(pcm: &[u8], alpha: f64, state: &mut (f64, f64, f64, f64)) -> f32 {
    let samples = pcm.as_chunks::<2>().0;
    if samples.is_empty() {
        return SILENCE_DBFS;
    }
    let (mut prev_x1, mut prev_y1, mut prev_x2, mut prev_y2) = *state;
    let mut sum_sq = 0.0_f64;
    for pair in samples {
        let x = f64::from(i16::from_le_bytes(*pair)) / 32768.0;
        let y1 = alpha * (prev_y1 + x - prev_x1);
        prev_x1 = x;
        prev_y1 = y1;
        let y2 = alpha * (prev_y2 + y1 - prev_x2);
        prev_x2 = y1;
        prev_y2 = y2;
        sum_sq += y2 * y2;
    }
    *state = (prev_x1, prev_y1, prev_x2, prev_y2);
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
    adaptive: Option<AdaptiveProfile>,
    noise_floor_dbfs: f32,
    idle_frames: usize,
    startup_warmup_seen: usize,
    observed_idle: bool,
    steady_level: Option<(f32, usize)>,
    hpf_state: (f64, f64, f64, f64),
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
            adaptive: None,
            noise_floor_dbfs: CALL_INITIAL_NOISE_FLOOR_DBFS,
            idle_frames: 0,
            startup_warmup_seen: 0,
            observed_idle: false,
            steady_level: None,
            hpf_state: (0.0, 0.0, 0.0, 0.0),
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

    fn with_adaptive_profile(profile: AdaptiveProfile) -> Self {
        Self {
            speech_threshold_dbfs: profile.onset_min_dbfs,
            min_speech_frames: CALL_MIN_SPEECH_FRAMES,
            hangover_frames: CALL_HANGOVER_FRAMES,
            adaptive: Some(profile),
            noise_floor_dbfs: profile.initial_noise_floor_dbfs,
            idle_frames: 0,
            startup_warmup_seen: 0,
            observed_idle: false,
            steady_level: None,
            hpf_state: (0.0, 0.0, 0.0, 0.0),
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
        Self::with_adaptive_profile(CALL_ADAPTIVE_PROFILE)
    }

    /// Phone-microphone adaptive VAD (row 2500): follows quiet room floors with high-pass DC/hum
    /// rejection, startup zero/ADC-ramp protection, and moving-room floor recovery.
    pub fn for_phone_mic() -> Self {
        Self::with_adaptive_profile(PHONE_MIC_ADAPTIVE_PROFILE)
    }

    /// Ends an utterance only after this many silent 20 ms frames.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn ending_after(mut self, frames: usize) -> Self {
        self.hangover_frames = frames;
        self
    }

    /// How many 20 ms frames the pause within the current utterance has lasted.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn pause_frames(&self) -> usize {
        self.silence_streak
    }

    pub fn onset_threshold_dbfs(&self) -> f32 {
        if let Some(profile) = self.adaptive {
            (self.noise_floor_dbfs + profile.onset_margin_db)
                .clamp(profile.onset_min_dbfs, profile.onset_max_dbfs)
        } else {
            self.speech_threshold_dbfs
        }
    }

    pub fn continue_threshold_dbfs(&self) -> f32 {
        if let Some(profile) = self.adaptive {
            (self.onset_threshold_dbfs() - profile.continue_hysteresis_db)
                .max(profile.continue_min_dbfs)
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
        if let Some(profile) = self.adaptive.as_mut() {
            self.noise_floor_dbfs =
                floor_dbfs.clamp(profile.min_noise_floor_dbfs, profile.max_noise_floor_dbfs);
            profile.onset_min_dbfs = profile.onset_min_dbfs.min(HEY_PHONE_ONSET_MIN_DBFS);
            profile.continue_min_dbfs = profile.continue_min_dbfs.min(HEY_PHONE_CONTINUE_MIN_DBFS);
            self.observed_idle = true;
            self.startup_warmup_seen = profile.startup_warmup_frames;
        }
        self
    }

    pub fn last_utterance_stats(&self) -> Option<VadUtteranceStats> {
        self.last_stats
    }

    pub fn utterance_speech_frames(&self) -> usize {
        self.utterance_speech_frames
    }

    pub fn reset(&mut self) {
        self.speaking = false;
        self.speech_streak = 0;
        self.silence_streak = 0;
        self.utterance_speech_frames = 0;
        self.utterance_total_frames = 0;
        self.last_stats = None;
        self.noise_floor_dbfs = self
            .adaptive
            .map_or(CALL_INITIAL_NOISE_FLOOR_DBFS, |profile| {
                profile.initial_noise_floor_dbfs
            });
        self.idle_frames = 0;
        self.startup_warmup_seen = 0;
        self.pending_speech_ended = false;
        self.steady_level = None;
        self.observed_idle = false;
        self.hpf_state = (0.0, 0.0, 0.0, 0.0);
        self.pending.clear();
    }

    pub fn voiced_frame(&self) -> bool {
        self.speaking && self.silence_streak == 0
    }

    /// A pause within an active turn. Keep waiting for the normal endpoint before publishing text.
    pub fn ready_for_early_decode(&self, minimum: usize) -> bool {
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
    fn recover_line_noise(&mut self, rms: f32, profile: AdaptiveProfile) {
        let min_recover = match profile.straddle_recover_margin_db {
            Some(margin) if self.speaking && self.observed_idle => self.noise_floor_dbfs + margin,
            _ => self.continue_threshold_dbfs(),
        };
        if rms > profile.max_noise_floor_dbfs || rms < min_recover {
            self.steady_level = None;
            return;
        }
        let (level, frames) = match self.steady_level {
            Some((level, frames)) if (rms - level).abs() <= profile.steady_tolerance_db => {
                let next_level = if profile.straddle_recover_margin_db.is_some() {
                    level * 0.9 + rms * 0.1
                } else {
                    level
                };
                (next_level, frames + 1)
            }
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
        self.noise_floor_dbfs =
            level.clamp(profile.min_noise_floor_dbfs, profile.max_noise_floor_dbfs);
        // Only discount an uninterrupted noise bed present from startup.
        // Never retroactively remove speech from an established turn.
        if !self.observed_idle && self.utterance_total_frames < frames {
            self.utterance_speech_frames = 0;
            self.silence_streak = frames - 1;
        }
        self.observed_idle = true;
    }

    fn update_idle_noise_floor(&mut self, rms: f32, profile: AdaptiveProfile) {
        if profile.startup_warmup_frames > 0 {
            if rms <= SILENCE_DBFS {
                return;
            }
            if !self.observed_idle && self.startup_warmup_seen < profile.startup_warmup_frames {
                self.startup_warmup_seen += 1;
                return;
            }
        }
        self.observed_idle = true;
        let clamped_rms = rms.clamp(profile.min_noise_floor_dbfs, profile.max_noise_floor_dbfs);
        let alpha = if clamped_rms < self.noise_floor_dbfs {
            if self.idle_frames < profile.fast_init_frames {
                profile.fast_init_down_alpha
            } else {
                profile.fast_down_alpha
            }
        } else {
            0.03
        };
        self.idle_frames = self.idle_frames.saturating_add(1);
        self.noise_floor_dbfs = (self.noise_floor_dbfs * (1.0 - alpha) + clamped_rms * alpha)
            .clamp(profile.min_noise_floor_dbfs, profile.max_noise_floor_dbfs);
    }

    fn step_frame(&mut self, frame: &[u8]) -> BargeInEvent {
        let rms = match self.adaptive.and_then(|profile| profile.high_pass_alpha) {
            Some(alpha) => pcm16_high_pass_rms_dbfs(frame, alpha, &mut self.hpf_state),
            None => pcm16_rms_dbfs(frame),
        };
        if let Some(profile) = self.adaptive {
            self.recover_line_noise(rms, profile);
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
                if let Some(profile) = self.adaptive {
                    self.update_idle_noise_floor(rms, profile);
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
                let short_burst_hangover = self
                    .adaptive
                    .and_then(|profile| profile.short_burst_hangover)
                    .filter(|(min_frames, _)| self.utterance_speech_frames < *min_frames)
                    .map(|(_, short_hangover)| short_hangover);
                if short_burst_hangover.is_some() {
                    if let Some(profile) = self.adaptive {
                        self.update_idle_noise_floor(rms, profile);
                    }
                }
                let effective_hangover = match short_burst_hangover {
                    Some(short_hangover) => self.hangover_frames.min(short_hangover),
                    None => self.hangover_frames,
                };
                if self.silence_streak >= effective_hangover {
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
