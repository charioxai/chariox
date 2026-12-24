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
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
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
/// Maximum queued PCM writes for the dedicated `aplay` OS writer thread (~960 ms of 20 ms frames).
/// Control commands (`FinishTurn`, `StopImmediate`, `Shutdown`) bypass this cap on an unbounded
/// channel so barge-in and shutdown can never deadlock behind a wedged ALSA write.
const WRITER_QUEUE_CAPACITY: usize = 48;
/// Maximum time `FinishTurn` waits for `aplay` to finish draining its buffered tail after stdin EOF.
const DRAIN_LIMIT: Duration = Duration::from_millis(1_000);
/// Poll cadence while draining so caller barge-in interrupts `aplay` within <= 10 ms.
const DRAIN_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// A player that ends by itself sooner than this did not play what it was given.
const PLAYER_PLAYED: Duration = Duration::from_secs(1);
/// The rests before a player that ended by itself is started again. After one more such end in a row the output has
/// failed: its writes are refused, so nothing more counts as said.
const PLAYER_RESTS: [Duration; 2] = [Duration::from_millis(200), Duration::from_millis(500)];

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
    pub player: CallPlayer,
}

/// Who takes the sound of a call from the kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallPlayer {
    /// `aplay` on a PCM of the card that nothing else plays on.
    Card,
    /// The sound server, on the sink `playback_device` names: it alone holds the card's PCM behind that sink.
    SoundServer {
        pacat_binary: String,
        pactl_binary: String,
    },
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

    /// Plays into the sound server with this program instead of `pacat`.
    pub fn with_sound_server_player(mut self, pacat: impl Into<String>) -> Self {
        self.pacat_binary = pacat.into();
        self
    }

    /// The same streams with their sound going to `sink` of the sound server.
    pub(super) fn streams_into_sink(
        &self,
        handle: &BridgeHandle,
        sink: String,
        pactl_binary: &str,
    ) -> Result<AlsaCallConfig, DaemonError> {
        let mut config = self.streams(handle)?;
        config.playback_device = sink;
        config.player = CallPlayer::SoundServer {
            pacat_binary: self.pacat_binary.clone(),
            pactl_binary: pactl_binary.to_string(),
        };
        config.validate()?;
        Ok(config)
    }

    pub(super) fn streams(&self, handle: &BridgeHandle) -> Result<AlsaCallConfig, DaemonError> {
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
            player: CallPlayer::Card,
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
    started: Instant,
    /// When it closed its error output, which it does by ending. The kernel may look at it only much later.
    ended: Arc<OnceLock<Instant>>,
    /// When it was last seen running.
    seen: Instant,
    stdin: ChildStdin,
    stderr_reader: Option<JoinHandle<()>>,
    written: bool,
}

impl ActivePlayback {
    /// Whether the player ended without being told to.
    fn ended_by_itself(&mut self) -> bool {
        let ended = self.child.try_wait().ok().flatten().is_some();
        if !ended {
            self.seen = Instant::now();
        }
        ended
    }

