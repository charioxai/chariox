// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! PCM streams of a cellular call on a Qualcomm q6 phone (OnePlus 6 sdm845 q6voice).
//!
//! [`super::DspCallBridge`] owns the call's audio path: the DSP pseudo-port routes, the in-call switches, the
//! microphone cut and callaudiod's mode, set once per call. This module only opens the two streams of a call whose
//! path that bridge holds, on the PCMs its [`BridgeHandle`] names:
//! - capture of what the caller says (`hw:0,5`, MultiMedia6 <- `VOICE_RECORD_RX`);
//! - interruptible playback mixed into what the caller hears (`hw:0,3`, MultiMedia4 -> `VOICE_PLAYBACK_TX`).

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::agent_loop::CallAudioSink;
use super::bridge::BridgeHandle;
use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedChildExt as _;

/// Default ALSA capture/playback period duration (20 ms = 640 B at 16 kHz mono s16le), matching
/// `VAD_FRAME_BYTES` and `PLAYBACK_FRAME_DURATION` so `arecord` does not batch default 125 ms
/// periods before delivering caller speech end or barge-in onset (within q6asm-dai >= 480 B).
pub const DEFAULT_ALSA_PERIOD_US: u32 = 20_000;
/// Default ALSA capture ring buffer duration (80 ms = 4 periods) for zero capture overruns.
pub const DEFAULT_ALSA_CAPTURE_BUFFER_US: u32 = 80_000;
/// Default ALSA playback buffer duration (240 ms = 12 periods): holds the 160 ms pre-fill lead with
/// headroom against ARM64 scheduling jitter while barge-in still halts uplink speech via `stop_playback`.
pub const DEFAULT_ALSA_PLAYBACK_BUFFER_US: u32 = 240_000;
/// Default ALSA playback start delay (120 ms = 6 periods): strictly positive and inside the 160 ms
/// `PlaybackPacer` pre-fill so `aplay` begins hardware DMA smoothly with 40 ms extra cushion.
pub const DEFAULT_ALSA_PLAYBACK_START_DELAY_US: u32 = 120_000;
/// How far ahead of its sound a player of the phone's sound service is.
const SOUND_SERVICE_LATENCY_MS: u32 = 60;
/// Maximum queued PCM writes for the dedicated `aplay` OS writer thread (~960 ms of 20 ms frames).
/// Control commands (`FinishTurn`, `StopImmediate`, `Shutdown`) bypass this cap on an unbounded
/// channel so barge-in and shutdown can never deadlock behind a wedged ALSA write.
const WRITER_QUEUE_CAPACITY: usize = 48;
/// Maximum time `FinishTurn` waits for `aplay` to finish draining its buffered tail after stdin EOF.
const DRAIN_LIMIT: Duration = Duration::from_millis(1_000);
/// Poll cadence while draining so caller barge-in interrupts `aplay` within <= 10 ms.
const DRAIN_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The streams of one call: the PCMs and format of its [`BridgeHandle`] and the ALSA tools that move the audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlsaCallConfig {
    pub capture_device: String,
    pub playback_device: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub capture_period_us: u32,
    pub capture_buffer_us: u32,
    pub playback_period_us: u32,
    pub playback_buffer_us: u32,
    pub playback_start_delay_us: u32,
    pub arecord_binary: String,
    pub aplay_binary: String,
    /// Plays as an ordinary program of the sound service (`pacat`), on whichever output counts there, instead of on
    /// `playback_device`.
    pub sound_service_player: Option<String>,
}

impl AlsaCallConfig {
    pub fn validate(&self) -> Result<(), DaemonError> {
        validate_alsa_token(&self.capture_device, "ALSA capture device")?;
        validate_alsa_token(&self.playback_device, "ALSA playback device")?;
        if self.sample_rate_hz == 0 || self.channels == 0 {
            return Err(super::refuse(
                "calls_audio_bridge_invalid_config",
                "ALSA call streams require a non-zero sample rate and channel count.",
                false,
            ));
        }
        Ok(())
    }
}

/// Capture stream yielding 16 kHz mono signed 16-bit little-endian caller PCM frames.
pub trait CallAudioCapture: Send {
    /// Reads up to `buf.len()` bytes of 16 kHz mono s16le PCM. Returns `Ok(0)` on clean EOF.
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError>;

    /// Stops capture and releases any underlying OS process or handle.
    fn stop_capture(&mut self) -> Result<(), DaemonError>;
}

/// Deterministic in-memory [`CallAudioCapture`] replaying pre-recorded 16 kHz PCM frames.
#[derive(Debug)]
pub struct SliceCallAudioCapture {
    pcm: Vec<u8>,
    offset: usize,
    stopped: bool,
    stop_count: usize,
}

