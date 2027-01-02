// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Bounded in-memory holding area for recordings that arrive in chunks.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;

use crate::local::{DICTATION_MAX_AUDIO_BYTES, DICTATION_MAX_CHUNK_BYTES};

pub const MAX_UPLOADS: usize = 4;
pub const UPLOAD_TTL: Duration = Duration::from_secs(120);
/// Minimum idle time before an untouched upload of the same owner may give way when `MAX_UPLOADS` is full,
/// so an upload that is still receiving audio is never evicted.
pub const IDLE_UPLOAD_EVICT_AGE: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
pub enum AudioError {
    InvalidId,
    InvalidChunk,
    OutOfOrder { held: u64 },
    TooLong,
    Busy,
    Unknown,
}

struct Upload {
    generation: u64,
    pcm: Vec<u8>,
    touched: Instant,
    from_device_screen: bool,
}

#[derive(Default)]
pub struct AudioUploads {
    next_generation: u64,
    uploads: HashMap<(String, String), Upload>,
}

impl AudioUploads {
    /// A recording belongs to the user who started it: the same id from another user is another recording.
    #[cfg(any(test, feature = "test-support"))]
    pub fn append(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
    ) -> Result<u64, AudioError> {
        self.append_with_origin(owner, upload_id, offset, pcm_base64, false)
    }

    pub fn append_with_origin(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
        from_device_screen: bool,
    ) -> Result<u64, AudioError> {
        self.append_with_origin_evicting(owner, upload_id, offset, pcm_base64, from_device_screen)
            .map(|(received, _)| received)
    }

    /// Appends PCM and returns `(received_bytes, evicted_upload_id)` when an untouched upload of
    /// the same owner gave way because `MAX_UPLOADS` was reached.
    pub fn append_with_origin_evicting(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
        from_device_screen: bool,
    ) -> Result<(u64, Option<String>), AudioError> {
        self.append_at_with_origin_evicting(
            owner,
            upload_id,
            offset,
            pcm_base64,
            Instant::now(),
            from_device_screen,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn append_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
        now: Instant,
    ) -> Result<u64, AudioError> {
        self.append_at_with_origin(owner, upload_id, offset, pcm_base64, now, false)
    }

    pub fn append_at_with_origin(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
        now: Instant,
        from_device_screen: bool,
    ) -> Result<u64, AudioError> {
        self.append_at_with_origin_evicting(
            owner,
            upload_id,
            offset,
            pcm_base64,
            now,
            from_device_screen,
        )
        .map(|(received, _)| received)
    }

    pub fn append_at_with_origin_evicting(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
        now: Instant,
        from_device_screen: bool,
    ) -> Result<(u64, Option<String>), AudioError> {
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
        if upload_id.is_empty()
            || upload_id.len() > 64
            || !upload_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(AudioError::InvalidId);
        }
        if pcm_base64.len() > DICTATION_MAX_CHUNK_BYTES * 4 / 3 + 4 {
            return Err(AudioError::InvalidChunk);
        }
        let chunk = base64::engine::general_purpose::STANDARD
            .decode(pcm_base64)
            .map_err(|_| AudioError::InvalidChunk)?;
        if chunk.len() % 2 != 0 {
            return Err(AudioError::InvalidChunk);
        }
        let key = (owner.to_string(), upload_id.to_string());
        if let Some(upload) = self.uploads.get_mut(&key) {
            if offset != upload.pcm.len() as u64 {
                return Err(AudioError::OutOfOrder {
                    held: upload.pcm.len() as u64,
                });
            }
            if upload.pcm.len() + chunk.len() > DICTATION_MAX_AUDIO_BYTES {
                // Keep everything captured up to the two-minute limit so the client can still transcribe it.
                let remaining = DICTATION_MAX_AUDIO_BYTES.saturating_sub(upload.pcm.len()) & !1;
                if remaining > 0 {
                    upload.pcm.extend_from_slice(&chunk[..remaining]);
                }
                upload.touched = now;
                upload.from_device_screen |= from_device_screen;
                return Err(AudioError::TooLong);
            }
            upload.pcm.extend_from_slice(&chunk);
            upload.touched = now;
            upload.from_device_screen |= from_device_screen;
            return Ok((upload.pcm.len() as u64, None));
        }
        if offset != 0 {
            return Err(AudioError::OutOfOrder { held: 0 });
        }
        if chunk.len() > DICTATION_MAX_AUDIO_BYTES {
            return Err(AudioError::TooLong);
        }
        let evicted = if self.uploads.len() >= MAX_UPLOADS {
            let oldest_idle = self
                .uploads
                .iter()
                .filter(|((upload_owner, _), upload)| {
                    upload_owner == owner
                        && now.duration_since(upload.touched) >= IDLE_UPLOAD_EVICT_AGE
                })
                .min_by_key(|(_, upload)| (upload.touched, upload.generation))
                .map(|(k, _)| k.clone());
            let Some(evict_key) = oldest_idle else {
                return Err(AudioError::Busy);
            };
            self.uploads.remove(&evict_key);
            Some(evict_key.1)
        } else {
            None
        };
        self.next_generation += 1;
        let len = chunk.len() as u64;
        self.uploads.insert(
            key,
            Upload {
                generation: self.next_generation,
                pcm: chunk,
                touched: now,
                from_device_screen,
            },
        );
        Ok((len, evicted))
    }

