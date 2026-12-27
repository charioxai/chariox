// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Leading-silence trimming at the start of each live-voice reply (16 kHz mono s16le).
//!
//! Trims only real digital silence at the start of a reply (up to `MAX_TRIM_MS`), always keeping
//! at least `KEEP_LEAD_MS` before the first detected sound so soft fricatives ("Hi", "Helsinki",
//! "Sure") are never clipped even when spoken 12 dB quieter. Makes the exact same sample-level
//! decision when leading silence is split across multiple incoming audio chunks.

use std::collections::VecDeque;

/// Sample rate of resampled call outbound PCM (16 kHz mono s16le).
pub const REPLY_TRIM_SAMPLE_RATE_HZ: usize = 16_000;
/// Maximum leading silence trimmed at the start of one reply (250 ms = 4,000 samples).
pub const MAX_TRIM_MS: u64 = 250;
pub const MAX_TRIM_SAMPLES: usize = REPLY_TRIM_SAMPLE_RATE_HZ * MAX_TRIM_MS as usize / 1_000;
/// Minimum audio kept immediately before the first detected sound (60 ms = 960 samples).
pub const KEEP_LEAD_MS: u64 = 60;
pub const KEEP_LEAD_SAMPLES: usize = REPLY_TRIM_SAMPLE_RATE_HZ * KEEP_LEAD_MS as usize / 1_000;
/// Strict real-silence threshold (`|sample| >= 16`, i.e., -66.2 dBFS): trims real digital / dither
/// silence (`<= ±8`) while triggering immediately on soft fricative onsets even 12 dB quieter.
pub const SOUND_PEAK_THRESHOLD: u16 = 16;

/// Output of feeding one resampled outbound chunk (or finishing a reply) into the trimmer.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TrimOutput {
    pub pcm: Vec<u8>,
    /// Populated exactly once per reply when the first audio is released (0..=MAX_TRIM_MS).
    pub trimmed_leading_silence_ms: Option<u64>,
}

/// Stateful per-reply leading-silence trimmer. Reset at every reply boundary (`ResponseStarted`,
/// `ResponseFinished`, `StopPlayback`, or when a queued reply is replaced/dropped).
#[derive(Debug, Clone)]
pub struct ReplyLeadingSilenceTrimmer {
    active: bool,
    held_lead: VecDeque<i16>,
    trimmed_samples: usize,
    pending_byte: Option<u8>,
}

impl Default for ReplyLeadingSilenceTrimmer {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyLeadingSilenceTrimmer {
    pub fn new() -> Self {
        Self {
            active: true,
            held_lead: VecDeque::with_capacity(KEEP_LEAD_SAMPLES + 1),
            trimmed_samples: 0,
            pending_byte: None,
        }
    }

    /// Resets for the start of a new reply (never called mid-reply).
    pub fn reset(&mut self) {
        self.active = true;
        self.held_lead.clear();
        self.trimmed_samples = 0;
        self.pending_byte = None;
    }

    /// Processes one 16 kHz mono s16le PCM chunk belonging to the current reply.
    pub fn process(&mut self, pcm: &[u8]) -> TrimOutput {
        if pcm.is_empty() {
            return TrimOutput::default();
        }
        if !self.active {
            return TrimOutput {
                pcm: pcm.to_vec(),
                trimmed_leading_silence_ms: None,
            };
        }

        let mut aligned = Vec::with_capacity(pcm.len() + usize::from(self.pending_byte.is_some()));
        if let Some(lo) = self.pending_byte.take() {
            aligned.push(lo);
        }
        aligned.extend_from_slice(pcm);
        if aligned.len() % 2 == 1 {
            self.pending_byte = aligned.pop();
        }

        for (idx, pair) in aligned.chunks_exact(2).enumerate() {
            let sample = i16::from_le_bytes([pair[0], pair[1]]);
            if sample.unsigned_abs() >= SOUND_PEAK_THRESHOLD {
                return self.release_with_tail(&aligned[idx * 2..]);
            }
            self.held_lead.push_back(sample);
            if self.held_lead.len() > KEEP_LEAD_SAMPLES {
                self.held_lead.pop_front();
                self.trimmed_samples += 1;
                if self.trimmed_samples >= MAX_TRIM_SAMPLES {
                    return self.release_with_tail(&aligned[(idx + 1) * 2..]);
                }
            }
        }

        TrimOutput::default()
    }

    /// Flushes any held lead samples at reply end (`ResponseFinished`) so ultra-short or
    /// all-quiet replies are never dropped, then resets for the next reply.
    pub fn finish(&mut self) -> TrimOutput {
        let out = if self.active
            && (!self.held_lead.is_empty()
                || self.trimmed_samples > 0
                || self.pending_byte.is_some())
        {
            self.release_with_tail(&[])
        } else {
            TrimOutput::default()
        };
        self.reset();
        out
    }

