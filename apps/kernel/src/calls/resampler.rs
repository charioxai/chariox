//! Stateful windowed-sinc PCM16 resampler for phone call audio (row 1335).
//!
//! Uses a 24-tap Blackman-windowed sinc low-pass FIR filter (12-sample half-width, ~0.5 ms
//! lookahead at 24 kHz) with unity DC gain normalization per fractional phase. Preserves
//! continuous filter history and fractional sample phase across streaming chunks so WebSocket
//! audio deltas and 20 ms capture frames have no aliasing fold-back or boundary clicks.

use std::f64::consts::PI;

const HALF_TAPS: usize = 12;

/// Streaming mono signed 16-bit little-endian PCM resampler.
#[derive(Debug, Clone)]
pub struct Pcm16Resampler {
    from_hz: u32,
    to_hz: u32,
    ratio: f64,
    cutoff: f64,
    history: Vec<f32>,
    next_pos: f64,
    pending_byte: Option<u8>,
    total_in: u64,
    total_out: u64,
}

impl Pcm16Resampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        let ratio = if from_hz > 0 && to_hz > 0 {
            f64::from(from_hz) / f64::from(to_hz)
        } else {
            0.0
        };
        // Cutoff in cycles per input sample: 0.45 * min(1, to/from) keeps voice passband
        // flat while rejecting out-of-band frequencies above output Nyquist by >55 dB.
        let cutoff = if from_hz > 0 && to_hz > 0 && to_hz < from_hz {
            0.45 * (f64::from(to_hz) / f64::from(from_hz))
        } else {
            0.45
        };
        Self {
            from_hz,
            to_hz,
            ratio,
            cutoff,
            history: vec![0.0; HALF_TAPS],
            next_pos: HALF_TAPS as f64,
            pending_byte: None,
            total_in: 0,
            total_out: 0,
        }
    }

    pub fn from_hz(&self) -> u32 {
        self.from_hz
    }

    pub fn to_hz(&self) -> u32 {
        self.to_hz
    }

    /// Clears filter history and fractional phase (for example after barge-in playback flush).
    pub fn reset(&mut self) {
        self.history.clear();
        self.history.resize(HALF_TAPS, 0.0);
        self.next_pos = HALF_TAPS as f64;
        self.pending_byte = None;
        self.total_in = 0;
        self.total_out = 0;
    }

    /// Resamples the next chunk of mono s16le PCM bytes, retaining phase and overlap history.
    pub fn process(&mut self, pcm_le: &[u8]) -> Vec<u8> {
        if self.from_hz == 0 || self.to_hz == 0 || pcm_le.is_empty() {
            return Vec::new();
        }
        if self.from_hz == self.to_hz {
            return self.passthrough(pcm_le);
        }

        let mut slice = pcm_le;
        if let Some(prev) = self.pending_byte.take() {
            let sample = i16::from_le_bytes([prev, slice[0]]);
            self.history.push(f32::from(sample));
            self.total_in += 1;
            slice = &slice[1..];
        }
        let (pairs, rem) = slice.as_chunks::<2>();
        if let Some(&odd) = rem.first() {
            self.pending_byte = Some(odd);
        }
        self.history.reserve(pairs.len());
        for pair in pairs {
            self.history.push(f32::from(i16::from_le_bytes(*pair)));
        }
        self.total_in += pairs.len() as u64;

        self.emit(None)
    }

    /// Drains the trailing filter lookahead for a finite buffer or completed reply and resets state.
    pub fn flush(&mut self) -> Vec<u8> {
        if self.from_hz == 0 || self.to_hz == 0 || self.total_in == 0 {
            self.reset();
            return Vec::new();
        }
        if self.from_hz == self.to_hz {
            self.reset();
            return Vec::new();
        }
        let target_out = ((self.total_in as f64 * f64::from(self.to_hz)) / f64::from(self.from_hz))
            .round() as u64;
        if target_out <= self.total_out {
            self.reset();
            return Vec::new();
        }
        let pad = HALF_TAPS + 2;
        self.history.resize(self.history.len() + pad, 0.0);
        let out = self.emit(Some(target_out));
        self.reset();
        out
    }

    fn passthrough(&mut self, pcm_le: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(pcm_le.len() + 1);
        let mut slice = pcm_le;
        if let Some(prev) = self.pending_byte.take() {
            out.push(prev);
            out.push(slice[0]);
            self.total_in += 1;
            self.total_out += 1;
            slice = &slice[1..];
        }
        let (pairs, rem) = slice.as_chunks::<2>();
        if let Some(&odd) = rem.first() {
            self.pending_byte = Some(odd);
        }
        out.extend_from_slice(&slice[..pairs.len() * 2]);
        self.total_in += pairs.len() as u64;
        self.total_out += pairs.len() as u64;
        out
    }

    fn emit(&mut self, max_out: Option<u64>) -> Vec<u8> {
        let mut out = Vec::new();
        let half_taps_f = HALF_TAPS as f64;
        while max_out.is_none_or(|limit| self.total_out < limit) {
            let center = self.next_pos.floor() as usize;
            if center + HALF_TAPS >= self.history.len() {
                break;
            }
            let start = center + 1 - HALF_TAPS;
            let end = center + HALF_TAPS;
            let mut acc = 0.0_f64;
            let mut wsum = 0.0_f64;
            for (offset, &sample) in self.history[start..=end].iter().enumerate() {
                let k = start + offset;
                let x = self.next_pos - k as f64;
                let sinc = if x.abs() < 1e-9 {
                    2.0 * self.cutoff
                } else {
                    (2.0 * PI * self.cutoff * x).sin() / (PI * x)
                };
                let u = x / half_taps_f;
                let window = if u.abs() < 1.0 {
                    0.42 + 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos()
                } else {
                    0.0
                };
                let weight = sinc * window;
                acc += f64::from(sample) * weight;
                wsum += weight;
            }
            let value = if wsum.abs() > 1e-9 { acc / wsum } else { 0.0 };
            let clamped = value
                .round()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
            out.extend_from_slice(&clamped.to_le_bytes());
            self.total_out += 1;
            self.next_pos += self.ratio;
        }
        let drop = (self.next_pos.floor() as usize)
            .saturating_sub(HALF_TAPS)
            .min(self.history.len());
        if drop > 0 {
            self.history.drain(..drop);
            self.next_pos -= drop as f64;
        }
        out
    }
}

