// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Warm persistent out-of-process Piper TTS engine for low-latency phone calls.
//!
//! Piper dynamically links `libespeak-ng` (GPL-3.0-or-later), so it always runs in a separate
//! process and is never linked into `chariox-kernel`. Keeping one warm `piper --json-input`
//! process alive per active call, and while the phone speaks its replies, avoids paying the ~1.2–1.5 s ONNX model load on every turn
//! (measured on OnePlus 6 sdm845: cold 2.00 s -> warm 0.83 s / RTF 0.21).
//!
//! With the phone's speech library installed, `piper_voice.py` speaks the same voices in its place and with the same
//! lines: it starts a few threads, and Piper one for every core of the machine.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::error::DaemonError;
use crate::phone_cores::SpeechCores;
use crate::runtime::bounded_process::BoundedChildExt as _;
use crate::voice::catalog::{RuntimeKind, RuntimeSpec, VoiceSpec};
use crate::voice::engine::{SynthesizedAudio, TtsEngine, PIPER_MAX_OUTPUT_BYTES, PIPER_TIMEOUT};

/// Per-utterance cancellation handle created when a speech request is accepted.
///
/// Cancelling flips only this handle and wakes any waiting child immediately without
/// acquiring the engine's synthesis lock or disturbing any other utterance.
#[derive(Clone, Default)]
pub struct SynthesisCancel {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl SynthesisCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let mut cancelled = self
            .inner
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cancelled = true;
        self.inner.1.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        *self
            .inner
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn wait_timeout(&self, duration: Duration) -> bool {
        let guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard {
            return true;
        }
        let (guard, _) = self
            .inner
            .1
            .wait_timeout(guard, duration)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard
    }
}

thread_local! {
    static ACTIVE_SYNTHESIS_CANCEL: RefCell<Option<SynthesisCancel>> = const { RefCell::new(None) };
}

/// Runs `f` with `cancel` bound as the active per-utterance cancellation handle for this thread.
pub fn with_synthesis_cancel<T>(cancel: SynthesisCancel, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<SynthesisCancel>);
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE_SYNTHESIS_CANCEL.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = ACTIVE_SYNTHESIS_CANCEL.with(|slot| slot.borrow_mut().replace(cancel));
    let _reset = Reset(previous);
    f()
}

/// Returns the per-utterance cancellation handle bound on the current thread, or a fresh handle.
pub fn current_synthesis_cancel() -> SynthesisCancel {
    ACTIVE_SYNTHESIS_CANCEL.with(|slot| slot.borrow().clone().unwrap_or_default())
}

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

/// Whether the local out-of-process TTS binary (and companion data, if any) plus voice model files
/// exist on disk.
pub fn is_voice_ready(dir: &Path, voice: &VoiceSpec) -> bool {
    is_voice_ready_for_runtime(dir, voice, RuntimeSpec::for_host().as_ref())
}

fn is_voice_ready_for_runtime(
    dir: &Path,
    voice: &VoiceSpec,
    runtime: Option<&RuntimeSpec>,
) -> bool {
    if !voice.model_path(dir).is_file() || !voice.config_path(dir).is_file() {
        return false;
    }
    match runtime {
        Some(spec) => {
            spec.executable_path(dir).is_file()
                && spec.data_dir_path(dir).is_none_or(|data| data.is_dir())
        }
        None => dir.join("runtime").join("piper").join("piper").is_file(),
    }
}

impl RunningPiper {
    fn spawn(
        dir: &Path,
        voice: &VoiceSpec,
        library: Option<&Path>,
        cores: &SpeechCores,
    ) -> Result<Self, DaemonError> {
        let lib_dir = dir.join("runtime").join("piper");
        let binary = lib_dir.join("piper");
        let model_path = voice.model_path(dir);
        let config_path = voice.config_path(dir);

        if !is_voice_ready(dir, voice) {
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

        let mut command = if let Some(library) = library {
            let mut command = crate::process_spawn::command("/usr/bin/python3");
            command
                .env_clear()
                .env("LD_LIBRARY_PATH", library.join("sherpa_onnx/lib"))
                .args(["-I", "-S", "-B", "-c", include_str!("piper_voice.py")])
                .args([library, &lib_dir, &model_path, &config_path])
                .arg(temp_dir.path())
                .arg(cores.threads().to_string());
            command
        } else {
            let mut command = crate::process_spawn::command(&binary);
            command
                .arg("--model")
                .arg(&model_path)
                .arg("--config")
                .arg(&config_path)
                .arg("--json-input");
            prepend_library_path(&mut command, &lib_dir);
            command
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let _turn = library.and_then(|_| cores.loading_turn());
        let mut child = command.spawn().map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis could not start. Re-download the voice model and try again.",
                true,
            )
        })?;
        cores.hold(child.id());
        if library.is_none() {
            cores.hold_while_loading(child.id());
        }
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

