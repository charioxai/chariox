//! Airplane mode preserves the person's three radio switches, even across a kernel restart.
use super::bluetooth::Bluetooth;
use super::signals::{Place, Watched};
use super::{log_warn, uncached, DaemonError, DeviceResult, DeviceServices, BLUETOOTH, NETWORK};
use crate::local::{AirplaneCommand, AirplaneState};
use serde::{Deserialize, Serialize};

const SAVED: &str = "airplane.json";
pub(super) const PANEL: &[Watched] = &[
    Watched {
        service: NETWORK,
        objects: Place::At("/org/freedesktop/NetworkManager"),
        properties: &[(NETWORK.0, &["WirelessEnabled", "WwanEnabled"])],
        levels: &[],
        signals: &[],
        object_manager: None,
    },
    Watched {
        service: BLUETOOTH,
        objects: Place::Under("/org/bluez"),
        properties: &[("org.bluez.Adapter1", &["Powered"])],
        levels: &[],
        signals: &[],
        object_manager: Some("/"),
    },
];

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait Radios {
    #[zbus(property)]
    fn wireless_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wireless_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn wwan_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wwan_enabled(&self, enabled: bool) -> zbus::Result<()>;
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Switches {
    wifi: bool,
    mobile: bool,
    bluetooth: bool,
}

impl Switches {
    fn restored_externally(self, current: Self) -> bool {
        // Re-enabling cellular WWAN (e.g. via nmcli radio wwan on or cellular failsafe)
        // or restoring every radio saved before airplane mode ends airplane mode.
        // Turning Wi-Fi or Bluetooth on alone keeps airplane mode active for in-flight use.
        current.mobile
            || (self != Self::default()
                && (!self.wifi || current.wifi)
                && (!self.mobile || current.mobile)
                && (!self.bluetooth || current.bluetooth))
    }

    fn merge(self, current: Self) -> Self {
        Self {
            wifi: self.wifi || current.wifi,
            mobile: self.mobile || current.mobile,
            bluetooth: self.bluetooth || current.bluetooth,
        }
    }
}

fn refused(error: zbus::Error) -> DaemonError {
    log_warn(
        "NetworkManager refused a radio switch",
        serde_json::json!({"error":super::error_name(&error)}),
    );
    DaemonError::MachineRequest {
        code: "airplane_refused".into(),
        message: "NetworkManager could not read or change the radios. Try again.".into(),
    }
}

struct Owners<'a> {
    manager: RadiosProxy<'a>,
    bluez: Bluetooth<'a>,
}

impl Owners<'_> {
    async fn read(&self) -> Result<Switches, DaemonError> {
        Ok(Switches {
            wifi: self.manager.wireless_enabled().await.map_err(refused)?,
            mobile: self.manager.wwan_enabled().await.map_err(refused)?,
            bluetooth: self.bluez.powered().await?,
        })
    }

    async fn apply(&self, from: Switches, to: Switches) -> Result<(), DaemonError> {
        if from.bluetooth != to.bluetooth {
            self.bluez.power_adapter(to.bluetooth).await?;
        }
        if from.mobile != to.mobile {
            self.manager
                .set_wwan_enabled(to.mobile)
                .await
                .map_err(refused)?;
        }
        // Keep the connection to a remote client until the other switches have succeeded.
        if from.wifi != to.wifi {
            self.manager
                .set_wireless_enabled(to.wifi)
                .await
                .map_err(refused)?;
        }
        if self.read().await? != to {
            return Err(DaemonError::MachineRequest {
                code: "airplane_switch_unchanged".into(),
                message:
                    "A radio did not reach the requested state. Check its switch and try again."
                        .into(),
            });
        }
        Ok(())
    }
}

impl DeviceServices {
    pub(super) async fn airplane(
        &self,
        command: AirplaneCommand,
    ) -> Result<DeviceResult, DaemonError> {
        let bus = self.system(self.environment.waits.call).await?;
        let owners = Owners {
            manager: uncached(RadiosProxy::builder(&bus))
                .await
                .map_err(refused)?,
            bluez: Bluetooth::new(&bus, &self.bluetooth_scan, &self.environment),
        };
        let mut saved: Option<Switches> = self.setting(SAVED).await?;
        let mut current = owners.read().await?;
        if saved.is_some_and(|prior| prior.restored_externally(current)) {
            saved = None;
            self.save_setting(SAVED, &saved).await?;
        }
        if let AirplaneCommand::SetEnabled { enabled } = command {
            let previous = saved;
            if enabled && saved.is_none() {
                // Commit the restore point before the first write, including a write that
                // disconnects the client. A repeated enable must never overwrite it.
                saved = Some(current);
                self.save_setting(SAVED, &saved).await?;
            }
            let target = if enabled {
                Switches::default()
            } else {
                saved.map_or(current, |prior| prior.merge(current))
            };
            if let Err(error) = owners.apply(current, target).await {
                let restored = async {
                    owners.apply(owners.read().await?, current).await?;
                    self.save_setting(SAVED, &previous).await
                }
                .await;
                if restored.is_err() {
                    return Err(DaemonError::MachineRequest {
                        code: "airplane_restore_failed".into(),
                        message: "Some radio switches could not be restored. Turn airplane mode off again to retry.".into(),
                    });
                }
                return Err(error);
            }
            if !enabled && saved.is_some() {
                saved = None;
                self.save_setting(SAVED, &saved).await?;
            }
            current = target;
        }
        Ok(DeviceResult::Airplane {
            airplane: AirplaneState {
                enabled: saved.is_some(),
                wifi: current.wifi,
                mobile: current.mobile,
                bluetooth: current.bluetooth,
            },
        })
    }
}
