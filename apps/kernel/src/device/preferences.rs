//! Settings the system services cannot reconstruct after a kernel restart.
use super::{DaemonError, DeviceResult, DeviceServices};
use crate::local::{NotificationsCommand, NotificationsState};
use crate::session::unix_epoch_ms;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::fs;

fn unavailable(error: impl std::fmt::Display) -> DaemonError {
    super::log_warn(
        "Could not access device settings",
        serde_json::json!({"error":error.to_string()}),
    );
    DaemonError::MachineRequest {
        code: "device_settings_unavailable".into(),
        message:
            "Could not read or save device settings. Check the kernel's storage and try again."
                .into(),
    }
}

const SHELL_NOTIFICATION_IDS: &str = "shell-notifications.json";

#[derive(Default, Deserialize, Serialize)]
struct Quiet {
    started_at_ms: Option<u64>,
    // The shell can be absent through several quiet periods. Never replay a notice
    // from an earlier one just because the person toggled the switch again.
    completed: Vec<std::ops::Range<u64>>,
}

impl DeviceServices {
    pub(super) async fn setting<T: DeserializeOwned + Default>(
        &self,
        name: &str,
    ) -> Result<T, DaemonError> {
        match fs::read(self.environment.settings_dir.join(name)).await {
            Ok(data) => serde_json::from_slice(&data).map_err(unavailable),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(unavailable(error)),
        }
    }

    // The caller holds the lock for this setting through the entire change.
    pub(super) async fn save_setting(
        &self,
        name: &str,
        value: &impl Serialize,
    ) -> Result<(), DaemonError> {
        let dir = &self.environment.settings_dir;
        fs::create_dir_all(dir).await.map_err(unavailable)?;
        let temp = dir.join(format!("{name}.tmp"));
        let data = serde_json::to_vec(value).map_err(unavailable)?;
        fs::write(&temp, data).await.map_err(unavailable)?;
        fs::rename(temp, dir.join(name)).await.map_err(unavailable)
    }

    pub(super) async fn notifications(
        &self,
        command: NotificationsCommand,
    ) -> Result<DeviceResult, DaemonError> {
        let _lock = self.notification_lock.lock().await;
        let mut quiet: Quiet = self.setting("notifications.json").await?;
        if let NotificationsCommand::SetDoNotDisturb { enabled } = command {
            if quiet.started_at_ms.is_some() != enabled {
                let now = unix_epoch_ms();
                if let Some(start) = quiet.started_at_ms.take() {
                    quiet.completed.push(start..now);
                } else {
                    quiet.started_at_ms = Some(now);
                }
                self.save_setting("notifications.json", &quiet).await?;
            }
        }
        Ok(DeviceResult::Notifications {
            notifications: NotificationsState {
                do_not_disturb: quiet.started_at_ms.is_some(),
            },
        })
    }

    /// Whether Do Not Disturb is active right now. Fails closed to `true` on read error so a
    /// storage fault never wakes or reveals notifications on a quiet device.
    pub(crate) async fn do_not_disturb(&self) -> bool {
        let _lock = self.notification_lock.lock().await;
        match self.setting::<Quiet>("notifications.json").await {
            Ok(quiet) => quiet.started_at_ms.is_some(),
            Err(_) => true,
        }
    }

    /// What the shell task keeps across kernel restarts about the notifications the shell shows
    /// (card ids and shell ids, never a card's words): `None` when nothing was kept (a first
    /// start), `Some(Err(why))` when what was kept is not a `T`.
    pub(crate) async fn shell_notification_ids<T: DeserializeOwned>(
        &self,
    ) -> Option<Result<T, String>> {
        match fs::read(self.environment.settings_dir.join(SHELL_NOTIFICATION_IDS)).await {
            Ok(data) => Some(serde_json::from_slice(&data).map_err(|error| error.to_string())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some(Err(error.to_string())),
        }
    }

    /// Only the shell task writes these ids. A failed save is logged (by `save_setting`), and
    /// the next change saves again.
    pub(crate) async fn save_shell_notification_ids(&self, ids: &impl Serialize) {
        let _ = self.save_setting(SHELL_NOTIFICATION_IDS, ids).await;
    }

    /// Keep periods that could still cover an Inbox card, including a snoozed one.
    /// A settings read failure must never turn a quiet phone into one that rings.
    pub(crate) async fn quiet_periods_ms(&self, oldest_card_ms: u64) -> Vec<std::ops::Range<u64>> {
        let _lock = self.notification_lock.lock().await;
        let mut quiet = match self.setting::<Quiet>("notifications.json").await {
            Ok(quiet) if quiet.started_at_ms.is_none() => quiet,
            _ => return std::iter::once(0..u64::MAX).collect(),
        };
        let count = quiet.completed.len();
        quiet.completed.retain(|period| period.end > oldest_card_ms);
        if count != quiet.completed.len() {
            // A failed cleanup is logged by save_setting and retried on the next Inbox read.
            let _ = self.save_setting("notifications.json", &quiet).await;
        }
        quiet.completed
    }
}
