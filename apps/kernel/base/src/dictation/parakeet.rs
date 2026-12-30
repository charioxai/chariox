//! The phone's local speech recognizer. One warm process handles dictation and cascade turns.
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use super::engine::{SpeechEngine, TimedTranscription, TimedWord, Transcription};
use super::languages::RecognitionLanguages;
use crate::phone_cores::SpeechCores;
use crate::runtime::bounded_process::{BoundedChildExt as _, BoundedCommandExt as _};

pub const ID: &str = "parakeet-tdt-0.6b-v3-int8";
const LIBRARY_NEW: &str = "speech-library.new";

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
        }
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
        let loaded = worker.line();
        self.loading().pid = None;
        // Threads that came while it loaded.
        self.cores.hold(worker.child.id());
        match loaded {
            Ok(line) if line == "loaded\n" => Ok(worker),
            _ => Err("Phone speech recognition did not start. Retry or reinstall the phone speech runtime.".into()),
        }
    }

    fn loading(&self) -> std::sync::MutexGuard<'_, Loading> {
        self.loading.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Worker {
    child: Child,
    output: BufReader<ChildStdout>,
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
        let output = BufReader::new(child.stdout.take().expect("piped output"));
        Ok(Self { child, output })
    }

    fn line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        self.output.read_line(&mut line)?;
        Ok(line)
    }

    fn decode(&mut self, samples: &[f32]) -> std::io::Result<String> {
        self.decode_timed(samples).map(|(text, _)| text)
    }

    fn decode_timed(&mut self, samples: &[f32]) -> std::io::Result<(String, Vec<TimedWord>)> {
        let input = self.child.stdin.as_mut().expect("piped input");
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        input.write_all(&(bytes.len() as u32).to_le_bytes())?;
        input.write_all(&bytes)?;
        let line = self.line()?;
        parse_worker_reply(&line)
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum WorkerReply {
    Structured {
        text: String,
        #[serde(default)]
        tokens: Vec<String>,
        #[serde(default)]
        timestamps: Vec<f32>,
    },
    Plain(String),
}

fn parse_worker_reply(line: &str) -> std::io::Result<(String, Vec<TimedWord>)> {
    let reply: WorkerReply = serde_json::from_str(line)?;
    match reply {
        WorkerReply::Plain(text) => Ok((text, Vec::new())),
        WorkerReply::Structured {
            text,
            tokens,
            timestamps,
        } => {
            let words = group_token_timestamps(&tokens, &timestamps);
            Ok((text, words))
        }
    }
}

/// Groups Parakeet subword tokens and per-token emission timestamps into whitespace-delimited
/// words, keeping each word's start timestamp so trailing punctuation emitted during a silence
/// gap never shifts a word across the pause boundary.
pub(crate) fn group_token_timestamps(tokens: &[String], timestamps: &[f32]) -> Vec<TimedWord> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut start_secs = 0.0_f32;
    for (tok, &ts) in tokens.iter().zip(timestamps.iter()) {
        let starts_new = tok.starts_with(' ') || tok.starts_with('\u{2581}');
        let piece = tok.trim_start_matches([' ', '\u{2581}']);
        if starts_new {
            if !current.is_empty() {
                words.push(TimedWord {
                    text: std::mem::take(&mut current),
                    start_secs,
                });
            }
            if !piece.is_empty() {
                current.push_str(piece);
                start_secs = ts;
            }
        } else if !piece.is_empty() {
            if current.is_empty() {
                start_secs = ts;
            }
            current.push_str(piece);
        }
    }
    if !current.is_empty() {
        words.push(TimedWord {
            text: current,
            start_secs,
        });
    }
    words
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
) -> std::io::Result<String> {
    if spans.len() <= 1 {
        return worker.decode(samples);
    }
    let mut parts = Vec::with_capacity(spans.len());
    for &(start, end) in spans {
        let padded = super::audio::pad_segment_silence(
            &samples[start..end],
            super::audio::PARAKEET_SEGMENT_PAD_SAMPLES,
        );
        let part = worker.decode(&padded)?;
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }
    Ok(parts.join(" "))
}

