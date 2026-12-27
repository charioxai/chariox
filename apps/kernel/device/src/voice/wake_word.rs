// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: opt-in "Hey phone" wake-word listener and owner-voice gate.
//!
//! Architecture & invariants:
//! - Runs only when the person turned "Hey phone" on, the phone is locked, no call is active,
//!   and the owner's voice print is recorded (even when no PIN is configured).
//! - Streams raw 16 kHz mono s16le PCM from a single pinned PipeWire `Audio/Source` into a
//!   local out-of-process sherpa-onnx keyword-spotter worker (`RDY0` / `HRD0` framing).
//! - Closing worker stdin (EOF) ends the worker cleanly on unlock, call start, or source loss.
//! - Strict non-fallback: once bound to a PipeWire `node.name`, if that microphone disappears
//!   the listener stops, closes the worker, surfaces a plain pause reason, and resumes ONLY
//!   when that pinned microphone returns. It never silently switches to another microphone.
//! - Zero audio leaves the phone before BOTH wake word and owner's voice check pass in memory.

use std::future::Future;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use zeroize::Zeroizing;

use crate::calls::caller_voice::{
    CallerVoiceCheck, VoiceCheckDetailed, VoiceCheckMetrics, VoiceMatch,
};
use crate::dictation::streaming::VAD_FRAME_BYTES;

/// 16 kHz mono s16le audio format shared with `press_to_talk`, `owner_voice`, and the KWS worker.
pub const SAMPLE_RATE: u32 = 16_000;
pub const BYTES_PER_SECOND: usize = (SAMPLE_RATE as usize) * 2;
/// Startup ready frame emitted once the KWS worker has loaded the model.
pub const READY_FRAME: [u8; 4] = *b"RDY0";
/// Trigger frame followed by `<u16 le variant_id>`, `<u16 le token_count>`, `<u32 le word_ms>`,
/// `<u32 le byte_len>` (`<= MAX_TRIGGER_PCM_BYTES`), and raw s16le PCM.
pub const HEARD_FRAME: [u8; 4] = *b"HRD0";
/// Header size of an `HRD0` frame (`4` magic + `2` variant + `2` tokens + `4` word_ms + `4` len).
const HEARD_HEADER_BYTES: usize = 16;
/// Maximum rolling trigger audio returned by the KWS worker (`2.0 s` of 16 kHz mono s16le).
pub const MAX_TRIGGER_PCM_BYTES: usize = BYTES_PER_SECOND * 2;
/// Extra post-wake speech buffered strictly in memory when the wake phrase alone returns `NotSure` (`0.5 s`).
pub const EXTRA_VOICE_CHECK_BYTES: usize = BYTES_PER_SECOND / 2;
/// Maximum wait for the extra `0.5 s` post-wake speech window before rejecting an uncertain speaker.
pub const EXTRA_VOICE_CHECK_TIMEOUT: Duration = Duration::from_millis(800);
/// Maximum wait for the KWS worker to emit `RDY0` after spawn.
pub const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// Interval to confirm the pinned PipeWire source still exists while streaming.
pub const SOURCE_CHECK_INTERVAL: Duration = Duration::from_millis(500);
/// Retry wait while paused waiting for the pinned source or worker to come back.
pub const SOURCE_RETRY_INTERVAL: Duration = Duration::from_millis(500);
/// Maximum silence from a listed microphone before treating the stream as stalled and reopening it.
pub const AUDIO_STALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum time a single PCM write into the KWS worker may block before declaring a worker stall.
pub const WORKER_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Upper bound on exponential backoff between consecutive KWS worker stall/crash restarts.
pub const MAX_WORKER_RETRY_INTERVAL: Duration = Duration::from_secs(30);
/// Minimum healthy streaming duration before consecutive worker failure backoff resets to base.
pub const WORKER_HEALTHY_RESET: Duration = Duration::from_secs(10);

/// Default keyword spotter score and threshold for `zh-en-3M` (mailgoogle final es_zh, max_paths=6).
pub const KWS_KEYWORDS_SCORE: &str = "1.5";
pub const KWS_KEYWORDS_THRESHOLD: &str = "0.15";

const WAKE_WORD_WORKER_PY: &str = include_str!("wake_word.py");
const WAKE_WORD_KEYWORDS_TXT: &str = include_str!("wake_word_keywords.txt");

/// Immutable Hugging Face commit hosting the exact 4 `zh-en-3M` files (byte-for-byte SHA-256
/// identical to the official `k2-fsa/sherpa-onnx` release `kws-models` archive, 5.4 MB total).
pub const KWS_ZH_EN_3M_BASE_URL: &str = "https://huggingface.co/mwalikokelvo/sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20/resolve/c2bcb01bdac46ff111a9302205e5a2f8f337c9f5/kevo-wake-model";

/// Pinned `sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20` (Apache-2.0) extracted model files.
pub struct KwsModelFile {
    pub name: &'static str,
    pub remote_name: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
}

impl KwsModelFile {
    pub fn file_spec(&self) -> crate::voice::catalog::FileSpec {
        self.file_spec_from(KWS_ZH_EN_3M_BASE_URL)
    }

    pub fn file_spec_from(&self, base_url: &str) -> crate::voice::catalog::FileSpec {
        crate::voice::catalog::FileSpec {
            file_name: self.name.to_owned(),
            url: format!("{base_url}/{}", self.remote_name),
            sha256: self.sha256.to_owned(),
            size_bytes: self.size_bytes,
        }
    }
}

/// Combined byte size of the 4 pinned `zh-en-3M` files (5.45 MB).
pub const KWS_ZH_EN_3M_TOTAL_BYTES: u64 = 4_599_656 + 759_829 + 86_629 + 1_928;

