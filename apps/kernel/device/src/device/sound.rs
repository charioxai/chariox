// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Sound through the tools PipeWire's desktop ships: `pw-dump` lists the outputs and inputs,
//! `wpctl` (WirePlumber) reads and changes volume, mute and the default device, so the phone
//! shell's volume slider and this one are the same slider.
use super::{log_warn, refusals, Tell};
use crate::error::DaemonError;
use crate::local::{RingerState, SoundCommand, SoundDevice, SoundState, SoundTarget};
use crate::runtime::bounded_process::AsyncBoundedCommandExt as _;
use futures_util::future::join_all;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

const NODE: &str = "PipeWire:Interface:Node";
const DEVICE: &str = "PipeWire:Interface:Device";
const METADATA: &str = "PipeWire:Interface:Metadata";
/// Bounded retries for transient `wpctl`/`pw-dump` lookups while WirePlumber tears down and
/// recreates ALSA nodes during a `HiFi <-> Voice Call` profile switch (up to ~750 ms total).
const PROFILE_SWITCH_RETRIES: usize = 6;
const PROFILE_SWITCH_RETRY_DELAY: Duration = Duration::from_millis(150);

mod ringer;
pub(super) mod vibration;

/// What a machine without sound control is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// No PipeWire socket in the kernel user's runtime directory.
    PipeWire,
    /// PipeWire is there, `pw-dump` or `wpctl` is not.
    Tools,
}

impl Missing {
    pub fn reason(self) -> &'static str {
        match self {
            Self::PipeWire => "PipeWire is not running for this kernel's user.",
            Self::Tools => {
                "The PipeWire tools pw-dump and wpctl are not installed on this machine."
            }
        }
    }

    pub fn refusal(self) -> DaemonError {
        let says = match self {
            Self::PipeWire => "This machine has no sound, so there is nothing to set here.",
            Self::Tools => {
                "This machine lacks the programs Chariox needs to change its sound. Ask an agent to install them, then try again."
            }
        };
        failure("sound_absent", says.to_owned())
    }
}

/// One output or input as `pw-dump` lists it.
struct Node {
    id: u32,
    target: SoundTarget,
    name: String,
    default: bool,
}

/// The audio outputs and inputs in a `pw-dump` answer. Streams of apps, video devices and the
/// other objects PipeWire lists are not sound devices. WirePlumber names the default output and
/// input by node name in the metadata object called `default`.
fn nodes(dump: &serde_json::Value) -> Vec<Node> {
    let objects = dump.as_array().map(Vec::as_slice).unwrap_or_default();
    let default_named = |key: &str| {
        objects
            .iter()
            .filter(|object| {
                object["type"] == METADATA && object["props"]["metadata.name"] == "default"
            })
            .flat_map(|object| object["metadata"].as_array().into_iter().flatten())
            .find(|entry| entry["key"] == key)
            .and_then(|entry| entry["value"]["name"].as_str())
    };
    let default_output = default_named("default.audio.sink");
    let default_input = default_named("default.audio.source");
    objects
        .iter()
        .filter(|object| object["type"] == NODE)
        .filter_map(|object| {
            let props = &object["info"]["props"];
            let (target, default) = match props["media.class"].as_str()? {
                "Audio/Sink" => (SoundTarget::Output, default_output),
                "Audio/Source" => (SoundTarget::Input, default_input),
                _ => return None,
            };
            let node_name = props["node.name"].as_str();
            Some(Node {
                id: u32::try_from(object["id"].as_u64()?).ok()?,
                target,
                name: props["node.description"].as_str().or(node_name)?.to_owned(),
                default: default.is_some() && default == node_name,
            })
        })
        .collect()
}

/// PipeWire `node.name` of the default `Audio/Source` in a `pw-dump` JSON array, verifying
/// that a matching `Audio/Source` node is actually present.
fn default_input_source_in_dump(dump: &serde_json::Value) -> Option<String> {
    let objects = dump.as_array().map(Vec::as_slice).unwrap_or_default();
    let default_name = objects
        .iter()
        .filter(|object| {
            object["type"] == METADATA && object["props"]["metadata.name"] == "default"
        })
        .flat_map(|object| object["metadata"].as_array().into_iter().flatten())
        .find(|entry| entry["key"] == "default.audio.source")
        .and_then(|entry| entry["value"]["name"].as_str())?;
    has_input_source_in_dump(dump, default_name).then(|| default_name.to_owned())
}