/// Maximum audio length decoded in a single Conformer pass inside `transcribe_context_window`.
/// Pause-delimited pairs and bounded overlap windows stay well below 20 s and decode in ONE
/// span; longer pause-free monologues (e.g. 60 s without a break) step in 18 s chunks with 2 s
/// overlap so ONNX attention memory stays flat (~1.3 GB instead of spiking past 2.5 GB) while
/// `stitch_context_tail` preserves every word with zero seam duplications.
pub(crate) const MAX_CONTEXT_WINDOW_SPAN_SAMPLES: usize = 20 * 16_000;
const LONG_CONTEXT_OVERLAP_SAMPLES: usize = 2 * 16_000;

fn decode_context_window_bounded(
    worker: &mut Worker,
    samples: &[f32],
) -> std::io::Result<(String, Vec<TimedWord>)> {
    if samples.len() <= MAX_CONTEXT_WINDOW_SPAN_SAMPLES {
        return worker.decode_timed(samples);
    }
    let step = MAX_CONTEXT_WINDOW_SPAN_SAMPLES - LONG_CONTEXT_OVERLAP_SAMPLES;
    let mut acc_text = String::new();
    let mut acc_words: Vec<TimedWord> = Vec::new();
    let mut start = 0usize;
    while start < samples.len() {
        let end = (start + MAX_CONTEXT_WINDOW_SPAN_SAMPLES).min(samples.len());
        let (chunk_text, chunk_words) = worker.decode_timed(&samples[start..end])?;
        let trimmed = chunk_text.trim();
        if !trimmed.is_empty() {
            if acc_text.is_empty() {
                acc_text = trimmed.to_owned();
            } else {
                acc_text = super::streaming::stitch_context_tail(&acc_text, trimmed);
            }
        }
        let offset_secs = start as f32 / 16_000.0;
        let min_keep_secs = if start == 0 {
            0.0
        } else {
            offset_secs + (LONG_CONTEXT_OVERLAP_SAMPLES as f32 / 16_000.0) * 0.5
        };
        for w in chunk_words {
            let abs_secs = offset_secs + w.start_secs;
            if start == 0 || abs_secs >= min_keep_secs {
                acc_words.push(TimedWord {
                    text: w.text,
                    start_secs: abs_secs,
                });
            }
        }
        if end == samples.len() {
            break;
        }
        start += step;
    }
    Ok((acc_text, acc_words))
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
        let text = decode_spans(&mut worker, samples, &spans).map_err(|_| {
            "Phone speech recognition stopped. Retry or reinstall the phone speech runtime."
                .to_string()
        })?;
        *slot = Some(worker);
        // The multilingual transducer emits no language tag.
        Ok(Transcription {
            text,
            language: String::new(),
        })
    }

    fn transcribe_context_window(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
        _hints: &[String],
    ) -> Result<TimedTranscription, String> {
        if let RecognitionLanguages::Only(codes) = languages {
            validate(codes)?;
        }
        let stops = self.loading().stops;
        let mut slot = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let mut worker = match slot.take() {
            Some(worker) => worker,
            None => self.start(model, stops)?,
        };
        // Local dictation pieces-with-context deliberately keep bounded adjacent clauses (<= 20 s)
        // in one span so numbers, decimals, names, and punctuation are decided with full context
        // instead of being cut apart by `split_pause_segments`; pause-free speech > 20 s steps in
        // overlapped 20 s spans so Conformer attention RAM stays flat.
        let (text, words) = decode_context_window_bounded(&mut worker, samples).map_err(|_| {
            "Phone speech recognition stopped. Retry or reinstall the phone speech runtime."
                .to_string()
        })?;
        *slot = Some(worker);
        Ok(TimedTranscription {
            text,
            language: String::new(),
            words,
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
