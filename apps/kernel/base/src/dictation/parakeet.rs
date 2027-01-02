//! The phone's local speech recognizer. One warm process handles dictation and cascade turns.
use std::io::Read;
#[cfg(not(unix))]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::engine::{SpeechEngine, Transcription};
use super::languages::RecognitionLanguages;
use crate::phone_cores::SpeechCores;
use crate::runtime::bounded_process::{BoundedChildExt as _, BoundedCommandExt as _};

pub const ID: &str = "parakeet-tdt-0.6b-v3-int8";
const LIBRARY_NEW: &str = "speech-library.new";
const DEFAULT_LOAD_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_DECODE_TIMEOUT_MIN: Duration = Duration::from_secs(30);
const DEFAULT_DECODE_TIMEOUT_MAX: Duration = Duration::from_secs(120);
const SAMPLE_RATE_HZ: u64 = 16_000;

pub fn ready_for(model: &Path, files: &[super::catalog::ModelSpec]) -> bool {
    !files.is_empty()
        && files.iter().all(|spec| {
            model
                .join(&spec.file_name)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() == spec.size_bytes)
        })
}

fn command(mode: &str) -> Command {
    let mut command = crate::process_spawn::command("/usr/bin/python3");
    command.env_clear().env("OPENBLAS_NUM_THREADS", "1").args([
        "-I",
        "-S",
        "-B",
        "-c",
        include_str!("parakeet.py"),
        mode,
    ]);
    command
}

/// Removes an interrupted staging directory left by a killed kernel; it takes up to 0.7 GB.
pub fn clear_interrupted(dir: &Path) {
    for name in [format!("{ID}.new"), LIBRARY_NEW.to_owned()] {
        // Mostly there is none.
        let _ = std::fs::remove_dir_all(dir.join(name));
    }
}

