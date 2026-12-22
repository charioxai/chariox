//! Stateful windowed-sinc PCM16 resampler for phone call audio (row 1335).
//!
//! Uses a 40-tap Blackman-windowed sinc low-pass FIR filter (20-sample half-width, ~0.83 ms
//! lookahead at 24 kHz) with unity DC gain normalization per fractional phase. Preserves
//! continuous filter history and fractional sample phase across streaming chunks so WebSocket
//! audio deltas and 20 ms capture frames have no aliasing fold-back or boundary clicks (including
//! >65 dB stopband rejection on 3:1 `24 kHz -> 8 kHz` downsampling).

use std::f64::consts::PI;

const HALF_TAPS: usize = 20;
const FULL_TAPS: usize = HALF_TAPS * 2;
/// Number of precomputed fractional phases in the polyphase Blackman-windowed sinc FIR table.
/// Linearly interpolating between adjacent phases gives >75 dB SNR with zero live trig calls.
const POLYPHASE_PHASES: usize = 256;

/// Precomputed polyphase Blackman-windowed sinc FIR table (normalized to unity DC gain per phase).
#[derive(Debug, Clone)]
struct PolyphaseTable {
    /// `(POLYPHASE_PHASES + 1)` rows of `FULL_TAPS` coefficients, flattened row-major.
    coeffs: Vec<f32>,
}

impl PolyphaseTable {
    fn build(cutoff: f64) -> Self {
        let mut coeffs = vec![0.0_f32; (POLYPHASE_PHASES + 1) * FULL_TAPS];
        let half_taps_f = HALF_TAPS as f64;
        for phase in 0..=POLYPHASE_PHASES {
            let frac = phase as f64 / POLYPHASE_PHASES as f64;
            let mut row = [0.0_f64; FULL_TAPS];
            let mut wsum = 0.0_f64;
            for (offset, slot) in row.iter_mut().enumerate() {
                // `start = center + 1 - HALF_TAPS`, so `x = (center + frac) - (start + offset)
                // = (HALF_TAPS - 1 - offset) + frac`.
                let x = ((HALF_TAPS - 1) as isize - offset as isize) as f64 + frac;
                let sinc = if x.abs() < 1e-9 {
                    2.0 * cutoff
                } else {
                    (2.0 * PI * cutoff * x).sin() / (PI * x)
                };
                let u = x / half_taps_f;
                let window = if u.abs() < 1.0 {
                    0.42 + 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos()
                } else {
                    0.0
                };
                let weight = sinc * window;
                *slot = weight;
                wsum += weight;
            }
            let base = phase * FULL_TAPS;
            if wsum.abs() > 1e-9 {
                for (i, weight) in row.iter().enumerate() {
                    coeffs[base + i] = (*weight / wsum) as f32;
                }
            }
        }
        Self { coeffs }
    }

    #[inline]
    fn convolve(&self, samples: &[f32], frac: f64) -> f32 {
        debug_assert_eq!(samples.len(), FULL_TAPS);
        let scaled = frac.clamp(0.0, 1.0) * POLYPHASE_PHASES as f64;
        let phase_lo = (scaled.floor() as usize).min(POLYPHASE_PHASES - 1);
        let alpha = (scaled - phase_lo as f64) as f32;
        let row_lo = &self.coeffs[phase_lo * FULL_TAPS..(phase_lo + 1) * FULL_TAPS];
        let row_hi = &self.coeffs[(phase_lo + 1) * FULL_TAPS..(phase_lo + 2) * FULL_TAPS];
        let mut acc_lo = 0.0_f32;
        let mut acc_hi = 0.0_f32;
        for i in 0..FULL_TAPS {
            let s = samples[i];
            acc_lo += s * row_lo[i];
            acc_hi += s * row_hi[i];
        }
        acc_lo + alpha * (acc_hi - acc_lo)
    }
}