pub const KWS_ZH_EN_3M_FILES: &[KwsModelFile] = &[
    KwsModelFile {
        name: "encoder.int8.onnx",
        remote_name: "encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
        size_bytes: 4_599_656,
        sha256: "408bbd740838c42d5bf6d1c5b80b3c88b616c7860b92d980328b5b068c76ae48",
    },
    KwsModelFile {
        name: "decoder.onnx",
        remote_name: "decoder-epoch-13-avg-2-chunk-16-left-64.onnx",
        size_bytes: 759_829,
        sha256: "63a22dd60f40fff082ac3e09afa507f6787da36df76ded2fbe145fa233e22c21",
    },
    KwsModelFile {
        name: "joiner.int8.onnx",
        remote_name: "joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
        size_bytes: 86_629,
        sha256: "190d4067b4cc20b72a42a1916e69d92052000fb7051a427ebb1bc72a69207dc1",
    },
    KwsModelFile {
        name: "tokens.txt",
        remote_name: "tokens.txt",
        size_bytes: 1_928,
        sha256: "2d3f32311f9b692b964da3c90e830258d3e78e013cb0c992dbfb15cd5a1a71b0",
    },
];

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Plain pause reasons shown in Settings while "Hey phone" is turned on but cannot listen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakePauseReason {
    VoiceNotRecorded,
    NoAgent,
    ModelDownloading,
    ModelMissing,
    NoMicrophone,
    PinnedMicrophoneLost,
    WorkerUnavailable,
}

impl WakePauseReason {
    pub const fn message(self) -> &'static str {
        match self {
            Self::VoiceNotRecorded => {
                "Record your voice in Settings → Voice to use \"Hey phone\"."
            }
            Self::NoAgent => "Create an Assistant to use \"Hey phone\".",
            Self::ModelDownloading => "Downloading wake-word model…",
            Self::ModelMissing => "Wake-word model is not installed yet.",
            Self::NoMicrophone => "No microphone found for \"Hey phone\".",
            Self::PinnedMicrophoneLost => {
                "Paused: the microphone used for \"Hey phone\" disconnected. Waiting for it to return, or turn \"Hey phone\" off and on to use another."
            }
            Self::WorkerUnavailable => "Paused: wake-word listener could not start.",
        }
    }
}

/// Result of waiting for `"Hey phone"` + verified owner voice.
pub enum WakeOutcome {
    Woke {
        recorder: Box<dyn AsyncRead + Send + Unpin>,
        /// Raw wake-word PCM (`<= 2 s`) kept strictly in memory so the whole-sentence voice check
        /// verifies `"Hey phone"` plus the spoken request while STT sees only the request words.
        trigger_pcm: Vec<u8>,
        /// Any post-wake speech buffered in memory during voice verification, to prepend before
        /// live dictation so no spoken words are lost.
        pre_roll: Vec<u8>,
        /// Milliseconds from `HRD0` arrival to owner-voice acceptance.
        wake_to_verified_ms: u64,
        /// True when the wake phrase alone was too short (`NotSure`) and up to 0.5 s of following
        /// speech was verified in memory before opening dictation.
        used_follow_up: bool,
    },
    Stopped,
}

/// Prepends an in-memory PCM prefix ahead of a live `AsyncRead` stream without copying on each read.
pub struct PreRollAudio<S> {
    prefix: Cursor<Vec<u8>>,
    live: S,
}

impl<S> PreRollAudio<S> {
    pub fn new(pre_roll: Vec<u8>, live: S) -> Self {
        Self {
            prefix: Cursor::new(pre_roll),
            live,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PreRollAudio<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let remaining = self.prefix.get_ref().len() - (self.prefix.position() as usize);
        if remaining > 0 {
            let max = buf.remaining().min(remaining);
            let mut slice = vec![0u8; max];
            let read = Read::read(&mut self.prefix, &mut slice).unwrap_or(0);
            buf.put_slice(&slice[..read]);
            return std::task::Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.live).poll_read(cx, buf)
    }
}

/// Reads the 4-byte `RDY0` ready frame from a KWS worker's stdout.
pub async fn read_ready_frame<R: AsyncRead + Unpin + ?Sized>(
    stdout: &mut R,
) -> std::io::Result<()> {
    let mut magic = [0u8; 4];
    stdout.read_exact(&mut magic).await?;
    if magic != READY_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unexpected wake-word ready header",
        ));
    }
    Ok(())
}

/// One decoded `HRD0` wake trigger from the KWS worker (numbers + raw PCM, zero text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeardTrigger {
    /// 1-based spelling line index in `wake_word_keywords.txt` (`0` if unavailable).
    pub variant_id: u16,
    /// Number of matched KWS tokens reported by `sherpa-onnx`.
    pub token_count: u16,
    /// Duration of the matched wake phrase estimated from KWS timestamps, in milliseconds.
    pub word_ms: u32,
    /// Rolling raw 16 kHz mono s16le PCM (`<= 2.0 s`) ending at the wake trigger.
    pub pcm: Vec<u8>,
}

/// Cancel-safe streaming parser for `HRD0` + `<u16 variant_id, u16 token_count, u32 word_ms, u32 len>` + `<len bytes>`.
/// Preserves partial reads across `tokio::select!` cancellations without losing bytes.
pub struct HeardFrameBuffer {
    buf: Vec<u8>,
}