    /// Discards every buffered upload that received audio from this device's own screen and
    /// returns their `(owner, upload_id)` keys so callers can clear streaming partial state.
    pub fn discard_device_screen(&mut self) -> Vec<(String, String)> {
        let mut removed = Vec::new();
        self.uploads.retain(|key, upload| {
            if upload.from_device_screen {
                removed.push(key.clone());
                false
            } else {
                true
            }
        });
        removed
    }

    /// Evicts expired uploads, refreshes this upload's timestamp, and returns its
    /// `(generation, total_bytes)` metadata without cloning PCM bytes.
    pub fn meta(&mut self, owner: &str, upload_id: &str) -> Option<(u64, usize)> {
        self.meta_at(owner, upload_id, Instant::now())
    }

    pub fn meta_at(&mut self, owner: &str, upload_id: &str, now: Instant) -> Option<(u64, usize)> {
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
        let upload = self
            .uploads
            .get_mut(&(owner.to_string(), upload_id.to_string()))?;
        upload.touched = now;
        Some((upload.generation, upload.pcm.len()))
    }

    /// Evicts expired uploads, refreshes this upload's timestamp, and clones only the
    /// trailing `<= max_bytes` PCM slice on a 2-byte sample boundary.
    pub fn snapshot_window(
        &mut self,
        owner: &str,
        upload_id: &str,
        max_bytes: usize,
    ) -> Option<(u64, usize, Vec<u8>)> {
        self.snapshot_window_at(owner, upload_id, max_bytes, Instant::now())
    }