        // Piper's own program does not say when it is loaded.
        if library.is_some() && finished.recv_timeout(PIPER_TIMEOUT).is_err() {
            terminate_and_reap(&mut child);
            return Err(super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis did not start. Try again.",
                false,
            ));
        }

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

    fn synthesize(
        &mut self,
        text: &str,
        cancel: &SynthesisCancel,
    ) -> Result<SynthesizedAudio, DaemonError> {
        if cancel.is_cancelled() {
            return Err(super::refuse(
                "voice_cancelled",
                "Speech synthesis was cancelled.",
                false,
            ));
        }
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

        // Piper's own threads may have come after it was loaded.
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

        let deadline = Instant::now() + PIPER_TIMEOUT;
        loop {
            if cancel.is_cancelled() {
                let _ = std::fs::remove_file(&wav_path);
                return Err(super::refuse(
                    "voice_cancelled",
                    "Speech synthesis was cancelled.",
                    false,
                ));
            }
            match self.finished.try_recv() {
                Ok(_) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = std::fs::remove_file(&wav_path);
                    return Err(super::refuse(
                        "voice_synthesis_failed",
                        "Local voice synthesis worker exited before completing audio.",
                        true,
                    ));
                }
                Err(TryRecvError::Empty) => {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        let _ = std::fs::remove_file(&wav_path);
                        // Not tried again: the second try would wait as long.
                        return Err(super::refuse(
                            "voice_synthesis_timeout",
                            "Local voice synthesis timed out. Try a shorter reply.",
                            false,
                        ));
                    };
                    if cancel.wait_timeout(remaining.min(Duration::from_millis(25))) {
                        let _ = std::fs::remove_file(&wav_path);
                        return Err(super::refuse(
                            "voice_cancelled",
                            "Speech synthesis was cancelled.",
                            false,
                        ));
                    }
                }
            }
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
/// On macOS (row 2203), invokes standalone out-of-process `sherpa-onnx-offline-tts` with
/// `espeak-ng-data` over the same pinned Piper voice files.
pub struct PersistentPiperEngine {
    worker: Mutex<Option<RunningPiper>>,
    /// The phone's speech library, where one is installed.
    library: Option<PathBuf>,
    /// Standalone `sherpa-onnx-offline-tts` runtime when the host uses it (macOS).
    sherpa_runtime: Option<RuntimeSpec>,
    sherpa_timeout: Duration,
    cores: SpeechCores,
}

impl Default for PersistentPiperEngine {
    fn default() -> Self {
        Self {
            worker: Mutex::default(),
            library: crate::dictation::given_runtime(),
            sherpa_runtime: RuntimeSpec::for_host()
                .filter(|runtime| runtime.kind == RuntimeKind::SherpaOnnx),
            sherpa_timeout: PIPER_TIMEOUT,
            cores: SpeechCores::default(),
        }
    }
}