/// Whether `node_name` exists as an `Audio/Source` node in a `pw-dump` JSON array.
fn has_input_source_in_dump(dump: &serde_json::Value, node_name: &str) -> bool {
    let objects = dump.as_array().map(Vec::as_slice).unwrap_or_default();
    objects.iter().any(|object| {
        object["type"] == NODE
            && object["info"]["props"]["media.class"].as_str() == Some("Audio/Source")
            && object["info"]["props"]["node.name"].as_str() == Some(node_name)
    })
}

/// `wpctl get-volume` prints `Volume: 0.40`, followed by ` [MUTED]` for a muted device. The
/// volume is on the scale the shell's slider shows; above 1.00 it is boosted.
fn volume(printed: &str) -> Option<(u8, bool)> {
    let mut words = printed.strip_prefix("Volume:")?.split_whitespace();
    let volume: f64 = words.next()?.parse().ok()?;
    let muted = words.next() == Some("[MUTED]");
    Some(((volume * 100.0).round().clamp(0.0, 100.0) as u8, muted))
}

fn devices(state: &SoundState, target: SoundTarget) -> &[SoundDevice] {
    match target {
        SoundTarget::Output => &state.outputs,
        SoundTarget::Input => &state.inputs,
        SoundTarget::Ringer => &[],
    }
}

fn kind(target: SoundTarget) -> &'static str {
    match target {
        SoundTarget::Output => "sound output",
        SoundTarget::Input => "sound input",
        SoundTarget::Ringer => "ringer",
    }
}

pub struct Sound {
    runtime_dir: PathBuf,
    pw_dump: PathBuf,
    wpctl: PathBuf,
    gsettings: Option<PathBuf>,
    input_class_dir: PathBuf,
    ringer_volume_path: Option<PathBuf>,
    /// How long one run of a tool may take.
    call: Duration,
}

impl Sound {
    /// Sound control for the PipeWire in `runtime_dir` with the tools found on `tool_path`, or
    /// what this machine is missing for it.
    pub fn find(
        runtime_dir: Option<&Path>,
        tool_path: Option<&OsStr>,
        call: Duration,
        ringer_volume_path: Option<&Path>,
    ) -> Result<Self, Missing> {
        let runtime_dir = runtime_dir
            .filter(|dir| dir.join("pipewire-0").exists())
            .ok_or(Missing::PipeWire)?;
        let tool = |name: &str| {
            std::env::split_paths(tool_path?)
                .map(|dir| dir.join(name))
                .find(|file| file.is_file())
        };
        Ok(Self {
            runtime_dir: runtime_dir.to_owned(),
            pw_dump: tool("pw-dump").ok_or(Missing::Tools)?,
            wpctl: tool("wpctl").ok_or(Missing::Tools)?,
            gsettings: tool("gsettings"),
            input_class_dir: PathBuf::from("/sys/class/input"),
            ringer_volume_path: ringer_volume_path.map(Path::to_path_buf),
            call,
        })
    }

    pub(crate) fn with_input_class_dir(mut self, input_class_dir: PathBuf) -> Self {
        self.input_class_dir = input_class_dir;
        self
    }

    pub async fn run(&self, command: SoundCommand) -> Result<SoundState, DaemonError> {
        match command {
            SoundCommand::Status => self.status().await,
            SoundCommand::SetVolume { target, percent } => self.set_volume(target, percent).await,
            SoundCommand::SetMuted { target, muted } => self.set_muted(target, muted).await,
            SoundCommand::SetDefault { target, id } => self.set_default(target, id).await,
            SoundCommand::SetVibration { enabled } => self.set_vibration(enabled).await,
        }
    }

    /// PipeWire `node.name` of the active default `Audio/Source`, or `None` when absent.
    pub async fn default_input_source_name(&self) -> Result<Option<String>, DaemonError> {
        let dump = self.read(&self.pw_dump, &[]).await?;
        let dump: serde_json::Value = serde_json::from_slice(&dump).map_err(|error| {
            log_warn(
                "pw-dump did not print its JSON list",
                serde_json::json!({"error": error.to_string()}),
            );
            unavailable()
        })?;
        Ok(default_input_source_in_dump(&dump))
    }