    pub fn snapshot_window_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        max_bytes: usize,
        now: Instant,
    ) -> Option<(u64, usize, Vec<u8>)> {
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
        let upload = self
            .uploads
            .get_mut(&(owner.to_string(), upload_id.to_string()))?;
        upload.touched = now;
        let total_bytes = upload.pcm.len();
        let bounded = max_bytes & !1;
        let start = total_bytes.saturating_sub(bounded) & !1;
        Some((upload.generation, total_bytes, upload.pcm[start..].to_vec()))
    }

    /// Evicts expired uploads, refreshes this upload's timestamp, and clones its held
    /// PCM bytes without consuming the upload.
    #[cfg(any(test, feature = "test-support"))]
    pub fn snapshot(&mut self, owner: &str, upload_id: &str) -> Result<Vec<u8>, AudioError> {
        self.snapshot_at(owner, upload_id, Instant::now())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn snapshot_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        now: Instant,
    ) -> Result<Vec<u8>, AudioError> {
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
        let upload = self
            .uploads
            .get_mut(&(owner.to_string(), upload_id.to_string()))
            .ok_or(AudioError::Unknown)?;
        upload.touched = now;
        Ok(upload.pcm.clone())
    }

    /// Evicts expired uploads, refreshes this upload's timestamp, and clones the uncommitted PCM
    /// slice starting at `start_bytes` (aligned to 2 bytes) without consuming the upload.
    pub fn snapshot_from_offset(
        &mut self,
        owner: &str,
        upload_id: &str,
        start_bytes: usize,
    ) -> Option<(u64, usize, Vec<u8>)> {
        let now = Instant::now();
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
        let upload = self
            .uploads
            .get_mut(&(owner.to_string(), upload_id.to_string()))?;
        upload.touched = now;
        let total_bytes = upload.pcm.len();
        let start = (start_bytes.min(total_bytes)) & !1;
        Some((upload.generation, total_bytes, upload.pcm[start..].to_vec()))
    }

    pub fn take(&mut self, owner: &str, upload_id: &str) -> Result<Vec<u8>, AudioError> {
        self.take_with_generation(owner, upload_id)
            .map(|(_, pcm)| pcm)
    }

    /// Consumes an upload and returns its `(generation, pcm)` pair so callers can match
    /// previously committed pause pieces against the exact recording generation.
    pub fn take_with_generation(
        &mut self,
        owner: &str,
        upload_id: &str,
    ) -> Result<(u64, Vec<u8>), AudioError> {
        self.uploads
            .remove(&(owner.to_string(), upload_id.to_string()))
            .map(|upload| (upload.generation, upload.pcm))
            .ok_or(AudioError::Unknown)
    }

    /// Returns the RMS level (in dBFS) of an active upload without consuming it.
    pub fn rms_dbfs(&mut self, owner: &str, upload_id: &str) -> Option<f32> {
        let now = Instant::now();
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
        let upload = self
            .uploads
            .get_mut(&(owner.to_string(), upload_id.to_string()))?;
        upload.touched = now;
        Some(super::pcm16_rms_dbfs(&upload.pcm))
    }
}

/// Target RMS level for utterance-level AGC before local recognition (-17.5 dBFS), capped so
/// quiet mic speech becomes clear without clipping loud speech or amplifying silence.
const SPEECH_AGC_MIN_RMS: f32 = 0.001_259; // -58 dBFS
const SPEECH_AGC_TARGET_RMS: f32 = 0.133_352; // -17.5 dBFS
const SPEECH_AGC_MAX_GAIN: f32 = 7.943_282; // +18 dB
const SPEECH_AGC_SOFT_KNEE: f32 = 0.707_946; // -3 dBFS
const SPEECH_AGC_PEAK_CEILING: f32 = 0.891_251; // -1 dBFS
const SPEECH_AGC_FRAME_SAMPLES: usize = crate::local::DICTATION_SAMPLE_RATE_HZ as usize / 50; // 20 ms

/// Leading/trailing silence padding (250 ms at 16 kHz) added before Whisper inference so
/// tightly-cropped utterances keep clean acoustic boundaries.
pub const WHISPER_PAD_SAMPLES: usize = crate::local::DICTATION_SAMPLE_RATE_HZ as usize / 4;

/// Leading/trailing silence padding (160 ms at 16 kHz) added around pause-split Parakeet segments.
pub const PARAKEET_SEGMENT_PAD_SAMPLES: usize =
    crate::local::DICTATION_SAMPLE_RATE_HZ as usize * 160 / 1000;

