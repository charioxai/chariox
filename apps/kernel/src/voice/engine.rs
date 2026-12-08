//! Out-of-process Piper TTS engine behind a small trait.
//!
//! Piper dynamically links `libespeak-ng` (GPL-3.0-or-later), so it is always
//! invoked as a separate standalone process over stdin/stdout and never linked
//! into `chariox-kernel`.
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use super::catalog::VoiceSpec;
use super::refuse;
use crate::error::DaemonError;
use crate::runtime::bounded_process::capture::{capture_command_with_limit, CaptureError};

/// Maximum raw PCM output accepted from one Piper utterance (60s at 22,050 Hz mono s16le).
pub const PIPER_MAX_OUTPUT_BYTES: usize = 22_050 * 2 * 60;
const PIPER_STDERR_HEADROOM_BYTES: usize = 64 * 1024;
const PIPER_TIMEOUT: Duration = Duration::from_secs(30);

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

    /// Releases any resident engine state once idle.
    fn release(&self);
}

/// Standalone Piper executable driver (`<dir>/runtime/piper/piper`).
#[derive(Default)]
pub struct PiperEngine;

impl TtsEngine for PiperEngine {
    fn synthesize(
        &self,
        dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        let lib_dir = dir.join("runtime").join("piper");
        let binary = lib_dir.join("piper");
        let model_path = voice.model_path(dir);
        let config_path = voice.config_path(dir);

        if !binary.is_file() || !model_path.is_file() || !config_path.is_file() {
            return Err(refuse(
                "voice_model_missing",
                "The local voice model is not downloaded. Download it, then try again.",
                false,
            ));
        }

        let mut input_file = tempfile::tempfile().map_err(|_| {
            refuse(
                "voice_synthesis_failed",
                "Could not prepare input for local voice synthesis. Try again.",
                true,
            )
        })?;
        input_file
            .write_all(text.as_bytes())
            .and_then(|()| input_file.write_all(b"\n"))
            .and_then(|()| input_file.flush())
            .and_then(|()| input_file.seek(SeekFrom::Start(0)))
            .map_err(|_| {
                refuse(
                    "voice_synthesis_failed",
                    "Could not write input for local voice synthesis. Try again.",
                    true,
                )
            })?;

        let mut command = crate::process_spawn::command(&binary);
        command
            .arg("--model")
            .arg(&model_path)
            .arg("--config")
            .arg(&config_path)
            .arg("--output-raw")
            .stdin(Stdio::from(input_file));

        prepend_library_path(&mut command, &lib_dir);

        let output = capture_command_with_limit(
            &mut command,
            PIPER_TIMEOUT,
            PIPER_MAX_OUTPUT_BYTES + PIPER_STDERR_HEADROOM_BYTES,
        )
        .map_err(|error| match error {
            CaptureError::TimedOut => refuse(
                "voice_synthesis_timeout",
                "Local voice synthesis timed out. Try a shorter reply.",
                true,
            ),
            CaptureError::OutputLimit => refuse(
                "voice_output_too_long",
                "Local voice output exceeded the maximum length.",
                false,
            ),
            CaptureError::Io(_) => refuse(
                "voice_synthesis_failed",
                "Local voice synthesis could not run. Re-download the voice model and try again.",
                true,
            ),
        })?;

        if !output.status.success() {
            return Err(refuse(
                "voice_synthesis_failed",
                "Local voice synthesis failed. Try again.",
                true,
            ));
        }
        if output.stdout.len() > PIPER_MAX_OUTPUT_BYTES {
            return Err(refuse(
                "voice_output_too_long",
                "Local voice output exceeded the maximum length.",
                false,
            ));
        }
        let mut pcm = output.stdout;
        if !pcm.len().is_multiple_of(2) {
            pcm.pop();
        }
        if pcm.is_empty() {
            return Err(refuse(
                "voice_synthesis_failed",
                "Local voice synthesis produced no audio. Try again.",
                true,
            ));
        }
        Ok(SynthesizedAudio {
            pcm,
            sample_rate_hz: voice.sample_rate_hz,
        })
    }

    fn release(&self) {
        // Piper runs out-of-process per utterance and releases all memory on exit.
    }
}

fn prepend_library_path(command: &mut std::process::Command, lib_dir: &Path) {
    let var_name = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let mut paths = vec![lib_dir.to_path_buf()];
    if let Some(existing) = std::env::var_os(var_name) {
        paths.extend(std::env::split_paths(&existing));
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        command.env(var_name, joined);
    }
}