    /// Whether a specific PipeWire `Audio/Source` `node.name` is currently present.
    pub async fn input_source_present(&self, node_name: &str) -> Result<bool, DaemonError> {
        let dump = self.read(&self.pw_dump, &[]).await?;
        let dump: serde_json::Value = serde_json::from_slice(&dump).map_err(|error| {
            log_warn(
                "pw-dump did not print its JSON list",
                serde_json::json!({"error": error.to_string()}),
            );
            unavailable()
        })?;
        Ok(has_input_source_in_dump(&dump, node_name))
    }

    /// Whether the default PipeWire audio input is muted right now (`wpctl get-volume
    /// @DEFAULT_AUDIO_SOURCE@` first for low latency, falling back to `pw-dump` + `wpctl`
    /// when symbolic resolution is unavailable).
    pub async fn default_input_muted(&self) -> Result<Option<bool>, DaemonError> {
        if let Ok(printed) = self
            .read(&self.wpctl, &["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
            .await
        {
            let printed = String::from_utf8_lossy(&printed);
            if let Some((_, muted)) = volume(&printed) {
                return Ok(Some(muted));
            }
        }
        let state = self.status().await?;
        Ok(state
            .inputs
            .iter()
            .find(|device| device.default)
            .map(|device| device.muted))
    }

    async fn status(&self) -> Result<SoundState, DaemonError> {
        let mut last_err = None;
        for attempt in 0..PROFILE_SWITCH_RETRIES {
            match self.status_once().await {
                Ok(state) => return Ok(state),
                Err(error)
                    if is_sound_unavailable(&error) && attempt + 1 < PROFILE_SWITCH_RETRIES =>
                {
                    last_err = Some(error);
                    tokio::time::sleep(PROFILE_SWITCH_RETRY_DELAY).await;
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_err.unwrap_or_else(unavailable))
    }

    async fn status_once(&self) -> Result<SoundState, DaemonError> {
        let dump = self.read(&self.pw_dump, &[]).await?;
        let dump: serde_json::Value = serde_json::from_slice(&dump).map_err(|error| {
            log_warn(
                "pw-dump did not print its JSON list",
                serde_json::json!({"error": error.to_string()}),
            );
            unavailable()
        })?;
        let nodes = nodes(&dump);
        let (volumes, ringer, vibration) = tokio::join!(
            join_all(nodes.iter().map(|node| self.volume(node.id))),
            self.read_ringer(),
            self.read_vibration(),
        );
        let mut state = SoundState {
            outputs: Vec::new(),
            inputs: Vec::new(),
            ringer: ringer?,
            vibration: vibration.value,
            vibration_error: vibration.error,
        };
        for (node, volume) in nodes.into_iter().zip(volumes) {
            let (volume_percent, muted) = volume?;
            let device = SoundDevice {
                id: node.id,
                name: node.name,
                default: node.default,
                volume_percent,
                muted,
            };
            match node.target {
                SoundTarget::Output => state.outputs.push(device),
                SoundTarget::Input => state.inputs.push(device),
                SoundTarget::Ringer => {}
            }
        }
        for devices in [&mut state.outputs, &mut state.inputs] {
            devices.sort_by(|a, b| {
                b.default
                    .cmp(&a.default)
                    .then_with(|| a.name.cmp(&b.name))
                    .then(a.id.cmp(&b.id))
            });
        }
        Ok(state)
    }

    pub(super) async fn volume(&self, id: u32) -> Result<(u8, bool), DaemonError> {
        let printed = self
            .read(&self.wpctl, &["get-volume", &id.to_string()])
            .await?;
        let printed = String::from_utf8_lossy(&printed);
        volume(&printed).ok_or_else(|| {
            log_warn(
                "wpctl did not print a volume",
                serde_json::json!({"printed": printed}),
            );
            unavailable()
        })
    }

    async fn set_volume(
        &self,
        target: SoundTarget,
        percent: u8,
    ) -> Result<SoundState, DaemonError> {
        if percent > 100 {
            return Err(failure(
                "sound_volume_invalid",
                "Volume is 0 to 100 percent. Send a percent in that range.".to_owned(),
            ));
        }
        if target == SoundTarget::Ringer {
            self.write_ringer(Some(percent), None).await?;
            return self.status().await;
        }
        let id = self.default_device(target).await?.to_string();
        let volume = format!("{:.2}", f64::from(percent) / 100.0);
        self.change(&["set-volume", &id, &volume]).await?;
        self.status().await
    }

    async fn set_muted(&self, target: SoundTarget, muted: bool) -> Result<SoundState, DaemonError> {
        if target == SoundTarget::Ringer {
            self.write_ringer(None, Some(muted)).await?;
            return self.status().await;
        }
        let id = self.default_device(target).await?.to_string();
        self.change(&["set-mute", &id, if muted { "1" } else { "0" }])
            .await?;
        self.status().await
    }

    async fn set_default(&self, target: SoundTarget, id: u32) -> Result<SoundState, DaemonError> {
        if target == SoundTarget::Ringer {
            return Err(failure(
                "sound_target_unsupported",
                "Ringer volume has no selectable device. Choose an output or input device instead."
                    .to_owned(),
            ));
        }
        let state = self.status().await?;
        if !devices(&state, target).iter().any(|device| device.id == id) {
            let kind = kind(target);
            return Err(failure(
                "sound_device_unknown",
                format!("No {kind} has the id {id}. Read the sound status and use an id it shows."),
            ));
        }
        self.change(&["set-default", &id.to_string()]).await?;
        self.status().await
    }

    async fn set_vibration(&self, enabled: bool) -> Result<SoundState, DaemonError> {
        self.write_vibration(enabled).await?;
        let state = self.status().await?;
        if state.vibration != Some(enabled) {
            log_warn(
                "vibration did not keep the requested state",
                serde_json::json!({"requested": enabled, "actual": state.vibration}),
            );
            return Err(failure(
                "sound_refused",
                "The phone did not take the vibration change. Try again.".to_owned(),
            ));
        }
        Ok(state)
    }

    async fn read_ringer(&self) -> Result<Option<RingerState>, DaemonError> {
        let Some(path) = self.ringer_volume_path.clone() else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || ringer::read(&path))
            .await
            .map_err(ringer::unavailable)?
            .map(Some)
            .map_err(ringer::unavailable)
    }

    async fn write_ringer(
        &self,
        percent: Option<u8>,
        muted: Option<bool>,
    ) -> Result<(), DaemonError> {
        let Some(path) = self.ringer_volume_path.clone() else {
            return Err(failure(
                "sound_target_unsupported",
                "This machine has no ringtone service.".to_owned(),
            ));
        };
        tokio::task::spawn_blocking(move || ringer::write(&path, percent, muted))
            .await
            .map_err(ringer::unavailable)?
            .map_err(ringer::unavailable)
    }

    /// The device volume and mute commands change: the one sound plays through or is recorded
    /// from right now.
    async fn default_device(&self, target: SoundTarget) -> Result<u32, DaemonError> {
        let state = self.status().await?;
        devices(&state, target)
            .iter()
            .find(|device| device.default)
            .map(|device| device.id)
            .ok_or_else(|| {
                let kind = kind(target);
                failure(
                    "sound_no_device",
                    format!("This machine has no {kind} right now. Connect one, then try again."),
                )
            })
    }

    /// What a tool prints when asked to read.
    async fn read(&self, tool: &Path, arguments: &[&str]) -> Result<Vec<u8>, DaemonError> {
        let output = self.tool(tool, arguments).await?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let said = String::from_utf8_lossy(&output.stderr);
        log_warn(
            "a PipeWire tool could not read the sound state",
            serde_json::json!({"tool": tool.display().to_string(), "said": said.trim()}),
        );
        Err(unavailable())
    }

    /// One change through `wpctl`; what it says when it refuses goes to the log.
    pub(super) async fn change(&self, arguments: &[&str]) -> Result<(), DaemonError> {
        let output = self.tool(&self.wpctl, arguments).await?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        log_warn(
            "wpctl refused a sound change",
            serde_json::json!({"said": said.trim()}),
        );
        Err(failure("sound_refused", refusals::SOUND.refused()))
    }

    /// Runs a tool against the kernel user's PipeWire until it ends, at most `call` long; a tool
    /// still running then is stopped. The C locale keeps `0.40` from being printed as `0,40`.
    async fn tool(&self, tool: &Path, arguments: &[&str]) -> Result<Output, DaemonError> {
        self.tool_with_bus(tool, arguments, None).await
    }

    pub(super) async fn tool_with_bus(
        &self,
        tool: &Path,
        arguments: &[&str],
        session_bus: Option<&str>,
    ) -> Result<Output, DaemonError> {
        let mut command = tokio::process::Command::new(tool);
        command
            .args(arguments)
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if let Some(address) = session_bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", address);
        }
        match tokio::time::timeout(self.call, command.bounded_output()).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => {
                log_warn(
                    "a PipeWire tool did not start",
                    serde_json::json!({"tool": tool.display().to_string(), "error": error.to_string()}),
                );
                Err(unavailable())
            }
            Err(_) => Err(failure("sound_unavailable", refusals::SOUND.timed_out())),
        }
    }
}

pub(super) const MONITOR_BACKOFF_INITIAL: Duration = Duration::from_millis(500);
pub(super) const MONITOR_BACKOFF_MAX: Duration = Duration::from_secs(30);
pub(super) const MONITOR_HEALTHY_RUN: Duration = Duration::from_secs(5);
const MONITOR_FRAME_CAP_BYTES: usize = 8 * 1024 * 1024;

/// Says each change of the sound devices, their volume, mute and defaults until the caller
/// stops waiting. PipeWire tells its clients every change of its graph and has no bus to
/// follow, so one `pw-dump --monitor` runs meanwhile and prints on each; nothing runs while
/// nobody follows. Only audio nodes and `default` audio metadata notify, so `pw-dump` and
/// `wpctl get-volume` connecting as transient PipeWire clients never trigger a feedback loop.
/// A monitor that ends (PipeWire stopped) is started again when PipeWire's socket changes,
/// with exponential backoff if it exits quickly. Ends at once on a machine without PipeWire's
/// tools.
pub async fn follow(
    runtime_dir: Option<&Path>,
    tool_path: Option<&OsStr>,
    call: Duration,
    ringer_volume_path: Option<&Path>,
    input_class_dir: &Path,
    tell: &Tell,
) {
    use notify::{EventKind, RecursiveMode, Watcher as _};
    let Some(runtime_dir) = runtime_dir else {
        return;
    };
    let _ringer_watcher = ringer_volume_path.and_then(|path| {
        let parent = path.parent()?.to_path_buf();
        if !parent.is_dir() && std::fs::create_dir_all(&parent).is_err() {
            return None;
        }
        let file_name = path.file_name()?.to_os_string();
        let notify_tell = tell.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let relevant = event.is_ok_and(|ev| {
                    !matches!(ev.kind, EventKind::Access(_))
                        && (ev.paths.is_empty()
                            || ev
                                .paths
                                .iter()
                                .any(|p| p.file_name() == Some(file_name.as_os_str())))
                });
                if relevant {
                    notify_tell.changed();
                }
            })
            .ok()?;
        watcher.watch(&parent, RecursiveMode::NonRecursive).ok()?;
        Some(watcher)
    });
    let _vibration_watcher = vibration::watch_dconf(input_class_dir, tell);
    let (socket_changed, mut socket_changes) = tokio::sync::mpsc::channel(1);
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let socket = event.is_ok_and(|event| {
            !matches!(event.kind, EventKind::Access(_))
                && event.paths.iter().any(|path| {
                    path.file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| name == "pipewire-0")
                })
        });
        if socket {
            let _ = socket_changed.try_send(());
        }
    });
    let watching = watcher.and_then(|mut watcher| {
        watcher.watch(runtime_dir, RecursiveMode::NonRecursive)?;
        Ok(watcher)
    });
    let Ok(_watcher) = watching else {
        return;
    };
    let mut backoff: Option<Duration> = None;
    loop {
        while socket_changes.try_recv().is_ok() {}
        match Sound::find(Some(runtime_dir), tool_path, call, ringer_volume_path) {
            Ok(sound) => {
                let started = tokio::time::Instant::now();
                let mut filter = SoundMonitorFilter::default();
                if let Some(mut printed) = sound.monitor() {
                    let mut framer = SoundMonitorFramer::default();
                    let mut chunk = [0u8; 4096];
                    while let Ok(read) = printed.read(&mut chunk).await {
                        if read == 0 {
                            break;
                        }
                        framer.push(&chunk[..read], |frame| {
                            if filter.apply_frame(frame) {
                                tell.changed();
                            }
                        });
                    }
                }
                if filter.saw_initial {
                    // The monitor ended after running: sound is gone or about to come back changed.
                    tell.changed();
                }
                if started.elapsed() >= MONITOR_HEALTHY_RUN {
                    backoff = None;
                } else {
                    backoff = Some(backoff.map_or(MONITOR_BACKOFF_INITIAL, |current| {
                        (current * 2).min(MONITOR_BACKOFF_MAX)
                    }));
                }
            }
            Err(Missing::Tools) => return,
            Err(Missing::PipeWire) => {
                backoff = None;
            }
        }
        if !wait_for_pipewire_restart(&mut socket_changes, backoff).await {
            return;
        }
    }
}

