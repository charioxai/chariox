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

#[derive(Default, Deserialize, Serialize)]
struct Quiet {
    enabled: bool,
    started_at_ms: u64,
    // A card can reach the shell after Do not disturb ends, even when it arrived during it.
    ended_at_ms: u64,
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
            if quiet.enabled != enabled {
                quiet.enabled = enabled;
                if enabled {
                    quiet.started_at_ms = unix_epoch_ms();
                } else {
                    quiet.ended_at_ms = unix_epoch_ms();
                }
                self.save_setting("notifications.json", &quiet).await?;
            }
        }
        Ok(DeviceResult::Notifications {
            notifications: NotificationsState {
                do_not_disturb: quiet.enabled,
            },
        })
    }

    /// When banners and sounds must be suppressed. A settings read failure must never
    /// turn a quiet phone into one that rings.
    pub(crate) async fn quiet_period_ms(&self) -> std::ops::Range<u64> {
        match self.setting::<Quiet>("notifications.json").await {
            Ok(quiet) if !quiet.enabled => quiet.started_at_ms..quiet.ended_at_ms,
            _ => 0..u64::MAX,
        }
    }
}