/// 10 ms frame size at 16 kHz used for pause-valley segmentation.
const PAUSE_FRAME_SAMPLES: usize = crate::local::DICTATION_SAMPLE_RATE_HZ as usize / 100;
/// Minimum quiet valley length (80 ms = 8 × 10 ms) required to split clauses.
const MIN_PAUSE_FRAMES: usize = 8;
/// Minimum clause duration before or between pause splits (1.8 s = 180 × 10 ms).
const MIN_SEGMENT_FRAMES: usize = 180;
/// Minimum trailing speech duration after the final split (1.0 s = 100 × 10 ms).
const MIN_TAIL_FRAMES: usize = 100;
/// Quiet edge margin retained on each side of a pause midpoint (20 ms = 320 samples).
const PAUSE_EDGE_MARGIN_SAMPLES: usize = PAUSE_FRAME_SAMPLES * 2;
/// Adaptive pause-valley threshold bounds in dBFS (noisy beds above -38 dBFS are never split).
const PAUSE_MIN_THRESHOLD_DBFS: f32 = -44.0;
const PAUSE_MAX_THRESHOLD_DBFS: f32 = -38.0;
const PAUSE_FLOOR_MARGIN_DB: f32 = 5.0;
/// Per-frame valley-depth cap in dB so natural room-tone pauses and digital silence rank by
/// duration while outscoring shallow intra-clause dips.
const PAUSE_VALLEY_DEPTH_CAP_DB: f32 = 24.0;
/// Frames at or below -80 dBFS are treated as synthetic outer silence padding when estimating the
/// recording's noise floor so outer zero-padding does not bias `p10`.
const OUTER_SILENCE_FLOOR_DBFS: f32 = -80.0;

/// Splits a multi-clause 16 kHz mono float buffer at clear inter-clause silence pauses (`>= 80 ms`)
/// using deepest-valley non-maximum suppression so bilingual utterances can decode each language
/// clause without cross-language encoder bleed. Returns `[(0, samples.len())]` untouched for short
/// utterances or continuous background noise whose floor stays above `-38 dBFS`.
pub fn split_pause_segments(samples: &[f32]) -> Vec<(usize, usize)> {
    let n_frames = samples.len() / PAUSE_FRAME_SAMPLES;
    if n_frames < MIN_SEGMENT_FRAMES + MIN_PAUSE_FRAMES + MIN_TAIL_FRAMES {
        return vec![(0, samples.len())];
    }

    let mut frame_db = Vec::with_capacity(n_frames);
    let (frames, _) = samples.as_chunks::<PAUSE_FRAME_SAMPLES>();
    for frame in frames {
        let sum_sq: f64 = frame
            .iter()
            .map(|&sample| f64::from(sample) * f64::from(sample))
            .sum();
        let rms = (sum_sq / PAUSE_FRAME_SAMPLES as f64).sqrt() as f32;
        let db = if rms <= 1e-9 {
            -96.0
        } else {
            20.0 * rms.log10()
        };
        frame_db.push(db);
    }

    // Ignore outer zero-padding frames when estimating the recording's noise floor (`p10`).
    let first_non_pad = frame_db
        .iter()
        .position(|&db| db > OUTER_SILENCE_FLOOR_DBFS)
        .unwrap_or(0);
    let last_non_pad = frame_db
        .iter()
        .rposition(|&db| db > OUTER_SILENCE_FLOOR_DBFS)
        .map_or(0, |idx| idx + 1);
    if last_non_pad <= first_non_pad {
        return vec![(0, samples.len())];
    }

    let mut interior_sorted = frame_db[first_non_pad..last_non_pad].to_vec();
    interior_sorted.sort_by(f32::total_cmp);
    let p10 = interior_sorted[interior_sorted.len() / 10];
    let threshold_db =
        (p10 + PAUSE_FLOOR_MARGIN_DB).clamp(PAUSE_MIN_THRESHOLD_DBFS, PAUSE_MAX_THRESHOLD_DBFS);

    let mut candidates: Vec<(usize, f32)> = Vec::new();
    let mut idx = first_non_pad;
    while idx < last_non_pad {
        if frame_db[idx] <= threshold_db {
            let mut end = idx;
            while end < last_non_pad && frame_db[end] <= threshold_db {
                end += 1;
            }
            if end - idx >= MIN_PAUSE_FRAMES {
                let mid = (idx + end) / 2;
                if mid >= first_non_pad + MIN_SEGMENT_FRAMES
                    && last_non_pad >= mid + MIN_TAIL_FRAMES
                {
                    let score: f32 = frame_db[idx..end]
                        .iter()
                        .map(|&db| (threshold_db - db).clamp(0.0, PAUSE_VALLEY_DEPTH_CAP_DB))
                        .sum();
                    candidates.push((mid, score));
                }
            }
            idx = end;
        } else {
            idx += 1;
        }
    }
    if candidates.is_empty() {
        return vec![(0, samples.len())];
    }

    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut selected_mids: Vec<usize> = Vec::new();
    for (mid, _score) in candidates {
        if selected_mids
            .iter()
            .all(|&existing| mid.abs_diff(existing) >= MIN_SEGMENT_FRAMES)
        {
            selected_mids.push(mid);
        }
    }
    if selected_mids.is_empty() {
        return vec![(0, samples.len())];
    }
    selected_mids.sort_unstable();

    let mut cuts = Vec::with_capacity(selected_mids.len() + 2);
    cuts.push(0);
    cuts.extend(selected_mids);
    cuts.push(n_frames);

    cuts.windows(2)
        .map(|pair| {
            let a = pair[0];
            let b = pair[1];
            let start = if a == 0 {
                0
            } else {
                (a * PAUSE_FRAME_SAMPLES).saturating_sub(PAUSE_EDGE_MARGIN_SAMPLES)
            };
            let end = if b == n_frames {
                samples.len()
            } else {
                (b * PAUSE_FRAME_SAMPLES + PAUSE_EDGE_MARGIN_SAMPLES).min(samples.len())
            };
            (start, end)
        })
        .collect()
}

