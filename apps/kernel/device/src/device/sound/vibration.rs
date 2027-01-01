// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Global phone vibration via feedbackd's `max-haptic-strength` GSetting (`0.0` = off, `1.0` = on).
//! Reading never writes or resets the setting so a phone already turned off stays off across updates.
use super::{failure, log_warn, refusals, DaemonError, Sound, Tell};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const FEEDBACKD_SCHEMA: &str = "org.sigxcpu.feedbackd";
const MAX_HAPTIC_STRENGTH: &str = "max-haptic-strength";
const VIBRATION_UNREADABLE: &str = "Couldn’t read the vibration setting.";
const VIBRATION_TIMED_OUT: &str = "Reading the vibration setting timed out.";

pub(super) struct VibrationRead {
    pub value: Option<bool>,
    pub error: Option<String>,
}

impl VibrationRead {
    fn absent() -> Self {
        Self {
            value: None,
            error: None,
        }
    }

    fn unreadable(reason: &str) -> Self {
        Self {
            value: None,
            error: Some(reason.to_owned()),
        }
    }
}

pub fn unsupported() -> DaemonError {
    failure(
        "sound_vibration_unsupported",
        "This machine does not have vibration control.".to_owned(),
    )
}

fn missing_schema(stderr: &str) -> bool {
    stderr.contains("No such schema")
        || stderr.contains("No such key")
        || stderr.contains("No schemas installed")
}

/// Parses `gsettings get org.sigxcpu.feedbackd max-haptic-strength` (`0.0` -> false, `> 0.0` -> true).
pub(super) fn parse_strength(printed: &str) -> Option<bool> {
    let value: f64 = printed.trim().parse().ok()?;
    value.is_finite().then_some(value > 0.0)
}

/// Whether the machine exposes a vibration motor in sysfs:
/// - input force-feedback (`<input_class_dir>/input*/capabilities/ff` non-zero, e.g. `pmi8998_haptics`,
///   `gpio-vibra`, `drv260x`, or a Linux `uinput` FF device),
/// - `<sys>/class/haptics/*`,
/// - `<sys>/class/leds/*` whose name contains `vibrat` or `haptic`, or
/// - `<sys>/devices/virtual/timed_output/vibrator`.
pub(super) fn has_vibration_motor(input_class_dir: &Path) -> bool {
    if let Ok(entries) = std::fs::read_dir(input_class_dir) {
        for entry in entries.flatten() {
            let ff = entry.path().join("capabilities/ff");
            if let Ok(mask) = std::fs::read_to_string(ff) {
                if mask
                    .chars()
                    .any(|ch| matches!(ch, '1'..='9' | 'a'..='f' | 'A'..='F'))
                {
                    return true;
                }
            }
        }
    }
    if let Some(class_dir) = input_class_dir
        .parent()
        .filter(|dir| dir.file_name().and_then(|n| n.to_str()) == Some("class"))
    {
        if let Ok(mut entries) = std::fs::read_dir(class_dir.join("haptics")) {
            if entries.any(|entry| entry.is_ok()) {
                return true;
            }
        }
        if let Ok(entries) = std::fs::read_dir(class_dir.join("leds")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.contains("vibrat") || name.contains("haptic") {
                    return true;
                }
            }
        }
        if let Some(sys_root) = class_dir.parent() {
            if sys_root
                .join("devices/virtual/timed_output/vibrator")
                .exists()
            {
                return true;
            }
        }
    }
    false
}