    fn release_with_tail(&mut self, tail: &[u8]) -> TrimOutput {
        let extra = usize::from(self.pending_byte.is_some());
        let mut out = Vec::with_capacity(self.held_lead.len() * 2 + tail.len() + extra);
        while let Some(sample) = self.held_lead.pop_front() {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out.extend_from_slice(tail);
        // Preserve any trailing odd byte from the releasing chunk so subsequent passthrough chunks
        // stay s16le-aligned.
        if let Some(byte) = self.pending_byte.take() {
            out.push(byte);
        }
        let trimmed_ms = samples_to_ms(self.trimmed_samples).min(MAX_TRIM_MS);
        self.active = false;
        self.trimmed_samples = 0;
        TrimOutput {
            pcm: out,
            trimmed_leading_silence_ms: Some(trimmed_ms),
        }
    }
}

fn samples_to_ms(samples: usize) -> u64 {
    ((samples as u64) * 1_000 + (REPLY_TRIM_SAMPLE_RATE_HZ as u64 / 2))
        / REPLY_TRIM_SAMPLE_RATE_HZ as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm_from_samples(samples: &[i16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples.len() * 2);
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    fn silence_samples(ms: usize, dither: i16) -> Vec<i16> {
        let n = REPLY_TRIM_SAMPLE_RATE_HZ * ms / 1_000;
        (0..n)
            .map(|i| if i % 2 == 0 { dither } else { -dither })
            .collect()
    }

    fn soft_word_ramp(scale: f32) -> Vec<i16> {
        // Models a soft fricative onset ("Hi" / "Helsinki" / "Sure"): 15 ms ramp from -58 dBFS
        // (~40) up to -24 dBFS (~2000), followed by 100 ms voiced vowel.
        let mut s = Vec::new();
        let ramp_n = REPLY_TRIM_SAMPLE_RATE_HZ * 15 / 1_000;
        for i in 0..ramp_n {
            let amp = (40.0 + (i as f32 / ramp_n as f32) * 1_960.0) * scale;
            let sign = if i % 4 < 2 { 1.0 } else { -1.0 };
            s.push((amp * sign).round() as i16);
        }
        let vowel_n = REPLY_TRIM_SAMPLE_RATE_HZ * 100 / 1_000;
        for i in 0..vowel_n {
            let amp = 3_000.0 * scale;
            let sign = if i % 8 < 4 { 1.0 } else { -1.0 };
            s.push((amp * sign).round() as i16);
        }
        s
    }

    #[test]
    fn trims_real_silence_and_keeps_at_least_60ms_before_soft_onset_at_normal_and_minus_12db() {
        for scale in [1.0_f32, 0.2512_f32] {
            let mut full = silence_samples(200, 6);
            let speech_start = full.len();
            full.extend(soft_word_ramp(scale));
            let pcm = pcm_from_samples(&full);

            let mut trimmer = ReplyLeadingSilenceTrimmer::new();
            let out = trimmer.process(&pcm);
            let trimmed_ms = out.trimmed_leading_silence_ms.expect("released on speech");
            let trimmed_samples = (pcm.len() - out.pcm.len()) / 2;

            assert!(
                (135..=150).contains(&trimmed_ms),
                "scale={scale}: expected ~140 ms trimmed from 200 ms silence, got {trimmed_ms} ms"
            );
            assert!(
                trimmed_samples <= speech_start.saturating_sub(KEEP_LEAD_SAMPLES - 240),
                "scale={scale}: soft first sound must never be cut (trimmed {trimmed_samples} vs speech_start {speech_start})"
            );
            assert!(
                trimmed_samples <= speech_start,
                "scale={scale}: zero samples of the first sound may be cut"
            );
            assert_eq!(out.pcm, pcm[trimmed_samples * 2..]);
        }
    }

    #[test]
    fn caps_trim_at_250ms_and_keeps_60ms_lead() {
        let mut full = silence_samples(450, 4);
        full.extend(soft_word_ramp(1.0));
        let pcm = pcm_from_samples(&full);

        let mut trimmer = ReplyLeadingSilenceTrimmer::new();
        let out = trimmer.process(&pcm);
        assert_eq!(out.trimmed_leading_silence_ms, Some(MAX_TRIM_MS));
        assert_eq!(pcm.len() - out.pcm.len(), MAX_TRIM_SAMPLES * 2);
        assert_eq!(out.pcm, pcm[MAX_TRIM_SAMPLES * 2..]);
    }

    #[test]
    fn multi_piece_silence_makes_exact_same_decision_as_single_chunk() {
        let mut full = silence_samples(210, 8);
        full.extend(soft_word_ramp(1.0));
        let pcm = pcm_from_samples(&full);

        let mut single = ReplyLeadingSilenceTrimmer::new();
        let single_out = single.process(&pcm);

        // Feed in small irregular pieces (40 ms, 70 ms, 60 ms, 50 ms, rest).
        let split_ms = [40usize, 70, 60, 50];
        let mut multi = ReplyLeadingSilenceTrimmer::new();
        let mut collected = Vec::new();
        let mut recorded_ms = None;
        let mut off = 0usize;
        for ms in split_ms {
            let end = (off + ms * 32).min(pcm.len());
            let part = multi.process(&pcm[off..end]);
            collected.extend(part.pcm);
            if let Some(m) = part.trimmed_leading_silence_ms {
                assert!(recorded_ms.is_none(), "trimmed_ms must fire only once");
                recorded_ms = Some(m);
            }
            off = end;
        }
        let rest = multi.process(&pcm[off..]);
        collected.extend(rest.pcm);
        if let Some(m) = rest.trimmed_leading_silence_ms {
            assert!(recorded_ms.is_none(), "trimmed_ms must fire only once");
            recorded_ms = Some(m);
        }

        assert_eq!(recorded_ms, single_out.trimmed_leading_silence_ms);
        assert_eq!(collected, single_out.pcm);
    }

    #[test]
    fn odd_byte_chunk_boundaries_preserve_alignment_and_output() {
        let mut full = silence_samples(180, 0);
        full.extend(soft_word_ramp(1.0));
        let pcm = pcm_from_samples(&full);

        let mut single = ReplyLeadingSilenceTrimmer::new();
        let single_out = single.process(&pcm);

        // Split right across the onset with odd byte lengths so pending_byte is populated when
        // release_with_tail fires and followed by passthrough chunks.
        let split_at = 180 * 32 + 15;
        let mut chunked = ReplyLeadingSilenceTrimmer::new();
        let mut collected = Vec::new();
        let part1 = chunked.process(&pcm[..101]);
        let part2 = chunked.process(&pcm[101..split_at]);
        let part3 = chunked.process(&pcm[split_at..]);
        collected.extend(part1.pcm);
        collected.extend(part2.pcm);
        collected.extend(part3.pcm);

        assert_eq!(part1.trimmed_leading_silence_ms, None);
        assert_eq!(
            part2.trimmed_leading_silence_ms,
            single_out.trimmed_leading_silence_ms
        );
        assert_eq!(part3.trimmed_leading_silence_ms, None);
        assert_eq!(collected, single_out.pcm);
    }

    #[test]
    fn never_trims_mid_reply_pauses_and_resets_for_next_reply() {
        let mut trimmer = ReplyLeadingSilenceTrimmer::new();
        let first_speech = pcm_from_samples(&soft_word_ramp(1.0));
        let out1 = trimmer.process(&first_speech);
        assert_eq!(out1.trimmed_leading_silence_ms, Some(0));
        assert_eq!(out1.pcm, first_speech);

        // A 300 ms mid-reply pause MUST pass through completely untouched.
        let mid_pause = pcm_from_samples(&silence_samples(300, 0));
        let out2 = trimmer.process(&mid_pause);
        assert_eq!(out2.trimmed_leading_silence_ms, None);
        assert_eq!(out2.pcm, mid_pause);

        // After reset (next reply), leading silence is trimmed again.
        trimmer.reset();
        let mut next_reply = silence_samples(180, 0);
        next_reply.extend(soft_word_ramp(1.0));
        let next_pcm = pcm_from_samples(&next_reply);
        let out3 = trimmer.process(&next_pcm);
        assert_eq!(out3.trimmed_leading_silence_ms, Some(120));
        assert_eq!(next_pcm.len() - out3.pcm.len(), 120 * 32);
    }

    #[test]
    fn flushes_short_all_silent_reply_on_finish_without_dropping_audio() {
        let short_sil = pcm_from_samples(&silence_samples(40, 2));
        let mut trimmer = ReplyLeadingSilenceTrimmer::new();
        let out1 = trimmer.process(&short_sil);
        assert!(out1.pcm.is_empty());
        assert_eq!(out1.trimmed_leading_silence_ms, None);

        let flushed = trimmer.finish();
        assert_eq!(flushed.trimmed_leading_silence_ms, Some(0));
        assert_eq!(flushed.pcm, short_sil);
    }
}
