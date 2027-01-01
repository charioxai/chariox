// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2557: foreground speech trim and owner-voice segment filter for open-phone dictation,
//! double-press talk, and "Hey phone".
//!
//! When an owner voice print is enrolled, voiced segments that are surely not the owner
//! (`VoiceMatch::AnotherVoice`, z < 1.0 spreads above strangers) are dropped while `Fits`,
//! `NotSure`, and isolated short utterances are always kept so the owner's sentence is never cut.
//! Even without a voice print, distant background chatter before or after foreground speech is
//! trimmed down to `[first_fg - 20 frames .. last_fg + 15 frames]` (35 frames of intentional
//! consonant padding).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::calls::caller_voice::{CallerVoiceCheck, VoiceMatch};
use crate::dictation::streaming::{pcm16_rms_dbfs, VAD_FRAME_BYTES};

/// Consonant lead kept before the first foreground / kept frame (20 * 20 ms = 400 ms).
pub const FOREGROUND_LEAD_FRAMES: usize = 20;
/// Consonant tail kept after the last foreground / kept frame (15 * 20 ms = 300 ms).
pub const FOREGROUND_TAIL_FRAMES: usize = 15;
/// Exact maximum non-foreground frames retained purely by intentional lead + tail padding.
pub const FOREGROUND_PADDING_FRAMES: usize = FOREGROUND_LEAD_FRAMES + FOREGROUND_TAIL_FRAMES;

/// Foreground speech margin below the foreground speaker's level (matches #4604's 10 dB rule).
const FOREGROUND_DROP_DB: f32 = 10.0;
/// Minimum speech margin above the measured noise floor for voiced frame detection.
const VOICED_ABOVE_FLOOR_DB: f32 = 8.0;
/// Absolute floor below which room hiss is never treated as voiced speech.
const VOICED_FLOOR_MIN_DBFS: f32 = -56.0;
/// Upper bound on the percentile noise-floor estimate: when speech fills >85% of a recording
/// with no silence gaps, the 15th percentile is speech itself rather than room noise.
const MAX_NOISE_FLOOR_DBFS: f32 = -48.0;
/// Minimum foreground frames required before amplitude trimming engages (ignores lone clicks).
const MIN_FOREGROUND_FRAMES: usize = 5;
/// Pause length that separates independent voiced spans (30 * 20 ms = 600 ms).
const PAUSE_SPLIT_FRAMES: usize = 30;
/// Minimum voiced frames inside a segment before running CAM++ (30 * 20 ms = 600 ms > 500 ms SHORTEST).
const MIN_CHECK_VOICED_FRAMES: usize = 30;
/// Maximum segment span before subdividing continuous talk without pauses (200 * 20 ms = 4.0 s).
const MAX_SEGMENT_FRAMES: usize = 200;
/// Maximum merged span when folding a tiny trailing fragment (< MIN_CHECK_VOICED_FRAMES) into the chunk.
const MAX_MERGED_SEGMENT_FRAMES: usize = 300;
/// Cap on voiced frames sent to a single speaker check (500 * 20 ms = 10.0 s).
const MAX_CHECK_FRAMES: usize = 500;
/// Minimum new frames between incremental segment scans during streaming (10 * 20 ms = 200 ms).
const STREAMING_SCAN_STRIDE_FRAMES: usize = 10;

/// Policy controlling when positively identified `VoiceMatch::AnotherVoice` segments are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerFilterMode {
    /// Open-phone microphone button: a guest holding the open phone who presses the mic button is
    /// deliberate, so drop `AnotherVoice` segments only when at least one segment in the same
    /// recording matches the owner (`VoiceMatch::Fits`). Otherwise keep the whole recording as on
    /// `main`.
    KeepUnlessOwnerFits,
    /// Locked phone (double press, "Hey phone"): drop positively identified `AnotherVoice`
    /// segments even when no owner segment is present; caller surfaces an explicit refusal sentence
    /// on the lock panel and sends nothing to the assistant.
    DropStrangerOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredSpeech {
    pub pcm: Vec<u8>,
    pub segments_checked: usize,
    pub segments_dropped: usize,
    pub foreground_trimmed: bool,
}

/// Whole-recording owner-filter output together with the exact dropped frame spans and per-frame
/// keep mask when at least one stranger segment was dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredRecording {
    pub speech: FilteredSpeech,
    pub dropped_frame_spans: Vec<(usize, usize)>,
    pub keep_mask: Vec<bool>,
}

impl FilteredRecording {
    /// Returns `true` when any positively identified stranger segment overlaps `[start_byte, end_byte)`.
    pub fn range_has_dropped_segment(&self, start_byte: usize, end_byte: usize) -> bool {
        if self.speech.segments_dropped == 0 || start_byte >= end_byte {
            return false;
        }
        let start_frame = start_byte / VAD_FRAME_BYTES;
        let end_frame = end_byte.div_ceil(VAD_FRAME_BYTES);
        self.dropped_frame_spans
            .iter()
            .any(|&(s, e)| s < end_frame && e > start_frame)
    }

    /// Slices the kept 20 ms frames from `heard[start_byte..end_byte]` using the recording-wide
    /// keep mask. Returns an empty `Vec` when no kept frames remain in the range.
    pub fn slice_kept_pcm(&self, heard: &[u8], start_byte: usize, end_byte: usize) -> Vec<u8> {
        let start_frame = start_byte / VAD_FRAME_BYTES;
        let end_frame = (end_byte / VAD_FRAME_BYTES).min(self.keep_mask.len());
        if start_frame >= end_frame {
            return Vec::new();
        }
        let kept_frames = self.keep_mask[start_frame..end_frame]
            .iter()
            .filter(|&&k| k)
            .count();
        if kept_frames == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(kept_frames * VAD_FRAME_BYTES);
        for frame in start_frame..end_frame {
            if self.keep_mask[frame] {
                let byte_start = frame * VAD_FRAME_BYTES;
                out.extend_from_slice(&heard[byte_start..byte_start + VAD_FRAME_BYTES]);
            }
        }
        out
    }
}

fn frame_dbfs_list(pcm: &[u8]) -> Vec<f32> {
    let (frames, _) = pcm.as_chunks::<VAD_FRAME_BYTES>();
    frames.iter().map(|frame| pcm16_rms_dbfs(frame)).collect()
}

fn percentile_sorted(sorted: &[f32], num: usize, den: usize) -> f32 {
    if sorted.is_empty() {
        return -120.0;
    }
    let idx = (sorted.len().saturating_sub(1) * num) / den.max(1);
    sorted[idx.min(sorted.len() - 1)]
}

/// Trims distant background chatter before and after foreground speech while preserving
/// `FOREGROUND_LEAD_FRAMES` (400 ms) before the first foreground frame and
/// `FOREGROUND_TAIL_FRAMES` (300 ms) after the last foreground frame.
///
/// Quiet speech spoken alone has no louder foreground above it and is kept untouched.
pub fn trim_dictation_foreground_pcm(pcm: &[u8]) -> (Vec<u8>, bool) {
    let dbs = frame_dbfs_list(pcm);
    let n_frames = dbs.len();
    if n_frames < MIN_FOREGROUND_FRAMES {
        return (pcm.to_vec(), false);
    }
    let mut sorted = dbs.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = percentile_sorted(&sorted, 15, 100).min(MAX_NOISE_FLOOR_DBFS);
    let voiced_thresh = (floor + VOICED_ABOVE_FLOOR_DB).max(VOICED_FLOOR_MIN_DBFS);

    let mut voiced_dbs: Vec<f32> = dbs
        .iter()
        .copied()
        .filter(|&db| db >= voiced_thresh)
        .collect();
    if voiced_dbs.len() < MIN_FOREGROUND_FRAMES {
        return (pcm.to_vec(), false);
    }
    voiced_dbs.sort_by(f32::total_cmp);
    // 90th percentile represents foreground level without letting one sharp click dominate.
    let fg_peak = percentile_sorted(&voiced_dbs, 90, 100);
    let fg_thresh = (fg_peak - FOREGROUND_DROP_DB).max(voiced_thresh);

    let mut first_fg = None;
    let mut last_fg = 0usize;
    let mut fg_count = 0usize;
    for (idx, &db) in dbs.iter().enumerate() {
        if db >= fg_thresh {
            if first_fg.is_none() {
                first_fg = Some(idx);
            }
            last_fg = idx;
            fg_count += 1;
        }
    }
    let Some(first_fg) = first_fg.filter(|_| fg_count >= MIN_FOREGROUND_FRAMES) else {
        return (pcm.to_vec(), false);
    };

    let keep_start = first_fg.saturating_sub(FOREGROUND_LEAD_FRAMES);
    let keep_end = (last_fg + 1 + FOREGROUND_TAIL_FRAMES).min(n_frames);
    if keep_start == 0 && keep_end == n_frames {
        return (pcm.to_vec(), false);
    }
    let start_byte = keep_start * VAD_FRAME_BYTES;
    let end_byte = (keep_end * VAD_FRAME_BYTES).min(pcm.len());
    (pcm[start_byte..end_byte].to_vec(), true)
}