/// Minimum silence duration (ms) required before committing a finished local dictation piece
/// while the person is still speaking. Never cuts blindly by a clock or inside a word.
pub const PAUSE_COMMIT_MIN_SILENCE_MS: usize = 450;
/// Adaptive shorter clause-pause duration (ms) allowed only once uncommitted speech exceeds
/// [`PAUSE_COMMIT_ADAPTIVE_AFTER_MS`] so long continuous paragraphs stay bounded in RAM and
/// Stop tail without ever cutting mid-word or on `< 300 ms` micro-breaths.
pub const PAUSE_COMMIT_ADAPTIVE_SILENCE_MS: usize = 300;
/// Uncommitted duration (ms) above which a `>= 300 ms` clause pause may cut a piece.
pub const PAUSE_COMMIT_ADAPTIVE_AFTER_MS: usize = 3_500;
/// Minimum active speech duration (ms) before a trailing pause can commit a piece.
const PAUSE_COMMIT_MIN_SPEECH_MS: usize = 600;
/// 20 ms analysis frame at 16 kHz mono s16le PCM (320 samples = 640 bytes).
const PAUSE_COMMIT_FRAME_BYTES: usize =
    crate::local::DICTATION_SAMPLE_RATE_HZ as usize * 2 * 20 / 1000;
/// Number of consecutive quiet 20 ms frames required (`23 * 20 ms = 460 ms >= 450 ms`).
const PAUSE_COMMIT_MIN_SILENCE_FRAMES: usize = PAUSE_COMMIT_MIN_SILENCE_MS.div_ceil(20);
/// Adaptive quiet-frame requirement (`15 * 20 ms = 300 ms`) when uncommitted audio > 3.5 s.
const PAUSE_COMMIT_ADAPTIVE_SILENCE_FRAMES: usize = PAUSE_COMMIT_ADAPTIVE_SILENCE_MS.div_ceil(20);
const PAUSE_COMMIT_ADAPTIVE_AFTER_BYTES: usize =
    crate::local::DICTATION_SAMPLE_RATE_HZ as usize * 2 * PAUSE_COMMIT_ADAPTIVE_AFTER_MS / 1000;
const PAUSE_COMMIT_MIN_SPEECH_FRAMES: usize = PAUSE_COMMIT_MIN_SPEECH_MS / 20;

