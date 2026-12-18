//! Bounded in-memory holding area for recordings that arrive in chunks.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;

use crate::local::{DICTATION_MAX_AUDIO_BYTES, DICTATION_MAX_CHUNK_BYTES};

pub(crate) const MAX_UPLOADS: usize = 4;
pub(crate) const UPLOAD_TTL: Duration = Duration::from_secs(120);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AudioError {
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
}

#[derive(Default)]
pub(crate) struct AudioUploads {
    next_generation: u64,
    uploads: HashMap<(String, String), Upload>,
}

impl AudioUploads {
    /// A recording belongs to the user who started it: the same id from another user is another recording.
    pub(crate) fn append(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
    ) -> Result<u64, AudioError> {
        self.append_at(owner, upload_id, offset, pcm_base64, Instant::now())
    }

    pub(crate) fn append_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        offset: u64,
        pcm_base64: &str,
        now: Instant,
    ) -> Result<u64, AudioError> {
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
                self.uploads.remove(&key);
                return Err(AudioError::TooLong);
            }
            upload.pcm.extend_from_slice(&chunk);
            upload.touched = now;
            return Ok(upload.pcm.len() as u64);
        }
        if self.uploads.len() >= MAX_UPLOADS {
            return Err(AudioError::Busy);
        }
        if offset != 0 {
            return Err(AudioError::OutOfOrder { held: 0 });
        }
        if chunk.len() > DICTATION_MAX_AUDIO_BYTES {
            return Err(AudioError::TooLong);
        }
        self.next_generation += 1;
        let len = chunk.len() as u64;
        self.uploads.insert(
            key,
            Upload {
                generation: self.next_generation,
                pcm: chunk,
                touched: now,
            },
        );
        Ok(len)
    }

    /// Evicts expired uploads, refreshes this upload's timestamp, and returns its
    /// `(generation, total_bytes)` metadata without cloning PCM bytes.
    pub(crate) fn meta(&mut self, owner: &str, upload_id: &str) -> Option<(u64, usize)> {
        self.meta_at(owner, upload_id, Instant::now())
    }

    pub(crate) fn meta_at(
        &mut self,
        owner: &str,
        upload_id: &str,
        now: Instant,
    ) -> Option<(u64, usize)> {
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
    pub(crate) fn snapshot_window(
        &mut self,
        owner: &str,
        upload_id: &str,
        max_bytes: usize,
    ) -> Option<(u64, usize, Vec<u8>)> {
        self.snapshot_window_at(owner, upload_id, max_bytes, Instant::now())
    }

    pub(crate) fn snapshot_window_at(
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
    #[cfg(test)]
    pub(crate) fn snapshot(&mut self, owner: &str, upload_id: &str) -> Result<Vec<u8>, AudioError> {
        self.snapshot_at(owner, upload_id, Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn snapshot_at(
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

    pub(crate) fn take(&mut self, owner: &str, upload_id: &str) -> Result<Vec<u8>, AudioError> {
        self.uploads
            .remove(&(owner.to_string(), upload_id.to_string()))
            .map(|upload| upload.pcm)
            .ok_or(AudioError::Unknown)
    }

    /// Returns the RMS level (in dBFS) of an active upload without consuming it.
    pub(crate) fn rms_dbfs(&mut self, owner: &str, upload_id: &str) -> Option<f32> {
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

/// Converts little-endian signed 16-bit PCM to the float samples whisper expects.
pub(crate) fn pcm16_to_f32(pcm: &[u8]) -> Vec<f32> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0)
        .collect()
}