/// Publishes the already-verified model files atomically into `model`, removing any interrupted staging directory
/// on failure so a partial download never leaves a half-installed model.
pub fn install_files(
    files: &[(&super::catalog::ModelSpec, PathBuf)],
    model: &Path,
) -> Result<(), String> {
    let staging = model.with_file_name(format!("{ID}.new"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|e| format!("Cannot stage Parakeet model files: {e}"))?;
    let outcome = (|| -> Result<(), String> {
        for (spec, partial) in files {
            std::fs::rename(partial, staging.join(&spec.file_name))
                .map_err(|e| format!("Cannot stage {}: {e}", spec.file_name))?;
        }
        let complete = !files.is_empty()
            && files.iter().all(|(spec, _)| {
                staging
                    .join(&spec.file_name)
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == spec.size_bytes)
            });
        if !complete {
            return Err("Parakeet model files are incomplete after download.".into());
        }
        if model.exists() {
            std::fs::remove_dir_all(model)
                .map_err(|e| format!("Cannot replace previous Parakeet directory: {e}"))?;
        }
        std::fs::rename(&staging, model).map_err(|e| format!("Cannot install Parakeet model: {e}"))
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    outcome
}

/// Unpacks the checked packages beside `library`, tries them, and only then gives them that name.
pub fn install_library(wheels: &[PathBuf], library: &Path) -> Result<(), String> {
    let new = library.with_file_name(LIBRARY_NEW);
    let mut unpack = command("library");
    unpack.arg(&new).args(wheels);
    let mut check = command("check");
    check
        .arg(&new)
        .env("LD_LIBRARY_PATH", new.join("sherpa_onnx/lib"));
    for step in [&mut unpack, &mut check] {
        let done = step
            .output_with_deadline(Duration::from_secs(300))
            .is_ok_and(|output| output.status.success());
        if !done {
            return Err("The speech library does not work on this phone. The small speech model stays in use.".into());
        }
    }
    std::fs::rename(&new, library).map_err(|e| format!("Cannot install the speech library: {e}"))
}

pub struct Parakeet {
    runtime: PathBuf,
    cores: SpeechCores,
    worker: Mutex<Option<Worker>>,
    loading: Mutex<Loading>,
    load_timeout: Duration,
    decode_timeout_override: Option<Duration>,
}

#[derive(Default)]
struct Loading {
    /// The program that loads now. It is not reaped before this is empty again.
    pid: Option<u32>,
    /// How often loading was stopped. A load asked for before the last time does not begin any more.
    stops: u64,
}

impl Parakeet {
    pub fn new(runtime: PathBuf) -> Self {
        Self {
            runtime,
            cores: SpeechCores::default(),
            worker: Mutex::new(None),
            loading: Mutex::default(),
            load_timeout: DEFAULT_LOAD_TIMEOUT,
            decode_timeout_override: None,
        }
    }

    /// Scales the decode deadline with audio length (30 s floor for short turns, up to 120 s for
    /// 120 s dictations on slow cores, matching `parakeet.py`'s 120 s alarm).
    fn decode_timeout_for(&self, sample_count: usize) -> Duration {
        if let Some(override_timeout) = self.decode_timeout_override {
            return override_timeout;
        }
        let audio_secs = (sample_count as u64).div_ceil(SAMPLE_RATE_HZ);
        (DEFAULT_DECODE_TIMEOUT_MIN + Duration::from_secs(audio_secs))
            .min(DEFAULT_DECODE_TIMEOUT_MAX)
    }

    /// Returns once the model is loaded. `stops` is from when it was asked for.
    fn start(&self, model: &Path, stops: u64) -> Result<Worker, String> {
        let _turn = self.cores.loading_turn();
        let mut worker = {
            let mut loading = self.loading();
            if loading.stops != stops {
                return Err("The phone is in use again.".into());
            }
            let worker = Worker::spawn(&self.runtime, model, &self.cores)?;
            loading.pid = Some(worker.child.id());
            worker
        };
        let loaded = worker.line_before(Instant::now() + self.load_timeout);
        self.loading().pid = None;
        match loaded {
            Ok(line) if line == "loaded\n" => {
                // Threads that came while it loaded.
                self.cores.hold(worker.child.id());
                Ok(worker)
            }
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                worker.stop_now();
                Err("Phone speech recognition timed out while starting. Retry or reinstall the phone speech runtime.".into())
            }
            _ => {
                worker.stop_now();
                Err("Phone speech recognition did not start. Retry or reinstall the phone speech runtime.".into())
            }
        }
    }

    fn loading(&self) -> std::sync::MutexGuard<'_, Loading> {
        self.loading.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Worker {
    child: Child,
    output: ChildStdout,
    buf: Vec<u8>,
}

impl Worker {
    fn spawn(runtime: &Path, model: &Path, cores: &SpeechCores) -> Result<Self, String> {
        let mut child = command("serve")
            .arg(model)
            .arg(runtime)
            .arg(cores.threads().to_string())
            .env("LD_LIBRARY_PATH", runtime.join("sherpa_onnx/lib"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Cannot start phone speech recognition. Check Python 3 ({e})."))?;
        cores.hold(child.id());
        let output = child.stdout.take().expect("piped output");
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd as _;
            Self::set_nonblocking(output.as_raw_fd());
            if let Some(stdin) = child.stdin.as_ref() {
                Self::set_nonblocking(stdin.as_raw_fd());
            }
        }
        Ok(Self {
            child,
            output,
            buf: Vec::new(),
        })
    }

    #[cfg(unix)]
    fn set_nonblocking(fd: std::os::unix::io::RawFd) {
        // SAFETY: `fd` is a valid pipe descriptor owned by `self.child`.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }

    fn stop_now(&mut self) {
        drop(self.child.stdin.take());
        let _ = crate::runtime::child_shutdown::stop(&mut self.child, "parakeet_timeout");
    }

    #[cfg(unix)]
    fn wait_fd(
        fd: std::os::unix::io::RawFd,
        events: libc::c_short,
        deadline: Instant,
    ) -> std::io::Result<()> {
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "speech recognizer timed out",
                ));
            };
            let timeout_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd` for the duration of the call.
            let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if rc > 0 {
                return Ok(());
            }
            if rc == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "speech recognizer timed out",
                ));
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    fn line_before(&mut self, deadline: Instant) -> std::io::Result<String> {
        #[cfg(unix)]
        use std::os::unix::io::AsRawFd as _;
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let tail = self.buf.split_off(pos + 1);
                let line = std::mem::replace(&mut self.buf, tail);
                return String::from_utf8(line)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e));
            }
            #[cfg(unix)]
            Self::wait_fd(self.output.as_raw_fd(), libc::POLLIN, deadline)?;
            #[cfg(not(unix))]
            let _ = deadline;
            let mut chunk = [0u8; 1024];
            let n = match self.output.read(&mut chunk) {
                Ok(n) => n,
                Err(err)
                    if err.kind() == std::io::ErrorKind::Interrupted
                        || err.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            };
            if n == 0 {
                let line = std::mem::take(&mut self.buf);
                return String::from_utf8(line)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn write_all_before(&mut self, mut data: &[u8], deadline: Instant) -> std::io::Result<()> {
        let input = self.child.stdin.as_mut().expect("piped input");
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd as _;
            let fd = input.as_raw_fd();
            while !data.is_empty() {
                Self::wait_fd(fd, libc::POLLOUT, deadline)?;
                // SAFETY: `fd` is owned by `self.child.stdin` and `data` is a valid non-empty slice.
                let written = unsafe {
                    libc::write(
                        fd,
                        data.as_ptr().cast::<libc::c_void>(),
                        data.len().min(4096),
                    )
                };
                if written > 0 {
                    data = &data[written as usize..];
                } else if written == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "speech recognizer closed stdin",
                    ));
                } else {
                    let err = std::io::Error::last_os_error();
                    if err.kind() != std::io::ErrorKind::Interrupted
                        && err.kind() != std::io::ErrorKind::WouldBlock
                    {
                        return Err(err);
                    }
                }
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = deadline;
            input.write_all(data)
        }
    }

    fn decode(&mut self, samples: &[f32], deadline: Instant) -> std::io::Result<String> {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.write_all_before(&(bytes.len() as u32).to_le_bytes(), deadline)?;
        self.write_all_before(&bytes, deadline)?;
        Ok(serde_json::from_str(&self.line_before(deadline)?)?)
    }
}

/// Selects Parakeet decode spans: single-language dictation runs whole-utterance, while
/// multilingual dictation splits on clear inter-clause pauses so a longer clause in one language
/// cannot bias Conformer attention across another language's clause.
pub fn decode_spans_for_languages(
    samples: &[f32],
    languages: &RecognitionLanguages,
) -> Vec<(usize, usize)> {
    if languages.allows_multiple() {
        super::audio::split_pause_segments(samples)
    } else {
        vec![(0, samples.len())]
    }
}

fn decode_spans(
    worker: &mut Worker,
    samples: &[f32],
    spans: &[(usize, usize)],
    deadline: Instant,
) -> std::io::Result<String> {
    if spans.len() <= 1 {
        return worker.decode(samples, deadline);
    }
    let mut parts = Vec::with_capacity(spans.len());
    for &(start, end) in spans {
        let padded = super::audio::pad_segment_silence(
            &samples[start..end],
            super::audio::PARAKEET_SEGMENT_PAD_SAMPLES,
        );
        let part = worker.decode(&padded, deadline)?;
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }
    Ok(parts.join(" "))
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.bounded_wait();
    }
}

impl SpeechEngine for Parakeet {
    fn is_loaded(&self) -> bool {
        // Held while it loads or works: nobody waits for that only to ask.
        self.worker.try_lock().is_ok_and(|worker| worker.is_some())
    }

    fn warm(&self, model: &Path) -> Result<(), String> {
        let stops = self.loading().stops;
        let mut slot = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(self.start(model, stops)?);
        }
        Ok(())
    }

    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String> {
        if let RecognitionLanguages::Only(codes) = languages {
            validate(codes)?;
        }
        let stops = self.loading().stops;
        let mut slot = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let mut worker = match slot.take() {
            Some(worker) => worker,
            None => self.start(model, stops)?,
        };
        let spans = decode_spans_for_languages(samples, languages);
        let deadline = Instant::now() + self.decode_timeout_for(samples.len());
        let text = match decode_spans(&mut worker, samples, &spans, deadline) {
            Ok(text) => text,
            Err(err) => {
                worker.stop_now();
                let msg = if err.kind() == std::io::ErrorKind::TimedOut {
                    "Phone speech recognition timed out and was restarted. Speak again."
                } else {
                    "Phone speech recognition stopped. Retry or reinstall the phone speech runtime."
                };
                return Err(msg.to_string());
            }
        };
        *slot = Some(worker);
        // The multilingual transducer emits no language tag.
        Ok(Transcription {
            text,
            language: String::new(),
        })
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn stop_loading(&self) {
        let mut loading = self.loading();
        loading.stops += 1;
        if let Some(pid) = loading.pid {
            // SAFETY: a plain call. The process is not reaped while `loading` is held, so the number is still its own.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }

    fn release(&self) {
        self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

pub fn is_supported(code: &str) -> bool {
    matches!(
        code,
        "bg" | "hr"
            | "cs"
            | "da"
            | "nl"
            | "en"
            | "et"
            | "fi"
            | "fr"
            | "de"
            | "el"
            | "hu"
            | "it"
            | "lv"
            | "lt"
            | "mt"
            | "pl"
            | "pt"
            | "ro"
            | "sk"
            | "sl"
            | "es"
            | "sv"
            | "ru"
            | "uk"
    )
}

pub fn validate(codes: &[String]) -> Result<(), String> {
    for code in codes {
        if !is_supported(code) {
            return Err(format!("Parakeet cannot recognize {code}. Choose a supported language such as English or Spanish."));
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
#[path = "parakeet_tests.rs"]
mod tests;