impl Default for HeardFrameBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl HeardFrameBuffer {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(HEARD_HEADER_BYTES + 4096),
        }
    }

    fn try_parse(&mut self) -> std::io::Result<Option<HeardTrigger>> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        if self.buf[..4] != HEARD_FRAME {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unexpected wake-word trigger header",
            ));
        }
        if self.buf.len() < HEARD_HEADER_BYTES {
            return Ok(None);
        }
        let variant_id = u16::from_le_bytes([self.buf[4], self.buf[5]]);
        let token_count = u16::from_le_bytes([self.buf[6], self.buf[7]]);
        let word_ms = u32::from_le_bytes([self.buf[8], self.buf[9], self.buf[10], self.buf[11]]);
        let len =
            u32::from_le_bytes([self.buf[12], self.buf[13], self.buf[14], self.buf[15]]) as usize;
        if len == 0 || len > MAX_TRIGGER_PCM_BYTES || !len.is_multiple_of(2) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "wake-word trigger length out of range",
            ));
        }
        let total = HEARD_HEADER_BYTES + len;
        if self.buf.len() < total {
            return Ok(None);
        }
        let pcm = self.buf[HEARD_HEADER_BYTES..total].to_vec();
        self.buf.drain(..total);
        Ok(Some(HeardTrigger {
            variant_id,
            token_count,
            word_ms,
            pcm,
        }))
    }

    /// Reads the next complete trigger frame from `stdout`.
    /// Cancel-safe: if dropped while waiting on `stdout.read`, previously buffered bytes stay intact.
    pub async fn read_next<R: AsyncRead + Unpin + ?Sized>(
        &mut self,
        stdout: &mut R,
    ) -> std::io::Result<Option<HeardTrigger>> {
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(trigger) = self.try_parse()? {
                return Ok(Some(trigger));
            }
            let read = stdout.read(&mut tmp).await?;
            if read == 0 {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "truncated wake-word trigger frame",
                ));
            }
            self.buf.extend_from_slice(&tmp[..read]);
        }
    }
}

/// Reads one `HRD0` trigger frame from a KWS worker's stdout.
/// Returns `Ok(None)` on clean EOF.
pub async fn read_heard_frame<R: AsyncRead + Unpin + ?Sized>(
    stdout: &mut R,
) -> std::io::Result<Option<HeardTrigger>> {
    HeardFrameBuffer::new().read_next(stdout).await
}

/// Bidirectional stream interface to a running KWS worker process.
pub trait KwsPipe: Send {
    fn stdin_writer(&mut self) -> Option<&mut (dyn AsyncWrite + Send + Unpin)>;
    fn stdout_reader(&mut self) -> &mut (dyn AsyncRead + Send + Unpin);
    /// Borrows stdin and stdout simultaneously so audio writes can drain stdout concurrently
    /// without deadlocking on a full pipe.
    fn split(
        &mut self,
    ) -> (
        Option<&mut (dyn AsyncWrite + Send + Unpin)>,
        &mut (dyn AsyncRead + Send + Unpin),
    );
    /// Closes worker stdin (EOF) so the worker terminates cleanly.
    fn close_stdin(&mut self);
}

/// Out-of-process Python/sherpa-onnx KWS worker driven over stdin/stdout pipes.
pub struct ProcessKwsPipe {
    stdin: Option<tokio::process::ChildStdin>,
    stdout: tokio::process::ChildStdout,
    _child: tokio::process::Child,
}

impl ProcessKwsPipe {
    pub fn spawn(
        python: &Path,
        model_dir: &Path,
        runtime_dir: &Path,
        keywords_file: &Path,
    ) -> std::io::Result<Self> {
        let mut child = crate::process_spawn::async_command(python)
            .env_clear()
            .env("OPENBLAS_NUM_THREADS", "1")
            .env("OMP_NUM_THREADS", "1")
            .env("LD_LIBRARY_PATH", runtime_dir.join("sherpa_onnx/lib"))
            .args(["-I", "-S", "-B", "-c", WAKE_WORD_WORKER_PY])
            .arg(model_dir)
            .arg(runtime_dir)
            .arg(keywords_file)
            .arg(KWS_KEYWORDS_SCORE)
            .arg(KWS_KEYWORDS_THRESHOLD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        let stdout = child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        Ok(Self {
            stdin: Some(stdin),
            stdout,
            _child: child,
        })
    }
}

impl KwsPipe for ProcessKwsPipe {
    fn stdin_writer(&mut self) -> Option<&mut (dyn AsyncWrite + Send + Unpin)> {
        self.stdin
            .as_mut()
            .map(|writer| writer as &mut (dyn AsyncWrite + Send + Unpin))
    }

    fn stdout_reader(&mut self) -> &mut (dyn AsyncRead + Send + Unpin) {
        &mut self.stdout
    }