fn find_pause_commit_cut_with_min_silence(pcm: &[u8], min_silence_frames: usize) -> Option<usize> {
    let n_frames = pcm.len() / PAUSE_COMMIT_FRAME_BYTES;
    if n_frames < PAUSE_COMMIT_MIN_SPEECH_FRAMES + min_silence_frames {
        return None;
    }

    let mut frame_db = Vec::with_capacity(n_frames);
    for idx in 0..n_frames {
        let start = idx * PAUSE_COMMIT_FRAME_BYTES;
        let frame = &pcm[start..start + PAUSE_COMMIT_FRAME_BYTES];
        frame_db.push(super::pcm16_rms_dbfs(frame));
    }

    let mut sorted = frame_db.clone();
    sorted.sort_by(f32::total_cmp);
    // Use the median frame of a minimum pause capped at p10 so a pause after 10+ s of
    // continuous speech still sees the quiet noise floor.
    let floor_idx = (min_silence_frames / 2).min(sorted.len() / 10);
    let floor_db = sorted[floor_idx];
    // Continuous speech or a loud constant noise bed with no quiet valleys is never cut.
    if floor_db > -32.0 {
        return None;
    }
    let thresh = (floor_db + 10.0).clamp(-48.0, -28.0);

    let mut speech_frames = 0usize;
    let mut sil_run = 0usize;
    let mut best_cut_frame: Option<usize> = None;

    for (f, &db) in frame_db.iter().enumerate() {
        if db >= thresh {
            speech_frames += 1;
            sil_run = 0;
        } else {
            sil_run += 1;
            if speech_frames >= PAUSE_COMMIT_MIN_SPEECH_FRAMES && sil_run >= min_silence_frames {
                let cut_frame = f + 1 - (sil_run / 2);
                best_cut_frame = Some(cut_frame);
            }
        }
    }

    best_cut_frame.map(|frame| (frame * PAUSE_COMMIT_FRAME_BYTES).min(pcm.len()) & !1)
}

/// Finds a safe pause-only byte cut offset inside uncommitted 16 kHz mono s16le PCM.
/// Returns `Some(cut_byte)` at the midpoint of the latest `>= 450 ms` silence pause following
/// at least `600 ms` of speech (or `>= 300 ms` once uncommitted audio exceeds `3.5 s`), or
/// `None` if no such pause has occurred yet.
/// Never cuts by a clock limit and never cuts inside continuous speech.
pub fn find_pause_commit_cut(pcm: &[u8]) -> Option<usize> {
    if let Some(cut) = find_pause_commit_cut_with_min_silence(pcm, PAUSE_COMMIT_MIN_SILENCE_FRAMES)
    {
        return Some(cut);
    }
    if pcm.len() > PAUSE_COMMIT_ADAPTIVE_AFTER_BYTES {
        return find_pause_commit_cut_with_min_silence(pcm, PAUSE_COMMIT_ADAPTIVE_SILENCE_FRAMES);
    }
    None
}

/// Trims arbitrary leading silence before the first speech frame (`> -52 dBFS`) down to at most
/// `keep_ms` of clean lead-in margin, aligned to 2-byte PCM16 boundaries.
pub fn trim_leading_silence_pcm(pcm: &[u8], keep_ms: usize) -> &[u8] {
    const LEAD_SPEECH_THRESHOLD_DBFS: f32 = -52.0;
    let n_frames = pcm.len() / PAUSE_COMMIT_FRAME_BYTES;
    let mut first_speech_byte = None;
    for idx in 0..n_frames {
        let start = idx * PAUSE_COMMIT_FRAME_BYTES;
        if super::pcm16_rms_dbfs(&pcm[start..start + PAUSE_COMMIT_FRAME_BYTES])
            > LEAD_SPEECH_THRESHOLD_DBFS
        {
            first_speech_byte = Some(start);
            break;
        }
    }
    let Some(first_speech) = first_speech_byte else {
        return pcm;
    };
    let keep_bytes = (crate::local::DICTATION_SAMPLE_RATE_HZ as usize * 2 * keep_ms / 1000) & !1;
    let start = first_speech.saturating_sub(keep_bytes) & !1;
    &pcm[start..]
}

/// Wraps a split segment in `pad_samples` of leading and trailing silence.
pub fn pad_segment_silence(slice: &[f32], pad_samples: usize) -> Vec<f32> {
    if pad_samples == 0 {
        return slice.to_vec();
    }
    let mut padded = Vec::with_capacity(slice.len() + pad_samples * 2);
    padded.resize(pad_samples, 0.0);
    padded.extend_from_slice(slice);
    padded.resize(padded.len() + pad_samples, 0.0);
    padded
}