impl PersistentPiperEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Synthesizes one utterance bound strictly to `cancel`.
    pub fn synthesize_with_cancel(
        &self,
        dir: &Path,
        voice: &VoiceSpec,
        text: &str,
        cancel: &SynthesisCancel,
    ) -> Result<SynthesizedAudio, DaemonError> {
        if cancel.is_cancelled() {
            return Err(super::refuse(
                "voice_cancelled",
                "Speech synthesis was cancelled.",
                false,
            ));
        }
        if self.library.is_none() {
            if let Some(runtime) = &self.sherpa_runtime {
                return synthesize_with_sherpa_cli(
                    dir,
                    runtime,
                    voice,
                    text,
                    cancel,
                    self.sherpa_timeout,
                );
            }
        }
        let mut guard = self.lock();
        if cancel.is_cancelled() {
            return Err(super::refuse(
                "voice_cancelled",
                "Speech synthesis was cancelled.",
                false,
            ));
        }
        self.load(&mut guard, dir, voice)?;

        let attempt = guard
            .as_mut()
            .expect("worker spawned above")
            .synthesize(text, cancel);
        match attempt {
            Ok(audio) => Ok(audio),
            Err(DaemonError::RelayTransport {
                retryable: true, ..
            }) if !cancel.is_cancelled() => {
                // One clean restart if the persistent worker crashed between turns.
                if let Some(old) = guard.take() {
                    old.stop();
                }
                let mut fresh =
                    RunningPiper::spawn(dir, voice, self.library.as_deref(), &self.cores)?;
                let result = fresh.synthesize(text, cancel);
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
            *worker = Some(RunningPiper::spawn(
                dir,
                voice,
                self.library.as_deref(),
                &self.cores,
            )?);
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
        let cancel = current_synthesis_cancel();
        self.synthesize_with_cancel(dir, voice, text, &cancel)
    }

    fn prepare(&self, dir: &Path, voice: &VoiceSpec) {
        if self.library.is_none() && self.sherpa_runtime.is_some() {
            let _ = prepare_sherpa_voice_files(dir, voice);
            return;
        }
        // A failure shows with the first sentence.
        let _ = self.load(&mut self.lock(), dir, voice);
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
pub fn parse_wav_pcm16(bytes: &[u8]) -> Result<(u32, Vec<u8>), DaemonError> {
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

struct SherpaVoiceFiles {
    onnx_path: PathBuf,
    tokens_path: PathBuf,
    noise_scale: f64,
    noise_scale_w: f64,
    length_scale: f64,
}

fn encode_proto_varint(mut value: usize, out: &mut Vec<u8>) {
    while value > 127 {
        out.push(((value & 127) | 128) as u8);
        value >>= 7;
    }
    out.push(value as u8);
}

fn encode_proto_len_delimited(field_number: usize, content: &[u8], out: &mut Vec<u8>) {
    encode_proto_varint((field_number << 3) | 2, out);
    encode_proto_varint(content.len(), out);
    out.extend_from_slice(content);
}

fn encode_piper_onnx_metadata(config: &serde_json::Value) -> Result<Vec<u8>, DaemonError> {
    let language = config["language"]["name_english"]
        .as_str()
        .unwrap_or("English");
    let espeak_voice = config["espeak"]["voice"].as_str().ok_or_else(|| {
        super::refuse(
            "voice_synthesis_failed",
            "Local voice configuration is missing its espeak voice name.",
            false,
        )
    })?;
    let n_speakers = config["num_speakers"].as_u64().unwrap_or(1).to_string();
    let sample_rate = config["audio"]["sample_rate"]
        .as_u64()
        .unwrap_or(22_050)
        .to_string();
    let pairs = [
        ("model_type", "vits"),
        ("comment", "piper"),
        ("language", language),
        ("voice", espeak_voice),
        ("has_espeak", "1"),
        ("n_speakers", n_speakers.as_str()),
        ("sample_rate", sample_rate.as_str()),
    ];
    let mut out = Vec::new();
    for (key, value) in pairs {
        let mut entry = Vec::new();
        encode_proto_len_delimited(1, key.as_bytes(), &mut entry);
        encode_proto_len_delimited(2, value.as_bytes(), &mut entry);
        encode_proto_len_delimited(14, &entry, &mut out);
    }
    Ok(out)
}

fn prepare_sherpa_voice_files(
    dir: &Path,
    voice: &VoiceSpec,
) -> Result<SherpaVoiceFiles, DaemonError> {
    let model_path = voice.model_path(dir);
    let config_path = voice.config_path(dir);
    let raw_config = std::fs::read_to_string(&config_path).map_err(|_| {
        super::refuse(
            "voice_model_missing",
            "The local voice model configuration is missing. Download it, then try again.",
            false,
        )
    })?;
    let config: serde_json::Value = serde_json::from_str(&raw_config).map_err(|_| {
        super::refuse(
            "voice_synthesis_failed",
            "The local voice model configuration is corrupt. Re-download the voice model and try again.",
            false,
        )
    })?;
    let metadata = encode_piper_onnx_metadata(&config)?;
    let noise_scale = config["inference"]["noise_scale"].as_f64().unwrap_or(0.667);
    let noise_scale_w = config["inference"]["noise_w"].as_f64().unwrap_or(0.8);
    let length_scale = config["inference"]["length_scale"].as_f64().unwrap_or(1.0);

    let onnx_path = dir.join(format!("{}.sherpa.onnx", voice.id));
    let tokens_path = dir.join(format!("{}.tokens.txt", voice.id));

    let src_len = std::fs::metadata(&model_path)
        .map_err(|_| {
            super::refuse(
                "voice_model_missing",
                "The local voice model is not downloaded. Download it, then try again.",
                false,
            )
        })?
        .len();
    let expected_len = src_len.saturating_add(metadata.len() as u64);
    let onnx_ready = std::fs::metadata(&onnx_path).is_ok_and(|meta| meta.len() == expected_len);
    if !onnx_ready {
        let mut bytes = std::fs::read(&model_path).map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Could not read the local voice model.",
                true,
            )
        })?;
        bytes.extend_from_slice(&metadata);
        let staging = dir.join(format!(
            "{}.sherpa.onnx.tmp.{}",
            voice.id,
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&staging, &bytes)
            .and_then(|()| std::fs::rename(&staging, &onnx_path))
            .map_err(|_| {
                let _ = std::fs::remove_file(&staging);
                super::refuse(
                    "voice_synthesis_failed",
                    "Could not prepare the local voice model for macOS synthesis.",
                    true,
                )
            })?;
    }

    if !tokens_path.is_file() {
        let map = config["phoneme_id_map"].as_object().ok_or_else(|| {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice configuration is missing its phoneme map.",
                false,
            )
        })?;
        let mut tokens = String::new();
        for (phoneme, ids) in map {
            if let Some(first_id) = ids
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_u64())
            {
                tokens.push_str(phoneme);
                tokens.push(' ');
                tokens.push_str(&first_id.to_string());
                tokens.push('\n');
            }
        }
        let staging = dir.join(format!(
            "{}.tokens.txt.tmp.{}",
            voice.id,
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&staging, tokens)
            .and_then(|()| std::fs::rename(&staging, &tokens_path))
            .map_err(|_| {
                let _ = std::fs::remove_file(&staging);
                super::refuse(
                    "voice_synthesis_failed",
                    "Could not prepare the local voice phoneme table.",
                    true,
                )
            })?;
    }

    Ok(SherpaVoiceFiles {
        onnx_path,
        tokens_path,
        noise_scale,
        noise_scale_w,
        length_scale,
    })
}

fn synthesize_with_sherpa_cli(
    dir: &Path,
    runtime: &RuntimeSpec,
    voice: &VoiceSpec,
    text: &str,
    cancel: &SynthesisCancel,
    timeout: Duration,
) -> Result<SynthesizedAudio, DaemonError> {
    if cancel.is_cancelled() {
        return Err(super::refuse(
            "voice_cancelled",
            "Speech synthesis was cancelled.",
            false,
        ));
    }
    let clean_text = text.replace('\0', "");
    if clean_text.trim().is_empty() {
        return Err(super::refuse(
            "voice_synthesis_failed",
            "There is no speakable text left to synthesize.",
            false,
        ));
    }
    let binary = runtime.executable_path(dir);
    let data_dir = runtime.data_dir_path(dir).ok_or_else(|| {
        super::refuse(
            "voice_model_missing",
            "The local voice pronunciation data is not downloaded. Download it, then try again.",
            false,
        )
    })?;
    if !binary.is_file()
        || !data_dir.is_dir()
        || !voice.model_path(dir).is_file()
        || !voice.config_path(dir).is_file()
    {
        return Err(super::refuse(
            "voice_model_missing",
            "The local voice model is not downloaded. Download it, then try again.",
            false,
        ));
    }
    let prepared = prepare_sherpa_voice_files(dir, voice)?;
    let temp_dir = tempfile::Builder::new()
        .prefix("chariox-call-tts-")
        .tempdir()
        .map_err(|_| {
            super::refuse(
                "voice_synthesis_failed",
                "Could not prepare temporary workspace for voice synthesis.",
                true,
            )
        })?;
    let wav_path = temp_dir.path().join("utterance.wav");
    let mut command = crate::process_spawn::command(&binary);
    command
        .arg("--num-threads=4")
        .arg(format!("--vits-model={}", prepared.onnx_path.display()))
        .arg(format!("--vits-tokens={}", prepared.tokens_path.display()))
        .arg(format!("--vits-data-dir={}", data_dir.display()))
        .arg(format!("--vits-noise-scale={}", prepared.noise_scale))
        .arg(format!("--vits-noise-scale-w={}", prepared.noise_scale_w))
        .arg(format!("--vits-length-scale={}", prepared.length_scale))
        .arg(format!("--output-filename={}", wav_path.display()))
        .arg("--")
        .arg(&clean_text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    prepend_library_path(&mut command, &runtime.library_dir(dir));

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidInput {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis received invalid text input.",
                false,
            )
        } else {
            super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis could not start. Re-download the voice model and try again.",
                true,
            )
        }
    })?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.bounded_wait();
            let _ = std::fs::remove_file(&wav_path);
            return Err(super::refuse(
                "voice_cancelled",
                "Speech synthesis was cancelled.",
                false,
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    let _ = child.kill();
                    let _ = child.bounded_wait();
                    let _ = std::fs::remove_file(&wav_path);
                    return Err(super::refuse(
                        "voice_synthesis_timeout",
                        "Local voice synthesis timed out. Try a shorter reply.",
                        false,
                    ));
                };
                if cancel.wait_timeout(remaining.min(Duration::from_millis(25))) {
                    let _ = child.kill();
                    let _ = child.bounded_wait();
                    let _ = std::fs::remove_file(&wav_path);
                    return Err(super::refuse(
                        "voice_cancelled",
                        "Speech synthesis was cancelled.",
                        false,
                    ));
                }
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.bounded_wait();
                let _ = std::fs::remove_file(&wav_path);
                return Err(super::refuse(
                    "voice_synthesis_failed",
                    "Local voice synthesis stopped unexpectedly. Try again.",
                    true,
                ));
            }
        }
    };
    if !status.success() {
        let _ = std::fs::remove_file(&wav_path);
        return Err(super::refuse(
            "voice_synthesis_failed",
            "Local voice synthesis exited with an error. Try again.",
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
            voice.sample_rate_hz
        },
    })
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
        let own = crate::phone_cores::own_core();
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

    #[test]
    fn row_1409_the_phones_speech_library_speaks_the_same_voice_on_small_cores() {
        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        install(dir.path(), &voice);
        let config = r#"{"language": {"name_english": "English"}, "espeak": {"voice": "en-us"}, "num_speakers": 1,
            "audio": {"sample_rate": 100}, "phoneme_id_map": {"a": [7]},
            "inference": {"noise_scale": 0.6, "noise_w": 0.8, "length_scale": 1}}"#;
        std::fs::write(voice.config_path(dir.path()), config).expect("config");
        // Stand-ins: the pronunciation is the text itself, and the library says one sound for each sentence.
        let sounds = dir.path().join("runtime/piper/piper_phonemize");
        std::fs::write(
            &sounds,
            "#!/usr/bin/python3\nimport json, sys\nassert '--allow_missing_phonemes' in sys.argv\n\
             while line := sys.stdin.readline(): print(json.dumps({'phonemes': list(line.strip())}), flush=True)\n",
        )
        .expect("sounds");
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&sounds, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let library = dir.path().join("library");
        std::fs::create_dir(&library).expect("library");
        std::fs::write(
            library.join("sherpa_onnx.py"),
            r#"
import os, struct, types
HERE = os.path.dirname(__file__)
def note(line):
    with open(HERE + "/notes", "a") as file: file.write(line + "\n")
class GenerationConfig: pass
def OfflineTtsVitsModelConfig(**given): return given
OfflineTtsModelConfig = OfflineTtsConfig = OfflineTtsVitsModelConfig
class OfflineTts:
    def __init__(self, given):
        model = given["model"]
        with open(model["vits"]["model"], "rb") as file: voice = file.read()
        with open(model["vits"]["tokens"]) as file: note("tokens " + file.read().strip())
        note(f"{model['num_threads']} threads, {voice.startswith(b'voice')}, {b'sample_rate' in voice}")
        self.cores()
    def cores(self): note(f"cores {sorted(os.sched_getaffinity(0))}")
    def generate(self, text, wanted):
        note("".join(map(chr, wanted.phoneme_codepoints[0])))
        if text == "Again.": self.cores()
        loud = 0.5 if len(wanted.phoneme_codepoints[0]) > 3 else 0.1
        return types.SimpleNamespace(samples=[loud / 2, -loud])
def write_wave(name, samples, rate):
    data = b"".join(struct.pack("<h", int(sample * 32767)) for sample in samples)
    with open(name, "wb") as file:
        file.write(b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, rate, rate * 2, 2, 16))
        file.write(b"data" + struct.pack("<I", len(data)) + data)