    fn split(
        &mut self,
    ) -> (
        Option<&mut (dyn AsyncWrite + Send + Unpin)>,
        &mut (dyn AsyncRead + Send + Unpin),
    ) {
        let stdin = self
            .stdin
            .as_mut()
            .map(|writer| writer as &mut (dyn AsyncWrite + Send + Unpin));
        (stdin, &mut self.stdout)
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }
}

/// On-disk location of the local `zh-en-3M` wake-word model files and keywords file.
#[derive(Debug, Clone)]
pub struct KwsModelPaths {
    pub python: PathBuf,
    pub runtime_dir: PathBuf,
    pub model_dir: PathBuf,
    pub keywords_file: PathBuf,
}

impl KwsModelPaths {
    /// Resolves the wake-word directory under `<state_root>/dictation/wake-word` (or
    /// `CHARIOX_WAKE_WORD_DIR` when explicitly staged for testing). Returns `None` until the
    /// phone speech runtime and all 4 pinned `zh-en-3M` model files match their expected sizes.
    pub fn discover(state_root: &Path) -> Option<Self> {
        let runtime_dir = crate::dictation::phone_runtime(state_root)?;
        let python = runtime_dir
            .parent()
            .map(|dir| dir.join("bin/python3"))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("/usr/bin/python3"));
        let custom_dir = std::env::var_os("CHARIOX_WAKE_WORD_DIR").map(PathBuf::from);
        let model_dir = custom_dir
            .clone()
            .unwrap_or_else(|| state_root.join("dictation/wake-word"));
        let ready = KWS_ZH_EN_3M_FILES.iter().all(|file| {
            std::fs::metadata(model_dir.join(file.name))
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size_bytes)
        });
        if !ready {
            return None;
        }
        let keywords_file = model_dir.join("keywords.txt");
        let needs_keywords = if custom_dir.is_some() {
            !keywords_file.is_file()
        } else {
            std::fs::read_to_string(&keywords_file).ok().as_deref() != Some(WAKE_WORD_KEYWORDS_TXT)
        };
        if needs_keywords {
            let _ = std::fs::write(&keywords_file, WAKE_WORD_KEYWORDS_TXT);
        }
        keywords_file.is_file().then_some(Self {
            python,
            runtime_dir,
            model_dir,
            keywords_file,
        })
    }

    /// Downloads any missing pinned `zh-en-3M` files (5.4 MB total) into `<state_root>/dictation/wake-word`
    /// using atomic `.part` writes and strict SHA-256 verification.
    pub fn install_missing(state_root: &Path) -> Result<Self, String> {
        let downloaded = std::sync::atomic::AtomicU64::new(0);
        Self::install_missing_with_progress(state_root, &downloaded)
    }

    /// Same as [`Self::install_missing`], reporting cumulative bytes into `downloaded`.
    pub fn install_missing_with_progress(
        state_root: &Path,
        downloaded: &std::sync::atomic::AtomicU64,
    ) -> Result<Self, String> {
        Self::install_missing_from_base(state_root, KWS_ZH_EN_3M_BASE_URL, downloaded)
    }

    /// Downloads missing `zh-en-3M` files from an explicit base URL (used by unit tests with a local server).
    pub fn install_missing_from_base(
        state_root: &Path,
        base_url: &str,
        downloaded: &std::sync::atomic::AtomicU64,
    ) -> Result<Self, String> {
        let model_dir = std::env::var_os("CHARIOX_WAKE_WORD_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| state_root.join("dictation/wake-word"));
        std::fs::create_dir_all(&model_dir)
            .map_err(|error| format!("create wake-word directory failed: {error}"))?;
        let mut base = downloaded.load(std::sync::atomic::Ordering::Relaxed);
        for file in KWS_ZH_EN_3M_FILES {
            let dest = model_dir.join(file.name);
            let present = std::fs::metadata(&dest)
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size_bytes);
            if present {
                base = base.saturating_add(file.size_bytes);
                downloaded.store(base, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
            let spec = file.file_spec_from(base_url);
            crate::voice::download::download_file(&spec, &dest, downloaded, base)?;
            base = base.saturating_add(file.size_bytes);
            downloaded.store(base, std::sync::atomic::Ordering::Relaxed);
        }
        Self::discover(state_root)
            .ok_or_else(|| "wake-word model files or speech runtime missing after download".into())
    }
}

/// PipeWire microphone discovery and strictly-pinned capture boundary.
pub trait WakeSourceMonitor: Send + Sync {
    /// Current default PipeWire `Audio/Source` `node.name` used ONLY when pinning initially.
    fn default_source(&self) -> BoxFuture<'_, Option<String>>;
    /// Whether `node_name` is currently present as an `Audio/Source`.
    fn source_present<'a>(&'a self, node_name: &'a str) -> BoxFuture<'a, bool>;
    /// Opens a raw 16 kHz mono s16le capture stream pinned strictly to `target_node_name`.
    fn open_pinned_recorder(
        &self,
        target_node_name: &str,
    ) -> std::io::Result<Box<dyn AsyncRead + Send + Unpin>>;
}

/// Factory for launching a KWS worker pipe.
pub trait KwsWorkerFactory: Send + Sync {
    fn start(&self) -> BoxFuture<'_, std::io::Result<Box<dyn KwsPipe>>>;
}

pub struct ProcessKwsWorkerFactory {
    paths: KwsModelPaths,
}

impl ProcessKwsWorkerFactory {
    pub fn new(paths: KwsModelPaths) -> Self {
        Self { paths }
    }
}

impl KwsWorkerFactory for ProcessKwsWorkerFactory {
    fn start(&self) -> BoxFuture<'_, std::io::Result<Box<dyn KwsPipe>>> {
        let paths = self.paths.clone();
        Box::pin(async move {
            let pipe = ProcessKwsPipe::spawn(
                &paths.python,
                &paths.model_dir,
                &paths.runtime_dir,
                &paths.keywords_file,
            )?;
            Ok(Box::new(pipe) as Box<dyn KwsPipe>)
        })
    }
}

/// Numeric voice-check metrics collected during the wake-word owner-voice gate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct VoiceGateMetrics {
    pub pass1: Option<VoiceCheckMetrics>,
    pub pass2: Option<VoiceCheckMetrics>,
}

/// Outcome of the in-memory owner-voice gate right after `HRD0`.
#[derive(Debug, PartialEq)]
pub enum VoiceGateOutcome {
    Accepted {
        trigger_pcm: Vec<u8>,
        pre_roll: Vec<u8>,
        used_follow_up: bool,
        metrics: VoiceGateMetrics,
    },
    Rejected {
        used_follow_up: bool,
        metrics: VoiceGateMetrics,
    },
}

/// Numeric-only structured log record emitted for every wake-word opening and refusal.
/// Contains zero spoken words, zero transcripts, and zero audio samples.
/// Note: `sherpa-onnx` `KeywordResult` exposes matched keyword/tokens/timestamps without a
/// per-hit scalar score, so `kws_score` records the configured keyword boost alongside
/// `kws_threshold`, `kws_variant`, and `kws_tokens`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WakeDecisionLog {
    pub accepted: bool,
    pub locked: bool,
    pub kws_variant: u16,
    pub kws_tokens: u16,
    pub kws_score: f32,
    pub kws_threshold: f32,
    pub voice_cosine: Option<f32>,
    pub voice_score: Option<f32>,
    pub voice_pass2_cosine: Option<f32>,
    pub voice_pass2_score: Option<f32>,
    pub voice_fits_from: Option<f32>,
    pub voice_another_below: Option<f32>,
    pub trigger_dbfs: f32,
    pub word_ms: u32,
    pub trigger_ms: u64,
    pub spoken_ms: Option<u64>,
    pub pass2_spoken_ms: Option<u64>,
    pub used_follow_up: bool,
    pub wake_to_verified_ms: u64,
}

fn round_dp(value: f32, factor: f64) -> f64 {
    (f64::from(value) * factor).round() / factor
}

