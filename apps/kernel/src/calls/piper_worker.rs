//! Warm persistent out-of-process Piper TTS engine for low-latency phone calls.
//!
//! Piper dynamically links `libespeak-ng` (GPL-3.0-or-later), so it always runs in a separate
//! process and is never linked into `chariox-kernel`. Keeping one warm `piper --json-input`
//! process alive per active call avoids paying the ~1.2–1.5 s ONNX model load on every turn
//! (measured on OnePlus 6 sdm845: cold 2.00 s -> warm 0.83 s / RTF 0.21).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::{Mutex, MutexGuard};

use serde::Serialize;

use crate::error::DaemonError;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine, PIPER_MAX_OUTPUT_BYTES};

#[derive(Serialize)]
struct PiperJsonRequest<'a> {
    text: &'a str,
    output_file: &'a str,
}

struct RunningPiper {
    dir: PathBuf,
    voice_id: String,
    sample_rate_hz: u32,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    temp_dir: tempfile::TempDir,
    next_seq: u64,
}

impl RunningPiper {
    fn spawn(dir: &Path, voice: &VoiceSpec) -> Result<Self, DaemonError> {
        let lib_dir = dir.join("runtime").join("piper");
        let binary = lib_dir.join("piper");
        let model_path = voice.model_path(dir);
        let config_path = voice.config_path(dir);

        if !binary.is_file() || !model_path.is_file() || !config_path.is_file() {
            return Err(super::refuse(
                "voice_model_missing",
                "The local voice model is not downloaded. Download it, then try again.",
                false,
            ));
        }

        let temp_dir = tempfile::Builder::new()
            .prefix("chariox-call-tts-")
            .tempdir()
            .map_err(|_| {
                super::refuse(
                    "voice_synthesis_failed",
                    "Could not prepare temporary workspace for call voice synthesis.",
                    true,
                )
            })?;

        let mut command = crate::process_spawn::command(&binary);
        command
            .arg("--model")
            .arg(&model_path)
            .arg("--config")
            .arg(&config_path)
            .arg("--json-input")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        prepend_library_path(&mut command, &lib_dir);

        let mut child = command.spawn().map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis could not start. Re-download the voice model and try again.",
                true,
            )
        })?;
        let Some(stdin) = child.stdin.take() else {
            terminate_and_reap(&mut child);
            return Err(super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis process did not provide stdin.",
                true,
            ));
        };
        let Some(stdout) = child.stdout.take() else {
            terminate_and_reap(&mut child);
            return Err(super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis process did not provide stdout.",
                true,
            ));
        };

        Ok(Self {
            dir: dir.to_path_buf(),
            voice_id: voice.id.clone(),
            sample_rate_hz: voice.sample_rate_hz,
            child,
            stdin,
            stdout: BufReader::new(stdout),
            temp_dir,
            next_seq: 0,
        })
    }

    fn matches(&self, dir: &Path, voice: &VoiceSpec) -> bool {
        self.dir == dir && self.voice_id == voice.id
    }

    fn synthesize(&mut self, text: &str) -> Result<SynthesizedAudio, DaemonError> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let wav_path = self.temp_dir.path().join(format!("u-{seq}.wav"));
        let wav_path_str = wav_path.to_str().ok_or_else(|| {
            super::refuse(
                "voice_synthesis_failed",
                "Temporary call voice synthesis path is not valid UTF-8.",
                false,
            )
        })?;

        let payload = serde_json::to_string(&PiperJsonRequest {
            text,
            output_file: wav_path_str,
        })
        .map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Could not encode call voice synthesis request.",
                false,
            )
        })?;

        writeln!(self.stdin, "{payload}")
            .and_then(|()| self.stdin.flush())
            .map_err(|_| {
                super::refuse(
                    "voice_synthesis_failed",
                    "Local voice synthesis worker stopped unexpectedly. Try again.",
                    true,
                )
            })?;

        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis worker failed to respond. Try again.",
                true,
            )
        })?;
        if read == 0 {
            let _ = std::fs::remove_file(&wav_path);
            return Err(super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis worker exited before completing audio.",
                true,
            ));
        }

        let wav_bytes = std::fs::read(&wav_path);
        // Never retain call audio on disk: remove immediately once read into memory.
        let _ = std::fs::remove_file(&wav_path);
        let wav_bytes = wav_bytes.map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis produced no audio file. Try again.",
                true,
            )
        })?;

        let (sample_rate_hz, mut pcm) = parse_wav_pcm16(&wav_bytes)?;
        if pcm.len() > PIPER_MAX_OUTPUT_BYTES {
            return Err(super::refuse(
                "voice_output_too_long",
                "Local voice output exceeded the maximum length.",
                false,
            ));
        }
        if !pcm.len().is_multiple_of(2) {
            pcm.pop();
        }
        if pcm.is_empty() {
            return Err(super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis produced empty audio. Try again.",
                true,
            ));
        }
        Ok(SynthesizedAudio {
            pcm,
            sample_rate_hz: if sample_rate_hz > 0 {
                sample_rate_hz
            } else {
                self.sample_rate_hz
            },
        })
    }

    fn stop(mut self) {
        drop(self.stdin);
        terminate_and_reap(&mut self.child);
    }
}