#[derive(Clone, Copy)]
enum SegmentVerdict {
    Keep,
    Drop,
    Short,
}

#[derive(Clone, Copy)]
struct ScoredSegment {
    verdict: SegmentVerdict,
    is_fits: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SegmentKey {
    start: usize,
    end: usize,
    pcm_sha256: [u8; 32],
}

impl SegmentKey {
    fn new(start: usize, end: usize, check_pcm: &[u8]) -> Self {
        Self {
            start,
            end,
            pcm_sha256: Sha256::digest(check_pcm).into(),
        }
    }
}

/// Counts from a streaming owner-voice filter run (numbers only, never audio or words).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamingFilterStats {
    /// Finished segments queued to the background speaker check while audio was still arriving.
    pub segments_dispatched_live: usize,
    /// Final segments whose verdict was reused from the live cache with zero post-speech wait.
    pub segments_reused_from_cache: usize,
    /// Final segments scored after speech ended (typically only the trailing unclosed piece).
    pub segments_scored_after_end: usize,
}

fn voiced_threshold_from_sorted(sorted_dbs: &[f32]) -> f32 {
    let floor = percentile_sorted(sorted_dbs, 15, 100).min(MAX_NOISE_FLOOR_DBFS);
    (floor + VOICED_ABOVE_FLOOR_DB).max(VOICED_FLOOR_MIN_DBFS)
}

/// Collects voiced spans separated by pauses >= PAUSE_SPLIT_FRAMES (600 ms).
fn collect_raw_spans(voiced: &[bool]) -> Vec<(usize, usize)> {
    let n_frames = voiced.len();
    let mut raw_spans = Vec::new();
    let mut i = 0usize;
    while i < n_frames {
        if !voiced[i] {
            i += 1;
            continue;
        }
        let start = i;
        let mut last_voiced = i;
        let mut gap = 0usize;
        i += 1;
        while i < n_frames {
            if voiced[i] {
                last_voiced = i;
                gap = 0;
            } else {
                gap += 1;
                if gap >= PAUSE_SPLIT_FRAMES {
                    break;
                }
            }
            i += 1;
        }
        raw_spans.push((start, last_voiced + 1));
    }
    raw_spans
}

/// Subdivides a continuous voiced span into <= 4 s chunks, folding tiny trailing fragments
/// (< MIN_CHECK_VOICED_FRAMES) when total span stays <= MAX_MERGED_SEGMENT_FRAMES.
fn subdivide_span(s: usize, e: usize, out: &mut Vec<(usize, usize)>) {
    let mut cur = s;
    while cur < e {
        let mut nxt = (cur + MAX_SEGMENT_FRAMES).min(e);
        if e > nxt && (e - nxt) < MIN_CHECK_VOICED_FRAMES && (e - cur) <= MAX_MERGED_SEGMENT_FRAMES
        {
            nxt = e;
        }
        out.push((cur, nxt));
        cur = nxt;
    }
}

/// Extracts voiced frames in `[s, e)` for speaker scoring, or `None` when fewer than
/// `MIN_CHECK_VOICED_FRAMES` voiced frames exist (unscored `Short` segment).
fn segment_check_pcm(pcm: &[u8], voiced: &[bool], s: usize, e: usize) -> Option<Vec<u8>> {
    let voiced_indices: Vec<usize> = (s..e).filter(|&idx| voiced[idx]).collect();
    if voiced_indices.len() < MIN_CHECK_VOICED_FRAMES {
        return None;
    }
    let take_frames = voiced_indices.len().min(MAX_CHECK_FRAMES);
    let mut check_pcm = Vec::with_capacity(take_frames * VAD_FRAME_BYTES);
    for &idx in &voiced_indices[..take_frames] {
        let start_byte = idx * VAD_FRAME_BYTES;
        check_pcm.extend_from_slice(&pcm[start_byte..start_byte + VAD_FRAME_BYTES]);
    }
    Some(check_pcm)
}

