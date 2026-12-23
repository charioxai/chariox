//! The local speaking engine behind a small trait; `calls::piper_worker` runs it.
use std::path::Path;
use std::time::Duration;

use super::catalog::VoiceSpec;
use crate::error::DaemonError;

/// Maximum raw PCM output accepted from one Piper utterance (60s at 22,050 Hz mono s16le).
pub const PIPER_MAX_OUTPUT_BYTES: usize = 22_050 * 2 * 60;
pub(crate) const PIPER_TIMEOUT: Duration = Duration::from_secs(30);

/// Synthesized mono signed 16-bit little-endian PCM audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedAudio {
    pub pcm: Vec<u8>,
    pub sample_rate_hz: u32,
}

/// Local text-to-speech engine abstraction for testing without a model.
pub trait TtsEngine: Send + Sync {
    fn synthesize(
        &self,
        dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError>;

    /// Loads the voice ahead, so that the first sentence does not wait for it.
    fn prepare(&self, _dir: &Path, _voice: &VoiceSpec) {}

    /// Releases any resident engine state once idle.
    fn release(&self);
}
