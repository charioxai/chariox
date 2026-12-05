//! Local audio playback via PipeWire (`pw-play`) for headless kernels and Linux phones.
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use super::refuse;
use crate::error::DaemonError;
use crate::runtime::bounded_process::capture::{capture_command_with_limit, CaptureError};
use crate::runtime::bounded_process::BoundedCommandExt as _;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PLAYBACK_OUTPUT_LIMIT: usize = 64 * 1024;
const MIN_PLAYBACK_TIMEOUT_SECS: u64 = 15;
const MAX_PLAYBACK_TIMEOUT_SECS: u64 = 90;

/// Checks whether `pw-play` is available and executable on the host.
pub fn pw_play_available() -> bool {
    PipeWirePlayback::new().is_available()
}

/// Plays raw mono s16le PCM through PipeWire's `pw-play` utility.
#[derive(Debug, Clone)]
pub struct PipeWirePlayback {
    binary: PathBuf,
}

impl Default for PipeWirePlayback {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeWirePlayback {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("pw-play"),
        }
    }

    pub fn with_binary(binary: PathBuf) -> Self {
        Self { binary }
    }

    pub fn is_available(&self) -> bool {
        let mut command = crate::process_spawn::command(&self.binary);
        command.arg("--version").stdin(Stdio::null());
        command
            .output_with_deadline(PROBE_TIMEOUT)
            .is_ok_and(|output| output.status.success())
    }

    /// Plays mono signed 16-bit little-endian PCM at `sample_rate_hz` through `pw-play`.
    pub fn play_pcm(&self, pcm: &[u8], sample_rate_hz: u32) -> Result<(), DaemonError> {
        if sample_rate_hz == 0 || !pcm.len().is_multiple_of(2) {
            return Err(refuse(
                "voice_audio_invalid",
                "Audio must be mono 16-bit PCM with a non-zero sample rate.",
                false,
            ));
        }
        if pcm.is_empty() {
            return Ok(());
        }

        let mut input_file = tempfile::tempfile().map_err(|_| {
            refuse(
                "voice_playback_failed",
                "Could not prepare audio buffer for PipeWire playback.",
                true,
            )
        })?;
        input_file
            .write_all(pcm)
            .and_then(|()| input_file.flush())
            .and_then(|()| input_file.seek(SeekFrom::Start(0)))
            .map_err(|_| {
                refuse(
                    "voice_playback_failed",
                    "Could not write audio buffer for PipeWire playback.",
                    true,
                )
            })?;

        let audio_secs = (pcm.len() as u64 / 2) / u64::from(sample_rate_hz);
        let timeout_secs = audio_secs
            .saturating_add(10)
            .clamp(MIN_PLAYBACK_TIMEOUT_SECS, MAX_PLAYBACK_TIMEOUT_SECS);

        let mut command = crate::process_spawn::command(&self.binary);
        command
            .args([
                "--raw",
                "--rate",
                &sample_rate_hz.to_string(),
                "--channels",
                "1",
                "--format",
                "s16",
                "-",
            ])
            .stdin(Stdio::from(input_file));

        let output = capture_command_with_limit(
            &mut command,
            Duration::from_secs(timeout_secs),
            PLAYBACK_OUTPUT_LIMIT,
        )
        .map_err(|error| match error {
            CaptureError::TimedOut => refuse(
                "voice_playback_timeout",
                "Local PipeWire audio playback timed out.",
                true,
            ),
            CaptureError::OutputLimit | CaptureError::Io(_) => refuse(
                "voice_playback_failed",
                "Could not play audio through PipeWire (`pw-play`).",
                true,
            ),
        })?;

        if !output.status.success() {
            return Err(refuse(
                "voice_playback_failed",
                "PipeWire audio playback exited with an error.",
                true,
            ));
        }
        Ok(())
    }
}