/// One-shot anti-aliased mono s16le PCM resampling from `from_hz` to `to_hz`.
/// Odd trailing bytes are ignored safely.
pub fn resample_pcm16(pcm_le: &[u8], from_hz: u32, to_hz: u32) -> Vec<u8> {
    if from_hz == 0 || to_hz == 0 {
        return Vec::new();
    }
    let pairs = pcm_le.as_chunks::<2>().0;
    if pairs.is_empty() {
        return Vec::new();
    }
    let aligned = &pcm_le[..pairs.len() * 2];
    if from_hz == to_hz {
        return aligned.to_vec();
    }
    let mut resampler = Pcm16Resampler::new(from_hz, to_hz);
    let mut out = resampler.process(aligned);
    out.extend_from_slice(&resampler.flush());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_pcm16(rate_hz: u32, freq_hz: f64, duration_ms: usize, amplitude: i16) -> Vec<u8> {
        let count = (rate_hz as usize * duration_ms) / 1_000;
        let mut out = Vec::with_capacity(count * 2);
        for n in 0..count {
            let t = n as f64 / f64::from(rate_hz);
            let sample = (f64::from(amplitude) * (2.0 * PI * freq_hz * t).sin()).round() as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    fn rms_dbfs(pcm_le: &[u8], trim_samples: usize) -> f64 {
        let samples: Vec<f64> = pcm_le
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| f64::from(i16::from_le_bytes(*pair)))
            .collect();
        let slice = if samples.len() > trim_samples * 2 {
            &samples[trim_samples..samples.len() - trim_samples]
        } else {
            &samples
        };
        let mean_sq = slice.iter().map(|s| s * s).sum::<f64>() / slice.len().max(1) as f64;
        20.0 * (mean_sq.sqrt().max(1e-9) / 32_768.0).log10()
    }

    #[test]
    fn row1335_resampler_rejects_out_of_band_aliasing_for_22k_and_24k_to_16k() {
        for (from_hz, stopband_hz) in [(22_050_u32, 9_500.0_f64), (24_000_u32, 10_000.0_f64)] {
            let input = sine_pcm16(from_hz, stopband_hz, 200, 20_000);
            let output = resample_pcm16(&input, from_hz, 16_000);
            let in_db = rms_dbfs(&input, 32);
            let out_db = rms_dbfs(&output, 32);
            let attenuation_db = out_db - in_db;
            assert!(
                attenuation_db < -45.0,
                "{from_hz}->16000 Hz stopband {stopband_hz} Hz must attenuate >45 dB, got {attenuation_db:.1} dB"
            );
        }

        // Voice passband stays flat within 0.5 dB.
        for from_hz in [22_050_u32, 24_000_u32] {
            for voice_hz in [440.0_f64, 1_000.0, 3_400.0] {
                let input = sine_pcm16(from_hz, voice_hz, 200, 12_000);
                let output = resample_pcm16(&input, from_hz, 16_000);
                let drift = (rms_dbfs(&output, 32) - rms_dbfs(&input, 32)).abs();
                assert!(
                    drift < 0.5,
                    "{from_hz}->16000 Hz passband {voice_hz} Hz drifted {drift:.2} dB"
                );
            }
        }
    }

    #[test]
    fn row1335_stateful_resampler_matches_whole_stream_across_arbitrary_chunks() {
        for (from_hz, to_hz, chunk_bytes) in [
            (
                24_000_u32,
                16_000_u32,
                &[274_usize, 502, 1006, 38, 1762, 818][..],
            ),
            (16_000_u32, 24_000_u32, &[640_usize, 640, 321, 959, 640][..]),
        ] {
            let input = sine_pcm16(from_hz, 1_000.0, 200, 14_000);
            let whole = resample_pcm16(&input, from_hz, to_hz);

            let mut streaming = Pcm16Resampler::new(from_hz, to_hz);
            let mut chunked = Vec::new();
            let mut offset = 0usize;
            let mut idx = 0usize;
            while offset < input.len() {
                let size = chunk_bytes[idx % chunk_bytes.len()].min(input.len() - offset);
                chunked.extend_from_slice(&streaming.process(&input[offset..offset + size]));
                offset += size;
                idx += 1;
            }
            chunked.extend_from_slice(&streaming.flush());

            assert_eq!(
                chunked, whole,
                "streaming {from_hz}->{to_hz} must be bit-identical to whole-stream resampling"
            );
        }
    }

    #[test]
    fn row1335_resampler_handles_high_ratio_downsampling_and_flush_reuse_safely() {
        for (from_hz, to_hz) in [(480_000_u32, 16_000_u32), (u32::MAX, 16_000_u32)] {
            let mut resampler = Pcm16Resampler::new(from_hz, to_hz);
            // Small & odd chunks exercise center + ratio > history.len() in emit().
            let input = sine_pcm16(16_000, 440.0, 40, 10_000);
            let mut out = Vec::new();
            for chunk in [26_usize, 13, 15, 64, 100] {
                let mut offset = 0;
                while offset < input.len() {
                    let end = (offset + chunk).min(input.len());
                    out.extend_from_slice(&resampler.process(&input[offset..end]));
                    offset = end;
                }
            }
            out.extend_from_slice(&resampler.flush());
            assert_eq!(out.len() % 2, 0);

            // Reusing the resampler after flush() matches a fresh instance.
            let sample = sine_pcm16(16_000, 1_000.0, 20, 8_000);
            let reused = {
                let mut buf = resampler.process(&sample);
                buf.extend_from_slice(&resampler.flush());
                buf
            };
            let fresh = resample_pcm16(&sample, from_hz, to_hz);
            assert_eq!(reused, fresh);
        }
    }
}