async fn score_check_pcm(owner_check: &dyn CallerVoiceCheck, check_pcm: Vec<u8>) -> ScoredSegment {
    // Fail open on errors or NotSure so the owner's sentence is never cut.
    match owner_check.compare(check_pcm).await {
        Ok(VoiceMatch::AnotherVoice) => ScoredSegment {
            verdict: SegmentVerdict::Drop,
            is_fits: false,
        },
        Ok(VoiceMatch::Fits) => ScoredSegment {
            verdict: SegmentVerdict::Keep,
            is_fits: true,
        },
        Ok(VoiceMatch::NotSure) | Err(_) => ScoredSegment {
            verdict: SegmentVerdict::Keep,
            is_fits: false,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn assemble_filtered_recording(
    pcm: Vec<u8>,
    n_frames: usize,
    segments: &[(usize, usize)],
    verdicts: &[SegmentVerdict],
    segments_checked: usize,
    segments_dropped: usize,
    any_fits: bool,
    mode: OwnerFilterMode,
) -> FilteredRecording {
    // Open-phone rule: a guest holding the open phone who taps the mic button is deliberate.
    // Drop other voices ONLY when the owner (`Fits`) is somewhere in the same recording;
    // otherwise keep the whole recording as on `main`.
    if mode == OwnerFilterMode::KeepUnlessOwnerFits && !any_fits {
        return FilteredRecording {
            speech: FilteredSpeech {
                pcm,
                segments_checked,
                segments_dropped: 0,
                foreground_trimmed: false,
            },
            dropped_frame_spans: Vec::new(),
            keep_mask: Vec::new(),
        };
    }

    // 4. Drop ONLY positively identified `AnotherVoice` segments. Never infer speaker identity
    //    of an unscored `Short` segment from another segment so short owner replies ("Yes")
    //    after rejected speech are always preserved.
    let mut keep_mask = vec![false; n_frames];
    let mut dropped_frame_spans = Vec::new();
    for (&(s, e), &verdict) in segments.iter().zip(verdicts.iter()) {
        let keep = matches!(verdict, SegmentVerdict::Keep | SegmentVerdict::Short);
        if keep {
            let pad_start = s.saturating_sub(FOREGROUND_LEAD_FRAMES);
            let pad_end = (e + FOREGROUND_TAIL_FRAMES).min(n_frames);
            for slot in &mut keep_mask[pad_start..pad_end] {
                *slot = true;
            }
        } else {
            dropped_frame_spans.push((s, e));
        }
    }

    let kept_frames = keep_mask.iter().filter(|&&k| k).count();
    if kept_frames == 0 {
        return FilteredRecording {
            speech: FilteredSpeech {
                pcm: Vec::new(),
                segments_checked,
                segments_dropped,
                foreground_trimmed: false,
            },
            dropped_frame_spans,
            keep_mask: if segments_dropped > 0 {
                keep_mask
            } else {
                Vec::new()
            },
        };
    }

    let mut filtered = Vec::with_capacity(kept_frames * VAD_FRAME_BYTES);
    for (idx, &keep) in keep_mask.iter().enumerate() {
        if keep {
            let start_byte = idx * VAD_FRAME_BYTES;
            filtered.extend_from_slice(&pcm[start_byte..start_byte + VAD_FRAME_BYTES]);
        }
    }

    let (trimmed, foreground_trimmed) = trim_dictation_foreground_pcm(&filtered);
    FilteredRecording {
        speech: FilteredSpeech {
            pcm: trimmed,
            segments_checked,
            segments_dropped,
            foreground_trimmed,
        },
        dropped_frame_spans,
        keep_mask: if segments_dropped > 0 {
            keep_mask
        } else {
            Vec::new()
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn assemble_filtered_speech(
    pcm: Vec<u8>,
    n_frames: usize,
    segments: &[(usize, usize)],
    verdicts: &[SegmentVerdict],
    segments_checked: usize,
    segments_dropped: usize,
    any_fits: bool,
    mode: OwnerFilterMode,
) -> FilteredSpeech {
    assemble_filtered_recording(
        pcm,
        n_frames,
        segments,
        verdicts,
        segments_checked,
        segments_dropped,
        any_fits,
        mode,
    )
    .speech
}

struct WorkerShared {
    completed: Mutex<HashMap<SegmentKey, ScoredSegment>>,
    needed: Mutex<Option<HashSet<SegmentKey>>>,
    in_flight: Mutex<Option<SegmentKey>>,
}

struct WorkerHandle {
    cancelled: Arc<AtomicBool>,
    shared: Arc<WorkerShared>,
    handle: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    fn cancel_now(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }

    async fn drain_needed(
        mut self,
        needed: HashSet<SegmentKey>,
        dispatched: &HashSet<SegmentKey>,
    ) -> HashMap<SegmentKey, ScoredSegment> {
        // Tell the worker which keys are actually needed by finish() so any queued check
        // invalidated by a late noise-floor shift is skipped immediately instead of running.
        *self.shared.needed.lock().unwrap_or_else(|e| e.into_inner()) = Some(needed.clone());
        let in_flight_is_stale = self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|key| !needed.contains(&key));
        let any_needed_pending = !in_flight_is_stale && {
            let done = self
                .shared
                .completed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            needed
                .iter()
                .any(|key| dispatched.contains(key) && !done.contains_key(key))
        };
        if any_needed_pending {
            if let Some(handle) = self.handle.as_mut() {
                // Keep `self.handle` armed while awaiting so cancelling finish() drops
                // `WorkerHandle` and aborts the background worker immediately.
                let _ = handle.await;
                self.handle = None;
            }
        } else {
            self.cancel_now();
        }
        std::mem::take(
            &mut *self
                .shared
                .completed
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.cancel_now();
    }
}

/// Streams 16 kHz mono s16le PCM into the owner-voice segment filter while speech is being
/// recorded, so finished segments are scored in the background before the person stops speaking.
///
/// [`Self::push`] is synchronous and never blocks the microphone reader. At [`Self::finish`], the
/// exact batch segmentation runs over the complete recording and every segment whose voiced PCM
/// matches a live-scored segment byte-for-byte reuses its cached verdict immediately, leaving only
/// the trailing unclosed piece (and any segment affected by a late noise-floor shift) to be scored
/// after speech ends. Output is bit-for-bit identical to [`filter_pcm_for_owner`].
pub struct StreamingOwnerSegmentFilter {
    owner_check: Option<Arc<dyn CallerVoiceCheck>>,
    mode: OwnerFilterMode,
    expected_trailing_silence_frames: usize,
    pcm: Vec<u8>,
    dbs: Vec<f32>,
    sorted_dbs: Vec<f32>,
    dispatched_keys: HashSet<SegmentKey>,
    segments_dispatched_live: usize,
    tx: Option<mpsc::UnboundedSender<(SegmentKey, Vec<u8>)>>,
    worker: Option<WorkerHandle>,
    last_scan_frames: usize,
}

impl StreamingOwnerSegmentFilter {
    /// Creates a streaming filter for one recording. Spawns one ordered background worker on the
    /// current Tokio runtime when `owner_check` is `Some`.
    pub fn new(owner_check: Option<Arc<dyn CallerVoiceCheck>>, mode: OwnerFilterMode) -> Self {
        let (tx, worker) = match owner_check.as_ref() {
            Some(check) if tokio::runtime::Handle::try_current().is_ok() => {
                let (tx, mut rx) = mpsc::unbounded_channel::<(SegmentKey, Vec<u8>)>();
                let worker_check = Arc::clone(check);
                let cancelled = Arc::new(AtomicBool::new(false));
                let worker_cancelled = Arc::clone(&cancelled);
                let shared = Arc::new(WorkerShared {
                    completed: Mutex::new(HashMap::new()),
                    needed: Mutex::new(None),
                    in_flight: Mutex::new(None),
                });
                let worker_shared = Arc::clone(&shared);
                let handle = tokio::spawn(async move {
                    while let Some((key, check_pcm)) = rx.recv().await {
                        if worker_cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        let skip = worker_shared
                            .needed
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                            .is_some_and(|needed| !needed.contains(&key));
                        if skip {
                            continue;
                        }
                        *worker_shared
                            .in_flight
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(key);
                        let scored = score_check_pcm(worker_check.as_ref(), check_pcm).await;
                        *worker_shared
                            .in_flight
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        if worker_cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        worker_shared
                            .completed
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(key, scored);
                    }
                });
                (
                    Some(tx),
                    Some(WorkerHandle {
                        cancelled,
                        shared,
                        handle: Some(handle),
                    }),
                )
            }
            _ => (None, None),
        };
        Self {
            owner_check,
            mode,
            expected_trailing_silence_frames: 0,
            pcm: Vec::new(),
            dbs: Vec::new(),
            sorted_dbs: Vec::new(),
            dispatched_keys: HashSet::new(),
            segments_dispatched_live: 0,
            tx,
            worker,
            last_scan_frames: 0,
        }
    }

    /// Hints how many 20 ms trailing silence frames the caller's endpoint detector will append
    /// before calling `finish()` (for example `AutoEnd`'s 1.5 s pause = 75 frames).
    ///
    /// This only guides live cache-key prediction so the 10th-percentile noise floor estimated
    /// during speech matches the final threshold after the trailing pause arrives; `finish()`
    /// always evaluates the exact batch threshold over the real recording.
    pub fn with_expected_trailing_silence_frames(mut self, frames: usize) -> Self {
        self.expected_trailing_silence_frames = frames;
        self
    }

    fn predicted_voiced_threshold(&self) -> f32 {
        let n_frames = self.sorted_dbs.len();
        if n_frames == 0 {
            return VOICED_FLOOR_MIN_DBFS;
        }
        let extra = self.expected_trailing_silence_frames;
        if extra == 0 {
            return voiced_threshold_from_sorted(&self.sorted_dbs);
        }
        let floor_idx = (n_frames / 50).min(n_frames - 1);
        let room_floor = self.sorted_dbs[floor_idx];
        let total = n_frames + extra;
        let target_rank = (total.saturating_sub(1) * 15) / 100;
        let below_or_eq_floor = self
            .sorted_dbs
            .partition_point(|db| db.total_cmp(&room_floor).is_le());
        let raw_floor = if target_rank < below_or_eq_floor + extra {
            room_floor
        } else {
            self.sorted_dbs[(target_rank - extra).min(n_frames - 1)]
        };
        let floor = raw_floor.min(MAX_NOISE_FLOOR_DBFS);
        (floor + VOICED_ABOVE_FLOOR_DB).max(VOICED_FLOOR_MIN_DBFS)
    }

    /// Appends the next microphone chunk (any byte length, including partial 20 ms frames) without
    /// blocking and queues any newly closed voiced segments for background speaker scoring.
    pub fn push(&mut self, pcm_chunk: &[u8]) {
        if pcm_chunk.is_empty() {
            return;
        }
        self.pcm.extend_from_slice(pcm_chunk);
        if self.owner_check.is_none() {
            return;
        }
        let complete_frames = self.pcm.len() / VAD_FRAME_BYTES;
        while self.dbs.len() < complete_frames {
            let idx = self.dbs.len();
            let start = idx * VAD_FRAME_BYTES;
            let db = pcm16_rms_dbfs(&self.pcm[start..start + VAD_FRAME_BYTES]);
            self.dbs.push(db);
            let pos = self
                .sorted_dbs
                .partition_point(|existing| existing.total_cmp(&db).is_le());
            self.sorted_dbs.insert(pos, db);
        }
        if self.tx.is_none()
            || self.dbs.len().saturating_sub(self.last_scan_frames) < STREAMING_SCAN_STRIDE_FRAMES
        {
            return;
        }
        self.last_scan_frames = self.dbs.len();
        self.dispatch_closed_segments();
    }

    fn dispatch_closed_segments(&mut self) {
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        let n_frames = self.dbs.len();
        if n_frames < MIN_CHECK_VOICED_FRAMES {
            return;
        }
        let voiced_thresh = self.predicted_voiced_threshold();
        let voiced: Vec<bool> = self.dbs.iter().map(|&db| db >= voiced_thresh).collect();
        let raw_spans = collect_raw_spans(&voiced);
        let mut sub_segments = Vec::new();
        for (span_s, span_e) in raw_spans {
            let pause_closed = span_e + PAUSE_SPLIT_FRAMES <= n_frames;
            sub_segments.clear();
            subdivide_span(span_s, span_e, &mut sub_segments);
            for &(seg_s, seg_e) in &sub_segments {
                // A segment is immutable only when its enclosing span is already separated by a
                // full pause (>= 600 ms) OR when continuous speech has already continued at least
                // MIN_CHECK_VOICED_FRAMES past MAX_SEGMENT_FRAMES so the trailing-merge rule
                // cannot extend seg_e.
                let length_closed = seg_e - seg_s == MAX_SEGMENT_FRAMES
                    && span_e >= seg_e + MIN_CHECK_VOICED_FRAMES;
                if !pause_closed && !length_closed {
                    continue;
                }
                let Some(check_pcm) = segment_check_pcm(&self.pcm, &voiced, seg_s, seg_e) else {
                    continue;
                };
                let key = SegmentKey::new(seg_s, seg_e, &check_pcm);
                if self.dispatched_keys.insert(key) && tx.send((key, check_pcm)).is_ok() {
                    self.segments_dispatched_live += 1;
                }
            }
        }
    }

    /// Completes filtering and returns the exact same [`FilteredSpeech`] as
    /// [`filter_pcm_for_owner`].
    pub async fn finish(self) -> FilteredSpeech {
        self.finish_with_stats().await.0
    }

    /// Completes filtering and returns the whole-recording [`FilteredRecording`] including
    /// dropped frame spans and per-frame keep mask for piece-level slicing.
    pub async fn finish_recording(mut self) -> FilteredRecording {
        let pcm = std::mem::take(&mut self.pcm);
        let dbs = std::mem::take(&mut self.dbs);
        let sorted_dbs = std::mem::take(&mut self.sorted_dbs);
        self.finish_inner_recording(pcm, dbs, sorted_dbs).await.0
    }

    /// Completes filtering for a finalized PCM buffer (for example after a mid-speech cut trims
    /// trailing bytes or appends cut silence), reusing every cached live-scored verdict whose
    /// `(start, end, sha256(check_pcm))` matches byte-for-byte. Output is bit-for-bit identical
    /// to `filter_pcm_for_owner(final_pcm, owner_check, mode)`.
    pub async fn finish_for_pcm(self, final_pcm: Vec<u8>) -> FilteredSpeech {
        self.finish_for_pcm_with_stats(final_pcm).await.0
    }

    /// Completes filtering and returns both the [`FilteredSpeech`] and live-vs-tail counters.
    pub async fn finish_with_stats(mut self) -> (FilteredSpeech, StreamingFilterStats) {
        let pcm = std::mem::take(&mut self.pcm);
        let dbs = std::mem::take(&mut self.dbs);
        let sorted_dbs = std::mem::take(&mut self.sorted_dbs);
        let (rec, stats) = self.finish_inner_recording(pcm, dbs, sorted_dbs).await;
        (rec.speech, stats)
    }

    /// Like [`Self::finish_with_stats`], but evaluates against `final_pcm` while still reusing
    /// every cached verdict whose segment range and voiced PCM bytes match byte-for-byte.
    pub async fn finish_for_pcm_with_stats(
        mut self,
        final_pcm: Vec<u8>,
    ) -> (FilteredSpeech, StreamingFilterStats) {
        if final_pcm == self.pcm {
            let dbs = std::mem::take(&mut self.dbs);
            let sorted_dbs = std::mem::take(&mut self.sorted_dbs);
            let (rec, stats) = self
                .finish_inner_recording(final_pcm, dbs, sorted_dbs)
                .await;
            return (rec.speech, stats);
        }
        let n_frames = final_pcm.len() / VAD_FRAME_BYTES;
        let dbs: Vec<f32> = (0..n_frames)
            .map(|i| pcm16_rms_dbfs(&final_pcm[i * VAD_FRAME_BYTES..(i + 1) * VAD_FRAME_BYTES]))
            .collect();
        let mut sorted_dbs = dbs.clone();
        sorted_dbs.sort_by(f32::total_cmp);
        let (rec, stats) = self
            .finish_inner_recording(final_pcm, dbs, sorted_dbs)
            .await;
        (rec.speech, stats)
    }

    async fn finish_inner_recording(
        mut self,
        pcm: Vec<u8>,
        dbs: Vec<f32>,
        sorted_dbs: Vec<f32>,
    ) -> (FilteredRecording, StreamingFilterStats) {
        let mut stats = StreamingFilterStats {
            segments_dispatched_live: self.segments_dispatched_live,
            segments_reused_from_cache: 0,
            segments_scored_after_end: 0,
        };
        let Some(owner_check) = self.owner_check.take() else {
            let (trimmed, foreground_trimmed) = trim_dictation_foreground_pcm(&pcm);
            return (
                FilteredRecording {
                    speech: FilteredSpeech {
                        pcm: trimmed,
                        segments_checked: 0,
                        segments_dropped: 0,
                        foreground_trimmed,
                    },
                    dropped_frame_spans: Vec::new(),
                    keep_mask: Vec::new(),
                },
                stats,
            );
        };

        let n_frames = dbs.len();
        if n_frames == 0 {
            drop(self.tx.take());
            drop(self.worker.take());
            return (
                FilteredRecording {
                    speech: FilteredSpeech {
                        pcm,
                        segments_checked: 0,
                        segments_dropped: 0,
                        foreground_trimmed: false,
                    },
                    dropped_frame_spans: Vec::new(),
                    keep_mask: Vec::new(),
                },
                stats,
            );
        }

        let voiced_thresh = voiced_threshold_from_sorted(&sorted_dbs);
        let voiced: Vec<bool> = dbs.iter().map(|&db| db >= voiced_thresh).collect();
        let raw_spans = collect_raw_spans(&voiced);
        if raw_spans.is_empty() {
            drop(self.tx.take());
            drop(self.worker.take());
            return (
                FilteredRecording {
                    speech: FilteredSpeech {
                        pcm,
                        segments_checked: 0,
                        segments_dropped: 0,
                        foreground_trimmed: false,
                    },
                    dropped_frame_spans: Vec::new(),
                    keep_mask: Vec::new(),
                },
                stats,
            );
        }

        let mut segments = Vec::new();
        for (s, e) in raw_spans {
            subdivide_span(s, e, &mut segments);
        }

        let mut planned_checks: Vec<Option<(SegmentKey, Vec<u8>)>> =
            Vec::with_capacity(segments.len());
        let mut needed_keys = HashSet::new();
        for &(s, e) in &segments {
            if let Some(check_pcm) = segment_check_pcm(&pcm, &voiced, s, e) {
                let key = SegmentKey::new(s, e, &check_pcm);
                needed_keys.insert(key);
                planned_checks.push(Some((key, check_pcm)));
            } else {
                planned_checks.push(None);
            }
        }

        // Close submission and collect only completed/in-flight checks matching `needed_keys`;
        // any queued checks invalidated by a late noise-floor shift are skipped immediately.
        drop(self.tx.take());
        let completed = match self.worker.take() {
            Some(worker) => {
                worker
                    .drain_needed(needed_keys, &self.dispatched_keys)
                    .await
            }
            None => HashMap::new(),
        };

        let mut verdicts = Vec::with_capacity(segments.len());
        let mut segments_checked = 0usize;
        let mut segments_dropped = 0usize;
        let mut any_fits = false;

        for planned in planned_checks {
            let Some((key, check_pcm)) = planned else {
                verdicts.push(SegmentVerdict::Short);
                continue;
            };
            segments_checked += 1;
            let scored = if let Some(&cached) = completed.get(&key) {
                stats.segments_reused_from_cache += 1;
                cached
            } else {
                stats.segments_scored_after_end += 1;
                score_check_pcm(owner_check.as_ref(), check_pcm).await
            };
            if matches!(scored.verdict, SegmentVerdict::Drop) {
                segments_dropped += 1;
            }
            if scored.is_fits {
                any_fits = true;
            }
            verdicts.push(scored.verdict);
        }

        let filtered = assemble_filtered_recording(
            pcm,
            n_frames,
            &segments,
            &verdicts,
            segments_checked,
            segments_dropped,
            any_fits,
            self.mode,
        );
        (filtered, stats)
    }
}

/// Filters 16 kHz mono s16le PCM for dictation and talk capture.
///
/// - When `owner_check` is `Some`, splits voiced speech into pause-bounded segments (subdividing
///   continuous spans at 4 s) and scores segments with >= 600 ms of voiced speech.
/// - Under [`OwnerFilterMode::KeepUnlessOwnerFits`] (open-phone mic button), `AnotherVoice`
///   segments are dropped only if at least one segment in the recording scores `VoiceMatch::Fits`;
///   otherwise the recording is kept untouched so deliberate guest dictation works as on `main`.
/// - Under [`OwnerFilterMode::DropStrangerOnly`] (locked phone), positively identified
///   `AnotherVoice` segments are dropped even if no owner segment is present.
/// - Unscored `Short` segments (< 600 ms), `Fits`, `NotSure`, and check errors are always
///   preserved so an owner's short reply ("Yes", "Stop") is never cut.
/// - Applies `trim_dictation_foreground_pcm` to any remaining non-empty speech.
pub async fn filter_pcm_for_owner(
    pcm: Vec<u8>,
    owner_check: Option<&dyn CallerVoiceCheck>,
    mode: OwnerFilterMode,
) -> FilteredSpeech {
    let Some(owner_check) = owner_check else {
        let (trimmed, foreground_trimmed) = trim_dictation_foreground_pcm(&pcm);
        return FilteredSpeech {
            pcm: trimmed,
            segments_checked: 0,
            segments_dropped: 0,
            foreground_trimmed,
        };
    };

    let dbs = frame_dbfs_list(&pcm);
    let n_frames = dbs.len();
    if n_frames == 0 {
        return FilteredSpeech {
            pcm,
            segments_checked: 0,
            segments_dropped: 0,
            foreground_trimmed: false,
        };
    }

    let mut sorted = dbs.clone();
    sorted.sort_by(f32::total_cmp);
    let voiced_thresh = voiced_threshold_from_sorted(&sorted);
    let voiced: Vec<bool> = dbs.iter().map(|&db| db >= voiced_thresh).collect();

    let raw_spans = collect_raw_spans(&voiced);
    if raw_spans.is_empty() {
        return FilteredSpeech {
            pcm,
            segments_checked: 0,
            segments_dropped: 0,
            foreground_trimmed: false,
        };
    }

    let mut segments: Vec<(usize, usize)> = Vec::new();
    for (s, e) in raw_spans {
        subdivide_span(s, e, &mut segments);
    }

    let mut verdicts = Vec::with_capacity(segments.len());
    let mut segments_checked = 0usize;
    let mut segments_dropped = 0usize;
    let mut any_fits = false;

    for &(s, e) in &segments {
        let Some(check_pcm) = segment_check_pcm(&pcm, &voiced, s, e) else {
            verdicts.push(SegmentVerdict::Short);
            continue;
        };
        segments_checked += 1;
        let scored = score_check_pcm(owner_check, check_pcm).await;
        if matches!(scored.verdict, SegmentVerdict::Drop) {
            segments_dropped += 1;
        }
        if scored.is_fits {
            any_fits = true;
        }
        verdicts.push(scored.verdict);
    }

    assemble_filtered_speech(
        pcm,
        n_frames,
        &segments,
        &verdicts,
        segments_checked,
        segments_dropped,
        any_fits,
        mode,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::agent_loop::CallFuture;
    use std::sync::atomic::AtomicUsize;

    /// Generates `frames` of 20 ms s16le sine wave at the target RMS dBFS.
    fn tone_frames(frames: usize, rms_dbfs: f32, freq_hz: f32) -> Vec<u8> {
        let rms = 10.0_f32.powf(rms_dbfs / 20.0);
        let amp = (rms * std::f32::consts::SQRT_2 * 32_767.0).min(32_767.0);
        let samples = frames * (VAD_FRAME_BYTES / 2);
        let mut out = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let t = i as f32 / 16_000.0;
            let sample = (amp * (2.0 * std::f32::consts::PI * freq_hz * t).sin()) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    /// Classifies speech by its dominant frequency (zero-crossing rate):
    /// <= 320 Hz => owner (`Fits`), > 500 Hz => stranger (`AnotherVoice`).
    struct FrequencyVoiceCheck {
        calls: AtomicUsize,
        owner_verdict: VoiceMatch,
    }

    impl FrequencyVoiceCheck {
        fn new(owner_verdict: VoiceMatch) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                owner_verdict,
            }
        }
    }

    impl CallerVoiceCheck for FrequencyVoiceCheck {
        fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let owner_verdict = self.owner_verdict;
            Box::pin(async move {
                let (samples, _) = speech.as_chunks::<2>();
                let mut crossings = 0usize;
                let mut prev = 0i16;
                for s in samples {
                    let cur = i16::from_le_bytes(*s);
                    if (prev < 0 && cur >= 0) || (prev >= 0 && cur < 0) {
                        crossings += 1;
                    }
                    prev = cur;
                }
                let secs = (samples.len() as f32) / 16_000.0;
                let est_hz = if secs > 0.0 {
                    (crossings as f32) / (2.0 * secs)
                } else {
                    0.0
                };
                if est_hz > 500.0 {
                    Ok(VoiceMatch::AnotherVoice)
                } else {
                    Ok(owner_verdict)
                }
            })
        }
    }

    struct FailingVoiceCheck;

    impl CallerVoiceCheck for FailingVoiceCheck {
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            Box::pin(async { Err(crate::voice::refuse("voice_unavailable", "busy", true)) })
        }
    }

    fn count_background_frames(pcm: &[u8]) -> usize {
        let (frames, _) = pcm.as_chunks::<VAD_FRAME_BYTES>();
        frames
            .iter()
            .filter(|f| {
                let db = pcm16_rms_dbfs(f.as_slice());
                (-46.0..-36.0).contains(&db)
            })
            .count()
    }

    /// Point (1) of orch21 740266:
    /// Proves why `35` frames (`FOREGROUND_LEAD_FRAMES=20` + `FOREGROUND_TAIL_FRAMES=15`) of the
    /// `45`-frame guard budget are our own intentional lead+tail consonant padding, AND proves
    /// that a leak of `>= 11` frames of real background talk beyond those `35` frames (`46 >= 45`)
    /// still turns the guard RED.
    #[test]
    fn point1_padding_bound_is_35_frames_and_11_extra_background_frames_trip_guard() {
        const GUARD_LIMIT: usize = 45;
        assert_eq!(FOREGROUND_PADDING_FRAMES, 35);

        // 1.5 s (-42 dB) background talk + 2.0 s (-27 dB) foreground + 2.5 s (-42 dB) background talk.
        let mut raw = Vec::new();
        raw.extend_from_slice(&tone_frames(15, -62.0, 120.0)); // room floor
        raw.extend_from_slice(&tone_frames(75, -42.0, 800.0)); // leading background chatter
        raw.extend_from_slice(&tone_frames(100, -27.0, 220.0)); // foreground owner sentence
        raw.extend_from_slice(&tone_frames(125, -42.0, 800.0)); // trailing background chatter
        raw.extend_from_slice(&tone_frames(15, -62.0, 120.0)); // room floor

        // Unfiltered raw buffer contains 200 background frames -> well above guard limit.
        assert_eq!(count_background_frames(&raw), 200);
        assert!(count_background_frames(&raw) >= GUARD_LIMIT);

        let (trimmed, did_trim) = trim_dictation_foreground_pcm(&raw);
        assert!(did_trim);
        let kept_bg = count_background_frames(&trimmed);
        // Exactly 20 lead + 15 tail = 35 intentional consonant padding frames remain.
        assert_eq!(
            kept_bg, FOREGROUND_PADDING_FRAMES,
            "trimmed output must retain only the 20 lead + 15 tail = 35 intentional padding frames"
        );
        assert!(
            kept_bg < GUARD_LIMIT,
            "35 intentional padding frames stay cleanly below the 45-frame guard"
        );

        // Now simulate a real background leak of 11 frames beyond the 35 padding frames (46 total).
        let mut leaked = trimmed.clone();
        leaked.extend_from_slice(&tone_frames(11, -42.0, 800.0));
        let leaked_bg = count_background_frames(&leaked);
        assert_eq!(leaked_bg, FOREGROUND_PADDING_FRAMES + 11);
        assert!(
            leaked_bg >= GUARD_LIMIT,
            "a real background leak of 11 frames beyond the 35 padding frames ({leaked_bg}) must trip the >= {GUARD_LIMIT} guard RED"
        );
    }

    #[tokio::test]
    async fn owner_filter_drops_21_7s_stranger_alone_to_empty_pcm() {
        let check = FrequencyVoiceCheck::new(VoiceMatch::Fits);
        // Simulate 17:33Z open-phone mic button incident: 21.7 s of another person speaking alone.
        let mut pcm = Vec::new();
        pcm.extend_from_slice(&tone_frames(20, -60.0, 100.0));
        for _ in 0..5 {
            pcm.extend_from_slice(&tone_frames(180, -33.0, 900.0)); // 3.6 s stranger
            pcm.extend_from_slice(&tone_frames(35, -60.0, 100.0)); // 0.7 s pause
        }
        pcm.truncate(1085 * VAD_FRAME_BYTES); // 21.70 s exact
        let out = filter_pcm_for_owner(pcm, Some(&check), OwnerFilterMode::DropStrangerOnly).await;
        assert!(
            out.pcm.is_empty(),
            "21.7 s stranger-only recording must be dropped to 0 bytes, got {}",
            out.pcm.len()
        );
        assert!(out.segments_checked >= 5);
        assert_eq!(out.segments_dropped, out.segments_checked);
    }

    #[tokio::test]
    async fn owner_filter_keeps_owner_and_drops_minus_6db_loud_stranger_before_and_after() {
        let check = FrequencyVoiceCheck::new(VoiceMatch::Fits);

        // Case 1: Owner (-27 dB) then loud stranger (-33 dB, only -6 dB quieter).
        let mut owner_then_stranger = Vec::new();
        owner_then_stranger.extend_from_slice(&tone_frames(25, -60.0, 100.0));
        owner_then_stranger.extend_from_slice(&tone_frames(120, -27.0, 220.0)); // 2.4 s owner
        owner_then_stranger.extend_from_slice(&tone_frames(40, -60.0, 100.0)); // 0.8 s gap
        owner_then_stranger.extend_from_slice(&tone_frames(200, -33.0, 900.0)); // 4.0 s stranger (-6 dB)
        owner_then_stranger.extend_from_slice(&tone_frames(25, -60.0, 100.0));

        let out = filter_pcm_for_owner(
            owner_then_stranger,
            Some(&check),
            OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        assert_eq!(out.segments_checked, 2);
        assert_eq!(out.segments_dropped, 1);
        // Kept audio must match owner duration (~2.4 s + 0.7 s lead/tail = 3.1 s), excluding the 4 s stranger.
        let out_frames = out.pcm.len() / VAD_FRAME_BYTES;
        assert!(
            (120..=165).contains(&out_frames),
            "expected ~120..165 owner frames, got {out_frames}"
        );

        // Case 2: Loud stranger (-33 dB, -6 dB) first, then owner (-27 dB).
        let mut stranger_then_owner = Vec::new();
        stranger_then_owner.extend_from_slice(&tone_frames(25, -60.0, 100.0));
        stranger_then_owner.extend_from_slice(&tone_frames(150, -33.0, 900.0)); // 3.0 s stranger
        stranger_then_owner.extend_from_slice(&tone_frames(40, -60.0, 100.0)); // 0.8 s gap
        stranger_then_owner.extend_from_slice(&tone_frames(120, -27.0, 220.0)); // 2.4 s owner
        stranger_then_owner.extend_from_slice(&tone_frames(25, -60.0, 100.0));

        let out2 = filter_pcm_for_owner(
            stranger_then_owner,
            Some(&check),
            OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        assert_eq!(out2.segments_checked, 2);
        assert_eq!(out2.segments_dropped, 1);
        let out2_frames = out2.pcm.len() / VAD_FRAME_BYTES;
        assert!(
            (120..=165).contains(&out2_frames),
            "expected ~120..165 owner frames, got {out2_frames}"
        );
    }

    #[tokio::test]
    async fn owner_filter_never_cuts_owner_normal_short_quiet_1s_pause_not_sure_or_error() {
        let fits = FrequencyVoiceCheck::new(VoiceMatch::Fits);
        let not_sure = FrequencyVoiceCheck::new(VoiceMatch::NotSure);
        let failing = FailingVoiceCheck;

        // Single short 0.4 s owner word ("Yes") -> below MIN_CHECK_VOICED_FRAMES, never cut.
        let mut short_word = tone_frames(10, -60.0, 100.0);
        short_word.extend_from_slice(&tone_frames(20, -27.0, 220.0));
        short_word.extend_from_slice(&tone_frames(10, -60.0, 100.0));
        let out_short =
            filter_pcm_for_owner(short_word, Some(&fits), OwnerFilterMode::DropStrangerOnly).await;
        assert_eq!(out_short.segments_checked, 0);
        assert!(out_short.pcm.len() >= 20 * VAD_FRAME_BYTES);

        // Quiet 1 m owner (-50 dB over -62 dB floor) -> never cut.
        let mut quiet = tone_frames(25, -62.0, 100.0);
        quiet.extend_from_slice(&tone_frames(120, -50.0, 220.0));
        quiet.extend_from_slice(&tone_frames(25, -62.0, 100.0));
        let out_quiet =
            filter_pcm_for_owner(quiet, Some(&fits), OwnerFilterMode::DropStrangerOnly).await;
        assert_eq!(out_quiet.segments_dropped, 0);
        assert!(out_quiet.pcm.len() >= 120 * VAD_FRAME_BYTES);

        // Owner sentence with 1.0 s (50 frames) mid-sentence pause -> both halves kept.
        let mut paused = tone_frames(20, -60.0, 100.0);
        paused.extend_from_slice(&tone_frames(80, -27.0, 220.0));
        paused.extend_from_slice(&tone_frames(50, -60.0, 100.0));
        paused.extend_from_slice(&tone_frames(80, -27.0, 220.0));
        paused.extend_from_slice(&tone_frames(20, -60.0, 100.0));
        let out_paused = filter_pcm_for_owner(
            paused.clone(),
            Some(&fits),
            OwnerFilterMode::DropStrangerOnly,
        )
        .await;
        assert_eq!(out_paused.segments_dropped, 0);
        assert!(out_paused.pcm.len() >= 160 * VAD_FRAME_BYTES);

        // NotSure verdict -> kept (never cuts uncertain owner speech).
        let out_not_sure = filter_pcm_for_owner(
            paused.clone(),
            Some(&not_sure),
            OwnerFilterMode::DropStrangerOnly,
        )
        .await;
        assert_eq!(out_not_sure.segments_dropped, 0);
        assert!(out_not_sure.pcm.len() >= 160 * VAD_FRAME_BYTES);

        // Voice-check error -> fail open, never cuts owner speech.
        let out_err =
            filter_pcm_for_owner(paused, Some(&failing), OwnerFilterMode::DropStrangerOnly).await;
        assert_eq!(out_err.segments_dropped, 0);
        assert!(out_err.pcm.len() >= 160 * VAD_FRAME_BYTES);
    }

    #[tokio::test]
    async fn owner_filter_keeps_owner_during_overlap_and_drops_stranger_tail() {
        let check = Arc::new(FrequencyVoiceCheck::new(VoiceMatch::Fits));
        // Segment 1: owner-dominated speech (220 Hz, Fits); pause; Segment 2: stranger tail (900 Hz, AnotherVoice).
        let mut pcm = tone_frames(20, -60.0, 100.0);
        pcm.extend_from_slice(&tone_frames(150, -27.0, 220.0)); // 3.0 s overlap dominated by owner
        pcm.extend_from_slice(&tone_frames(35, -60.0, 100.0)); // 0.7 s gap
        pcm.extend_from_slice(&tone_frames(120, -33.0, 900.0)); // 2.4 s stranger tail
        pcm.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        let out = filter_pcm_for_owner(
            pcm,
            Some(check.as_ref()),
            OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        assert_eq!(out.segments_checked, 2);
        assert_eq!(out.segments_dropped, 1);
        let out_frames = out.pcm.len() / VAD_FRAME_BYTES;
        assert!(
            (150..=195).contains(&out_frames),
            "expected owner overlap kept (~150..195 frames) and stranger tail dropped, got {out_frames}"
        );
    }

    #[tokio::test]
    async fn owner_filter_drops_continuous_nonstop_stranger_speech_with_zero_silence() {
        let check = FrequencyVoiceCheck::new(VoiceMatch::Fits);
        // 8 s of continuous stranger speech with zero silence frames (15th percentile == speech level).
        let pcm = tone_frames(400, -12.0, 900.0);
        let out = filter_pcm_for_owner(pcm, Some(&check), OwnerFilterMode::DropStrangerOnly).await;
        assert!(
            out.pcm.is_empty(),
            "continuous nonstop stranger speech must still be split, checked, and dropped"
        );
        assert_eq!(out.segments_checked, 2);
        assert_eq!(out.segments_dropped, 2);
    }

    #[tokio::test]
    async fn open_phone_mode_keeps_guest_only_and_not_sure_when_no_segment_fits_owner() {
        let check = FrequencyVoiceCheck::new(VoiceMatch::Fits);
        // Guest alone on open phone (4 s stranger, no owner Fits segment) -> keep whole PCM untouched.
        let guest = tone_frames(200, -27.0, 900.0);
        let out = filter_pcm_for_owner(
            guest.clone(),
            Some(&check),
            OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        assert_eq!(out.segments_dropped, 0);
        assert_eq!(
            out.pcm, guest,
            "guest-only open-phone recording must be kept verbatim when no segment fits owner"
        );

        // NotSure + AnotherVoice (no Fits segment) -> also keep whole recording on open phone.
        let not_sure_check = FrequencyVoiceCheck::new(VoiceMatch::NotSure);
        let mut mixed = tone_frames(20, -60.0, 100.0);
        mixed.extend_from_slice(&tone_frames(100, -27.0, 220.0)); // NotSure
        mixed.extend_from_slice(&tone_frames(40, -60.0, 100.0));
        mixed.extend_from_slice(&tone_frames(100, -33.0, 900.0)); // AnotherVoice
        let out_ns = filter_pcm_for_owner(
            mixed.clone(),
            Some(&not_sure_check),
            OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        assert_eq!(out_ns.segments_dropped, 0);
        assert_eq!(out_ns.pcm, mixed);
    }

    #[tokio::test]
    async fn review_p2_preserves_unscored_short_owner_reply_after_rejected_stranger_speech() {
        let check = FrequencyVoiceCheck::new(VoiceMatch::Fits);
        // Stranger speaks 2 s (100 frames), 1 s pause (50 frames), then owner says "Yes" for 400 ms (20 frames, unscored Short).
        let mut pcm = tone_frames(20, -60.0, 100.0);
        pcm.extend_from_slice(&tone_frames(100, -27.0, 900.0)); // 2.0 s stranger -> AnotherVoice
        pcm.extend_from_slice(&tone_frames(50, -60.0, 100.0)); // 1.0 s pause
        pcm.extend_from_slice(&tone_frames(20, -27.0, 220.0)); // 400 ms unscored "Yes"
        pcm.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        // Locked mode: drops the positively identified 2 s stranger segment, PRESERVES the 400 ms unscored reply!
        let locked_out =
            filter_pcm_for_owner(pcm.clone(), Some(&check), OwnerFilterMode::DropStrangerOnly)
                .await;
        assert_eq!(locked_out.segments_checked, 1);
        assert_eq!(locked_out.segments_dropped, 1);
        let kept_frames = locked_out.pcm.len() / VAD_FRAME_BYTES;
        assert!(
            (20..=60).contains(&kept_frames),
            "locked mode must drop the 2 s stranger and preserve the 400 ms unscored reply; got {kept_frames} frames"
        );

        // Open-phone mode: no Fits segment -> preserves the whole recording untouched (never drops "Yes").
        let open_out = filter_pcm_for_owner(
            pcm.clone(),
            Some(&check),
            OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        assert_eq!(open_out.segments_dropped, 0);
        assert_eq!(open_out.pcm, pcm);
    }

    struct DelayedFrequencyVoiceCheck {
        delay: std::time::Duration,
        inner: FrequencyVoiceCheck,
    }

    impl CallerVoiceCheck for DelayedFrequencyVoiceCheck {
        fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let delay = self.delay;
            let fut = self.inner.compare(speech);
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                fut.await
            })
        }
    }

    async fn run_streaming_in_chunks(
        pcm: &[u8],
        check: Option<Arc<dyn CallerVoiceCheck>>,
        mode: OwnerFilterMode,
        chunk_bytes: usize,
    ) -> (FilteredSpeech, StreamingFilterStats) {
        let mut filter = StreamingOwnerSegmentFilter::new(check, mode);
        for chunk in pcm.chunks(chunk_bytes) {
            filter.push(chunk);
        }
        filter.finish_with_stats().await
    }

    #[tokio::test]
    async fn streaming_filter_matches_batch_byte_for_byte_across_all_invented_scenarios() {
        let fits: Arc<dyn CallerVoiceCheck> = Arc::new(FrequencyVoiceCheck::new(VoiceMatch::Fits));
        let not_sure: Arc<dyn CallerVoiceCheck> =
            Arc::new(FrequencyVoiceCheck::new(VoiceMatch::NotSure));
        let failing: Arc<dyn CallerVoiceCheck> = Arc::new(FailingVoiceCheck);

        // 1. 14 s continuous owner (4s + 4s + 4s + 2s, zero pauses).
        let mut continuous_14s = tone_frames(20, -60.0, 100.0);
        continuous_14s.extend_from_slice(&tone_frames(700, -27.0, 220.0));
        continuous_14s.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        // 2. 14 s paused owner (4 utterances separated by 700 ms pauses).
        let mut paused_14s = tone_frames(20, -60.0, 100.0);
        for _ in 0..4 {
            paused_14s.extend_from_slice(&tone_frames(150, -27.0, 220.0));
            paused_14s.extend_from_slice(&tone_frames(35, -60.0, 100.0));
        }

        // 3. 21.7 s stranger alone.
        let mut stranger_21s = tone_frames(20, -60.0, 100.0);
        for _ in 0..5 {
            stranger_21s.extend_from_slice(&tone_frames(180, -33.0, 900.0));
            stranger_21s.extend_from_slice(&tone_frames(35, -60.0, 100.0));
        }
        stranger_21s.truncate(1085 * VAD_FRAME_BYTES);

        // 4. Owner + -6 dB loud stranger before and after.
        let mut mixed_stranger_owner_stranger = tone_frames(25, -60.0, 100.0);
        mixed_stranger_owner_stranger.extend_from_slice(&tone_frames(150, -33.0, 900.0));
        mixed_stranger_owner_stranger.extend_from_slice(&tone_frames(40, -60.0, 100.0));
        mixed_stranger_owner_stranger.extend_from_slice(&tone_frames(140, -27.0, 220.0));
        mixed_stranger_owner_stranger.extend_from_slice(&tone_frames(40, -60.0, 100.0));
        mixed_stranger_owner_stranger.extend_from_slice(&tone_frames(160, -33.0, 900.0));
        mixed_stranger_owner_stranger.extend_from_slice(&tone_frames(25, -60.0, 100.0));

        // 5. Rejected 2 s stranger + 1 s pause + unscored 400 ms "Yes".
        let mut stranger_then_short_yes = tone_frames(20, -60.0, 100.0);
        stranger_then_short_yes.extend_from_slice(&tone_frames(100, -27.0, 900.0));
        stranger_then_short_yes.extend_from_slice(&tone_frames(50, -60.0, 100.0));
        stranger_then_short_yes.extend_from_slice(&tone_frames(20, -27.0, 220.0));
        stranger_then_short_yes.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        // 6. Late noise-floor shift: 8 s continuous speech (-27 dB) then 4 s silence (-62 dB).
        let mut late_silence = tone_frames(400, -27.0, 220.0);
        late_silence.extend_from_slice(&tone_frames(200, -62.0, 100.0));

        // 7. Quiet 1 m owner (-45 dB) with zero initial silence and late 3 s silence (-62 dB).
        let mut quiet_late_silence = tone_frames(260, -45.0, 220.0);
        quiet_late_silence.extend_from_slice(&tone_frames(150, -62.0, 100.0));

        // 8. 4.4 s (220 frames) continuous span that must merge trailing 20 frames into one segment.
        let mut merged_tail_220 = tone_frames(20, -60.0, 100.0);
        merged_tail_220.extend_from_slice(&tone_frames(220, -27.0, 220.0));
        merged_tail_220.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        type ParityScenario<'a> = (
            &'static str,
            &'a [u8],
            Option<Arc<dyn CallerVoiceCheck>>,
            usize,
        );
        let scenarios: [ParityScenario<'_>; 11] = [
            (
                "continuous_14s_fits",
                continuous_14s.as_slice(),
                Some(Arc::clone(&fits)),
                3,
            ),
            (
                "paused_14s_fits",
                paused_14s.as_slice(),
                Some(Arc::clone(&fits)),
                3,
            ),
            (
                "stranger_21s",
                stranger_21s.as_slice(),
                Some(Arc::clone(&fits)),
                4,
            ),
            (
                "mixed_stranger_owner_stranger",
                mixed_stranger_owner_stranger.as_slice(),
                Some(Arc::clone(&fits)),
                2,
            ),
            (
                "stranger_then_short_yes",
                stranger_then_short_yes.as_slice(),
                Some(Arc::clone(&fits)),
                1,
            ),
            (
                "late_silence",
                late_silence.as_slice(),
                Some(Arc::clone(&fits)),
                2,
            ),
            (
                "quiet_late_silence",
                quiet_late_silence.as_slice(),
                Some(Arc::clone(&fits)),
                0,
            ),
            (
                "merged_tail_220",
                merged_tail_220.as_slice(),
                Some(Arc::clone(&fits)),
                0,
            ),
            (
                "not_sure_paused",
                paused_14s.as_slice(),
                Some(Arc::clone(&not_sure)),
                3,
            ),
            (
                "failing_paused",
                paused_14s.as_slice(),
                Some(Arc::clone(&failing)),
                3,
            ),
            (
                "no_owner_check",
                mixed_stranger_owner_stranger.as_slice(),
                None,
                0,
            ),
        ];

        for mode in [
            OwnerFilterMode::DropStrangerOnly,
            OwnerFilterMode::KeepUnlessOwnerFits,
        ] {
            for (name, pcm, check, min_live_reused) in &scenarios {
                let expected = filter_pcm_for_owner(pcm.to_vec(), check.as_deref(), mode).await;
                for chunk_bytes in [137usize, VAD_FRAME_BYTES, 1000, 3200] {
                    let (actual, stats) =
                        run_streaming_in_chunks(pcm, check.clone(), mode, chunk_bytes).await;
                    assert_eq!(
                        actual, expected,
                        "streaming mismatch for {name} (mode={mode:?}, chunk={chunk_bytes})"
                    );
                    assert!(
                        stats.segments_reused_from_cache >= *min_live_reused,
                        "{name} (mode={mode:?}, chunk={chunk_bytes}): expected >= {min_live_reused} cached live segments, got {stats:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn streaming_filter_scores_earlier_pieces_during_speech_leaving_only_tail_after_end() {
        // 14 s continuous owner (4s + 4s + 4s + 2s = 4 segments) with 120 ms/segment speaker check.
        let mut pcm = tone_frames(20, -60.0, 100.0);
        pcm.extend_from_slice(&tone_frames(700, -27.0, 220.0));
        pcm.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        let batch_check = Arc::new(DelayedFrequencyVoiceCheck {
            delay: std::time::Duration::from_millis(100),
            inner: FrequencyVoiceCheck::new(VoiceMatch::Fits),
        });
        let batch_started = std::time::Instant::now();
        let batch_out = filter_pcm_for_owner(
            pcm.clone(),
            Some(batch_check.as_ref()),
            OwnerFilterMode::DropStrangerOnly,
        )
        .await;
        let batch_after_end = batch_started.elapsed();
        assert_eq!(batch_check.inner.calls.load(Ordering::SeqCst), 4);

        let stream_check = Arc::new(DelayedFrequencyVoiceCheck {
            delay: std::time::Duration::from_millis(100),
            inner: FrequencyVoiceCheck::new(VoiceMatch::Fits),
        });
        let mut streaming = StreamingOwnerSegmentFilter::new(
            Some(Arc::clone(&stream_check) as Arc<dyn CallerVoiceCheck>),
            OwnerFilterMode::DropStrangerOnly,
        );
        // Simulate speech arriving over ~975 ms so the background worker completes all 3
        // closed segments before speech ends, leaving only the 4th (tail) segment for finish().
        let chunk_frames = 50; // 1.0 s of PCM per push
        for chunk in pcm.chunks(chunk_frames * VAD_FRAME_BYTES) {
            streaming.push(chunk);
            tokio::time::sleep(std::time::Duration::from_millis(65)).await;
        }
        let finish_started = std::time::Instant::now();
        let (stream_out, stats) = streaming.finish_with_stats().await;
        let stream_after_end = finish_started.elapsed();

        assert_eq!(stream_out, batch_out);
        assert_eq!(stream_check.inner.calls.load(Ordering::SeqCst), 4);
        assert_eq!(stats.segments_reused_from_cache, 3);
        assert_eq!(stats.segments_scored_after_end, 1);
        assert!(
            stream_after_end < batch_after_end / 2,
            "streaming post-speech time ({stream_after_end:?}) must be well under half of batch ({batch_after_end:?})"
        );
    }

    #[tokio::test]
    async fn streaming_filter_matches_batch_through_owner_voice_service() {
        use crate::calls::owner_voice_fixture::{put_model, speech, test_service};

        let state = tempfile::tempdir().unwrap();
        put_model(state.path());
        let (voice, _model) = test_service(state.path());
        // Owner speaks at peak 0.3 (loud = false); stranger speaks at peak 0.9 (loud = true).
        voice.record("owner", &speech(21, false)).unwrap();
        let check = voice
            .check_for_dictation_filter("owner")
            .expect("dictation filter check");

        let mut recording = tone_frames(20, -60.0, 100.0);
        recording.extend_from_slice(&speech(3, true)); // stranger
        recording.extend_from_slice(&tone_frames(40, -60.0, 100.0));
        recording.extend_from_slice(&speech(3, false)); // owner
        recording.extend_from_slice(&tone_frames(40, -60.0, 100.0));
        recording.extend_from_slice(&speech(3, true)); // stranger
        recording.extend_from_slice(&tone_frames(20, -60.0, 100.0));

        for mode in [
            OwnerFilterMode::DropStrangerOnly,
            OwnerFilterMode::KeepUnlessOwnerFits,
        ] {
            let expected =
                filter_pcm_for_owner(recording.clone(), Some(check.as_ref()), mode).await;
            let (actual, stats) =
                run_streaming_in_chunks(&recording, Some(Arc::clone(&check)), mode, 1000).await;
            assert_eq!(actual, expected, "OwnerVoice parity mismatch for {mode:?}");
            assert_eq!(actual.segments_checked, 3);
            assert_eq!(actual.segments_dropped, 2);
            assert_eq!(stats.segments_reused_from_cache, 2);
            assert_eq!(stats.segments_scored_after_end, 1);
        }
    }

    struct GatedVoiceCheck {
        started: Arc<AtomicUsize>,
        first_started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    impl CallerVoiceCheck for GatedVoiceCheck {
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let started = Arc::clone(&self.started);
            let first_started = Arc::clone(&self.first_started);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                if started.fetch_add(1, Ordering::SeqCst) == 0 {
                    first_started.notify_one();
                }
                release.notified().await;
                Ok(VoiceMatch::Fits)
            })
        }
    }

    #[tokio::test]
    async fn streaming_filter_drop_mid_recording_cancels_cleanly() {
        let started = Arc::new(AtomicUsize::new(0));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let check = Arc::new(GatedVoiceCheck {
            started: Arc::clone(&started),
            first_started: Arc::clone(&first_started),
            release: Arc::clone(&release),
        });

        let mut filter = StreamingOwnerSegmentFilter::new(
            Some(check as Arc<dyn CallerVoiceCheck>),
            OwnerFilterMode::DropStrangerOnly,
        );
        // 14 s continuous speech queues 3 closed 4 s segments into the background worker.
        let pcm = tone_frames(700, -27.0, 220.0);
        for chunk in pcm.chunks(1000) {
            filter.push(chunk);
        }
        assert_eq!(filter.segments_dispatched_live, 3);

        // Wait until segment 1 has entered compare() while segments 2 and 3 remain queued.
        tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
            .await
            .expect("first queued segment should start");
        assert_eq!(started.load(Ordering::SeqCst), 1);

        // Dropping the filter must abort the worker so queued segments 2 and 3 never start.
        drop(filter);
        release.notify_waiters();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "queued segments must never start after filter drop"
        );
    }

    #[tokio::test]
    async fn streaming_filter_cancelled_finish_future_aborts_queued_checks() {
        let started = Arc::new(AtomicUsize::new(0));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let check = Arc::new(GatedVoiceCheck {
            started: Arc::clone(&started),
            first_started: Arc::clone(&first_started),
            release: Arc::clone(&release),
        });

        let mut filter = StreamingOwnerSegmentFilter::new(
            Some(check as Arc<dyn CallerVoiceCheck>),
            OwnerFilterMode::DropStrangerOnly,
        );
        let pcm = tone_frames(700, -27.0, 220.0);
        for chunk in pcm.chunks(1000) {
            filter.push(chunk);
        }
        assert_eq!(filter.segments_dispatched_live, 3);
        tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
            .await
            .expect("first queued segment should start");

        // Poll finish_with_stats() while segment 1 is blocked, then cancel (drop) the future.
        let timed_out = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            filter.finish_with_stats(),
        )
        .await;
        assert!(
            timed_out.is_err(),
            "finish future should time out while gated"
        );

        release.notify_waiters();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "queued segments must never start after finish_with_stats() is cancelled"
        );
    }

    #[tokio::test]
    async fn streaming_filter_auto_end_trailing_pause_hits_cache_and_skips_stale_checks() {
        // 800 ms lead silence (-64 dB) + 14 s continuous speech containing periodic soft
        // consonants (-45 dB, between -56 dB and -40 dB) + 1.8 s trailing AutoEnd pause (-64 dB).
        // Without the trailing silence hint, the 15th-percentile floor shifts from -48 dB during
        // speech (thresh = -40 dB) to -64 dB at finish() (thresh = -56 dB), changing voiced
        // frames at -45 dB and missing cache.
        let mut pcm = tone_frames(40, -64.0, 100.0);
        for block in 0..35usize {
            let db = if block % 5 == 2 { -45.0 } else { -24.0 };
            pcm.extend_from_slice(&tone_frames(20, db, 220.0));
        }
        pcm.extend_from_slice(&tone_frames(90, -64.0, 100.0));

        // 1. With AutoEnd trailing pause hint (90 frames), live threshold matches finish() so
        //    all 3 earlier 4 s segments hit cache and output is bit-for-bit identical to batch.
        let batch_check = Arc::new(FrequencyVoiceCheck::new(VoiceMatch::Fits));
        let batch_out = filter_pcm_for_owner(
            pcm.clone(),
            Some(batch_check.as_ref()),
            OwnerFilterMode::DropStrangerOnly,
        )
        .await;

        let stream_check = Arc::new(FrequencyVoiceCheck::new(VoiceMatch::Fits));
        let mut stream = StreamingOwnerSegmentFilter::new(
            Some(Arc::clone(&stream_check) as Arc<dyn CallerVoiceCheck>),
            OwnerFilterMode::DropStrangerOnly,
        )
        .with_expected_trailing_silence_frames(90);
        for chunk in pcm.chunks(640) {
            stream.push(chunk);
        }
        let (stream_out, stats) = stream.finish_with_stats().await;
        assert_eq!(stream_out, batch_out);
        assert!(
            stats.segments_reused_from_cache >= 3,
            "AutoEnd trailing pause hint must keep >= 3 segments cached, got {stats:?}"
        );
        assert!(
            stats.segments_scored_after_end <= 1,
            "only the final unclosed tail should run after end, got {stats:?}"
        );

        // 2. Even when a surprise late noise-floor shift invalidates queued checks (no hint),
        //    finish() cancels stale queued checks immediately instead of draining them.
        struct RejectIfStaleThenPass {
            started: Arc<AtomicUsize>,
            first_started: Arc<tokio::sync::Notify>,
            gate_first: Arc<tokio::sync::Notify>,
            gated: Arc<AtomicBool>,
        }
        impl CallerVoiceCheck for RejectIfStaleThenPass {
            fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
                let started = Arc::clone(&self.started);
                let first_started = Arc::clone(&self.first_started);
                let gate_first = Arc::clone(&self.gate_first);
                let gated = Arc::clone(&self.gated);
                Box::pin(async move {
                    let n = started.fetch_add(1, Ordering::SeqCst);
                    if n == 0 && gated.load(Ordering::Acquire) {
                        first_started.notify_one();
                        gate_first.notified().await;
                    }
                    Ok(VoiceMatch::Fits)
                })
            }
        }
        let started = Arc::new(AtomicUsize::new(0));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let gate_first = Arc::new(tokio::sync::Notify::new());
        let gated = Arc::new(AtomicBool::new(true));
        let check = Arc::new(RejectIfStaleThenPass {
            started: Arc::clone(&started),
            first_started: Arc::clone(&first_started),
            gate_first: Arc::clone(&gate_first),
            gated: Arc::clone(&gated),
        });
        let mut stale_stream = StreamingOwnerSegmentFilter::new(
            Some(check as Arc<dyn CallerVoiceCheck>),
            OwnerFilterMode::DropStrangerOnly,
        );
        // Feed speech only (threshold = -28 dB), queueing stale segments while segment 1 blocks.
        let speech_end = pcm.len() - 90 * VAD_FRAME_BYTES;
        for chunk in pcm[..speech_end].chunks(640) {
            stale_stream.push(chunk);
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
            .await
            .expect("first stale segment should start");
        // Now push the surprise 1.8 s silence (flips final threshold to -56 dB) and release gate
        // for final scoring while keeping stale worker cancelled.
        stale_stream.push(&pcm[speech_end..]);
        gated.store(false, Ordering::Release);
        let (stale_out, _stale_stats) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            stale_stream.finish_with_stats(),
        )
        .await
        .expect("finish() must abort stale gated worker instead of hanging on it");
        assert_eq!(stale_out, batch_out);
    }
}
