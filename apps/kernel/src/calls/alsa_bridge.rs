//! Real ALSA call-audio bridge for cellular DSP pseudo-ports (OnePlus 6 sdm845 q6voice).
//!
//! Uses the kernel-owned DSP mixer routes and ALSA PCM devices proven in Row 1036:
//! - Capture downlink (`hw:0,5`, MultiMedia6 <- `VOICE_RECORD_RX`): far-end caller voice.
//! - Playback uplink (`hw:0,3`, MultiMedia4 -> `VOICE_PLAYBACK_TX`): agent speech mixed into uplink.
//! - Mic mute (`CDC_IF TX7 MUX` = `ZERO`, restored to `DEC7` on stop/take-over) so room audio
//!   never leaks into the call while an agent handles it.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::agent_loop::CallAudioSink;
use super::bridge::{BridgeHandle, CallAudioBridge, DEFAULT_CALL_SAMPLE_RATE_HZ};
use super::modem::validate_call_id;
use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

/// Default OnePlus 6 ALSA card index for q6voice DSP pseudo-ports.
pub const DEFAULT_ALSA_CALL_CARD: &str = "0";
/// Default OnePlus 6 ALSA capture device carrying the far-end caller voice (`VOICE_RECORD_RX`).
pub const DEFAULT_ALSA_CAPTURE_DEVICE: &str = "hw:0,5";
/// Default OnePlus 6 ALSA playback device mixing agent speech into the call uplink (`VOICE_PLAYBACK_TX`).
pub const DEFAULT_ALSA_PLAYBACK_DEVICE: &str = "hw:0,3";
/// Default ALSA playback buffer duration (60 ms) so barge-in halts uplink speech well under 200 ms.
pub const DEFAULT_ALSA_PLAYBACK_BUFFER_US: u32 = 60_000;

const MIXER_TIMEOUT: Duration = Duration::from_secs(5);

/// One ALSA mixer control toggled on call start and restored on call stop / take-over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlsaMixerSetting {
    pub name: String,
    pub active_value: String,
    pub idle_value: String,
}

impl AlsaMixerSetting {
    pub fn new(
        name: impl Into<String>,
        active_value: impl Into<String>,
        idle_value: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            active_value: active_value.into(),
            idle_value: idle_value.into(),
        }
    }
}

/// Configuration for [`AlsaCallBridge`] and its capture/playback streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlsaCallConfig {
    pub card: String,
    pub capture_device: String,
    pub playback_device: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub playback_buffer_us: u32,
    pub mixer_settings: Vec<AlsaMixerSetting>,
    pub amixer_binary: String,
    pub arecord_binary: String,
    pub aplay_binary: String,
}

impl Default for AlsaCallConfig {
    fn default() -> Self {
        Self::oneplus6_sdm845()
    }
}

impl AlsaCallConfig {
    /// Default configuration matching the OnePlus 6 sdm845 q6voice DSP pseudo-ports.
    pub fn oneplus6_sdm845() -> Self {
        Self {
            card: DEFAULT_ALSA_CALL_CARD.to_string(),
            capture_device: DEFAULT_ALSA_CAPTURE_DEVICE.to_string(),
            playback_device: DEFAULT_ALSA_PLAYBACK_DEVICE.to_string(),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            channels: 1,
            playback_buffer_us: DEFAULT_ALSA_PLAYBACK_BUFFER_US,
            mixer_settings: vec![
                AlsaMixerSetting::new("MultiMedia6 Mixer VOICE_RECORD_RX", "1", "0"),
                AlsaMixerSetting::new("VOICE_PLAYBACK_TX Audio Mixer MultiMedia4", "1", "0"),
                AlsaMixerSetting::new("VoiceMMode1 Incall Record Downlink Switch", "1", "0"),
                AlsaMixerSetting::new("VoiceMMode1 Incall Playback Switch", "1", "0"),
                // Cut the handset bottom microphone while the agent handles the call.
                AlsaMixerSetting::new("CDC_IF TX7 MUX", "ZERO", "DEC7"),
            ],
            amixer_binary: "amixer".to_string(),
            arecord_binary: "arecord".to_string(),
            aplay_binary: "aplay".to_string(),
        }
    }