"#,
        )
        .expect("library");
        let mut engine = PersistentPiperEngine::new();
        engine.library = Some(library.clone());
        let small = crate::phone_cores::own_core();
        engine.cores = SpeechCores::only(&[small]);

        let audio = engine
            .synthesize(dir.path(), &voice, "Milk?! Yes...\nNo")
            .expect("sound");
        let samples: Vec<i16> = audio
            .pcm
            .as_chunks()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes(*sample))
            .collect();
        // Each of the three sentences with a short pause after it, at full volume.
        assert_eq!((audio.sample_rate_hz, samples.len()), (100, 3 * (2 + 20)));
        for sentence in samples.chunks(2 + 20) {
            assert_eq!(sentence[1], -i16::MAX);
            assert!((16_380..=16_390).contains(&sentence[0]), "{}", sentence[0]);
            assert_eq!(sentence[2..], [0; 20]);
        }
        engine
            .synthesize(dir.path(), &voice, "Again.")
            .expect("sound");
        let notes = std::fs::read_to_string(library.join("notes")).expect("notes");
        assert_eq!(
            notes.lines().collect::<Vec<_>>(),
            [
                "tokens a 7",
                "3 threads, True, True",
                &format!("cores [{small}]"),
                "Milk?!",
                " Yes...",
                " No",
                "Again.",
                &format!("cores [{small}]"),
            ],
            "loaded once, on the small cores; each sentence spoken by itself"
        );
        assert!(
            lines(dir.path(), "starts").is_empty(),
            "Piper's own program is not needed"
        );
    }

    #[test]
    fn row_2203_sherpa_cli_synthesizes_out_of_process_with_piper_voice_and_espeak_data() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        let runtime = RuntimeSpec::for_target("macos", "aarch64").expect("macos arm64 spec");
        let exe = runtime.executable_path(dir.path());
        std::fs::create_dir_all(exe.parent().expect("bin dir")).expect("create bin dir");
        std::fs::create_dir_all(runtime.library_dir(dir.path())).expect("create lib dir");
        let data_dir = runtime.data_dir_path(dir.path()).expect("data dir");
        std::fs::create_dir_all(&data_dir).expect("create espeak-ng-data");

        std::fs::write(voice.model_path(dir.path()), b"raw-piper-onnx").expect("model");
        let config = r#"{"language":{"name_english":"English"},"espeak":{"voice":"en-us"},"num_speakers":1,
            "audio":{"sample_rate":22050},"phoneme_id_map":{"a":[7],"b":[8]},
            "inference":{"noise_scale":0.667,"noise_w":0.8,"length_scale":1.0}}"#;
        std::fs::write(voice.config_path(dir.path()), config).expect("config");

        let mut sound = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        sound.extend(22_050u32.to_le_bytes());
        sound.extend(44_100u32.to_le_bytes());
        sound.extend(b"\x02\0\x10\0data\x04\0\0\0\x11\0\x22\0");
        std::fs::write(dir.path().join("sample.wav"), sound).expect("sample wav");

        let log_file = dir.path().join("invocations.log");
        let script = format!(
            "#!/bin/sh\n\
             out=\"\"\n\
             for arg in \"$@\"; do\n\
               echo \"$arg\" >> \"{}\"\n\
               case \"$arg\" in --output-filename=*) out=${{arg#--output-filename=}} ;; esac\n\
             done\n\
             cp \"{}\" \"$out\"\n",
            log_file.display(),
            dir.path().join("sample.wav").display(),
        );
        std::fs::write(&exe, script).expect("fake sherpa-onnx-offline-tts");
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut engine = PersistentPiperEngine::new();
        engine.library = None;
        engine.sherpa_runtime = Some(runtime);

        let audio = engine
            .synthesize(dir.path(), &voice, "Hello from Apple Silicon.")
            .expect("synthesized audio");
        assert_eq!(audio.sample_rate_hz, 22_050);
        assert_eq!(audio.pcm, vec![0x11, 0x00, 0x22, 0x00]);

        let patched_onnx = std::fs::read(dir.path().join("en_US-ljspeech-medium.sherpa.onnx"))
            .expect("patched onnx");
        assert!(patched_onnx.starts_with(b"raw-piper-onnx"));
        assert!(patched_onnx.windows(b"en-us".len()).any(|w| w == b"en-us"));
        assert!(patched_onnx
            .windows(b"has_espeak".len())
            .any(|w| w == b"has_espeak"));

        let tokens = std::fs::read_to_string(dir.path().join("en_US-ljspeech-medium.tokens.txt"))
            .expect("tokens");
        assert!(tokens.contains("a 7\n"));
        assert!(tokens.contains("b 8\n"));

        let logged = std::fs::read_to_string(&log_file).expect("logged args");
        assert!(logged.contains("--vits-data-dir="));
        assert!(logged.contains("espeak-ng-data"));
        assert!(logged.contains("Hello from Apple Silicon."));
    }

    fn setup_sherpa_fixture() -> (tempfile::TempDir, VoiceSpec, RuntimeSpec, PathBuf) {
        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        let runtime = RuntimeSpec::for_target("macos", "aarch64").expect("macos arm64 spec");
        let exe = runtime.executable_path(dir.path());
        std::fs::create_dir_all(exe.parent().expect("bin dir")).expect("create bin dir");
        std::fs::create_dir_all(runtime.library_dir(dir.path())).expect("create lib dir");
        let data_dir = runtime.data_dir_path(dir.path()).expect("data dir");
        std::fs::create_dir_all(&data_dir).expect("create espeak-ng-data");

        std::fs::write(voice.model_path(dir.path()), b"raw-piper-onnx").expect("model");
        let config = r#"{"language":{"name_english":"English"},"espeak":{"voice":"en-us"},"num_speakers":1,
            "audio":{"sample_rate":22050},"phoneme_id_map":{"a":[7],"b":[8]},
            "inference":{"noise_scale":0.667,"noise_w":0.8,"length_scale":1.0}}"#;
        std::fs::write(voice.config_path(dir.path()), config).expect("config");

        let mut sound = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        sound.extend(22_050u32.to_le_bytes());
        sound.extend(44_100u32.to_le_bytes());
        sound.extend(b"\x02\0\x10\0data\x04\0\0\0\x11\0\x22\0");
        std::fs::write(dir.path().join("sample.wav"), sound).expect("sample wav");

        (dir, voice, runtime, exe)
    }

    fn write_exec(path: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::write(path, script).expect("write script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    fn wait_for_file(path: &Path) {
        let start = Instant::now();
        while !path.is_file() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(path.is_file(), "expected marker file {}", path.display());
    }

    #[test]
    fn row_2203_sherpa_cli_stop_terminates_running_child_and_frees_engine() {
        let (dir, voice, runtime, exe) = setup_sherpa_fixture();
        let pid_file = dir.path().join("child.pid");
        let script = format!(
            "#!/bin/sh\n\
             out=\"\"\n\
             for arg in \"$@\"; do\n\
               case \"$arg\" in --output-filename=*) out=${{arg#--output-filename=}} ;; esac\n\
             done\n\
             if [ ! -f \"{pid}.done\" ]; then\n\
               echo $$ > \"{pid}\"\n\
               touch \"{pid}.done\"\n\
               exec sleep 10\n\
             fi\n\
             cp \"{wav}\" \"$out\"\n",
            pid = pid_file.display(),
            wav = dir.path().join("sample.wav").display(),
        );
        write_exec(&exe, &script);

        let mut engine = PersistentPiperEngine::new();
        engine.library = None;
        engine.sherpa_runtime = Some(runtime);
        let engine = Arc::new(engine);

        let cancel = SynthesisCancel::new();
        let stopper_cancel = cancel.clone();
        let pid_wait = pid_file.clone();
        let handle = std::thread::spawn(move || {
            wait_for_file(&pid_wait);
            stopper_cancel.cancel();
        });

        let started = Instant::now();
        let err = engine
            .synthesize_with_cancel(dir.path(), &voice, "Stop me promptly.", &cancel)
            .expect_err("per-utterance cancel should stop running sherpa-onnx child");
        handle.join().expect("stopper thread");

        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stop must end child promptly instead of waiting 30s; took {:?}",
            started.elapsed()
        );
        assert!(
            matches!(
                &err,
                DaemonError::RelayTransport { code, .. } if code == "voice_cancelled"
            ),
            "expected voice_cancelled, got {err:?}"
        );

        // Next sentence must synthesize cleanly immediately after stop with a fresh handle.
        let audio = engine
            .synthesize_with_cancel(
                dir.path(),
                &voice,
                "Next sentence works.",
                &SynthesisCancel::new(),
            )
            .expect("next synthesis after stop");
        assert_eq!(audio.sample_rate_hz, 22_050);
        assert_eq!(audio.pcm, vec![0x11, 0x00, 0x22, 0x00]);
    }

    #[test]
    fn row_2203_sherpa_cli_pre_cancelled_handle_never_spawns_child() {
        let (dir, voice, runtime, exe) = setup_sherpa_fixture();
        let marker = dir.path().join("spawned.marker");
        let script = format!(
            "#!/bin/sh\n\
             touch \"{marker}\"\n\
             exit 0\n",
            marker = marker.display(),
        );
        write_exec(&exe, &script);

        let mut engine = PersistentPiperEngine::new();
        engine.library = None;
        engine.sherpa_runtime = Some(runtime);

        let cancel = SynthesisCancel::new();
        cancel.cancel();
        let err = engine
            .synthesize_with_cancel(dir.path(), &voice, "never start", &cancel)
            .expect_err("pre-cancelled handle must refuse before spawning");
        assert!(
            matches!(
                &err,
                DaemonError::RelayTransport { code, .. } if code == "voice_cancelled"
            ),
            "expected voice_cancelled, got {err:?}"
        );
        assert!(
            !marker.exists(),
            "child program must never run when stopped before start"
        );
    }

    #[test]
    fn row_2203_sherpa_cli_two_concurrent_runs_and_idle_release_keep_isolation() {
        let (dir, voice, runtime, exe) = setup_sherpa_fixture();
        let r1_ready = dir.path().join("run1.ready");
        let r2_ready = dir.path().join("run2.ready");
        let r2_go = dir.path().join("run2.go");
        let script = format!(
            "#!/bin/sh\n\
             out=\"\"\n\
             for arg in \"$@\"; do\n\
               case \"$arg\" in --output-filename=*) out=${{arg#--output-filename=}} ;; esac\n\
               last=\"$arg\"\n\
             done\n\
             if [ \"$last\" = \"run-one\" ]; then\n\
               touch \"{r1}\"\n\
               exec sleep 10\n\
             fi\n\
             touch \"{r2}\"\n\
             while [ ! -f \"{go2}\" ]; do sleep 0.01; done\n\
             cp \"{wav}\" \"$out\"\n",
            r1 = r1_ready.display(),
            r2 = r2_ready.display(),
            go2 = r2_go.display(),
            wav = dir.path().join("sample.wav").display(),
        );
        write_exec(&exe, &script);

        let mut engine = PersistentPiperEngine::new();
        engine.library = None;
        engine.sherpa_runtime = Some(runtime);
        let engine = Arc::new(engine);

        let cancel_1 = SynthesisCancel::new();
        let cancel_2 = SynthesisCancel::new();

        let e1 = Arc::clone(&engine);
        let d1 = dir.path().to_path_buf();
        let v1 = voice.clone();
        let c1 = cancel_1.clone();
        let t1 = std::thread::spawn(move || e1.synthesize_with_cancel(&d1, &v1, "run-one", &c1));

        let e2 = Arc::clone(&engine);
        let d2 = dir.path().to_path_buf();
        let v2 = voice.clone();
        let c2 = cancel_2.clone();
        let t2 = std::thread::spawn(move || e2.synthesize_with_cancel(&d2, &v2, "run-two", &c2));

        // Deterministic event order: both children have started before any stop or idle release.
        wait_for_file(&r1_ready);
        wait_for_file(&r2_ready);

        // Idle release while active sherpa runs exist must NOT abort run 2.
        engine.release();
        // Stopping run 1 cancels ONLY run 1, never run 2.
        cancel_1.cancel();
        let res1 = t1.join().expect("run 1 thread");
        assert!(
            matches!(
                &res1,
                Err(DaemonError::RelayTransport { code, .. }) if code == "voice_cancelled"
            ),
            "run 1 must cancel promptly, got {res1:?}"
        );

        // Unblock run 2 and verify it completes cleanly.
        std::fs::write(&r2_go, b"go").expect("unblock run 2");
        let audio2 = t2
            .join()
            .expect("run 2 thread")
            .expect("run 2 must complete undisturbed");
        assert_eq!(audio2.sample_rate_hz, 22_050);
        assert_eq!(audio2.pcm, vec![0x11, 0x00, 0x22, 0x00]);
    }

    #[test]
    fn row_2203_linux_piper_worker_cancel_interrupts_without_blocking_on_worker_lock() {
        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        let piper_bin = dir.path().join("runtime").join("piper").join("piper");
        std::fs::create_dir_all(piper_bin.parent().expect("piper dir")).expect("dir");
        std::fs::write(voice.model_path(dir.path()), b"raw-piper-onnx").expect("model");
        std::fs::write(voice.config_path(dir.path()), b"{}").expect("config");

        let mut sound = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        sound.extend(22_050u32.to_le_bytes());
        sound.extend(44_100u32.to_le_bytes());
        sound.extend(b"\x02\0\x10\0data\x04\0\0\0\x11\0\x22\0");
        std::fs::write(dir.path().join("sample.wav"), sound).expect("sample wav");

        let started_marker = dir.path().join("piper.stalled");
        let script = format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  out=$(printf '%s' \"$line\" | sed -n 's/.*\"output_file\":\"\\([^\"]*\\)\".*/\\1/p')\n  case \"$line\" in\n    *'\"text\":\"stall\"'*)\n      : > '{marker}'\n      sleep 10\n      ;;\n  esac\n  cp '{wav}' \"$out\"\n  printf 'ok\\n'\ndone\n",
            marker = started_marker.display(),
            wav = dir.path().join("sample.wav").display(),
        );
        write_exec(&piper_bin, &script);

        let mut engine = PersistentPiperEngine::new();
        engine.library = None;
        engine.sherpa_runtime = None;
        let engine = Arc::new(engine);

        let cancel = SynthesisCancel::new();
        let e1 = Arc::clone(&engine);
        let d1 = dir.path().to_path_buf();
        let v1 = voice.clone();
        let c1 = cancel.clone();
        let t1 = std::thread::spawn(move || e1.synthesize_with_cancel(&d1, &v1, "stall", &c1));

        wait_for_file(&started_marker);
        let cancel_at = Instant::now();
        // Calling cancel.cancel() must never block on PersistentPiperEngine::worker lock.
        cancel.cancel();
        assert!(
            cancel_at.elapsed() < Duration::from_millis(200),
            "cancel must return immediately without blocking on worker lock"
        );

        let err = t1
            .join()
            .expect("worker thread")
            .expect_err("stalled Linux worker must cancel promptly");
        assert!(
            cancel_at.elapsed() < Duration::from_secs(2),
            "stalled Linux worker must abort promptly; took {:?}",
            cancel_at.elapsed()
        );
        assert!(
            matches!(
                &err,
                DaemonError::RelayTransport { code, .. } if code == "voice_cancelled"
            ),
            "expected voice_cancelled, got {err:?}"
        );

        // Next sentence spawns a fresh worker cleanly.
        let audio = engine
            .synthesize_with_cancel(dir.path(), &voice, "after-stop", &SynthesisCancel::new())
            .expect("next sentence after Linux cancel");
        assert_eq!(audio.sample_rate_hz, 22_050);
        assert_eq!(audio.pcm, vec![0x11, 0x00, 0x22, 0x00]);
    }

    #[test]
    fn row_2203_macos_voice_ready_ignores_stale_piper_binary_when_sherpa_or_data_missing() {
        let dir = tempfile::tempdir().expect("dir");
        let voice = VoiceSpec::default_en();
        let runtime = RuntimeSpec::for_target("macos", "aarch64").expect("macos arm64 spec");

        std::fs::write(voice.model_path(dir.path()), b"raw-piper-onnx").expect("model");
        std::fs::write(voice.config_path(dir.path()), b"{}").expect("config");

        // Stale broken Piper binary on disk must NOT mark macOS ready.
        let stale_piper = dir.path().join("runtime").join("piper").join("piper");
        std::fs::create_dir_all(stale_piper.parent().expect("piper dir")).expect("dir");
        std::fs::write(&stale_piper, b"stale-x86-piper").expect("stale piper");
        assert!(
            !is_voice_ready_for_runtime(dir.path(), &voice, Some(&runtime)),
            "stale piper binary must not report ready on macOS when sherpa-onnx is missing"
        );

        // Binary present without espeak-ng-data is still not ready.
        let exe = runtime.executable_path(dir.path());
        std::fs::create_dir_all(exe.parent().expect("bin dir")).expect("bin dir");
        std::fs::write(&exe, b"sherpa-bin").expect("sherpa bin");
        assert!(
            !is_voice_ready_for_runtime(dir.path(), &voice, Some(&runtime)),
            "missing espeak-ng-data must report not ready"
        );

        // Adding espeak-ng-data makes macOS ready.
        let data_dir = runtime.data_dir_path(dir.path()).expect("data dir");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        assert!(
            is_voice_ready_for_runtime(dir.path(), &voice, Some(&runtime)),
            "sherpa-onnx binary + espeak-ng-data + voice model must report ready"
        );
    }

    #[test]
    fn row_2203_sherpa_cli_handles_missing_slow_nonzero_partial_wav_and_special_text() {
        let (dir, voice, runtime, exe) = setup_sherpa_fixture();
        let mut engine = PersistentPiperEngine::new();
        engine.library = None;
        engine.sherpa_runtime = Some(runtime.clone());
        engine.sherpa_timeout = Duration::from_millis(150);

        // (a) Missing binary returns voice_model_missing.
        let err = engine
            .synthesize(dir.path(), &voice, "hello")
            .expect_err("missing binary");
        assert!(
            matches!(&err, DaemonError::RelayTransport { code, .. } if code == "voice_model_missing"),
            "expected voice_model_missing, got {err:?}"
        );

        // (b) Missing espeak-ng-data returns voice_model_missing.
        write_exec(&exe, "#!/bin/sh\nexit 0\n");
        let data_dir = runtime.data_dir_path(dir.path()).expect("data dir");
        std::fs::remove_dir_all(&data_dir).expect("remove data dir");
        let err = engine
            .synthesize(dir.path(), &voice, "hello")
            .expect_err("missing espeak-ng-data");
        assert!(
            matches!(&err, DaemonError::RelayTransport { code, .. } if code == "voice_model_missing"),
            "expected voice_model_missing, got {err:?}"
        );
        std::fs::create_dir_all(&data_dir).expect("restore data dir");

        // (c) Slow binary hits voice_synthesis_timeout promptly.
        write_exec(&exe, "#!/bin/sh\nexec sleep 5\n");
        let err = engine
            .synthesize(dir.path(), &voice, "slow")
            .expect_err("slow binary");
        assert!(
            matches!(&err, DaemonError::RelayTransport { code, .. } if code == "voice_synthesis_timeout"),
            "expected voice_synthesis_timeout, got {err:?}"
        );

        // (d) Non-zero exit returns voice_synthesis_failed.
        write_exec(&exe, "#!/bin/sh\nexit 2\n");
        let err = engine
            .synthesize(dir.path(), &voice, "nonzero")
            .expect_err("non-zero exit");
        assert!(
            matches!(&err, DaemonError::RelayTransport { code, .. } if code == "voice_synthesis_failed"),
            "expected voice_synthesis_failed, got {err:?}"
        );

        // (e) Exit 0 without writing WAV returns voice_synthesis_failed.
        write_exec(&exe, "#!/bin/sh\nexit 0\n");
        let err = engine
            .synthesize(dir.path(), &voice, "no wav")
            .expect_err("no wav");
        assert!(
            matches!(&err, DaemonError::RelayTransport { code, .. } if code == "voice_synthesis_failed"),
            "expected voice_synthesis_failed, got {err:?}"
        );

        // (f) Truncated / partial WAV returns malformed WAV error.
        write_exec(
            &exe,
            "#!/bin/sh\n\
             for arg in \"$@\"; do case \"$arg\" in --output-filename=*) out=${arg#--output-filename=} ;; esac; done\n\
             printf 'RIFFbroken' > \"$out\"\n",
        );
        let err = engine
            .synthesize(dir.path(), &voice, "partial wav")
            .expect_err("partial wav");
        assert!(
            matches!(&err, DaemonError::RelayTransport { code, .. } if code == "voice_synthesis_failed"),
            "expected voice_synthesis_failed, got {err:?}"
        );

        // (g) Quotes, line breaks, leading dashes (--help, -v), and embedded NUL bytes.
        let captured = dir.path().join("captured.txt");
        let script = format!(
            "#!/bin/sh\n\
             out=\"\"\n\
             for arg in \"$@\"; do\n\
               case \"$arg\" in --output-filename=*) out=${{arg#--output-filename=}} ;; esac\n\
               last=\"$arg\"\n\
             done\n\
             printf '%s' \"$last\" > \"{cap}\"\n\
             cp \"{wav}\" \"$out\"\n",
            cap = captured.display(),
            wav = dir.path().join("sample.wav").display(),
        );
        write_exec(&exe, &script);
        engine.sherpa_timeout = PIPER_TIMEOUT;

        let tricky = "--help -v \"quoted\" 'single'\nline two\0with nul";
        let audio = engine
            .synthesize(dir.path(), &voice, tricky)
            .expect("special text with embedded NUL should sanitize and synthesize");
        assert_eq!(audio.sample_rate_hz, 22_050);
        let got = std::fs::read_to_string(&captured).expect("captured arg");
        assert_eq!(got, "--help -v \"quoted\" 'single'\nline twowith nul");

        // Pure NUL text is refused truthfully without telling the user to re-download the voice.
        let err = engine
            .synthesize(dir.path(), &voice, "\0\0")
            .expect_err("pure NUL text");
        assert!(
            matches!(
                &err,
                DaemonError::RelayTransport { code, message, .. }
                    if code == "voice_synthesis_failed" && !message.contains("Re-download")
            ),
            "expected truthful empty-text refusal, got {err:?}"
        );
    }

    #[test]
    fn row_2203_prepare_sherpa_voice_files_concurrent_calls_do_not_race() {
        let (dir, voice, _runtime, _exe) = setup_sherpa_fixture();
        let dir_path = Arc::new(dir.path().to_path_buf());
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let p = Arc::clone(&dir_path);
                let v = voice.clone();
                std::thread::spawn(move || prepare_sherpa_voice_files(&p, &v))
            })
            .collect();
        for handle in handles {
            let prepared = handle
                .join()
                .expect("worker thread")
                .expect("concurrent prepare should succeed");
            assert!(prepared.onnx_path.is_file());
            assert!(prepared.tokens_path.is_file());
        }
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temp staging files should remain: {leftovers:?}"
        );
    }
}