impl SliceCallAudioCapture {
    pub fn new(pcm_16khz_s16le: Vec<u8>) -> Self {
        Self {
            pcm: pcm_16khz_s16le,
            offset: 0,
            stopped: false,
            stop_count: 0,
        }
    }

    pub fn stop_count(&self) -> usize {
        self.stop_count
    }
}

impl CallAudioCapture for SliceCallAudioCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        if self.stopped || self.offset >= self.pcm.len() || buf.is_empty() {
            return Ok(0);
        }
        let end = (self.offset + buf.len()).min(self.pcm.len());
        let len = end - self.offset;
        buf[..len].copy_from_slice(&self.pcm[self.offset..end]);
        self.offset = end;
        Ok(len)
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.stopped = true;
        self.stop_count += 1;
        Ok(())
    }
}

/// Opens the capture and playback streams of a call whose audio path a [`super::DspCallBridge`] holds.
#[derive(Debug, Clone)]
pub struct AlsaCallBridge {
    arecord_binary: String,
    aplay_binary: String,
    pacat_binary: String,
    capture_period_us: u32,
    capture_buffer_us: u32,
    playback_period_us: u32,
    playback_buffer_us: u32,
    playback_start_delay_us: u32,
}

impl Default for AlsaCallBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl AlsaCallBridge {
    pub fn new() -> Self {
        Self::with_binaries("arecord", "aplay")
    }

    pub fn with_binaries(arecord: impl Into<String>, aplay: impl Into<String>) -> Self {
        Self {
            arecord_binary: arecord.into(),
            aplay_binary: aplay.into(),
            pacat_binary: "pacat".to_string(),
            capture_period_us: DEFAULT_ALSA_PERIOD_US,
            capture_buffer_us: DEFAULT_ALSA_CAPTURE_BUFFER_US,
            playback_period_us: DEFAULT_ALSA_PERIOD_US,
            playback_buffer_us: DEFAULT_ALSA_PLAYBACK_BUFFER_US,
            playback_start_delay_us: DEFAULT_ALSA_PLAYBACK_START_DELAY_US,
        }
    }

    #[cfg(test)]
    pub(super) fn with_sound_service_player(mut self, pacat: impl Into<String>) -> Self {
        self.pacat_binary = pacat.into();
        self
    }

    /// The call's format with the sound going to the phone's sound service, like that of any other program.
    pub fn sound_service_streams(
        &self,
        handle: &BridgeHandle,
    ) -> Result<AlsaCallConfig, DaemonError> {
        let mut config = self.streams(handle)?;
        config.sound_service_player = Some(self.pacat_binary.clone());
        Ok(config)
    }

    pub fn streams(&self, handle: &BridgeHandle) -> Result<AlsaCallConfig, DaemonError> {
        let config = AlsaCallConfig {
            capture_device: handle.capture_source.clone(),
            playback_device: handle.playback_target.clone(),
            sample_rate_hz: handle.sample_rate_hz,
            channels: handle.channels,
            capture_period_us: self.capture_period_us,
            capture_buffer_us: self.capture_buffer_us,
            playback_period_us: self.playback_period_us,
            playback_buffer_us: self.playback_buffer_us,
            playback_start_delay_us: self.playback_start_delay_us,
            arecord_binary: self.arecord_binary.clone(),
            aplay_binary: self.aplay_binary.clone(),
            sound_service_player: None,
        };
        config.validate()?;
        Ok(config)
    }

    /// Spawns an `arecord` process capturing the caller's audio from the handle's capture PCM.
    pub fn open_capture(&self, handle: &BridgeHandle) -> Result<AlsaCallCapture, DaemonError> {
        AlsaCallCapture::spawn(&self.streams(handle)?)
    }

    /// Creates an interruptible `aplay` sink on the handle's playback PCM.
    pub fn open_sink(&self, handle: &BridgeHandle) -> Result<AlsaCallAudioSink, DaemonError> {
        Ok(AlsaCallAudioSink::new(self.streams(handle)?))
    }

    pub(super) fn arecord_binary(&self) -> &str {
        &self.arecord_binary
    }

    /// Opens a level-only reader on the cellular uplink tap (`MultiMedia5` / `VOICE_RECORD_TX`).
    pub(super) fn open_uplink_level_tap(
        &self,
        device: &str,
        sample_rate_hz: u32,
        channels: u16,
        audible_peak: u16,
    ) -> Result<UplinkLevelTap, DaemonError> {
        let config = AlsaCallConfig {
            capture_device: device.to_string(),
            playback_device: device.to_string(),
            sample_rate_hz,
            channels,
            capture_period_us: self.capture_period_us,
            capture_buffer_us: self.capture_buffer_us,
            playback_period_us: self.playback_period_us,
            playback_buffer_us: self.playback_buffer_us,
            playback_start_delay_us: self.playback_start_delay_us,
            arecord_binary: self.arecord_binary.clone(),
            aplay_binary: self.aplay_binary.clone(),
            sound_service_player: None,
        };
        config.validate()?;
        UplinkLevelTap::spawn(&config, audible_peak)
    }
}