/// Computes the RMS loudness in dBFS of raw 16 kHz mono s16le PCM, floored at `-96.0 dBFS`.
pub fn pcm_rms_dbfs(pcm: &[u8]) -> f32 {
    let chunks = pcm.as_chunks::<2>().0;
    if chunks.is_empty() {
        return -96.0;
    }
    let sum_sq: f64 = chunks
        .iter()
        .map(|pair| {
            let s = f64::from(i16::from_le_bytes(*pair)) / 32768.0;
            s * s
        })
        .sum();
    let mean_sq = sum_sq / (chunks.len() as f64);
    if mean_sq <= 1e-18 {
        return -96.0;
    }
    (10.0 * mean_sq.log10() as f32).max(-96.0)
}

struct TriggerSummary {
    variant_id: u16,
    token_count: u16,
    word_ms: u32,
    dbfs: f32,
    ms: u64,
}

impl TriggerSummary {
    fn from_trigger(trigger: &HeardTrigger) -> Self {
        Self {
            variant_id: trigger.variant_id,
            token_count: trigger.token_count,
            word_ms: trigger.word_ms,
            dbfs: pcm_rms_dbfs(&trigger.pcm),
            ms: (trigger.pcm.len() as u64).saturating_mul(1000) / (BYTES_PER_SECOND as u64),
        }
    }
}

impl WakeDecisionLog {
    fn from_gate(
        accepted: bool,
        locked: bool,
        trigger: &TriggerSummary,
        used_follow_up: bool,
        wake_to_verified_ms: u64,
        metrics: VoiceGateMetrics,
    ) -> Self {
        let thresholds = metrics.pass1.or(metrics.pass2);
        Self {
            accepted,
            locked,
            kws_variant: trigger.variant_id,
            kws_tokens: trigger.token_count,
            kws_score: KWS_KEYWORDS_SCORE.parse::<f32>().unwrap_or(1.5),
            kws_threshold: KWS_KEYWORDS_THRESHOLD.parse::<f32>().unwrap_or(0.15),
            voice_cosine: metrics.pass1.and_then(|m| m.cosine),
            voice_score: metrics.pass1.and_then(|m| m.score),
            voice_pass2_cosine: metrics.pass2.and_then(|m| m.cosine),
            voice_pass2_score: metrics.pass2.and_then(|m| m.score),
            voice_fits_from: thresholds.map(|m| m.fits_from),
            voice_another_below: thresholds.map(|m| m.another_below),
            trigger_dbfs: trigger.dbfs,
            word_ms: trigger.word_ms,
            trigger_ms: trigger.ms,
            spoken_ms: metrics.pass1.map(|m| m.spoken_ms),
            pass2_spoken_ms: metrics.pass2.map(|m| m.spoken_ms),
            used_follow_up,
            wake_to_verified_ms,
        }
    }

    /// Serializes strictly numeric / boolean fields for structured `voice.wake_word` logging.
    pub fn to_log_fields(&self) -> serde_json::Value {
        serde_json::json!({
            "outcome": if self.accepted { "accepted" } else { "rejected" },
            "locked": self.locked,
            "kws_variant": self.kws_variant,
            "kws_tokens": self.kws_tokens,
            "kws_score": round_dp(self.kws_score, 100.0),
            "kws_threshold": round_dp(self.kws_threshold, 100.0),
            "voice_cosine": self.voice_cosine.map(|v| round_dp(v, 10_000.0)),
            "voice_score": self.voice_score.map(|v| round_dp(v, 100.0)),
            "voice_pass2_cosine": self.voice_pass2_cosine.map(|v| round_dp(v, 10_000.0)),
            "voice_pass2_score": self.voice_pass2_score.map(|v| round_dp(v, 100.0)),
            "voice_fits_from": self.voice_fits_from.map(|v| round_dp(v, 100.0)),
            "voice_another_below": self.voice_another_below.map(|v| round_dp(v, 100.0)),
            "trigger_dbfs": round_dp(self.trigger_dbfs, 10.0),
            "word_ms": self.word_ms,
            "trigger_ms": self.trigger_ms,
            "spoken_ms": self.spoken_ms,
            "pass2_spoken_ms": self.pass2_spoken_ms,
            "used_follow_up": self.used_follow_up,
            "wake_to_verified_ms": self.wake_to_verified_ms,
        })
    }
}

/// Writes one structured numeric-only `voice.wake_word` log line for an accepted or rejected wake.
pub fn emit_wake_decision_log(decision: &WakeDecisionLog) {
    let message = if decision.accepted {
        "owner voice verified after wake word"
    } else {
        "owner voice rejected after wake word"
    };
    crate::logging::info_with_fields("voice.wake_word", message, decision.to_log_fields());
}

/// Prepends the wake-word trigger audio strictly in memory before running the whole-sentence
/// `MICROPHONE` (`z >= 3.0`) owner-voice check, so short one-breath requests (`"Hey phone, ..."`)
/// are verified on the full utterance while speech-to-text transcribes only the request words.
pub struct PrefixedVoiceCheck {
    prefix: Zeroizing<Vec<u8>>,
    inner: Arc<dyn CallerVoiceCheck>,
}

impl PrefixedVoiceCheck {
    pub fn new(prefix: Vec<u8>, inner: Arc<dyn CallerVoiceCheck>) -> Self {
        Self {
            prefix: Zeroizing::new(prefix),
            inner,
        }
    }
}

impl CallerVoiceCheck for PrefixedVoiceCheck {
    fn prepare(&self) {
        self.inner.prepare();
    }

    fn compare(
        &self,
        speech: Vec<u8>,
    ) -> crate::calls::agent_loop::CallFuture<'static, VoiceMatch> {
        let mut combined = Zeroizing::new(Vec::with_capacity(self.prefix.len() + speech.len()));
        combined.extend_from_slice(&self.prefix);
        combined.extend_from_slice(&speech);
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { inner.compare(std::mem::take(&mut *combined)).await })
    }

    fn compare_detailed(
        &self,
        speech: Vec<u8>,
    ) -> crate::calls::agent_loop::CallFuture<'static, VoiceCheckDetailed> {
        let mut combined = Zeroizing::new(Vec::with_capacity(self.prefix.len() + speech.len()));
        combined.extend_from_slice(&self.prefix);
        combined.extend_from_slice(&speech);
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { inner.compare_detailed(std::mem::take(&mut *combined)).await })
    }
}

