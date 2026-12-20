//! PCM streams of a cellular call on a Qualcomm q6 phone (OnePlus 6 sdm845 q6voice).
//!
//! [`super::DspCallBridge`] owns the call's audio path: the DSP pseudo-port routes, the in-call switches, the
//! microphone cut and callaudiod's mode, set once per call. This module only opens the two streams of a call whose
//! path that bridge holds, on the PCMs its [`BridgeHandle`] names:
//! - capture of what the caller says (`hw:0,5`, MultiMedia6 <- `VOICE_RECORD_RX`);
//! - interruptible playback mixed into what the caller hears (`hw:0,3`, MultiMedia4 -> `VOICE_PLAYBACK_TX`).

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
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
/// Default ALSA playback buffer duration (100 ms = 5 periods): holds the 60 ms pre-fill lead with
/// headroom while barge-in still halts uplink speech well under 150 ms via `stop_playback`.
pub const DEFAULT_ALSA_PLAYBACK_BUFFER_US: u32 = 100_000;
/// Default ALSA playback start delay (40 ms = 2 periods): strictly positive so `aplay` begins
/// hardware DMA inside the 60 ms `PlaybackPacer` pre-fill instead of holding the full 100 ms buffer.
pub const DEFAULT_ALSA_PLAYBACK_START_DELAY_US: u32 = 40_000;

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
            capture_period_us: DEFAULT_ALSA_PERIOD_US,
            capture_buffer_us: DEFAULT_ALSA_CAPTURE_BUFFER_US,
            playback_period_us: DEFAULT_ALSA_PERIOD_US,
            playback_buffer_us: DEFAULT_ALSA_PLAYBACK_BUFFER_US,
            playback_start_delay_us: DEFAULT_ALSA_PLAYBACK_START_DELAY_US,
        }
    }

    fn streams(&self, handle: &BridgeHandle) -> Result<AlsaCallConfig, DaemonError> {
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
}

/// Active `arecord` child streaming raw 16 kHz mono s16le downlink PCM from the modem DSP.
pub struct AlsaCallCapture {
    child: Option<Child>,
    stdout: Option<ChildStdout>,
}

impl AlsaCallCapture {
    fn spawn(config: &AlsaCallConfig) -> Result<Self, DaemonError> {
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
            .stderr(Stdio::null());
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
        Ok(Self {
            child: Some(child),
            stdout,
        })
    }

    fn terminate(&mut self) {
        self.stdout.take();
        if let Some(mut child) = self.child.take() {
            terminate_and_reap(&mut child);
        }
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
}

/// A write that follows this much silence resumes playback after a normal pause (an idle caller
/// turn between replies) rather than recovering from a dropout.
const PLAYBACK_IDLE_PAUSE: Duration = Duration::from_secs(1);
/// `aplay` reports the xrun left by that pause right after the resuming write; an underrun line
/// within this window of such a write is the pause, not a dropout.
const PAUSE_UNDERRUN_GRACE: Duration = Duration::from_secs(1);
/// Upper bound on waiting for the stderr reader after `aplay` is reaped. A descendant that kept
/// the pipe open must not hold up barge-in or teardown.
const STDERR_READER_JOIN_BOUND: Duration = Duration::from_millis(500);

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

/// Stops `aplay` and waits a bounded time for its stderr reader. Never called with the playback
/// lock held.
fn finish_playback(mut active: ActivePlayback) {
    drop(active.stdin);
    terminate_and_reap(&mut active.child);
    if let Some(reader) = active.stderr_reader.take() {
        let deadline = Instant::now() + STDERR_READER_JOIN_BOUND;
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if reader.is_finished() {
            let _ = reader.join();
        }
    }
}

/// Outbound [`CallAudioSink`] streaming 16 kHz mono s16le PCM to `aplay` on the DSP uplink port.
///
/// Calling [`CallAudioSink::stop_playback`] immediately kills and reaps the active `aplay` child
/// so caller barge-in halts uplink speech within the 100 ms ALSA buffer window.
pub struct AlsaCallAudioSink {
    config: AlsaCallConfig,
    playback: Mutex<Option<ActivePlayback>>,
    underruns: Arc<AtomicU64>,
    pauses: Arc<PlaybackPauses>,
    epoch: Instant,
    spawns: AtomicU64,
}

impl AlsaCallAudioSink {
    pub fn new(config: AlsaCallConfig) -> Self {
        Self {
            config,
            playback: Mutex::new(None),
            underruns: Arc::new(AtomicU64::new(0)),
            pauses: Arc::new(PlaybackPauses::default()),
            epoch: Instant::now(),
            spawns: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<ActivePlayback>> {
        self.playback
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn spawn_aplay(&self) -> Result<ActivePlayback, DaemonError> {
        let mut command = crate::process_spawn::command(&self.config.aplay_binary);
        command
            .arg("-D")
            .arg(&self.config.playback_device)
            .arg("-t")
            .arg("raw")
            .arg("-f")
            .arg("S16_LE")
            .arg("-r")
            .arg(self.config.sample_rate_hz.to_string())
            .arg("-c")
            .arg(self.config.channels.to_string())
            .arg(format!("--period-time={}", self.config.playback_period_us))
            .arg(format!("--buffer-time={}", self.config.playback_buffer_us))
            .arg(format!(
                "--start-delay={}",
                self.config.playback_start_delay_us
            ))
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| {
            super::refuse(
                "calls_audio_playback_failed",
                format!(
                    "Cannot start call audio playback `{}` on `{}`: {error}.",
                    self.config.aplay_binary, self.config.playback_device
                ),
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
            let underruns = Arc::clone(&self.underruns);
            let pauses = Arc::clone(&self.pauses);
            let epoch = self.epoch;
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
        })
    }
}

impl CallAudioSink for AlsaCallAudioSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        if pcm_16khz_s16le.is_empty() {
            return Ok(());
        }
        let mut guard = self.lock();
        if guard.is_none() {
            self.pauses.reset();
            *guard = Some(self.spawn_aplay()?);
            self.spawns.fetch_add(1, Ordering::Relaxed);
        }
        self.pauses.note_write(self.epoch);
        let write_result = if let Some(active) = guard.as_mut() {
            active.stdin.write_all(pcm_16khz_s16le)
        } else {
            Ok(())
        };
        if let Err(error) = write_result {
            let failed = guard.take();
            drop(guard);
            if let Some(active) = failed {
                finish_playback(active);
            }
            return Err(super::refuse(
                "calls_audio_playback_failed",
                format!("Call audio playback write failed: {error}."),
                true,
            ));
        }
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        let stopped = self.lock().take();
        if let Some(active) = stopped {
            finish_playback(active);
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
        let _ = self.stop_playback();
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