/// Level-only background reader on `VOICE_RECORD_TX` (`MultiMedia5`); stores no PCM samples.
pub(super) struct UplinkLevelTap {
    config: AlsaCallConfig,
    audible_peak: u16,
    epoch: Instant,
    frames: Arc<AtomicU64>,
    recent_peak: Arc<std::sync::atomic::AtomicU16>,
    last_frame_ms: Arc<AtomicU64>,
    last_loud_ms: Arc<AtomicU64>,
    alive: Arc<std::sync::atomic::AtomicBool>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    logged_error: Arc<std::sync::atomic::AtomicBool>,
    player: RunningPlayer,
    reader: Mutex<Option<JoinHandle<()>>>,
}

impl UplinkLevelTap {
    fn spawn(config: &AlsaCallConfig, audible_peak: u16) -> Result<Self, DaemonError> {
        let tap = Self {
            config: config.clone(),
            audible_peak,
            epoch: Instant::now(),
            frames: Arc::new(AtomicU64::new(0)),
            recent_peak: Arc::new(std::sync::atomic::AtomicU16::new(0)),
            // 0 means no frame seen yet; timestamps are stored as `elapsed_ms + 1`.
            last_frame_ms: Arc::new(AtomicU64::new(0)),
            last_loud_ms: Arc::new(AtomicU64::new(0)),
            alive: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            logged_error: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            player: Arc::new(Mutex::new(None)),
            reader: Mutex::new(None),
        };
        let handle = tap.spawn_reader_thread()?;
        *tap.reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        Ok(tap)
    }

    fn spawn_reader_thread(&self) -> Result<JoinHandle<()>, DaemonError> {
        let mut capture = AlsaCallCapture::spawn_with_stderr(&self.config, true)?;
        let pid = capture.child.as_ref().map(Child::id);
        *lock_player(&self.player) = pid;
        self.last_frame_ms.store(0, Ordering::Release);
        self.last_loud_ms.store(0, Ordering::Release);
        self.alive.store(true, Ordering::Release);

        let epoch = self.epoch;
        let audible_peak = self.audible_peak;
        let device = self.config.capture_device.clone();
        let t_frames = Arc::clone(&self.frames);
        let t_peak = Arc::clone(&self.recent_peak);
        let t_last_frame = Arc::clone(&self.last_frame_ms);
        let t_loud = Arc::clone(&self.last_loud_ms);
        let t_alive = Arc::clone(&self.alive);
        let t_stopped = Arc::clone(&self.stopped);
        let t_logged_error = Arc::clone(&self.logged_error);
        let t_player = Arc::clone(&self.player);
        let frame_bytes =
            (self.config.sample_rate_hz as usize * self.config.channels as usize * 2 / 50).max(320);

        std::thread::Builder::new()
            .name("call-uplink-proof".to_string())
            .spawn(move || {
                let mut buf = vec![0u8; frame_bytes];
                let mut read_error: Option<String> = None;
                while !t_stopped.load(Ordering::Acquire) {
                    match capture.read_16khz_frame(&mut buf) {
                        Ok(0) => break,
                        Err(error) => {
                            read_error = Some(error.to_string());
                            break;
                        }
                        Ok(n) => {
                            let peak = super::uplink_proof::pcm16_peak(&buf[..n]);
                            let ms = epoch.elapsed().as_millis().min(u128::from(u64::MAX - 1))
                                as u64
                                + 1;
                            t_frames.fetch_add(1, Ordering::Relaxed);
                            t_peak.store(peak, Ordering::Relaxed);
                            t_last_frame.store(ms, Ordering::Release);
                            if peak >= audible_peak {
                                t_loud.store(ms, Ordering::Release);
                            }
                        }
                    }
                }
                t_alive.store(false, Ordering::Release);
                lock_player(&t_player).take();
                let (exit_code, stderr_text) = capture.finish_and_read_stderr();
                if !t_stopped.load(Ordering::Acquire)
                    && !t_logged_error.swap(true, Ordering::AcqRel)
                {
                    let detail = if !stderr_text.is_empty() {
                        stderr_text
                    } else if let Some(err) = read_error {
                        err
                    } else {
                        "recorder exited".to_string()
                    };
                    crate::logging::warn_with_fields(
                        "calls.audio",
                        "uplink level recorder stopped",
                        serde_json::json!({
                            "device": device,
                            "frames": t_frames.load(Ordering::Relaxed),
                            "exit_code": exit_code,
                            "error": detail,
                        }),
                    );
                }
            })
            .map_err(|error| {
                self.alive.store(false, Ordering::Release);
                lock_player(&self.player).take();
                super::refuse(
                    "calls_audio_capture_failed",
                    format!("Cannot start uplink level monitor thread: {error}."),
                    true,
                )
            })
    }