/// Keeps at most one non-recursive inotify watch alive for `dconf/user` on machines with a
/// vibration motor, releasing any watcher or pending upgrade task on drop.
pub(in crate::device) struct DconfWatcher {
    _watcher: Option<RecommendedWatcher>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for DconfWatcher {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

fn config_home_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
}

fn watch_dconf_dir_non_recursive(dconf_dir: &Path, tell: Tell) -> Option<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let relevant = event.is_ok_and(|ev| {
            !matches!(ev.kind, EventKind::Access(_))
                && (ev.paths.is_empty()
                    || ev
                        .paths
                        .iter()
                        .any(|p| p.file_name().and_then(OsStr::to_str) == Some("user")))
        });
        if relevant {
            tell.changed();
        }
    })
    .ok()?;
    watcher.watch(dconf_dir, RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

/// Watches `dconf/user` only when this machine has a vibration motor, and never recursively.
/// When `~/.config/dconf` does not exist yet on a fresh profile, watches `~/.config`
/// non-recursively (one watch, zero subdirectories) and switches to watching only
/// `~/.config/dconf` non-recursively as soon as `dconf` appears.
pub(super) fn watch_dconf(input_class_dir: &Path, tell: &Tell) -> Option<DconfWatcher> {
    let config_dir = config_home_dir();
    watch_dconf_in(input_class_dir, config_dir.as_deref(), tell)
}

pub(in crate::device) fn watch_dconf_in(
    input_class_dir: &Path,
    config_dir: Option<&Path>,
    tell: &Tell,
) -> Option<DconfWatcher> {
    if !has_vibration_motor(input_class_dir) {
        return None;
    }
    let config_dir = config_dir?.to_path_buf();
    let dconf_dir = config_dir.join("dconf");
    if dconf_dir.is_dir() {
        return Some(DconfWatcher {
            _watcher: Some(watch_dconf_dir_non_recursive(&dconf_dir, tell.clone())?),
            task: None,
        });
    }
    if !config_dir.is_dir() {
        return None;
    }
    let (created_tx, mut created_rx) = tokio::sync::mpsc::channel(1);
    let mut parent_watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let created = event.is_ok_and(|ev| {
                !matches!(ev.kind, EventKind::Access(_))
                    && (ev.paths.is_empty()
                        || ev
                            .paths
                            .iter()
                            .any(|p| p.file_name().and_then(OsStr::to_str) == Some("dconf")))
            });
            if created {
                let _ = created_tx.try_send(());
            }
        })
        .ok()?;
    parent_watcher
        .watch(&config_dir, RecursiveMode::NonRecursive)
        .ok()?;
    let tell = tell.clone();
    let task = tokio::spawn(async move {
        while !dconf_dir.is_dir() {
            if created_rx.recv().await.is_none() {
                return;
            }
        }
        // Release the `~/.config` watch immediately once `~/.config/dconf` exists, attach the
        // non-recursive watch on `~/.config/dconf`, and then notify so no write in between is missed.
        drop(parent_watcher);
        let Some(_dconf_watcher) = watch_dconf_dir_non_recursive(&dconf_dir, tell.clone()) else {
            return;
        };
        tell.changed();
        std::future::pending::<()>().await;
    });
    Some(DconfWatcher {
        _watcher: None,
        task: Some(task),
    })
}

fn session_bus_address(runtime_dir: &Path) -> Option<String> {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|value| !value.is_empty()) {
        return None;
    }
    let socket = runtime_dir.join("bus");
    socket
        .exists()
        .then(|| format!("unix:path={}", socket.display()))
}

impl Sound {
    /// Reads global vibration state without failing the surrounding Sound status when a motor is
    /// present and `gsettings` errors, times out, or returns an unparseable value.
    pub(super) async fn read_vibration(&self) -> VibrationRead {
        if !has_vibration_motor(&self.input_class_dir) {
            return VibrationRead::absent();
        }
        let Some(gsettings) = &self.gsettings else {
            return VibrationRead::absent();
        };
        let bus = session_bus_address(&self.runtime_dir);
        let output = match self
            .tool_with_bus(
                gsettings,
                &["get", FEEDBACKD_SCHEMA, MAX_HAPTIC_STRENGTH],
                bus.as_deref(),
            )
            .await
        {
            Ok(output) => output,
            Err(error) => {
                let reason = if error.to_string().contains(&refusals::SOUND.timed_out()) {
                    VIBRATION_TIMED_OUT
                } else {
                    VIBRATION_UNREADABLE
                };
                return VibrationRead::unreadable(reason);
            }
        };
        if output.status.success() {
            let printed = String::from_utf8_lossy(&output.stdout);
            return match parse_strength(&printed) {
                Some(enabled) => VibrationRead {
                    value: Some(enabled),
                    error: None,
                },
                None => {
                    log_warn(
                        "gsettings did not print a vibration strength",
                        serde_json::json!({"printed": printed.trim()}),
                    );
                    VibrationRead::unreadable(VIBRATION_UNREADABLE)
                }
            };
        }
        let said = String::from_utf8_lossy(&output.stderr);
        if missing_schema(&said) {
            return VibrationRead::absent();
        }
        log_warn(
            "gsettings could not read vibration state",
            serde_json::json!({"said": said.trim()}),
        );
        VibrationRead::unreadable(VIBRATION_UNREADABLE)
    }

    pub(super) async fn write_vibration(&self, enabled: bool) -> Result<(), DaemonError> {
        if !has_vibration_motor(&self.input_class_dir) {
            return Err(unsupported());
        }
        let Some(gsettings) = &self.gsettings else {
            return Err(unsupported());
        };
        let bus = session_bus_address(&self.runtime_dir);
        let value = if enabled { "1.0" } else { "0.0" };
        let output = self
            .tool_with_bus(
                gsettings,
                &["set", FEEDBACKD_SCHEMA, MAX_HAPTIC_STRENGTH, value],
                bus.as_deref(),
            )
            .await?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        if missing_schema(&said) {
            return Err(unsupported());
        }
        log_warn(
            "gsettings refused a vibration change",
            serde_json::json!({"said": said.trim()}),
        );
        Err(failure(
            "sound_refused",
            "The phone did not take the vibration change. Try again.".to_owned(),
        ))
    }
}