/// Plain spoken notice when locked-phone dictation fails (for example offline or speech service
/// failure), matching the lock-screen copy in the owner's language.
pub fn failed_listen_spoken_for_language(language: &str) -> &'static str {
    match language
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "es" => "No he podido oírlo ahora mismo. Inténtalo de nuevo.",
        "de" => "Ich konnte das gerade nicht verstehen. Versuch es noch einmal.",
        "fr" => "Je n'ai pas pu l'entendre pour le moment. Réessaie.",
        "it" => "Non sono riuscito a sentirlo adesso. Riprova.",
        "pt" => "Não consegui ouvir agora. Tenta outra vez.",
        "fi" => "En saanut siitä juuri nyt selvää. Yritä uudelleen.",
        _ => "Could not hear that right now. Try again.",
    }
}

/// Plain spoken refusal when the whole-sentence voice check rejects a wake-triggered request,
/// matching the lock-screen copy so the person hears why nothing was sent instead of silence.
pub fn refused_voice_spoken_for_language(language: &str) -> &'static str {
    match language
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "es" => "No sonó como tu voz. Inténtalo de nuevo o desbloquea.",
        "de" => "Das klang nicht nach deiner Stimme. Versuch es noch einmal oder entsperre.",
        "fr" => "Cela ne ressemblait pas à ta voix. Réessaie ou déverrouille.",
        "it" => "Non sembrava la tua voce. Riprova o sblocca.",
        "pt" => "Não pareceu a tua voz. Tenta outra vez ou desbloqueia.",
        _ => "That did not sound like you. Try again, or unlock.",
    }
}

/// Verifies that the wake word (and, only when the wake phrase returns `NotSure`, up to
/// `extra_bytes` of immediately following speech) belongs to the owner — strictly in memory.
/// Zero audio leaves the phone unless this returns `VoiceGateOutcome::Accepted`.
pub async fn verify_wake_owner_voice(
    trigger_pcm: Vec<u8>,
    recorder: &mut (dyn AsyncRead + Send + Unpin),
    owner_voice: &Arc<dyn CallerVoiceCheck>,
    extra_bytes: usize,
    extra_timeout: Duration,
) -> VoiceGateOutcome {
    let mut trigger_pcm = Zeroizing::new(trigger_pcm);
    let pass1 = match owner_voice.compare_detailed(trigger_pcm.to_vec()).await {
        Ok(detail) => detail,
        Err(_) => {
            return VoiceGateOutcome::Rejected {
                used_follow_up: false,
                metrics: VoiceGateMetrics::default(),
            };
        }
    };
    let mut metrics = VoiceGateMetrics {
        pass1: pass1.metrics,
        pass2: None,
    };
    match pass1.verdict {
        VoiceMatch::Fits => {
            return VoiceGateOutcome::Accepted {
                trigger_pcm: std::mem::take(&mut *trigger_pcm),
                pre_roll: Vec::new(),
                used_follow_up: false,
                metrics,
            };
        }
        VoiceMatch::AnotherVoice => {
            return VoiceGateOutcome::Rejected {
                used_follow_up: false,
                metrics,
            };
        }
        VoiceMatch::NotSure => {}
    }

    if extra_bytes == 0 {
        return VoiceGateOutcome::Rejected {
            used_follow_up: false,
            metrics,
        };
    }

    // Wake phrase alone was too short (`NotSure`): gather up to `extra_bytes` of following
    // speech strictly in memory, then verify combined `[trigger_pcm, follow_up]`.
    let mut follow_up = Zeroizing::new(Vec::with_capacity(extra_bytes));
    let mut chunk = [0u8; VAD_FRAME_BYTES];
    let deadline = tokio::time::Instant::now() + extra_timeout;
    while follow_up.len() < extra_bytes {
        let want = (extra_bytes - follow_up.len()).min(chunk.len());
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, recorder.read(&mut chunk[..want])).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
            Ok(Ok(read)) => follow_up.extend_from_slice(&chunk[..read]),
        }
    }
    if follow_up.is_empty() {
        return VoiceGateOutcome::Rejected {
            used_follow_up: true,
            metrics,
        };
    }

    let mut combined = Zeroizing::new(Vec::with_capacity(trigger_pcm.len() + follow_up.len()));
    combined.extend_from_slice(&trigger_pcm);
    combined.extend_from_slice(&follow_up);
    match owner_voice.compare_detailed(combined.to_vec()).await {
        Ok(pass2) => {
            metrics.pass2 = pass2.metrics;
            match pass2.verdict {
                VoiceMatch::Fits => VoiceGateOutcome::Accepted {
                    trigger_pcm: std::mem::take(&mut *trigger_pcm),
                    pre_roll: std::mem::take(&mut *follow_up),
                    used_follow_up: true,
                    metrics,
                },
                VoiceMatch::AnotherVoice | VoiceMatch::NotSure => VoiceGateOutcome::Rejected {
                    used_follow_up: true,
                    metrics,
                },
            }
        }
        Err(_) => VoiceGateOutcome::Rejected {
            used_follow_up: true,
            metrics,
        },
    }
}

/// Timing knobs for `wait_for_wake` so unit tests run deterministically without sleeping seconds.
#[derive(Debug, Clone, Copy)]
pub struct WakeTimings {
    pub ready_timeout: Duration,
    pub source_check_interval: Duration,
    pub source_retry_interval: Duration,
    pub audio_stall_timeout: Duration,
    pub worker_write_timeout: Duration,
    pub max_worker_retry_interval: Duration,
    pub worker_healthy_reset: Duration,
    pub extra_voice_bytes: usize,
    pub extra_voice_timeout: Duration,
}