    pub fn validate(&self) -> Result<(), DaemonError> {
        validate_alsa_token(&self.card, "ALSA card")?;
        validate_alsa_token(&self.capture_device, "ALSA capture device")?;
        validate_alsa_token(&self.playback_device, "ALSA playback device")?;
        if self.sample_rate_hz == 0 || self.channels == 0 {
            return Err(super::refuse(
                "calls_audio_bridge_invalid_config",
                "ALSA call bridge requires non-zero sample rate and channel count.",
                false,
            ));
        }
        for setting in &self.mixer_settings {
            validate_mixer_value(&setting.name, "mixer control name")?;
            validate_mixer_value(&setting.active_value, "mixer active value")?;
            validate_mixer_value(&setting.idle_value, "mixer idle value")?;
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

/// ALSA DSP call audio bridge managing mixer routes, downlink capture, and interruptible uplink playback.
#[derive(Debug)]
pub struct AlsaCallBridge {
    config: AlsaCallConfig,
    active: Mutex<BTreeMap<String, BridgeHandle>>,
}

impl AlsaCallBridge {
    pub fn new(config: AlsaCallConfig) -> Self {
        Self {
            config,
            active: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn oneplus6_sdm845() -> Self {
        Self::new(AlsaCallConfig::oneplus6_sdm845())
    }

    pub fn config(&self) -> &AlsaCallConfig {
        &self.config
    }

    pub fn is_bridged(&self, call_id: &str) -> bool {
        self.lock().contains_key(call_id)
    }

    /// Spawns an `arecord` process capturing 16 kHz mono s16le caller audio from the DSP downlink.
    pub fn open_capture(&self) -> Result<AlsaCallCapture, DaemonError> {
        self.config.validate()?;
        AlsaCallCapture::spawn(&self.config)
    }

    /// Creates an interruptible `aplay` uplink audio sink for the configured DSP playback device.
    pub fn open_sink(&self) -> Result<AlsaCallAudioSink, DaemonError> {
        self.config.validate()?;
        Ok(AlsaCallAudioSink::new(self.config.clone()))
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, BridgeHandle>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_mixer(&self, control: &str, value: &str) -> Result<(), DaemonError> {
        let mut command = crate::process_spawn::command(&self.config.amixer_binary);
        command
            .arg("-c")
            .arg(&self.config.card)
            .arg("cset")
            .arg(format!("name={control}"))
            .arg(value);
        let output = command
            .output_with_deadline(MIXER_TIMEOUT)
            .map_err(|error| {
                super::refuse(
                    "calls_audio_bridge_unavailable",
                    format!(
                    "ALSA mixer tool `{}` failed to run: {error}. Ensure alsa-utils is installed.",
                    self.config.amixer_binary
                ),
                    true,
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(super::refuse(
                "calls_audio_bridge_failed",
                format!(
                    "ALSA mixer control `{control}` could not be set to `{value}`: {}.",
                    if stderr.is_empty() {
                        format!("exit status {}", output.status)
                    } else {
                        stderr
                    }
                ),
                true,
            ));
        }
        Ok(())
    }

    fn apply_active_mixer(&self) -> Result<(), DaemonError> {
        let mut applied: Vec<&AlsaMixerSetting> =
            Vec::with_capacity(self.config.mixer_settings.len());
        for setting in &self.config.mixer_settings {
            if let Err(error) = self.set_mixer(&setting.name, &setting.active_value) {
                for previous in applied.into_iter().rev() {
                    let _ = self.set_mixer(&previous.name, &previous.idle_value);
                }
                return Err(error);
            }
            applied.push(setting);
        }
        Ok(())
    }

    fn restore_idle_mixer(&self) -> Result<(), DaemonError> {
        let mut first_error = None;
        for setting in self.config.mixer_settings.iter().rev() {
            if let Err(error) = self.set_mixer(&setting.name, &setting.idle_value) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }
}

impl CallAudioBridge for AlsaCallBridge {
    fn start_bridge(&self, call_id: &str) -> Result<BridgeHandle, DaemonError> {
        validate_call_id(call_id)?;
        self.config.validate()?;
        check_alsa_tool(&self.config.amixer_binary)?;
        check_alsa_tool(&self.config.arecord_binary)?;
        check_alsa_tool(&self.config.aplay_binary)?;

        let mut active = self.lock();
        if active.contains_key(call_id) {
            return Err(super::refuse(
                "calls_bridge_already_active",
                format!("Audio bridge is already active for call `{call_id}`."),
                false,
            ));
        }
        if !active.is_empty() {
            return Err(super::refuse(
                "calls_bridge_busy",
                "Another cellular call already holds the phone audio bridge.",
                false,
            ));
        }

        self.apply_active_mixer()?;
        let handle = BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: format!("alsa://{}", self.config.playback_device),
            capture_source: format!("alsa://{}", self.config.capture_device),
            sample_rate_hz: self.config.sample_rate_hz,
            channels: self.config.channels,
        };
        active.insert(call_id.to_string(), handle.clone());
        Ok(handle)
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let removed = self.lock().remove(call_id).is_some();
        if removed {
            self.restore_idle_mixer()?;
        }
        Ok(())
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
}

/// Outbound [`CallAudioSink`] streaming 16 kHz mono s16le PCM to `aplay` on the DSP uplink port.
///
/// Calling [`CallAudioSink::stop_playback`] immediately kills and reaps the active `aplay` child
/// so caller barge-in halts uplink speech within the 60 ms ALSA buffer window.
pub struct AlsaCallAudioSink {
    config: AlsaCallConfig,
    playback: Mutex<Option<ActivePlayback>>,
}

impl AlsaCallAudioSink {
    pub fn new(config: AlsaCallConfig) -> Self {
        Self {
            config,
            playback: Mutex::new(None),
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
            .arg("-q")
            .arg(format!("--buffer-time={}", self.config.playback_buffer_us))
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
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
        Ok(ActivePlayback { child, stdin })
    }
}

impl CallAudioSink for AlsaCallAudioSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        if pcm_16khz_s16le.is_empty() {
            return Ok(());
        }
        let mut guard = self.lock();
        if guard.is_none() {
            *guard = Some(self.spawn_aplay()?);
        }
        let write_result = if let Some(active) = guard.as_mut() {
            active.stdin.write_all(pcm_16khz_s16le)
        } else {
            Ok(())
        };
        if let Err(error) = write_result {
            if let Some(mut active) = guard.take() {
                drop(active.stdin);
                terminate_and_reap(&mut active.child);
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
        let mut guard = self.lock();
        if let Some(mut active) = guard.take() {
            drop(active.stdin);
            terminate_and_reap(&mut active.child);
        }
        Ok(())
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
        let _ = child.wait();
    }
}

fn check_alsa_tool(binary: &str) -> Result<(), DaemonError> {
    let mut command = crate::process_spawn::command(binary);
    command.arg("--version");
    let output = command
        .output_with_deadline(MIXER_TIMEOUT)
        .map_err(|error| {
            super::refuse(
                "calls_audio_bridge_unavailable",
                format!(
                "ALSA tool `{binary}` is unavailable: {error}. Install alsa-utils and try again."
            ),
                true,
            )
        })?;
    if !output.status.success() {
        return Err(super::refuse(
            "calls_audio_bridge_unavailable",
            format!(
                "ALSA tool `{binary}` failed health check with status {}.",
                output.status
            ),
            true,
        ));
    }
    Ok(())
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

fn validate_mixer_value(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(super::refuse(
            "calls_audio_bridge_invalid_config",
            format!("Invalid {label} `{value}`."),
            false,
        ));
    }
    Ok(())
}