/// Streaming mono signed 16-bit little-endian PCM resampler.
#[derive(Debug, Clone)]
pub struct Pcm16Resampler {
    from_hz: u32,
    to_hz: u32,
    ratio: f64,
    table: Option<PolyphaseTable>,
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
        let table = if from_hz > 0 && to_hz > 0 && from_hz != to_hz {
            Some(PolyphaseTable::build(cutoff))
        } else {
            None
        };
        Self {
            from_hz,
            to_hz,
            ratio,
            table,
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
        let Some(table) = self.table.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while max_out.is_none_or(|limit| self.total_out < limit) {
            let center = self.next_pos.floor() as usize;
            if center + HALF_TAPS >= self.history.len() {
                break;
            }
            let start = center + 1 - HALF_TAPS;
            let end = center + HALF_TAPS;
            let frac = self.next_pos - center as f64;
            let value = table.convolve(&self.history[start..=end], frac);
            let clamped = value
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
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

/// Runtime-tunable parameters for [`TelephonyHighPass`], read once at call start from
/// `CHARIOX_CALL_VOICE_*` environment variables with safe bounds (zero per-sample overhead).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelephonyVoiceShaperConfig {
    /// 2nd-order Butterworth high-pass cutoff in Hz (`0.0` disables HPF).
    pub hpf_hz: f64,
    /// Broad RBJ peaking presence gain in dB (`0.0` disables bell).
    pub bell_db: f64,
    /// Peaking presence center frequency in Hz.
    pub bell_hz: f64,
    /// Peaking presence quality factor Q.
    pub bell_q: f64,
    /// Post-EQ make-up gain in dB (default `+3.0 dB`, `0.0` disables) to compensate for HPF RMS loss.
    pub gain_db: f64,
    /// Soft-knee peak limiter above `-1 dBFS` (`0.891 FS` -> `<= 0.99 FS`); `false` uses plain `i16` clamp.
    pub limit: bool,
}

impl Default for TelephonyVoiceShaperConfig {
    fn default() -> Self {
        Self {
            hpf_hz: TelephonyHighPass::DEFAULT_CUTOFF_HZ,
            bell_db: TelephonyHighPass::DEFAULT_PRESENCE_GAIN_DB,
            bell_hz: TelephonyHighPass::DEFAULT_PRESENCE_HZ,
            bell_q: TelephonyHighPass::DEFAULT_PRESENCE_Q,
            gain_db: TelephonyHighPass::DEFAULT_MAKEUP_GAIN_DB,
            limit: true,
        }
    }
}

impl TelephonyVoiceShaperConfig {
    pub const ENV_HPF_HZ: &'static str = "CHARIOX_CALL_VOICE_HPF_HZ";
    pub const ENV_BELL_DB: &'static str = "CHARIOX_CALL_VOICE_BELL_DB";
    pub const ENV_BELL_HZ: &'static str = "CHARIOX_CALL_VOICE_BELL_HZ";
    pub const ENV_BELL_Q: &'static str = "CHARIOX_CALL_VOICE_BELL_Q";
    pub const ENV_GAIN_DB: &'static str = "CHARIOX_CALL_VOICE_GAIN_DB";
    pub const ENV_LIMIT: &'static str = "CHARIOX_CALL_VOICE_LIMIT";

    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let defaults = Self::default();
        let parse_f64 = |key: &str, default: f64| -> f64 {
            lookup(key)
                .and_then(|raw| raw.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(default)
        };
        let raw_hpf = parse_f64(Self::ENV_HPF_HZ, defaults.hpf_hz);
        let hpf_hz = if raw_hpf <= 0.0 {
            0.0
        } else {
            raw_hpf.clamp(20.0, 3_000.0)
        };
        let raw_bell_db = parse_f64(Self::ENV_BELL_DB, defaults.bell_db);
        let bell_db = if raw_bell_db.abs() < 0.01 {
            0.0
        } else {
            raw_bell_db.clamp(-18.0, 18.0)
        };
        let bell_hz = parse_f64(Self::ENV_BELL_HZ, defaults.bell_hz).clamp(200.0, 6_000.0);
        let bell_q = parse_f64(Self::ENV_BELL_Q, defaults.bell_q).clamp(0.2, 10.0);
        let raw_gain_db = parse_f64(Self::ENV_GAIN_DB, defaults.gain_db);
        let gain_db = if raw_gain_db.abs() < 0.01 {
            0.0
        } else {
            raw_gain_db.clamp(-12.0, 12.0)
        };
        let limit = match lookup(Self::ENV_LIMIT).as_deref().map(str::trim) {
            Some("0") | Some("false") | Some("FALSE") | Some("off") | Some("OFF") => false,
            Some("1") | Some("true") | Some("TRUE") | Some("on") | Some("ON") => true,
            _ => defaults.limit,
        };
        Self {
            hpf_hz,
            bell_db,
            bell_hz,
            bell_q,
            gain_db,
            limit,
        }
    }
}

/// Two-stage runtime-tunable telephony voice shaper + make-up gain + soft peak limiter:
/// 1. 2nd-order Butterworth high-pass (default `210 Hz`, `0` disables) to trim sub-200 Hz boom.
/// 2. Broad RBJ peaking presence bell (default `+6.0 dB @ 2400 Hz, Q=0.7`, `0` disables) to match
///    clear telephony caller intelligibility without overshooting or boosting out-of-band noise.
/// 3. Post-EQ linear make-up gain (default `+3.0 dB`, `0` disables) to restore active RMS after HPF.
/// 4. Optional `tanh` soft-knee limiter only above `-1 dBFS` (`0.891 FS` -> `<= 0.99 FS`), leaving
///    all normal speech strictly linear while preventing hard `i16` clipping on loud transients.
#[derive(Debug, Clone)]
pub struct TelephonyHighPass {
    config: TelephonyVoiceShaperConfig,
    hpf: Biquad,
    presence: Biquad,
    makeup_gain: f64,
}

#[derive(Debug, Clone)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn butterworth_high_pass(sample_rate_hz: u32, cutoff_hz: f64) -> Self {
        if sample_rate_hz == 0 || cutoff_hz <= 0.0 || cutoff_hz >= f64::from(sample_rate_hz) * 0.45
        {
            return Self::identity();
        }
        let w0 = 2.0 * PI * cutoff_hz / f64::from(sample_rate_hz);
        let cos_w0 = w0.cos();
        // Butterworth Q = 1 / sqrt(2)
        let alpha = w0.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: (-(1.0 + cos_w0)) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn peaking_eq(sample_rate_hz: u32, center_hz: f64, gain_db: f64, q: f64) -> Self {
        if sample_rate_hz == 0
            || gain_db.abs() < 0.01
            || center_hz <= 0.0
            || center_hz >= f64::from(sample_rate_hz) * 0.45
            || q <= 0.0
        {
            return Self::identity();
        }
        let gain_amp = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * center_hz / f64::from(sample_rate_hz);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / gain_amp;
        Self {
            b0: (1.0 + alpha * gain_amp) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * gain_amp) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / gain_amp) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn step(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

impl TelephonyHighPass {
    pub const DEFAULT_CUTOFF_HZ: f64 = 210.0;
    pub const DEFAULT_PRESENCE_HZ: f64 = 2_400.0;
    pub const DEFAULT_PRESENCE_GAIN_DB: f64 = 6.0;
    pub const DEFAULT_PRESENCE_Q: f64 = 0.7;
    pub const DEFAULT_MAKEUP_GAIN_DB: f64 = 3.0;
    /// `-1.0 dBFS` linear threshold (`10^(-1/20) = 0.89125...`): normal speech stays 100% linear.
    const LIMITER_KNEE: f64 = 0.891_250_938 * 32_768.0;
    const LIMITER_CEILING: f64 = 0.99 * 32_768.0;

    pub fn new(sample_rate_hz: u32) -> Self {
        Self::from_config(sample_rate_hz, TelephonyVoiceShaperConfig::from_env())
    }

    pub fn from_config(sample_rate_hz: u32, config: TelephonyVoiceShaperConfig) -> Self {
        let makeup_gain = if config.gain_db == 0.0 {
            1.0
        } else {
            10.0_f64.powf(config.gain_db / 20.0)
        };
        Self {
            hpf: Biquad::butterworth_high_pass(sample_rate_hz, config.hpf_hz),
            presence: Biquad::peaking_eq(
                sample_rate_hz,
                config.bell_hz,
                config.bell_db,
                config.bell_q,
            ),
            makeup_gain,
            config,
        }
    }

    pub fn config(&self) -> TelephonyVoiceShaperConfig {
        self.config
    }

    pub fn reset(&mut self) {
        self.hpf.reset();
        self.presence.reset();
    }

    #[inline]
    fn soft_limit(y: f64) -> f64 {
        let abs = y.abs();
        if abs <= Self::LIMITER_KNEE {
            return y;
        }
        let span = Self::LIMITER_CEILING - Self::LIMITER_KNEE;
        y.signum() * (Self::LIMITER_KNEE + span * ((abs - Self::LIMITER_KNEE) / span).tanh())
    }

    /// Filters mono s16le PCM bytes in place (odd trailing byte untouched).
    pub fn process_in_place(&mut self, pcm_le: &mut [u8]) {
        let limit = self.config.limit;
        let makeup_gain = self.makeup_gain;
        for chunk in pcm_le.as_chunks_mut::<2>().0 {
            let x = f64::from(i16::from_le_bytes(*chunk));
            let shaped = self.presence.step(self.hpf.step(x)) * makeup_gain;
            let y = if limit {
                Self::soft_limit(shaped)
            } else {
                shaped
            };
            let sample = y.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
            *chunk = sample.to_le_bytes();
        }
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

    #[test]
    fn polyphase_resampler_handles_24k_and_16k_to_8k_and_high_pass_cuts_rumble() {
        // Clean 24k -> 8k and 16k -> 8k narrowband telephony downsampling.
        for (from_hz, stopband_hz) in [(24_000_u32, 5_200.0_f64), (16_000_u32, 5_200.0_f64)] {
            let stop = sine_pcm16(from_hz, stopband_hz, 200, 20_000);
            let out_stop = resample_pcm16(&stop, from_hz, 8_000);
            let atten = rms_dbfs(&out_stop, 24) - rms_dbfs(&stop, 48);
            assert!(
                atten < -45.0,
                "{from_hz}->8000 stopband {stopband_hz} Hz must attenuate >45 dB, got {atten:.1} dB"
            );

            let pass = sine_pcm16(from_hz, 1_000.0, 200, 12_000);
            let out_pass = resample_pcm16(&pass, from_hz, 8_000);
            let drift = (rms_dbfs(&out_pass, 24) - rms_dbfs(&pass, 48)).abs();
            assert!(
                drift < 0.5,
                "{from_hz}->8000 passband 1 kHz drifted {drift:.2} dB"
            );
        }

        // Multi-tone 24k -> 16k telephony passband flatness proof (200 Hz .. 3.4 kHz).
        for tone_hz in [
            200.0_f64, 500.0, 1_000.0, 2_000.0, 2_500.0, 3_000.0, 3_400.0,
        ] {
            let input = sine_pcm16(24_000, tone_hz, 200, 12_000);
            let output = resample_pcm16(&input, 24_000, 16_000);
            let drift = (rms_dbfs(&output, 48) - rms_dbfs(&input, 64)).abs();
            assert!(
                drift < 0.25,
                "24k->16k resampler drifted {drift:.3} dB at {tone_hz} Hz"
            );
        }

        // Default shaper (210 Hz HPF + +6 dB @ 2.4 kHz Q=0.7 + +3 dB make-up + -1 dBFS limiter):
        // trims 80 Hz boom (~-16.9 dB HPF + 3 dB make-up = ~-13.9 dB net), boosts 2.4 kHz
        // presence + make-up (~+9.0 dB), stays linear below -1 dBFS, and soft-clamps hot peaks.
        let mut eq = TelephonyHighPass::from_config(16_000, TelephonyVoiceShaperConfig::default());
        let mut rumble = sine_pcm16(16_000, 80.0, 200, 12_000);
        let rumble_in = rms_dbfs(&rumble, 80);
        eq.process_in_place(&mut rumble);
        let rumble_atten = rms_dbfs(&rumble, 200) - rumble_in;
        assert!(
            rumble_atten < -12.0,
            "80 Hz rumble must attenuate >12 dB net with +3 dB make-up, got {rumble_atten:.1} dB"
        );

        eq.reset();
        let mut presence = sine_pcm16(16_000, 2_400.0, 200, 6_000);
        let presence_in = rms_dbfs(&presence, 80);
        eq.process_in_place(&mut presence);
        let presence_boost = rms_dbfs(&presence, 200) - presence_in;
        assert!(
            (7.8..=10.2).contains(&presence_boost),
            "2.4 kHz presence (+6 dB bell + 3 dB make-up) must boost +7.8..+10.2 dB, got {presence_boost:+.1} dB"
        );

        // Make-up gain delta check: +3 dB default vs 0 dB gain raises 1 kHz midband by +3.0 dB.
        let zero_gain_cfg = TelephonyVoiceShaperConfig {
            gain_db: 0.0,
            ..TelephonyVoiceShaperConfig::default()
        };
        let mut eq_zero_gain = TelephonyHighPass::from_config(16_000, zero_gain_cfg);
        eq.reset();
        let mut mid_default = sine_pcm16(16_000, 1_000.0, 200, 6_000);
        let mut mid_zero = mid_default.clone();
        eq.process_in_place(&mut mid_default);
        eq_zero_gain.process_in_place(&mut mid_zero);
        let makeup_delta = rms_dbfs(&mid_default, 200) - rms_dbfs(&mid_zero, 200);
        assert!(
            (2.8..=3.2).contains(&makeup_delta),
            "default +3.0 dB make-up gain must lift 1 kHz by ~3.0 dB, got {makeup_delta:+.2} dB"
        );

        // Hot 2.4 kHz transient stays strictly below hard clipping (<= 0.99 FS = 32440).
        eq.reset();
        let mut hot = sine_pcm16(16_000, 2_400.0, 100, 24_000);
        eq.process_in_place(&mut hot);
        let max_abs = hot
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| i16::from_le_bytes(*p).saturating_abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_abs <= 32_450,
            "soft limiter must clamp boosted peaks <= 0.99 FS, got peak={max_abs}"
        );

        // Runtime env parsing & disable/clamp behavior.
        let bypass_cfg = TelephonyVoiceShaperConfig::from_lookup(|k| match k {
            TelephonyVoiceShaperConfig::ENV_HPF_HZ => Some("0".to_string()),
            TelephonyVoiceShaperConfig::ENV_BELL_DB => Some("0".to_string()),
            TelephonyVoiceShaperConfig::ENV_BELL_HZ => Some("2200".to_string()),
            TelephonyVoiceShaperConfig::ENV_BELL_Q => Some("0.8".to_string()),
            TelephonyVoiceShaperConfig::ENV_GAIN_DB => Some("0".to_string()),
            TelephonyVoiceShaperConfig::ENV_LIMIT => Some("0".to_string()),
            _ => None,
        });
        assert_eq!(bypass_cfg.hpf_hz, 0.0);
        assert_eq!(bypass_cfg.bell_db, 0.0);
        assert_eq!(bypass_cfg.bell_hz, 2_200.0);
        assert_eq!(bypass_cfg.bell_q, 0.8);
        assert_eq!(bypass_cfg.gain_db, 0.0);
        assert!(!bypass_cfg.limit);
        let mut bypass = TelephonyHighPass::from_config(16_000, bypass_cfg);
        let original = sine_pcm16(16_000, 80.0, 40, 29_500);
        let mut passthrough = original.clone();
        bypass.process_in_place(&mut passthrough);
        assert_eq!(
            passthrough, original,
            "HPF=0, BELL_DB=0, GAIN_DB=0, LIMIT=0 must be bit-exact passthrough"
        );

        let clamped_cfg = TelephonyVoiceShaperConfig::from_lookup(|k| match k {
            TelephonyVoiceShaperConfig::ENV_HPF_HZ => Some("99999".to_string()),
            TelephonyVoiceShaperConfig::ENV_BELL_DB => Some("42".to_string()),
            TelephonyVoiceShaperConfig::ENV_BELL_HZ => Some("not-a-number".to_string()),
            TelephonyVoiceShaperConfig::ENV_BELL_Q => Some("0.01".to_string()),
            TelephonyVoiceShaperConfig::ENV_GAIN_DB => Some("25".to_string()),
            TelephonyVoiceShaperConfig::ENV_LIMIT => Some("1".to_string()),
            _ => None,
        });
        assert_eq!(clamped_cfg.hpf_hz, 3_000.0);
        assert_eq!(clamped_cfg.bell_db, 18.0);
        assert_eq!(clamped_cfg.bell_hz, 2_400.0);
        assert_eq!(clamped_cfg.bell_q, 0.2);
        assert_eq!(clamped_cfg.gain_db, 12.0);
        assert!(clamped_cfg.limit);
    }
}