impl Default for WakeTimings {
    fn default() -> Self {
        Self {
            ready_timeout: READY_TIMEOUT,
            source_check_interval: SOURCE_CHECK_INTERVAL,
            source_retry_interval: SOURCE_RETRY_INTERVAL,
            audio_stall_timeout: AUDIO_STALL_TIMEOUT,
            worker_write_timeout: WORKER_WRITE_TIMEOUT,
            max_worker_retry_interval: MAX_WORKER_RETRY_INTERVAL,
            worker_healthy_reset: WORKER_HEALTHY_RESET,
            extra_voice_bytes: EXTRA_VOICE_CHECK_BYTES,
            extra_voice_timeout: EXTRA_VOICE_CHECK_TIMEOUT,
        }
    }
}

/// Computes bounded exponential backoff for repeated KWS worker failures/stalls so a broken
/// worker does not respawn every 2.5 s and drain phone battery.
pub fn worker_retry_delay(base: Duration, max: Duration, consecutive_failures: u32) -> Duration {
    if consecutive_failures <= 1 {
        return base.min(max);
    }
    let shift = consecutive_failures.saturating_sub(1).min(16);
    let factor = 1u32 << shift;
    base.saturating_mul(factor).min(max)
}

enum WorkerWriteOutcome {
    Written,
    Heard(HeardTrigger),
    Stalled,
    Closed,
}

/// Writes `pcm` into the KWS worker's stdin within `timeout` while concurrently draining `stdout`
/// so a full stdout buffer never deadlocks a write and a hung worker is detected cleanly.
async fn write_to_worker_draining_stdout(
    worker: &mut dyn KwsPipe,
    heard_buf: &mut HeardFrameBuffer,
    pcm: &[u8],
    timeout: Duration,
) -> WorkerWriteOutcome {
    let (Some(stdin), stdout) = worker.split() else {
        return WorkerWriteOutcome::Closed;
    };
    let deadline = tokio::time::Instant::now() + timeout;
    let mut written = 0usize;
    while written < pcm.len() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return WorkerWriteOutcome::Stalled;
        }
        enum WriteStep {
            Write(std::io::Result<usize>),
            Heard(std::io::Result<Option<HeardTrigger>>),
            TimedOut,
        }
        let step = tokio::select! {
            biased;
            heard = heard_buf.read_next(stdout) => WriteStep::Heard(heard),
            res = stdin.write(&pcm[written..]) => WriteStep::Write(res),
            () = tokio::time::sleep(remaining) => WriteStep::TimedOut,
        };
        match step {
            WriteStep::Heard(Ok(Some(trigger))) => return WorkerWriteOutcome::Heard(trigger),
            WriteStep::Heard(Ok(None)) | WriteStep::Heard(Err(_)) => {
                return WorkerWriteOutcome::Closed;
            }
            WriteStep::Write(Ok(0)) | WriteStep::Write(Err(_)) => {
                return WorkerWriteOutcome::Closed;
            }
            WriteStep::Write(Ok(n)) => {
                written += n;
            }
            WriteStep::TimedOut => return WorkerWriteOutcome::Stalled,
        }
    }
    WorkerWriteOutcome::Written
}

