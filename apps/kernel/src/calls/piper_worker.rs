//! Warm persistent out-of-process Piper TTS engine for low-latency phone calls.
//!
//! Piper dynamically links `libespeak-ng` (GPL-3.0-or-later), so it always runs in a separate
//! process and is never linked into `chariox-kernel`. Keeping one warm `piper --json-input`
//! process alive per active call, and while the phone speaks its replies, avoids paying the ~1.2–1.5 s ONNX model load on every turn
//! (measured on OnePlus 6 sdm845: cold 2.00 s -> warm 0.83 s / RTF 0.21).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard};

use serde::Serialize;

use crate::error::DaemonError;
use crate::phone_cores::SpeechCores;
use crate::runtime::bounded_process::BoundedChildExt as _;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine, PIPER_MAX_OUTPUT_BYTES, PIPER_TIMEOUT};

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
    /// One line for each finished sentence; closed when the process has ended.
    finished: Receiver<String>,
    temp_dir: tempfile::TempDir,
    next_seq: u64,
    cores: SpeechCores,
}

impl RunningPiper {
    fn spawn(dir: &Path, voice: &VoiceSpec, cores: &SpeechCores) -> Result<Self, DaemonError> {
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

        // Piper hands each sentence over in a file: in memory where the system has a place for it.
        let mut builder = tempfile::Builder::new();
        builder.prefix("chariox-call-tts-");
        let temp_dir = builder
            .tempdir_in("/dev/shm")
            .or_else(|_| builder.tempdir())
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
        cores.hold(child.id());
        cores.hold_while_loading(child.id());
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

        // The thread ends with the process, whose output it reads.
        let (sender, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if line.is_ok_and(|line| sender.send(line).is_ok()) {
                    continue;
                }
                break;
            }
        });

        Ok(Self {
            dir: dir.to_path_buf(),
            voice_id: voice.id.clone(),
            sample_rate_hz: voice.sample_rate_hz,
            child,
            stdin,
            finished,
            temp_dir,
            next_seq: 0,
            cores: cores.clone(),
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

        // Its threads may have come after the voice was loaded.
        self.cores.hold(self.child.id());
        writeln!(self.stdin, "{payload}")
            .and_then(|()| self.stdin.flush())
            .map_err(|_| {
                super::refuse(
                    "voice_synthesis_failed",
                    "Local voice synthesis worker stopped unexpectedly. Try again.",
                    true,
                )
            })?;

        if let Err(ended) = self.finished.recv_timeout(PIPER_TIMEOUT) {
            let _ = std::fs::remove_file(&wav_path);
            return Err(match ended {
                // Not tried again: the second try would wait as long.
                RecvTimeoutError::Timeout => super::refuse(
                    "voice_synthesis_timeout",
                    "Local voice synthesis timed out. Try a shorter reply.",
                    false,
                ),
                RecvTimeoutError::Disconnected => super::refuse(
                    "voice_synthesis_failed",
                    "Local voice synthesis worker exited before completing audio.",
                    true,
                ),
            });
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
    cores: SpeechCores,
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

    fn load(
        &self,
        worker: &mut Option<RunningPiper>,
        dir: &Path,
        voice: &VoiceSpec,
    ) -> Result<(), DaemonError> {
        if worker
            .as_ref()
            .is_none_or(|running| !running.matches(dir, voice))
        {
            if let Some(old) = worker.take() {
                old.stop();
            }
            *worker = Some(RunningPiper::spawn(dir, voice, &self.cores)?);
        }
        Ok(())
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
        self.load(&mut guard, dir, voice)?;

        let attempt = guard
            .as_mut()
            .expect("worker spawned above")
            .synthesize(text);
        match attempt {
            Ok(audio) => Ok(audio),
            Err(DaemonError::RelayTransport {
                retryable: true, ..
            }) => {
                // One clean restart if the persistent worker crashed between turns.
                if let Some(old) = guard.take() {
                    old.stop();
                }
                let mut fresh = RunningPiper::spawn(dir, voice, &self.cores)?;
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

    fn prepare(&self, dir: &Path, voice: &VoiceSpec) {
        // Whoever speaks now has it loaded. A failure shows with the first sentence.
        if let Ok(mut worker) = self.worker.try_lock() {
            let _ = self.load(&mut worker, dir, voice);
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
        let _ = child.bounded_wait();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A stand-in for the speaking program: it notes each start and hands a short sound over for every line.
    fn install(dir: &Path, voice: &VoiceSpec) {
        use std::os::unix::fs::PermissionsExt as _;
        let runtime = dir.join("runtime/piper");
        std::fs::create_dir_all(&runtime).expect("runtime folder");
        for file in [voice.model_path(dir), voice.config_path(dir)] {
            std::fs::create_dir_all(file.parent().expect("parent")).expect("voice folder");
            std::fs::write(file, b"voice").expect("voice file");
        }
        let mut sound = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        sound.extend(16_000u32.to_le_bytes());
        sound.extend(32_000u32.to_le_bytes());
        sound.extend(b"\x02\0\x10\0data\x04\0\0\0\x01\0\x02\0");
        std::fs::write(runtime.join("sound.wav"), sound).expect("sound");
        let program = runtime.join("piper");
        std::fs::write(
            &program,
            r#"#!/bin/sh
here=$(dirname "$0")
echo start >> "$here/starts"
while read -r line; do
  case "$line" in *"end now"*) exit 1 ;; esac
  file=${line##*\"output_file\":\"}; file=${file%%\"*}
  cp "$here/sound.wav" "$file"; echo "$file"; echo "$file" >> "$here/files"
done
"#,
        )
        .expect("program");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }

    fn lines(dir: &Path, name: &str) -> Vec<String> {
        std::fs::read_to_string(dir.join("runtime/piper").join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn row_1409_the_voice_is_loaded_once_and_ahead() {
        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        install(dir.path(), &voice);
        let engine = PersistentPiperEngine::new();

        engine.prepare(dir.path(), &voice);
        engine.prepare(dir.path(), &voice);
        for sentence in ["Milk is on your list.", "You have \"three\" things to do."] {
            let audio = engine
                .synthesize(dir.path(), &voice, sentence)
                .expect("sound");
            assert_eq!(
                (audio.sample_rate_hz, audio.pcm),
                (16_000, vec![1, 0, 2, 0])
            );
        }
        assert_eq!(lines(dir.path(), "starts").len(), 1);
        for file in lines(dir.path(), "files") {
            assert!(!Path::new(&file).exists(), "a spoken sentence was left");
        }

        // One that has ended is started once more; the sentence that ends it is not tried for ever.
        engine
            .synthesize(dir.path(), &voice, "end now")
            .expect_err("it ends both times");
        engine
            .synthesize(dir.path(), &voice, "Hello.")
            .expect("it starts again");
        assert_eq!(lines(dir.path(), "starts").len(), 3);

        engine.release();
        assert!(engine.lock().is_none());
    }

    #[test]
    fn row_1409_on_a_phone_the_voice_keeps_to_its_cores_though_it_takes_all_by_itself() {
        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        install(dir.path(), &voice);
        let program = dir.path().join("runtime/piper/piper");
        let script = std::fs::read_to_string(&program)
            .expect("program")
            .replace(
                "while read",
                "taskset -pc \"$(cat /sys/devices/system/cpu/online)\" $$ > /dev/null\nwhile read",
            )
            .replace(
                "  cp ",
                "  grep Cpus_allowed_list /proc/$$/status | cut -f 2 >> \"$here/cores\"\n  cp ",
            );
        std::fs::write(&program, script).expect("program");
        let own = crate::phone_cores::first_core();
        let mut engine = PersistentPiperEngine::new();
        engine.cores = SpeechCores::only(&[own]);

        for sentence in ["Milk is on your list.", "You have three things to do."] {
            engine
                .synthesize(dir.path(), &voice, sentence)
                .expect("sound");
        }
        // The first sentence can meet the program while it still loads; the threads are taken back meanwhile.
        assert_eq!(lines(dir.path(), "cores")[1], own.to_string());
    }
}