/// Persistent out-of-process Piper TTS worker reusing one loaded voice model across call turns.
#[derive(Default)]
pub struct PersistentPiperEngine {
    worker: Mutex<Option<RunningPiper>>,
}

impl PersistentPiperEngine {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Option<RunningPiper>> {
        self.worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl TtsEngine for PersistentPiperEngine {
    fn synthesize(
        &self,
        dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        let mut guard = self.lock();
        let needs_spawn = guard
            .as_ref()
            .is_none_or(|running| !running.matches(dir, voice));
        if needs_spawn {
            if let Some(old) = guard.take() {
                old.stop();
            }
            *guard = Some(RunningPiper::spawn(dir, voice)?);
        }

        let attempt = guard
            .as_mut()
            .expect("worker spawned above")
            .synthesize(text);
        match attempt {
            Ok(audio) => Ok(audio),
            Err(first_error)
                if matches!(
                    first_error,
                    DaemonError::RelayTransport {
                        retryable: true,
                        ..
                    }
                ) =>
            {
                // One clean restart if the persistent worker crashed between turns.
                if let Some(old) = guard.take() {
                    old.stop();
                }
                let mut fresh = RunningPiper::spawn(dir, voice)?;
                let result = fresh.synthesize(text);
                if result.is_ok() {
                    *guard = Some(fresh);
                } else {
                    fresh.stop();
                }
                result
            }
            Err(error) => {
                if let Some(old) = guard.take() {
                    old.stop();
                }
                Err(error)
            }
        }
    }

    fn release(&self) {
        if let Some(running) = self.lock().take() {
            running.stop();
        }
    }
}

impl Drop for PersistentPiperEngine {
    fn drop(&mut self) {
        self.release();
    }
}

/// Extracts `(sample_rate_hz, pcm16_le_bytes)` from a RIFF/WAVE file emitted by Piper.
pub(crate) fn parse_wav_pcm16(bytes: &[u8]) -> Result<(u32, Vec<u8>), DaemonError> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(super::refuse(
            "voice_synthesis_failed",
            "Local voice synthesis returned malformed WAV output.",
            true,
        ));
    }
    let mut offset = 12usize;
    let mut sample_rate_hz = 0u32;
    let mut data_slice: Option<&[u8]> = None;
    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(chunk_len).min(bytes.len());
        if chunk_id == b"fmt " && payload_end - payload_start >= 16 {
            sample_rate_hz = u32::from_le_bytes([
                bytes[payload_start + 4],
                bytes[payload_start + 5],
                bytes[payload_start + 6],
                bytes[payload_start + 7],
            ]);
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[payload_start..payload_end]);
            break;
        }
        // RIFF chunks are word-aligned (padded to even byte count).
        let padded = chunk_len + (chunk_len & 1);
        let next = payload_start.saturating_add(padded);
        if next <= offset {
            break;
        }
        offset = next;
    }
    let Some(pcm) = data_slice else {
        return Err(super::refuse(
            "voice_synthesis_failed",
            "Local voice synthesis WAV output was missing its audio data chunk.",
            true,
        ));
    };
    Ok((sample_rate_hz, pcm.to_vec()))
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

fn terminate_and_reap(child: &mut Child) {
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
}