/// Runs the pinned wake-word loop until either `"Hey phone"` + owner voice both pass (returning
/// the live pinned recorder + any in-memory pre-roll) or the caller cancels this future.
///
/// Strict non-fallback invariant:
/// Once `pinned_source` is `Some(name)`, this loop ONLY ever opens `name`. If `name` vanishes
/// or its recorder ends, the worker stdin is closed immediately, `PinnedMicrophoneLost` is
/// reported, and the loop waits exclusively for `name` to reappear.
pub async fn wait_for_wake(
    pinned_source: &mut Option<String>,
    monitor: &dyn WakeSourceMonitor,
    worker_factory: &dyn KwsWorkerFactory,
    owner_voice: Arc<dyn CallerVoiceCheck>,
    timings: WakeTimings,
    is_locked: impl Fn() -> bool,
    on_status: impl Fn(Option<String>),
) -> WakeOutcome {
    let mut consecutive_worker_failures: u32 = 0;
    loop {
        let target = match pinned_source.as_deref() {
            Some(existing) => existing.to_owned(),
            None => match monitor.default_source().await {
                Some(source) => {
                    *pinned_source = Some(source.clone());
                    source
                }
                None => {
                    on_status(Some(WakePauseReason::NoMicrophone.message().to_owned()));
                    tokio::time::sleep(timings.source_retry_interval).await;
                    continue;
                }
            },
        };

        if !monitor.source_present(&target).await {
            on_status(Some(
                WakePauseReason::PinnedMicrophoneLost.message().to_owned(),
            ));
            tokio::time::sleep(timings.source_retry_interval).await;
            continue;
        }

        let mut recorder = match monitor.open_pinned_recorder(&target) {
            Ok(recorder) => recorder,
            Err(_) => {
                on_status(Some(
                    WakePauseReason::PinnedMicrophoneLost.message().to_owned(),
                ));
                tokio::time::sleep(timings.source_retry_interval).await;
                continue;
            }
        };

        let mut worker = match worker_factory.start().await {
            Ok(worker) => worker,
            Err(_) => {
                drop(recorder);
                consecutive_worker_failures = consecutive_worker_failures.saturating_add(1);
                on_status(Some(
                    WakePauseReason::WorkerUnavailable.message().to_owned(),
                ));
                let delay = worker_retry_delay(
                    timings.source_retry_interval,
                    timings.max_worker_retry_interval,
                    consecutive_worker_failures,
                );
                tokio::time::sleep(delay).await;
                continue;
            }
        };

        let ready = tokio::time::timeout(
            timings.ready_timeout,
            read_ready_frame(worker.stdout_reader()),
        )
        .await;
        if !matches!(ready, Ok(Ok(()))) {
            worker.close_stdin();
            drop(worker);
            drop(recorder);
            consecutive_worker_failures = consecutive_worker_failures.saturating_add(1);
            on_status(Some(
                WakePauseReason::WorkerUnavailable.message().to_owned(),
            ));
            let delay = worker_retry_delay(
                timings.source_retry_interval,
                timings.max_worker_retry_interval,
                consecutive_worker_failures,
            );
            tokio::time::sleep(delay).await;
            continue;
        }

        on_status(None);

        let mut chunk = [0u8; VAD_FRAME_BYTES];
        let mut source_check = tokio::time::interval(timings.source_check_interval);
        source_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        source_check.tick().await;

        let worker_started_at = tokio::time::Instant::now();
        let mut last_audio_at = worker_started_at;
        let mut pinned_lost = false;
        let mut worker_failed = false;
        let mut heard_buf = HeardFrameBuffer::new();
        loop {
            enum Step {
                Audio(std::io::Result<usize>),
                Heard(std::io::Result<Option<HeardTrigger>>),
                CheckSource,
                AudioStalled,
            }
            let stall_deadline = last_audio_at + timings.audio_stall_timeout;
            let step = {
                let stdout = worker.stdout_reader();
                tokio::select! {
                    biased;
                    heard = heard_buf.read_next(stdout) => Step::Heard(heard),
                    _ = source_check.tick() => Step::CheckSource,
                    audio = recorder.read(&mut chunk) => Step::Audio(audio),
                    () = tokio::time::sleep_until(stall_deadline) => Step::AudioStalled,
                }
            };
            let trigger = match step {
                Step::CheckSource => {
                    if !monitor.source_present(&target).await {
                        pinned_lost = true;
                        break;
                    }
                    None
                }
                Step::AudioStalled => {
                    crate::logging::warn_with_fields(
                        "voice.wake_word",
                        "wake-word microphone stopped delivering audio; reopening pinned source",
                        serde_json::json!({
                            "source": target,
                            "stall_ms": timings.audio_stall_timeout.as_millis() as u64,
                        }),
                    );
                    pinned_lost = true;
                    break;
                }
                Step::Audio(Ok(0)) | Step::Audio(Err(_)) => {
                    pinned_lost = true;
                    break;
                }
                Step::Audio(Ok(read)) => {
                    last_audio_at = tokio::time::Instant::now();
                    match write_to_worker_draining_stdout(
                        &mut *worker,
                        &mut heard_buf,
                        &chunk[..read],
                        timings.worker_write_timeout,
                    )
                    .await
                    {
                        WorkerWriteOutcome::Written => {
                            if worker_started_at.elapsed() >= timings.worker_healthy_reset {
                                consecutive_worker_failures = 0;
                            }
                            None
                        }
                        WorkerWriteOutcome::Heard(trigger) => Some(trigger),
                        WorkerWriteOutcome::Stalled => {
                            crate::logging::warn_with_fields(
                                "voice.wake_word",
                                "wake-word worker stalled on stdin write; restarting with backoff",
                                serde_json::json!({
                                    "timeout_ms": timings.worker_write_timeout.as_millis() as u64,
                                    "consecutive_failures": consecutive_worker_failures.saturating_add(1),
                                }),
                            );
                            worker_failed = true;
                            break;
                        }
                        WorkerWriteOutcome::Closed => {
                            worker_failed = true;
                            break;
                        }
                    }
                }
                Step::Heard(Ok(None)) | Step::Heard(Err(_)) => {
                    worker_failed = true;
                    break;
                }
                Step::Heard(Ok(Some(trigger))) => Some(trigger),
            };

            if let Some(trigger) = trigger {
                let detected_at = Instant::now();
                let trigger_summary = TriggerSummary::from_trigger(&trigger);
                match verify_wake_owner_voice(
                    trigger.pcm,
                    &mut *recorder,
                    &owner_voice,
                    timings.extra_voice_bytes,
                    timings.extra_voice_timeout,
                )
                .await
                {
                    VoiceGateOutcome::Accepted {
                        trigger_pcm,
                        pre_roll,
                        used_follow_up,
                        metrics,
                    } => {
                        let wake_to_verified_ms =
                            u64::try_from(detected_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                        let decision = WakeDecisionLog::from_gate(
                            true,
                            is_locked(),
                            &trigger_summary,
                            used_follow_up,
                            wake_to_verified_ms,
                            metrics,
                        );
                        emit_wake_decision_log(&decision);
                        worker.close_stdin();
                        drop(worker);
                        return WakeOutcome::Woke {
                            recorder,
                            trigger_pcm,
                            pre_roll,
                            wake_to_verified_ms,
                            used_follow_up,
                        };
                    }
                    VoiceGateOutcome::Rejected {
                        used_follow_up,
                        metrics,
                    } => {
                        let wake_to_verified_ms =
                            u64::try_from(detected_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                        let decision = WakeDecisionLog::from_gate(
                            false,
                            is_locked(),
                            &trigger_summary,
                            used_follow_up,
                            wake_to_verified_ms,
                            metrics,
                        );
                        emit_wake_decision_log(&decision);
                        // Discarded in memory; zero audio leaves the phone.
                        last_audio_at = tokio::time::Instant::now();
                    }
                }
            }
        }

        worker.close_stdin();
        drop(worker);
        drop(recorder);
        let retry_delay = if pinned_lost {
            on_status(Some(
                WakePauseReason::PinnedMicrophoneLost.message().to_owned(),
            ));
            timings.source_retry_interval
        } else if worker_failed {
            consecutive_worker_failures = consecutive_worker_failures.saturating_add(1);
            on_status(Some(
                WakePauseReason::WorkerUnavailable.message().to_owned(),
            ));
            worker_retry_delay(
                timings.source_retry_interval,
                timings.max_worker_retry_interval,
                consecutive_worker_failures,
            )
        } else {
            timings.source_retry_interval
        };
        tokio::time::sleep(retry_delay).await;
    }
}

#[cfg(test)]
#[path = "wake_word_tests.rs"]
mod tests;
