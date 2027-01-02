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
    /// True when at least one checked segment matched the enrolled owner (`VoiceMatch::Fits`).
    pub owner_matched: bool,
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
    trim_dictation_foreground_pcm_edges(pcm, true, true)
}

/// Edge-aware variant of [`trim_dictation_foreground_pcm`]: trims only the requested outer edges
/// (`trim_start`, `trim_end`) so pause-cut pieces and Stop tails never chop internal pauses or
/// soft trailing syllables out of the middle of an utterance.
pub fn trim_dictation_foreground_pcm_edges(
    pcm: &[u8],
    trim_start: bool,
    trim_end: bool,
) -> (Vec<u8>, bool) {
    if !trim_start && !trim_end {
        return (pcm.to_vec(), false);
    }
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

    let keep_start = if trim_start {
        first_fg.saturating_sub(FOREGROUND_LEAD_FRAMES)
    } else {
        0
    };
    let keep_end = if trim_end {
        (last_fg + 1 + FOREGROUND_TAIL_FRAMES).min(n_frames)
    } else {
        n_frames
    };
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
    filter_pcm_for_owner_with_edges(pcm, owner_check, mode, true, true).await
}

/// Edge-aware variant of [`filter_pcm_for_owner`]: trims only the requested outer edges
/// (`trim_start`, `trim_end`), and when `segments_dropped == 0` preserves internal silence
/// untouched so concatenating pause-cut pieces with the Stop tail matches whole-utterance trim.
pub async fn filter_pcm_for_owner_with_edges(
    pcm: Vec<u8>,
    owner_check: Option<&dyn CallerVoiceCheck>,
    mode: OwnerFilterMode,
    trim_start: bool,
    trim_end: bool,
) -> FilteredSpeech {
    let Some(owner_check) = owner_check else {
        let (trimmed, foreground_trimmed) =
            trim_dictation_foreground_pcm_edges(&pcm, trim_start, trim_end);
        return FilteredSpeech {
            pcm: trimmed,
            segments_checked: 0,
            segments_dropped: 0,
            foreground_trimmed,
            owner_matched: false,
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
            owner_matched: false,
        };
    }

    let mut sorted = dbs.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = percentile_sorted(&sorted, 15, 100).min(MAX_NOISE_FLOOR_DBFS);
    let voiced_thresh = (floor + VOICED_ABOVE_FLOOR_DB).max(VOICED_FLOOR_MIN_DBFS);
    let voiced: Vec<bool> = dbs.iter().map(|&db| db >= voiced_thresh).collect();

    // 1. Collect voiced spans separated by pauses >= PAUSE_SPLIT_FRAMES (600 ms).
    let mut raw_spans: Vec<(usize, usize)> = Vec::new();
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

    if raw_spans.is_empty() {
        return FilteredSpeech {
            pcm,
            segments_checked: 0,
            segments_dropped: 0,
            foreground_trimmed: false,
            owner_matched: false,
        };
    }

    // 2. Subdivide long continuous spans into <= 4 s chunks so uninterrupted talk is still checked.
    let mut segments: Vec<(usize, usize)> = Vec::new();
    for (s, e) in raw_spans {
        let mut cur = s;
        while cur < e {
            let mut nxt = (cur + MAX_SEGMENT_FRAMES).min(e);
            if e > nxt
                && (e - nxt) < MIN_CHECK_VOICED_FRAMES
                && (e - cur) <= MAX_MERGED_SEGMENT_FRAMES
            {
                nxt = e;
            }
            segments.push((cur, nxt));
            cur = nxt;
        }
    }

    // 3. Score each segment that has >= MIN_CHECK_VOICED_FRAMES voiced frames.
    let mut verdicts = Vec::with_capacity(segments.len());
    let mut segments_checked = 0usize;
    let mut segments_dropped = 0usize;
    let mut any_fits = false;

    for &(s, e) in &segments {
        let voiced_indices: Vec<usize> = (s..e).filter(|&idx| voiced[idx]).collect();
        if voiced_indices.len() < MIN_CHECK_VOICED_FRAMES {
            verdicts.push(SegmentVerdict::Short);
            continue;
        }
        segments_checked += 1;
        let take_frames = voiced_indices.len().min(MAX_CHECK_FRAMES);
        let mut check_pcm = Vec::with_capacity(take_frames * VAD_FRAME_BYTES);
        for &idx in &voiced_indices[..take_frames] {
            let start_byte = idx * VAD_FRAME_BYTES;
            check_pcm.extend_from_slice(&pcm[start_byte..start_byte + VAD_FRAME_BYTES]);
        }
        // Fail open on errors or NotSure so the owner's sentence is never cut.
        match owner_check.compare(check_pcm).await {
            Ok(VoiceMatch::AnotherVoice) => {
                segments_dropped += 1;
                verdicts.push(SegmentVerdict::Drop);
            }
            Ok(VoiceMatch::Fits) => {
                any_fits = true;
                verdicts.push(SegmentVerdict::Keep);
            }
            Ok(VoiceMatch::NotSure) | Err(_) => {
                verdicts.push(SegmentVerdict::Keep);
            }
        }
    }

    // Open-phone rule: a guest holding the open phone who taps the mic button is deliberate.
    // Drop other voices ONLY when the owner (`Fits`) is somewhere in the same recording;
    // otherwise keep the whole recording as on `main`.
    if mode == OwnerFilterMode::KeepUnlessOwnerFits && !any_fits {
        return FilteredSpeech {
            pcm,
            segments_checked,
            segments_dropped: 0,
            foreground_trimmed: false,
            owner_matched: false,
        };
    }

    if segments_dropped == 0 {
        let (trimmed, foreground_trimmed) =
            trim_dictation_foreground_pcm_edges(&pcm, trim_start, trim_end);
        return FilteredSpeech {
            pcm: trimmed,
            segments_checked,
            segments_dropped: 0,
            foreground_trimmed,
            owner_matched: any_fits,
        };
    }

    // 4. Drop ONLY positively identified `AnotherVoice` segments. Never infer speaker identity
    //    of an unscored `Short` segment from another segment so short owner replies ("Yes")
    //    after rejected speech are always preserved.
    let mut keep_mask = vec![false; n_frames];
    for (&(s, e), &verdict) in segments.iter().zip(verdicts.iter()) {
        let keep = matches!(verdict, SegmentVerdict::Keep | SegmentVerdict::Short);
        if keep {
            let pad_start = s.saturating_sub(FOREGROUND_LEAD_FRAMES);
            let pad_end = (e + FOREGROUND_TAIL_FRAMES).min(n_frames);
            for slot in &mut keep_mask[pad_start..pad_end] {
                *slot = true;
            }
        }
    }

    let kept_frames = keep_mask.iter().filter(|&&k| k).count();
    if kept_frames == 0 {
        return FilteredSpeech {
            pcm: Vec::new(),
            segments_checked,
            segments_dropped,
            foreground_trimmed: false,
            owner_matched: any_fits,
        };
    }

    let mut filtered = Vec::with_capacity(kept_frames * VAD_FRAME_BYTES);
    for (idx, &keep) in keep_mask.iter().enumerate() {
        if keep {
            let start_byte = idx * VAD_FRAME_BYTES;
            filtered.extend_from_slice(&pcm[start_byte..start_byte + VAD_FRAME_BYTES]);
        }
    }

    let (trimmed, foreground_trimmed) =
        trim_dictation_foreground_pcm_edges(&filtered, trim_start, trim_end);
    FilteredSpeech {
        pcm: trimmed,
        segments_checked,
        segments_dropped,
        foreground_trimmed,
        owner_matched: any_fits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::agent_loop::CallFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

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
}