    /// Restarts a stopped recorder once when the voice path is reopened later in the same call.
    /// Does nothing if the recorder is still running or the call has ended; never loops.
    pub(super) fn restart_if_stopped(&self) {
        if self.alive.load(Ordering::Acquire) || self.stopped.load(Ordering::Acquire) {
            return;
        }
        let mut guard = self
            .reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.alive.load(Ordering::Acquire) || self.stopped.load(Ordering::Acquire) {
            return;
        }
        if let Some(finished) = guard.take() {
            let _ = finished.join();
        }
        match self.spawn_reader_thread() {
            Ok(handle) => *guard = Some(handle),
            Err(error) => {
                if !self.logged_error.swap(true, Ordering::AcqRel) {
                    crate::logging::warn_with_fields(
                        "calls.audio",
                        "uplink level recorder could not restart",
                        serde_json::json!({
                            "device": self.config.capture_device,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
    }

    pub(super) fn read_level(&self, freshness_ms: u64) -> (u64, u16, bool, bool) {
        let frames = self.frames.load(Ordering::Relaxed);
        let peak = self.recent_peak.load(Ordering::Relaxed);
        let alive = self.alive.load(Ordering::Acquire);
        let frame_mark = self.last_frame_ms.load(Ordering::Acquire);
        let loud_mark = self.last_loud_ms.load(Ordering::Acquire);
        let now_ms = self.epoch.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let measured_within = alive
            && frames > 0
            && frame_mark != 0
            && now_ms.saturating_sub(frame_mark - 1) <= freshness_ms;
        let loud_within = loud_mark != 0 && now_ms.saturating_sub(loud_mark - 1) <= freshness_ms;
        (frames, peak, loud_within, measured_within)
    }
}

impl Drop for UplinkLevelTap {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        end_player(&self.player);
        if let Some(reader) = self
            .reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = reader.join();
        }
    }
}

/// Active `arecord` child streaming raw 16 kHz mono s16le downlink PCM from the modem DSP.
pub struct AlsaCallCapture {
    child: Option<Child>,
    stdout: Option<ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
}

impl AlsaCallCapture {
    fn spawn(config: &AlsaCallConfig) -> Result<Self, DaemonError> {
        Self::spawn_with_stderr(config, false)
    }

    fn spawn_with_stderr(
        config: &AlsaCallConfig,
        capture_stderr: bool,
    ) -> Result<Self, DaemonError> {
        let mut command = crate::process_spawn::command(&config.arecord_binary);
        command
            .arg("-D")
            .arg(&config.capture_device)
            .arg("-t")
            .arg("raw")
            .arg("-f")
            .arg("S16_LE")
            .arg("-r")
            .arg(config.sample_rate_hz.to_string())
            .arg("-c")
            .arg(config.channels.to_string())
            .arg(format!("--period-time={}", config.capture_period_us))
            .arg(format!("--buffer-time={}", config.capture_buffer_us))
            .arg("-q")
            .arg("-")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(if capture_stderr {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = command.spawn().map_err(|error| {
            super::refuse(
                "calls_audio_capture_failed",
                format!(
                    "Cannot start call audio capture `{}` on `{}`: {error}.",
                    config.arecord_binary, config.capture_device
                ),
                true,
            )
        })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Ok(Self {
            child: Some(child),
            stdout,
            stderr,
        })
    }

    fn terminate(&mut self) {
        self.stdout.take();
        self.stderr.take();
        if let Some(mut child) = self.child.take() {
            terminate_and_reap(&mut child);
        }
    }

    /// Reaps the child process (capturing its exit code if already exited) and reads up to 512
    /// bytes of bounded error text from stderr once the pipe's write end is closed.
    fn finish_and_read_stderr(&mut self) -> (Option<i32>, String) {
        self.stdout.take();
        let exit_code = if let Some(mut child) = self.child.take() {
            let mut status = None;
            for _ in 0..10 {
                match child.try_wait() {
                    Ok(Some(found)) => {
                        status = Some(found);
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
            if let Some(found) = status {
                found.code()
            } else {
                terminate_and_reap(&mut child);
                None
            }
        } else {
            None
        };
        let mut text = String::new();
        if let Some(stderr) = self.stderr.take() {
            let mut buf = Vec::new();
            let _ = stderr.take(512).read_to_end(&mut buf);
            text = String::from_utf8_lossy(&buf)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" | ");
        }
        (exit_code, text)
    }
}

impl CallAudioCapture for AlsaCallCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let Some(stdout) = self.stdout.as_mut() else {
            return Ok(0);
        };
        let mut filled = 0usize;
        while filled < buf.len() {
            match stdout.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    self.terminate();
                    return Err(super::refuse(
                        "calls_audio_capture_failed",
                        format!("Call audio capture read failed: {error}."),
                        true,
                    ));
                }
            }
        }
        Ok(filled)
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.terminate();
        Ok(())
    }
}

impl Drop for AlsaCallCapture {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct ActivePlayback {
    child: Child,
    stdin: ChildStdin,
    stderr_reader: Option<JoinHandle<()>>,
    written: bool,
}

/// A write that follows this much silence resumes playback after a normal pause (an idle caller
/// turn between replies) rather than recovering from a dropout.
const PLAYBACK_IDLE_PAUSE: Duration = Duration::from_secs(1);
/// `aplay` reports the xrun left by that pause right after the resuming write; an underrun line
/// within this window of such a write is the pause, not a dropout.
const PAUSE_UNDERRUN_GRACE: Duration = Duration::from_secs(1);

/// Write timing shared by the sink and its stderr reader so `underruns` counts dropouts only.
#[derive(Default)]
struct PlaybackPauses {
    /// Milliseconds since `epoch` of the latest write, plus one (0 = no write yet).
    last_write_ms: AtomicU64,
    /// Milliseconds since `epoch` of the latest write that resumed after a pause, plus one.
    resumed_after_pause_ms: AtomicU64,
}

impl PlaybackPauses {
    fn note_write(&self, epoch: Instant) {
        let now = epoch.elapsed().as_millis() as u64 + 1;
        let previous = self.last_write_ms.swap(now, Ordering::Relaxed);
        if previous != 0 && now.saturating_sub(previous) >= PLAYBACK_IDLE_PAUSE.as_millis() as u64 {
            self.resumed_after_pause_ms.store(now, Ordering::Relaxed);
        }
    }

    /// Forgets earlier writes: a freshly started `aplay` has no pause behind it.
    fn reset(&self) {
        self.last_write_ms.store(0, Ordering::Relaxed);
        self.resumed_after_pause_ms.store(0, Ordering::Relaxed);
    }

    /// Consumes the pending pause, if `aplay` reported its underrun within the grace window.
    fn underrun_is_pause(&self, epoch: Instant) -> bool {
        let resumed = self.resumed_after_pause_ms.load(Ordering::Relaxed);
        if resumed == 0 {
            return false;
        }
        let now = epoch.elapsed().as_millis() as u64 + 1;
        if now.saturating_sub(resumed) > PAUSE_UNDERRUN_GRACE.as_millis() as u64 {
            return false;
        }
        self.resumed_after_pause_ms
            .compare_exchange(resumed, 0, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }
}

/// Player starts attributed to the reply (`turn`) whose write or warm caused them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TurnSpawns {
    pub turn: u64,
    pub count: u64,
}

enum WriterCommand {
    Warm {
        generation: u64,
        turn: u64,
        ack: std::sync::mpsc::SyncSender<Result<(), String>>,
    },
    ResetFinished {
        generation: u64,
        ack: std::sync::mpsc::SyncSender<()>,
    },
    Write {
        generation: u64,
        turn: u64,
        pcm: Vec<u8>,
    },
    FinishTurn {
        generation: u64,
    },
    StopImmediate {
        ack: std::sync::mpsc::SyncSender<()>,
    },
    Shutdown,
}

fn spawn_aplay_process(
    config: &AlsaCallConfig,
    underruns: &Arc<AtomicU64>,
    pauses: &Arc<PlaybackPauses>,
    epoch: Instant,
) -> Result<ActivePlayback, DaemonError> {
    let (player, output) = match &config.sound_service_player {
        Some(pacat) => (pacat, "the phone's sound service"),
        None => (&config.aplay_binary, config.playback_device.as_str()),
    };
    let mut command = crate::process_spawn::command(player);
    if config.sound_service_player.is_some() {
        // It names no output, so its sound goes where the call goes, also in the middle of a word. Its own volume stays at
        // full: how loud a call is, the phone sets for everything on that output at once.
        command
            .args(["--playback", "--raw", "--format=s16le"])
            .arg(format!("--rate={}", config.sample_rate_hz))
            .arg(format!("--channels={}", config.channels))
            .arg(format!("--latency-msec={SOUND_SERVICE_LATENCY_MS}"))
            .arg("--volume=65536")
            .arg("--client-name=Chariox agent in a call")
            .arg("--property=state.restore-props=false");
    } else {
        command
            .arg("-D")
            .arg(&config.playback_device)
            .arg("-t")
            .arg("raw")
            .arg("-f")
            .arg("S16_LE")
            .arg("-r")
            .arg(config.sample_rate_hz.to_string())
            .arg("-c")
            .arg(config.channels.to_string())
            .arg(format!("--period-time={}", config.playback_period_us))
            .arg(format!("--buffer-time={}", config.playback_buffer_us))
            .arg(format!("--start-delay={}", config.playback_start_delay_us))
            .arg("-");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        super::refuse(
            "calls_audio_playback_failed",
            format!("Cannot start call audio playback `{player}` on `{output}`: {error}."),
            true,
        )
    })?;
    let Some(stdin) = child.stdin.take() else {
        terminate_and_reap(&mut child);
        return Err(super::refuse(
            "calls_audio_playback_failed",
            "Call audio playback child did not provide stdin.",
            true,
        ));
    };
    let stderr_reader = child.stderr.take().and_then(|stderr| {
        let underruns = Arc::clone(underruns);
        let pauses = Arc::clone(pauses);
        std::thread::Builder::new()
            .name("call-aplay-stderr".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line.to_ascii_lowercase().contains("underrun")
                        && !pauses.underrun_is_pause(epoch)
                    {
                        underruns.fetch_add(1, Ordering::Relaxed);
                    }
                    line.clear();
                }
            })
            .ok()
    });
    Ok(ActivePlayback {
        child,
        stdin,
        stderr_reader,
        written: false,
    })
}

/// The running player's process, so that a stop reaches it while its writer waits for it to take more sound.
type RunningPlayer = Arc<Mutex<Option<u32>>>;

fn lock_player(player: &RunningPlayer) -> MutexGuard<'_, Option<u32>> {
    player
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Ends the player at once. Its process is reaped only after `player` was emptied under this lock, so the number is still
/// its own.
fn end_player(player: &RunningPlayer) {
    let running = lock_player(player);
    if let Some(process) = *running {
        // SAFETY: plain kill(2) on a child of this process that is not reaped yet.
        unsafe { libc::kill(process as libc::pid_t, libc::SIGKILL) };
    }
}

fn kill_active_playback(active: Option<ActivePlayback>, player: &RunningPlayer) {
    if let Some(mut active) = active {
        lock_player(player).take();
        drop(active.stdin);
        terminate_and_reap(&mut active.child);
        // Detach the stderr underrun-counter thread on forced stop so a grandchild or plugin
        // helper holding stderr open can never stall barge-in (`StopImmediate`) past its budget.
        drop(active.stderr_reader.take());
    }
}

fn drain_active_playback(
    active: Option<ActivePlayback>,
    player: &RunningPlayer,
    generation: &AtomicU64,
    expected_gen: u64,
) {
    if let Some(mut active) = active {
        // From here on this loop ends it: it looks at `generation` every few milliseconds.
        lock_player(player).take();
        // Close stdin gracefully so `aplay` finishes playing its buffered tail into the DSP
        // and exits cleanly instead of sitting open to suffer idle-gap ALSA DMA XRUNs.
        drop(active.stdin);
        let deadline = Instant::now() + DRAIN_LIMIT;
        let clean_exit = loop {
            if generation.load(Ordering::Acquire) != expected_gen {
                terminate_and_reap(&mut active.child);
                break false;
            }
            match active.child.try_wait() {
                Ok(Some(_)) => break true,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        terminate_and_reap(&mut active.child);
                        break false;
                    }
                    std::thread::sleep(DRAIN_POLL_INTERVAL);
                }
                Err(_) => {
                    terminate_and_reap(&mut active.child);
                    break false;
                }
            }
        };
        if clean_exit {
            if let Some(reader) = active.stderr_reader.take() {
                let _ = reader.join();
            }
        } else {
            drop(active.stderr_reader.take());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_aplay_writer(
    config: AlsaCallConfig,
    rx: std::sync::mpsc::Receiver<WriterCommand>,
    generation: Arc<AtomicU64>,
    queued_writes: Arc<AtomicUsize>,
    underruns: Arc<AtomicU64>,
    pauses: Arc<PlaybackPauses>,
    epoch: Instant,
    spawns: Arc<AtomicU64>,
    turn_spawns: Arc<Mutex<TurnSpawns>>,
    last_error: Arc<Mutex<Option<String>>>,
    player: RunningPlayer,
) {
    let mut active: Option<ActivePlayback> = None;
    let ensure_ready = |active: &mut Option<ActivePlayback>, turn: u64| -> Result<(), String> {
        if let Some(proc) = active.as_mut() {
            let ended = {
                let mut running = lock_player(&player);
                let ended = proc.child.try_wait().ok().flatten().is_some();
                if ended {
                    running.take();
                }
                ended
            };
            if ended {
                kill_active_playback(active.take(), &player);
            }
        }
        if active.is_none() {
            pauses.reset();
            match spawn_aplay_process(&config, &underruns, &pauses, epoch) {
                Ok(proc) => {
                    *lock_player(&player) = Some(proc.child.id());
                    *active = Some(proc);
                    spawns.fetch_add(1, Ordering::Relaxed);
                    let mut recorded = turn_spawns
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if recorded.turn == turn {
                        recorded.count += 1;
                    } else {
                        *recorded = TurnSpawns { turn, count: 1 };
                    }
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    };
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCommand::Warm {
                generation: cmd_gen,
                turn,
                ack,
            } => {
                let res = if cmd_gen != generation.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    ensure_ready(&mut active, turn)
                };
                let _ = ack.send(res);
            }
            WriterCommand::ResetFinished {
                generation: cmd_gen,
                ack,
            } => {
                if cmd_gen == generation.load(Ordering::Acquire)
                    && active.as_ref().is_some_and(|proc| proc.written)
                {
                    kill_active_playback(active.take(), &player);
                }
                let _ = ack.send(());
            }
            WriterCommand::Write {
                generation: cmd_gen,
                turn,
                pcm,
            } => {
                queued_writes.fetch_sub(1, Ordering::AcqRel);
                if cmd_gen != generation.load(Ordering::Acquire) {
                    continue;
                }
                if let Err(message) = ensure_ready(&mut active, turn) {
                    *last_error
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(message);
                    continue;
                }
                pauses.note_write(epoch);
                let write_result = active.as_mut().map_or(Ok(()), |proc| {
                    proc.stdin.write_all(&pcm).map(|()| {
                        proc.written = true;
                    })
                });
                if let Err(error) = write_result {
                    kill_active_playback(active.take(), &player);
                    // A stop that ended the player in the middle of this write is no failure.
                    if cmd_gen == generation.load(Ordering::Acquire) {
                        *last_error
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                            Some(format!("Call audio playback write failed: {error}."));
                    }
                }
            }
            WriterCommand::FinishTurn {
                generation: cmd_gen,
            } => {
                if cmd_gen != generation.load(Ordering::Acquire) {
                    continue;
                }
                drain_active_playback(active.take(), &player, &generation, cmd_gen);
            }
            WriterCommand::StopImmediate { ack } => {
                kill_active_playback(active.take(), &player);
                let _ = ack.send(());
            }
            WriterCommand::Shutdown => {
                kill_active_playback(active.take(), &player);
                break;
            }
        }
    }
    kill_active_playback(active.take(), &player);
}

/// Outbound [`CallAudioSink`] streaming 16 kHz mono s16le PCM to `aplay` on the DSP uplink port.
///
/// Blocking `aplay` spawn and pipe writes execute on a dedicated OS thread fed by an unbounded
/// control channel with an atomic write-depth cap so Tokio worker ticks never stall and control
/// commands (`FinishTurn`, `StopImmediate`, `Shutdown`) never block or drop. Calling
/// [`CallAudioSink::stop_playback`] bumps the generation counter and immediately kills and reaps
/// the active `aplay` child for fast barge-in; calling [`CallAudioSink::finish_turn_playback`]
/// closes `stdin` cleanly so the buffered tail plays out without idle ALSA DMA underruns between
/// turns while still honoring barge-in within 10 ms.
pub struct AlsaCallAudioSink {
    tx: Mutex<Option<std::sync::mpsc::Sender<WriterCommand>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    generation: Arc<AtomicU64>,
    queued_writes: Arc<AtomicUsize>,
    underruns: Arc<AtomicU64>,
    spawns: Arc<AtomicU64>,
    turn_spawns: Arc<Mutex<TurnSpawns>>,
    last_error: Arc<Mutex<Option<String>>>,
    player: RunningPlayer,
}

impl AlsaCallAudioSink {
    pub fn new(config: AlsaCallConfig) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let queued_writes = Arc::new(AtomicUsize::new(0));
        let underruns = Arc::new(AtomicU64::new(0));
        let pauses = Arc::new(PlaybackPauses::default());
        let epoch = Instant::now();
        let spawns = Arc::new(AtomicU64::new(0));
        let turn_spawns = Arc::new(Mutex::new(TurnSpawns::default()));
        let last_error = Arc::new(Mutex::new(None));
        let thread_gen = Arc::clone(&generation);
        let thread_queued = Arc::clone(&queued_writes);
        let thread_underruns = Arc::clone(&underruns);
        let thread_pauses = Arc::clone(&pauses);
        let thread_spawns = Arc::clone(&spawns);
        let thread_turn_spawns = Arc::clone(&turn_spawns);
        let thread_err = Arc::clone(&last_error);
        let player = RunningPlayer::default();
        let thread_player = Arc::clone(&player);
        let writer = std::thread::Builder::new()
            .name("call-aplay-writer".to_string())
            .spawn(move || {
                run_aplay_writer(
                    config,
                    rx,
                    thread_gen,
                    thread_queued,
                    thread_underruns,
                    thread_pauses,
                    epoch,
                    thread_spawns,
                    thread_turn_spawns,
                    thread_err,
                    thread_player,
                );
            })
            .ok();
        Self {
            tx: Mutex::new(writer.as_ref().map(|_| tx)),
            writer: Mutex::new(writer),
            generation,
            queued_writes,
            underruns,
            spawns,
            turn_spawns,
            last_error,
            player,
        }
    }

    pub(super) fn turn_spawns(&self) -> TurnSpawns {
        *self
            .turn_spawns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn warm_playback_for_turn(&self, turn: u64) -> Result<(), DaemonError> {
        let Some(sender) = self.tx_lock().clone() else {
            return Err(super::refuse(
                "calls_audio_playback_failed",
                "Call audio playback writer thread is not running.",
                true,
            ));
        };
        let generation = self.generation.load(Ordering::Acquire);
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        sender
            .send(WriterCommand::Warm {
                generation,
                turn,
                ack: ack_tx,
            })
            .map_err(|_| {
                super::refuse(
                    "calls_audio_playback_failed",
                    "Call audio playback writer thread stopped unexpectedly.",
                    true,
                )
            })?;
        match ack_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(message)) => Err(super::refuse("calls_audio_playback_failed", message, true)),
            Err(_) => Ok(()),
        }
    }

    pub(super) fn write_16khz_pcm_for_turn(
        &self,
        turn: u64,
        pcm_16khz_s16le: &[u8],
    ) -> Result<(), DaemonError> {
        if pcm_16khz_s16le.is_empty() {
            return Ok(());
        }
        if let Some(message) = self
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            return Err(super::refuse("calls_audio_playback_failed", message, true));
        }
        let sender = self.tx_lock().clone().ok_or_else(|| {
            super::refuse(
                "calls_audio_playback_failed",
                "Call audio playback writer thread is not running.",
                true,
            )
        })?;
        if self
            .queued_writes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |queued| {
                (queued < WRITER_QUEUE_CAPACITY).then_some(queued + 1)
            })
            .is_err()
        {
            // Queue already holds ~960 ms of buffered audio; drop overflow rather than
            // blocking the Tokio event loop.
            return Ok(());
        }
        let generation = self.generation.load(Ordering::Acquire);
        if sender
            .send(WriterCommand::Write {
                generation,
                turn,
                pcm: pcm_16khz_s16le.to_vec(),
            })
            .is_err()
        {
            self.queued_writes.fetch_sub(1, Ordering::AcqRel);
            return Err(super::refuse(
                "calls_audio_playback_failed",
                "Call audio playback writer thread stopped unexpectedly.",
                true,
            ));
        }
        Ok(())
    }

    fn tx_lock(&self) -> MutexGuard<'_, Option<std::sync::mpsc::Sender<WriterCommand>>> {
        self.tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl CallAudioSink for AlsaCallAudioSink {
    fn warm_playback(&self) -> Result<(), DaemonError> {
        self.warm_playback_for_turn(0)
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        let Some(sender) = self.tx_lock().clone() else {
            return Ok(());
        };
        let generation = self.generation.load(Ordering::Acquire);
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        if sender
            .send(WriterCommand::ResetFinished {
                generation,
                ack: ack_tx,
            })
            .is_ok()
        {
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
        }
        Ok(())
    }

    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        self.write_16khz_pcm_for_turn(0, pcm_16khz_s16le)
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        let Some(sender) = self.tx_lock().clone() else {
            return Ok(());
        };
        let generation = self.generation.load(Ordering::Acquire);
        let _ = sender.send(WriterCommand::FinishTurn { generation });
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        end_player(&self.player);
        let _ = self
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(sender) = self.tx_lock().clone() else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        if sender
            .send(WriterCommand::StopImmediate { ack: ack_tx })
            .is_ok()
        {
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
        }
        Ok(())
    }

    fn underrun_count(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    fn spawn_count(&self) -> u64 {
        self.spawns.load(Ordering::Relaxed)
    }
}

impl Drop for AlsaCallAudioSink {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        end_player(&self.player);
        if let Some(sender) = self.tx_lock().take() {
            let _ = sender.send(WriterCommand::Shutdown);
        }
        if let Some(handle) = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

fn terminate_and_reap(child: &mut Child) {
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.bounded_wait();
    }
}

fn validate_alsa_token(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.is_empty()
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(super::refuse(
            "calls_audio_bridge_invalid_config",
            format!("Invalid {label} `{value}`."),
            false,
        ));
    }
    Ok(())
}
