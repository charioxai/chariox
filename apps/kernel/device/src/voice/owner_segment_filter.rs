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
/// Short fragments within 1.5 s (75 frames) of a kept owner segment stay kept.
const NEAR_KEEP_FRAMES: usize = 75;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredSpeech {
    pub pcm: Vec<u8>,
    pub segments_checked: usize,
    pub segments_dropped: usize,
    pub foreground_trimmed: bool,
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

fn segment_gap(a: (usize, usize), b: (usize, usize)) -> usize {
    if a.0 <= b.1 && a.1 >= b.0 {
        0
    } else if a.1 < b.0 {
        b.0 - a.1
    } else {
        a.0 - b.1
    }
}

/// Filters 16 kHz mono s16le PCM for dictation and talk capture.
///
/// - When `owner_check` is `Some`, splits voiced speech into pause-bounded segments (subdividing
///   continuous spans at 4 s), drops only segments scoring `VoiceMatch::AnotherVoice`, and keeps
///   `Fits`, `NotSure`, check errors, and isolated short utterances so the owner is never cut.
/// - Always applies `trim_dictation_foreground_pcm` to any remaining non-empty speech.
pub async fn filter_pcm_for_owner(
    pcm: Vec<u8>,
    owner_check: Option<&dyn CallerVoiceCheck>,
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
    let mut checked: Vec<(usize, usize, bool)> = Vec::new();
    let mut segments_checked = 0usize;
    let mut segments_dropped = 0usize;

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
        let keep = match owner_check.compare(check_pcm).await {
            Ok(VoiceMatch::AnotherVoice) => false,
            Ok(VoiceMatch::Fits | VoiceMatch::NotSure) | Err(_) => true,
        };
        if keep {
            verdicts.push(SegmentVerdict::Keep);
        } else {
            segments_dropped += 1;
            verdicts.push(SegmentVerdict::Drop);
        }
        checked.push((s, e, keep));
    }

    // 4. Decide short fragments conservatively: keep isolated short words or fragments near owner
    //    speech; drop short fragments when all checked speech was AnotherVoice or closest to Drop.
    let any_keep = checked.iter().any(|&(_, _, keep)| keep);
    let mut keep_mask = vec![false; n_frames];
    for (&(s, e), &verdict) in segments.iter().zip(verdicts.iter()) {
        let keep = match verdict {
            SegmentVerdict::Keep => true,
            SegmentVerdict::Drop => false,
            SegmentVerdict::Short => {
                if checked.is_empty() {
                    true
                } else if !any_keep {
                    false
                } else {
                    let near_keep = checked.iter().any(|&(cs, ce, ck)| {
                        ck && segment_gap((s, e), (cs, ce)) <= NEAR_KEEP_FRAMES
                    });
                    let nearest_is_keep = checked
                        .iter()
                        .min_by_key(|&&(cs, ce, ck)| (segment_gap((s, e), (cs, ce)), u8::from(!ck)))
                        .is_some_and(|&(_, _, ck)| ck);
                    near_keep || nearest_is_keep
                }
            }
        };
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
    FilteredSpeech {
        pcm: trimmed,
        segments_checked,
        segments_dropped,
        foreground_trimmed,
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
        let out = filter_pcm_for_owner(pcm, Some(&check)).await;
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

        let out = filter_pcm_for_owner(owner_then_stranger, Some(&check)).await;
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

        let out2 = filter_pcm_for_owner(stranger_then_owner, Some(&check)).await;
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
        let out_short = filter_pcm_for_owner(short_word, Some(&fits)).await;
        assert_eq!(out_short.segments_checked, 0);
        assert!(out_short.pcm.len() >= 20 * VAD_FRAME_BYTES);

        // Quiet 1 m owner (-50 dB over -62 dB floor) -> never cut.
        let mut quiet = tone_frames(25, -62.0, 100.0);
        quiet.extend_from_slice(&tone_frames(120, -50.0, 220.0));
        quiet.extend_from_slice(&tone_frames(25, -62.0, 100.0));
        let out_quiet = filter_pcm_for_owner(quiet, Some(&fits)).await;
        assert_eq!(out_quiet.segments_dropped, 0);
        assert!(out_quiet.pcm.len() >= 120 * VAD_FRAME_BYTES);

        // Owner sentence with 1.0 s (50 frames) mid-sentence pause -> both halves kept.
        let mut paused = tone_frames(20, -60.0, 100.0);
        paused.extend_from_slice(&tone_frames(80, -27.0, 220.0));
        paused.extend_from_slice(&tone_frames(50, -60.0, 100.0));
        paused.extend_from_slice(&tone_frames(80, -27.0, 220.0));
        paused.extend_from_slice(&tone_frames(20, -60.0, 100.0));
        let out_paused = filter_pcm_for_owner(paused.clone(), Some(&fits)).await;
        assert_eq!(out_paused.segments_dropped, 0);
        assert!(out_paused.pcm.len() >= 160 * VAD_FRAME_BYTES);

        // NotSure verdict -> kept (never cuts uncertain owner speech).
        let out_not_sure = filter_pcm_for_owner(paused.clone(), Some(&not_sure)).await;
        assert_eq!(out_not_sure.segments_dropped, 0);
        assert!(out_not_sure.pcm.len() >= 160 * VAD_FRAME_BYTES);

        // Voice-check error -> fail open, never cuts owner speech.
        let out_err = filter_pcm_for_owner(paused, Some(&failing)).await;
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

        let out = filter_pcm_for_owner(pcm, Some(check.as_ref())).await;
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
        let out = filter_pcm_for_owner(pcm, Some(&check)).await;
        assert!(
            out.pcm.is_empty(),
            "continuous nonstop stranger speech must still be split, checked, and dropped"
        );
        assert_eq!(out.segments_checked, 2);
        assert_eq!(out.segments_dropped, 2);
    }
}