/// Waits for PipeWire's socket to change before starting another monitor, applying exponential
/// backoff only when a previous monitor exited quickly so a broken PipeWire cannot spin-respawn.
pub(super) async fn wait_for_pipewire_restart(
    socket_changes: &mut tokio::sync::mpsc::Receiver<()>,
    backoff: Option<Duration>,
) -> bool {
    if socket_changes.recv().await.is_none() {
        return false;
    }
    if let Some(delay) = backoff {
        tokio::time::sleep(delay).await;
    }
    true
}

/// Frames complete top-level JSON arrays from `pw-dump --monitor`'s stdout stream so chunks
/// split across reads (or multiple arrays per read) are parsed cleanly.
#[derive(Default)]
pub(super) struct SoundMonitorFramer {
    buffer: Vec<u8>,
    started: bool,
    depth: usize,
    in_string: bool,
    escape: bool,
}

impl SoundMonitorFramer {
    pub(super) fn push(&mut self, bytes: &[u8], mut on_frame: impl FnMut(&[u8])) {
        for &byte in bytes {
            if !self.started {
                if byte == b'[' {
                    self.buffer.clear();
                    self.buffer.push(byte);
                    self.started = true;
                    self.depth = 1;
                    self.in_string = false;
                    self.escape = false;
                }
                continue;
            }
            if self.buffer.len() >= MONITOR_FRAME_CAP_BYTES {
                // Bound memory if a broken tool emits unbounded non-JSON output.
                self.buffer.clear();
                self.started = false;
                self.depth = 0;
                self.in_string = false;
                self.escape = false;
                on_frame(b"");
                continue;
            }
            self.buffer.push(byte);
            if self.in_string {
                if self.escape {
                    self.escape = false;
                } else if byte == b'\\' {
                    self.escape = true;
                } else if byte == b'"' {
                    self.in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => self.in_string = true,
                b'[' | b'{' => self.depth += 1,
                b']' | b'}' => {
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth == 0 {
                        let frame = std::mem::take(&mut self.buffer);
                        self.started = false;
                        on_frame(&frame);
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TrackedSoundObject {
    Node {
        media_class: String,
        node_name: Option<String>,
        description: Option<String>,
        props_params: serde_json::Value,
    },
    AudioDevice {
        route_params: serde_json::Value,
        profile_params: serde_json::Value,
    },
    DefaultMetadata {
        default_sink: Option<String>,
        default_source: Option<String>,
    },
    UntypedProps {
        props_params: serde_json::Value,
    },
}

#[derive(Default)]
struct SoundMonitorFilter {
    saw_initial: bool,
    tracked: HashMap<u64, TrackedSoundObject>,
    ignored: HashSet<u64>,
}

impl SoundMonitorFilter {
    fn apply_frame(&mut self, frame: &[u8]) -> bool {
        let Ok(objects) = serde_json::from_slice::<Vec<serde_json::Value>>(frame) else {
            return true;
        };
        let mut changed = false;
        for object in &objects {
            if self.apply_object(object) {
                changed = true;
            }
        }
        if !self.saw_initial {
            self.saw_initial = true;
            return true;
        }
        changed
    }

    fn apply_object(&mut self, object: &serde_json::Value) -> bool {
        let Some(id) = object["id"].as_u64() else {
            return false;
        };
        if object.get("info").is_some_and(serde_json::Value::is_null)
            && object.get("type").is_none()
            && object.get("metadata").is_none()
        {
            if self.ignored.remove(&id) {
                return false;
            }
            return self.tracked.remove(&id).is_some();
        }

        match object["type"].as_str() {
            Some(NODE) => {
                let props = &object["info"]["props"];
                match props["media.class"].as_str() {
                    Some(class @ ("Audio/Sink" | "Audio/Source")) => {
                        self.ignored.remove(&id);
                        let next = TrackedSoundObject::Node {
                            media_class: class.to_owned(),
                            node_name: props["node.name"].as_str().map(str::to_owned),
                            description: props["node.description"].as_str().map(str::to_owned),
                            props_params: object
                                .pointer("/info/params/Props")
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                        };
                        if self.tracked.get(&id) == Some(&next) {
                            false
                        } else {
                            self.tracked.insert(id, next);
                            true
                        }
                    }
                    Some(_) => {
                        self.ignored.insert(id);
                        self.tracked.remove(&id).is_some()
                    }
                    None => {
                        if self.ignored.contains(&id) {
                            return false;
                        }
                        if let (
                            Some(TrackedSoundObject::Node { props_params, .. }),
                            Some(new_props),
                        ) = (
                            self.tracked.get_mut(&id),
                            object.pointer("/info/params/Props"),
                        ) {
                            if props_params != new_props {
                                *props_params = new_props.clone();
                                return true;
                            }
                        }
                        false
                    }
                }
            }
            Some(DEVICE) => {
                // On ALSA/UCM hardware mixers (such as phones), WirePlumber updates volume/mute
                // via `SPA_PARAM_Route` (`info.params.Route`) and profile switches via `Profile`
                // on `PipeWire:Interface:Device` (`media.class == "Audio/Device"`).
                let props = &object["info"]["props"];
                match props["media.class"].as_str() {
                    Some("Audio/Device") => {
                        self.ignored.remove(&id);
                        let next = TrackedSoundObject::AudioDevice {
                            route_params: object
                                .pointer("/info/params/Route")
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                            profile_params: object
                                .pointer("/info/params/Profile")
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                        };
                        if self.tracked.get(&id) == Some(&next) {
                            false
                        } else {
                            self.tracked.insert(id, next);
                            true
                        }
                    }
                    Some(_) => {
                        // Video/Device (libcamera) and other non-audio devices.
                        self.ignored.insert(id);
                        self.tracked.remove(&id).is_some()
                    }
                    None => {
                        if self.ignored.contains(&id) {
                            return false;
                        }
                        if let Some(TrackedSoundObject::AudioDevice {
                            route_params,
                            profile_params,
                        }) = self.tracked.get_mut(&id)
                        {
                            let mut changed = false;
                            if let Some(new_route) = object.pointer("/info/params/Route") {
                                if route_params != new_route {
                                    *route_params = new_route.clone();
                                    changed = true;
                                }
                            }
                            if let Some(new_profile) = object.pointer("/info/params/Profile") {
                                if profile_params != new_profile {
                                    *profile_params = new_profile.clone();
                                    changed = true;
                                }
                            }
                            return changed;
                        }
                        false
                    }
                }
            }
            Some(METADATA) => {
                let is_default = object["props"]["metadata.name"].as_str() == Some("default")
                    || (object["props"]["metadata.name"].is_null()
                        && matches!(
                            self.tracked.get(&id),
                            Some(TrackedSoundObject::DefaultMetadata { .. })
                        ));
                if is_default {
                    self.ignored.remove(&id);
                    let next = default_metadata_state(object);
                    if self.tracked.get(&id) == Some(&next) {
                        false
                    } else {
                        self.tracked.insert(id, next);
                        true
                    }
                } else {
                    self.ignored.insert(id);
                    self.tracked.remove(&id).is_some()
                }
            }
            Some(_) => {
                // Transient clients (`pw-dump`, `wpctl`), links, ports, factories, modules, etc.
                self.ignored.insert(id);
                self.tracked.remove(&id).is_some()
            }
            None => {
                if self.ignored.contains(&id) {
                    return false;
                }
                if let Some(TrackedSoundObject::AudioDevice {
                    route_params,
                    profile_params,
                }) = self.tracked.get_mut(&id)
                {
                    let mut changed = false;
                    if let Some(new_route) = object.pointer("/info/params/Route") {
                        if route_params != new_route {
                            *route_params = new_route.clone();
                            changed = true;
                        }
                    }
                    if let Some(new_profile) = object.pointer("/info/params/Profile") {
                        if profile_params != new_profile {
                            *profile_params = new_profile.clone();
                            changed = true;
                        }
                    }
                    if changed {
                        return true;
                    }
                }
                if let Some(new_props) = object.pointer("/info/params/Props") {
                    return match self.tracked.get_mut(&id) {
                        Some(
                            TrackedSoundObject::Node { props_params, .. }
                            | TrackedSoundObject::UntypedProps { props_params },
                        ) => {
                            if props_params != new_props {
                                *props_params = new_props.clone();
                                true
                            } else {
                                false
                            }
                        }
                        _ => {
                            self.tracked.insert(
                                id,
                                TrackedSoundObject::UntypedProps {
                                    props_params: new_props.clone(),
                                },
                            );
                            true
                        }
                    };
                }
                if object.get("metadata").is_some()
                    && matches!(
                        self.tracked.get(&id),
                        Some(TrackedSoundObject::DefaultMetadata { .. })
                    )
                {
                    let next = default_metadata_state(object);
                    if self.tracked.get(&id) == Some(&next) {
                        return false;
                    }
                    self.tracked.insert(id, next);
                    return true;
                }
                false
            }
        }
    }
}

fn default_metadata_state(object: &serde_json::Value) -> TrackedSoundObject {
    let entries = object["metadata"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let find = |key: &str| {
        entries
            .iter()
            .find(|entry| entry["key"] == key)
            .and_then(|entry| entry["value"]["name"].as_str())
            .map(str::to_owned)
    };
    TrackedSoundObject::DefaultMetadata {
        default_sink: find("default.audio.sink"),
        default_source: find("default.audio.source"),
    }
}

impl Sound {
    /// Starts `pw-dump --monitor`, which prints PipeWire's objects and then every change of
    /// them, and hands over what it prints. The monitor is stopped when that is dropped.
    pub(super) fn monitor(&self) -> Option<MonitorOutput> {
        let child = tokio::process::Command::new(&self.pw_dump)
            .arg("--monitor")
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut child) => {
                let printed = child.stdout.take()?;
                Some(MonitorOutput {
                    printed,
                    _child: child,
                })
            }
            Err(error) => {
                log_warn(
                    "the PipeWire monitor did not start",
                    serde_json::json!({"tool": self.pw_dump.display().to_string(), "error": error.to_string()}),
                );
                None
            }
        }
    }
}

/// What a running monitor prints; dropping it stops the monitor.
pub(super) struct MonitorOutput {
    printed: tokio::process::ChildStdout,
    _child: tokio::process::Child,
}

impl MonitorOutput {
    pub(super) async fn read(&mut self, chunk: &mut [u8]) -> std::io::Result<usize> {
        use tokio::io::AsyncReadExt as _;
        self.printed.read(chunk).await
    }
}

fn failure(code: &str, message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message,
    }
}

fn is_sound_unavailable(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::MachineRequest { code, .. } if code == "sound_unavailable"
    )
}

fn unavailable() -> DaemonError {
    failure("sound_unavailable", refusals::SOUND.unanswered())
}

#[cfg(test)]
mod hey_phone_source_tests {
    use super::*;

    #[test]
    fn row_1409_default_and_present_input_source_resolve_exact_node_name() {
        let dump = serde_json::json!([
            {
                "id": 1,
                "type": "PipeWire:Interface:Metadata",
                "props": { "metadata.name": "default" },
                "metadata": [
                    { "key": "default.audio.source", "value": { "name": "virtual-mic" } }
                ]
            },
            {
                "id": 42,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source",
                        "node.name": "virtual-mic",
                        "node.description": "Virtual Microphone"
                    }
                }
            },
            {
                "id": 43,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source",
                        "node.name": "alsa_input.builtin",
                        "node.description": "Built-in Audio"
                    }
                }
            }
        ]);
        assert_eq!(
            default_input_source_in_dump(&dump).as_deref(),
            Some("virtual-mic")
        );
        assert!(has_input_source_in_dump(&dump, "virtual-mic"));
        assert!(has_input_source_in_dump(&dump, "alsa_input.builtin"));
        assert!(!has_input_source_in_dump(&dump, "missing-mic"));
    }
}