/// Converts little-endian signed 16-bit PCM to the float samples local engines expect.
pub fn pcm16_to_f32(pcm: &[u8]) -> Vec<f32> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0)
        .collect()
}

fn soft_limit_f32(sample: f32) -> f32 {
    let mag = sample.abs();
    if mag <= SPEECH_AGC_SOFT_KNEE {
        return sample;
    }
    let headroom = SPEECH_AGC_PEAK_CEILING - SPEECH_AGC_SOFT_KNEE;
    let excess = (mag - SPEECH_AGC_SOFT_KNEE) / headroom;
    sample.signum() * (SPEECH_AGC_SOFT_KNEE + headroom * excess.tanh())
}

/// Applies DC-removed, soft-limited active-speech AGC to lift quiet speech toward `-17.5 dBFS` RMS
/// before local recognition without letting brief tap clicks collapse gain. Returns applied gain
/// in dB (`0.0` when unchanged).
pub fn normalize_speech_pcm(samples: &mut [f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let count = samples.len() as f64;
    let mean = (samples.iter().map(|&s| f64::from(s)).sum::<f64>() / count) as f32;
    let mut ac_sum_sq = 0.0_f64;
    for &sample in samples.iter() {
        let diff = f64::from(sample - mean);
        ac_sum_sq += diff * diff;
    }
    let ac_rms = (ac_sum_sq / count).sqrt() as f32;
    if ac_rms <= SPEECH_AGC_MIN_RMS {
        return 0.0;
    }
    let mut active_frame_rms: Vec<f32> = Vec::new();
    for frame in samples.chunks(SPEECH_AGC_FRAME_SAMPLES) {
        if frame.is_empty() {
            continue;
        }
        let sq: f64 = frame
            .iter()
            .map(|&s| {
                let d = f64::from(s - mean);
                d * d
            })
            .sum();
        let rms = (sq / frame.len() as f64).sqrt() as f32;
        if rms >= SPEECH_AGC_MIN_RMS {
            active_frame_rms.push(rms);
        }
    }
    let speech_rms = if !active_frame_rms.is_empty() {
        active_frame_rms.sort_by(f32::total_cmp);
        let trim_top = if active_frame_rms.len() >= 5 {
            (active_frame_rms.len() / 10).clamp(1, active_frame_rms.len() / 5)
        } else {
            0
        };
        let kept = &active_frame_rms[..active_frame_rms.len() - trim_top];
        (kept
            .iter()
            .map(|&r| f64::from(r) * f64::from(r))
            .sum::<f64>()
            / kept.len() as f64)
            .sqrt() as f32
    } else {
        ac_rms
    };
    if speech_rms <= SPEECH_AGC_MIN_RMS || speech_rms >= SPEECH_AGC_TARGET_RMS {
        return 0.0;
    }
    let gain = (SPEECH_AGC_TARGET_RMS / speech_rms).clamp(1.0, SPEECH_AGC_MAX_GAIN);
    if gain <= 1.01 {
        return 0.0;
    }
    for sample in samples.iter_mut() {
        *sample = soft_limit_f32((*sample - mean) * gain).clamp(-1.0, 1.0);
    }
    20.0 * gain.log10()
}

/// Converts 16 kHz mono s16le PCM to float, applies peak-safe AGC, and optionally pads
/// 250 ms of leading and trailing silence for Whisper.
pub fn prepare_local_samples(pcm: &[u8], pad_whisper_silence: bool) -> Vec<f32> {
    let mut speech = pcm16_to_f32(pcm);
    normalize_speech_pcm(&mut speech);
    if !pad_whisper_silence {
        return speech;
    }
    let mut padded = Vec::with_capacity(speech.len() + WHISPER_PAD_SAMPLES * 2);
    padded.resize(WHISPER_PAD_SAMPLES, 0.0);
    padded.append(&mut speech);
    padded.resize(padded.len() + WHISPER_PAD_SAMPLES, 0.0);
    padded
}
