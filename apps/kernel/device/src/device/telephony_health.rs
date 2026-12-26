// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Whether incoming calls still reach this phone, as its device pack says. A pack that repairs lost
//! calls writes the outcome to the file its manifest names (`telephony.health_file`). The kernel only
//! reads it: once at the start and whenever the file is replaced.
use super::{log_warn, DeviceCondition, DeviceServices, DeviceSignal};
use notify::{EventKind, RecursiveMode, Watcher as _};
use serde::Deserialize;
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use tokio::sync::mpsc;

const HEALTH_VERSION: u32 = 1;
const HEALTH_MAX_BYTES: u64 = 4 * 1024;
const REASON_MODEM_UNRESPONSIVE: &str = "modem_unresponsive";
const TELEPHONY_CONDITIONS: [DeviceCondition; 2] = [
    DeviceCondition::IncomingCallsFailed,
    DeviceCondition::ModemServiceFailed,
];

#[derive(Deserialize)]
struct Health {
    version: u32,
    /// The pack gave up: the person has to act.
    notify: bool,
    /// Why the pack gave up, when `notify` is true.
    #[serde(default)]
    reason: Option<String>,
}

/// What the file says, if it is there and says something this kernel understands.
/// Returns `Ok(Some(None))` when healthy, `Ok(Some(Some(condition)))` when a failure holds,
/// and `Ok(None)` when the file does not exist.
fn read(file: &Path) -> Result<Option<Option<DeviceCondition>>, String> {
    // Neither a link to another file nor a pipe that would block is followed.
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file);
    let opened = match opened {
        Ok(opened) => opened,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !opened.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("not a regular file".into());
    }
    let mut text = Vec::new();
    opened
        .take(HEALTH_MAX_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(|error| error.to_string())?;
    if text.len() as u64 > HEALTH_MAX_BYTES {
        return Err("too long".into());
    }
    let health: Health = serde_json::from_slice(&text).map_err(|error| error.to_string())?;
    if health.version != HEALTH_VERSION {
        return Err(format!("version {} is not known", health.version));
    }
    let active = if !health.notify {
        None
    } else if health.reason.as_deref() == Some(REASON_MODEM_UNRESPONSIVE) {
        Some(DeviceCondition::ModemServiceFailed)
    } else {
        Some(DeviceCondition::IncomingCallsFailed)
    };
    Ok(Some(active))
}

/// Tells `changed` when `file` or a folder on the way to it changes. A folder that does not exist
/// yet is waited for in the nearest one that does.
fn follow(file: &Path, changed: mpsc::Sender<()>) -> notify::Result<notify::RecommendedWatcher> {
    let nearest = || {
        let folder = file.ancestors().skip(1).find(|folder| folder.is_dir());
        folder.unwrap_or(Path::new("/"))
    };
    let followed = file.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // A watch that lost events may have missed this one.
        let relevant = event.map_or(true, |event| {
            !matches!(event.kind, EventKind::Access(_))
                && (event.paths.is_empty()
                    || event.paths.iter().any(|path| followed.starts_with(path)))
        });
        if relevant {
            // A full queue already holds the reading this change asks for.
            let _ = changed.try_send(());
        }
    })?;
    // A folder made or removed while the watch was being set up reached nobody: then the nearest
    // one is looked for again.
    let mut folder = nearest();
    loop {
        let watched = watcher.watch(folder, RecursiveMode::NonRecursive);
        let now = nearest();
        if now == folder {
            return watched.map(|()| watcher);
        }
        folder = now;
    }
}

impl DeviceServices {
    /// Reports whether the pack gave up repairing lost calls, when that is first known and when it
    /// changes. A file that is missing or says nothing usable changes nothing. Ends at once on a
    /// machine whose pack names no file.
    pub async fn watch_telephony_health(&self, signals: mpsc::Sender<DeviceSignal>) {
        let Some(file) = self.environment.devices.telephony_health_file() else {
            return;
        };
        let (changed, mut changes) = mpsc::channel(1);
        let mut said: [Option<bool>; 2] = [None, None];
        let mut refused = None;
        loop {
            // Followed anew after every change, since the folder may be another one now, and before
            // the file is read, so no change is missed between.
            let _watcher = match follow(&file, changed.clone()) {
                Ok(watcher) => watcher,
                Err(error) => {
                    log_warn(
                        "the telephony health file cannot be followed",
                        serde_json::json!({"file": file, "error": error.to_string()}),
                    );
                    return;
                }
            };
            let (active, error) = match read(&file) {
                Ok(active) => (active, None),
                Err(error) => (None, Some(error)),
            };
            if let Some(error) = error.as_ref().filter(|_| error != refused) {
                log_warn(
                    "the telephony health file is not used",
                    serde_json::json!({"file": file, "error": error}),
                );
            }
            refused = error;
            if let Some(active) = active {
                for (index, condition) in TELEPHONY_CONDITIONS.into_iter().enumerate() {
                    let holds = active == Some(condition);
                    if said[index] != Some(holds) {
                        said[index] = Some(holds);
                        let signal = DeviceSignal::Condition { condition, holds };
                        if signals.send(signal).await.is_err() {
                            return;
                        }
                    }
                }
            }
            changes.recv().await;
        }
    }
}