    /// How long it ran, as far as that was seen.
    fn lived(&self) -> Duration {
        let last = self.ended.get().copied().unwrap_or(self.seen);
        last.saturating_duration_since(self.started)
    }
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

enum WriterCommand {
    Warm {
        generation: u64,
        ack: std::sync::mpsc::SyncSender<Result<(), String>>,
    },
    ResetFinished {
        generation: u64,
        ack: std::sync::mpsc::SyncSender<()>,
    },
    Write {
        generation: u64,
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

/// The program that plays, and its command: raw PCM from its standard input until that closes.
fn player_command(config: &AlsaCallConfig) -> (&str, std::process::Command) {
    if let CallPlayer::SoundServer {
        pacat_binary,
        pactl_binary,
    } = &config.player
    {
        let mut command = crate::process_spawn::command(pacat_binary);
        command
            .arg("--playback")
            .arg("--raw")
            .arg("--format=s16le")
            .arg(format!("--rate={}", config.sample_rate_hz))
            .arg(format!("--channels={}", config.channels))
            .arg(format!(
                "--latency-msec={}",
                config.playback_start_delay_us / 1_000
            ))
            .arg("--client-name=Chariox")
            .arg("--stream-name=Agent in a phone call")
            .arg(format!("--device={}", config.playback_device));
        // The phone sets a call's volume twice: at the codec, for the caller too, and as the sink's own volume, which
        // only streams of the sound server pass. The second one is taken out here, else the agent is far quieter than
        // the caller. The server would limit that to 20 dB, and remember it for later streams.
        if let Some(volume) = super::speaker_profile::volume_that_undoes_the_sinks(
            pactl_binary,
            &config.playback_device,
        ) {
            command
                .arg(format!("--volume={volume}"))
                .arg("--property=channelmix.max-volume=1000")
                .arg("--property=state.restore-props=false");
        }
        return (pacat_binary, command);
    }
    let mut command = crate::process_spawn::command(&config.aplay_binary);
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
    (&config.aplay_binary, command)
}

fn spawn_aplay_process(
    config: &AlsaCallConfig,
    underruns: &Arc<AtomicU64>,
    pauses: &Arc<PlaybackPauses>,
    epoch: Instant,
) -> Result<ActivePlayback, DaemonError> {
    let (player, mut command) = player_command(config);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        super::refuse(
            "calls_audio_playback_failed",
            format!(
                "Cannot start call audio playback `{player}` on `{}`: {error}.",
                config.playback_device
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
    let started = Instant::now();
    let ended = Arc::new(OnceLock::new());
    let stderr_reader = child.stderr.take().and_then(|stderr| {
        let ended = Arc::clone(&ended);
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
                let _ = ended.set(Instant::now());
            })
            .ok()
    });
    Ok(ActivePlayback {
        child,
        started,
        ended,
        seen: started,
        stdin,
        stderr_reader,
        written: false,
    })
}

/// Players that ended by themselves, one after the other.
#[derive(Default)]
struct PlayerLosses {
    in_a_row: usize,
    rest_until: Option<Instant>,
}

impl PlayerLosses {
    /// The output works: a player ran on it, or played its words to their end.
    fn played(&mut self) {
        self.in_a_row = 0;
    }

    /// Takes a player that ended by itself, or no longer takes sound, out of `active`.
    fn lose(&mut self, active: &mut Option<ActivePlayback>, output: &str) {
        let Some(player) = active.take() else {
            return;
        };
        let lived = player.lived();
        kill_active_playback(Some(player));
        self.count(lived, output);
    }

    fn count(&mut self, lived: Duration, output: &str) {
        self.note(lived);
        if self.failed() {
            crate::logging::warn_with_fields(
                "calls.audio",
                "a sound output of the call stopped working",
                serde_json::json!({ "output": output }),
            );
        }
    }

    /// Looks at the player before anything is done with it, so that its own end is never taken for one we asked for.
    fn look(&mut self, active: &mut Option<ActivePlayback>, output: &str) {
        let Some(player) = active.as_mut() else {
            return;
        };
        if player.ended_by_itself() {
            self.lose(active, output);
        } else if player.lived() >= PLAYER_PLAYED {
            self.played();
        }
    }

    fn message(output: &str) -> String {
        format!("The phone's sound output `{output}` stopped working.")
    }

    fn note(&mut self, lived: Duration) {
        if lived >= PLAYER_PLAYED {
            self.played();
        }
        let rest = PLAYER_RESTS.get(self.in_a_row);
        self.rest_until = rest.map(|rest| Instant::now() + *rest);
        self.in_a_row += 1;
    }

    fn failed(&self) -> bool {
        self.in_a_row > PLAYER_RESTS.len()
    }

    fn resting(&self) -> bool {
        self.rest_until.is_some_and(|until| Instant::now() < until)
    }
}

fn kill_active_playback(active: Option<ActivePlayback>) {
    if let Some(mut active) = active {
        drop(active.stdin);
        terminate_and_reap(&mut active.child);
        // Detach the stderr underrun-counter thread on forced stop so a grandchild or plugin
        // helper holding stderr open can never stall barge-in (`StopImmediate`) past its budget.
        drop(active.stderr_reader.take());
    }
}

/// How a player ended that was let finish.
enum Drained {
    /// It played its words to their end.
    Played,
    /// It gave up by itself after this long.
    GaveUp(Duration),
    /// It was stopped, or had nothing to play.
    Stopped,
}

fn drain_active_playback(
    active: Option<ActivePlayback>,
    generation: &AtomicU64,
    expected_gen: u64,
) -> Drained {
    let mut end = Drained::Stopped;
    if let Some(mut active) = active {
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
                Ok(Some(status)) => {
                    if !status.success() {
                        end = Drained::GaveUp(active.started.elapsed());
                    } else if active.written {
                        end = Drained::Played;
                    }
                    break true;
                }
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
    end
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
    last_error: Arc<Mutex<Option<String>>>,
) {
    let mut active: Option<ActivePlayback> = None;
    let mut losses = PlayerLosses::default();
    // `Ok` without a player: it ended by itself a moment ago and rests, so what comes now is not played.
    let ensure_ready =
        |active: &mut Option<ActivePlayback>, losses: &mut PlayerLosses| -> Result<(), String> {
            losses.look(active, &config.playback_device);
            if losses.failed() {
                return Err(PlayerLosses::message(&config.playback_device));
            }
            if active.is_none() && !losses.resting() {
                pauses.reset();
                match spawn_aplay_process(&config, &underruns, &pauses, epoch) {
                    Ok(proc) => {
                        *active = Some(proc);
                        spawns.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            Ok(())
        };
    let refuse_writes = |message: String| {
        *last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(message);
    };
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCommand::Warm {
                generation: cmd_gen,
                ack,
            } => {
                let res = if cmd_gen != generation.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    ensure_ready(&mut active, &mut losses)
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
                    losses.look(&mut active, &config.playback_device);
                    kill_active_playback(active.take());
                }
                let _ = ack.send(());
            }
            WriterCommand::Write {
                generation: cmd_gen,
                pcm,
            } => {
                queued_writes.fetch_sub(1, Ordering::AcqRel);
                if cmd_gen != generation.load(Ordering::Acquire) {
                    continue;
                }
                if let Err(message) = ensure_ready(&mut active, &mut losses) {
                    refuse_writes(message);
                    continue;
                }
                pauses.note_write(epoch);
                let write_result = active.as_mut().map_or(Ok(()), |proc| {
                    proc.stdin.write_all(&pcm).map(|()| {
                        proc.written = true;
                    })
                });
                // The pipe breaks when the player ends just now: that is one lost player, not yet a lost output.
                if write_result.is_err() {
                    losses.lose(&mut active, &config.playback_device);
                    if losses.failed() {
                        refuse_writes(PlayerLosses::message(&config.playback_device));
                    }
                }
            }
            WriterCommand::FinishTurn {
                generation: cmd_gen,
            } => {
                if cmd_gen != generation.load(Ordering::Acquire) {
                    continue;
                }
                losses.look(&mut active, &config.playback_device);
                match drain_active_playback(active.take(), &generation, cmd_gen) {
                    Drained::Played => losses.played(),
                    Drained::GaveUp(lived) => losses.count(lived, &config.playback_device),
                    Drained::Stopped => {}
                }
                if losses.failed() {
                    refuse_writes(PlayerLosses::message(&config.playback_device));
                }
            }
            WriterCommand::StopImmediate { ack } => {
                losses.look(&mut active, &config.playback_device);
                kill_active_playback(active.take());
                let _ = ack.send(());
            }
            WriterCommand::Shutdown => {
                kill_active_playback(active.take());
                break;
            }
        }
    }
    kill_active_playback(active.take());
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
    last_error: Arc<Mutex<Option<String>>>,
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
        let last_error = Arc::new(Mutex::new(None));
        let thread_gen = Arc::clone(&generation);
        let thread_queued = Arc::clone(&queued_writes);
        let thread_underruns = Arc::clone(&underruns);
        let thread_pauses = Arc::clone(&pauses);
        let thread_spawns = Arc::clone(&spawns);
        let thread_err = Arc::clone(&last_error);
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
                    thread_err,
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
            last_error,
        }
    }

    fn tx_lock(&self) -> MutexGuard<'_, Option<std::sync::mpsc::Sender<WriterCommand>>> {
        self.tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl CallAudioSink for AlsaCallAudioSink {
    fn warm_playback(&self) -> Result<(), DaemonError> {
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
