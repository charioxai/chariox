//! Battery and charging through UPower, the service the phone shell's battery indicator reads.
//! UPower's display device is the one battery the shell shows, combined from every battery the
//! machine has. Read only.
use super::signals::{Place, Watched};
use super::{log_warn, properties, timed_out};
use crate::error::DaemonError;
use crate::local::{BatteryState, BatteryWarning, PowerCommand, PowerState};
use std::collections::HashMap;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};
use zbus::Connection;

const SERVICE: &str = "org.freedesktop.UPower";
const UPOWER: &str = "/org/freedesktop/UPower";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const DEVICE: &str = "org.freedesktop.UPower.Device";
// UpDeviceKind: what the display device stands for.
const KIND_BATTERY: u32 = 2;
const KIND_UPS: u32 = 3;

/// UpDeviceState. A battery waiting to charge or to discharge is on external power and holds its
/// charge, as when a charge limit is reached.
fn state(state: u32) -> BatteryState {
    match state {
        1 => BatteryState::Charging,
        2 | 3 => BatteryState::Discharging,
        4 => BatteryState::Full,
        5 | 6 => BatteryState::NotCharging,
        _ => BatteryState::Unknown,
    }
}

/// UpDeviceLevel. Its `discharging` level only says that a UPS is in use.
fn warning(level: u32) -> BatteryWarning {
    match level {
        3 => BatteryWarning::Low,
        4 => BatteryWarning::Critical,
        5 => BatteryWarning::ShutdownImminent,
        _ => BatteryWarning::None,
    }
}

/// The display device says each change of the battery's state and warning level.
pub(super) const WATCHED: Watched = Watched {
    service: super::POWER,
    objects: Place::At(DISPLAY_DEVICE),
    properties: &[(DEVICE, &["IsPresent", "State", "WarningLevel"])],
    levels: &[],
    signals: &[],
    object_manager: None,
};

/// What the battery panel shows: the charge, whether it charges, its warning, and whether a
/// charger is plugged in.
pub(super) const PANEL: &[Watched] = &[
    Watched {
        service: super::POWER,
        objects: Place::At(DISPLAY_DEVICE),
        properties: &[(
            DEVICE,
            &["IsPresent", "Percentage", "State", "WarningLevel"],
        )],
        levels: &[],
        signals: &[],
        object_manager: None,
    },
    Watched {
        service: super::POWER,
        objects: Place::At(UPOWER),
        properties: &[(SERVICE, &["OnBattery"])],
        levels: &[],
        signals: &[],
        object_manager: None,
    },
];

/// The battery as the device's events see it.
pub(super) struct Battery {
    /// UPower warns that the charge is low, critical or about to run out.
    pub(super) low: bool,
    pub(super) full: bool,
    pub(super) percent: u8,
}

/// The battery now; `None` on a machine without one and while UPower does not answer.
pub(super) async fn battery(bus: &Connection) -> Option<Battery> {
    let power = Power::new(bus).status().await.ok()?;
    Some(Battery {
        low: power.warning != BatteryWarning::None,
        full: power.state == BatteryState::Full,
        percent: power.battery_percent,
    })
}

pub(super) struct Power<'a> {
    bus: &'a Connection,
}

impl<'a> Power<'a> {
    pub(super) fn new(bus: &'a Connection) -> Self {
        Self { bus }
    }

    pub(super) async fn run(&self, command: PowerCommand) -> Result<PowerState, DaemonError> {
        match command {
            PowerCommand::Status => self.status().await,
        }
    }

    async fn status(&self) -> Result<PowerState, DaemonError> {
        let battery = self.read(DISPLAY_DEVICE, DEVICE).await?;
        let number = |name: &str| {
            battery
                .get(name)
                .and_then(|value| value.downcast_ref::<u32>().ok())
                .unwrap_or(0)
        };
        let present = battery
            .get("IsPresent")
            .and_then(|value| value.downcast_ref::<bool>().ok())
            .unwrap_or(false);
        if !present || !matches!(number("Type"), KIND_BATTERY | KIND_UPS) {
            return Err(failure(
                "power_no_battery",
                "This machine has no battery, which is normal for a desktop or a server. It runs on external power.",
            ));
        }
        // UPower tells a time only while it can estimate one; zero stands for not known.
        let seconds = |name: &str| {
            battery
                .get(name)
                .and_then(|value| value.downcast_ref::<i64>().ok())
                .and_then(|seconds| u64::try_from(seconds).ok())
                .filter(|seconds| *seconds > 0)
        };
        let percent = battery
            .get("Percentage")
            .and_then(|value| value.downcast_ref::<f64>().ok())
            .unwrap_or(0.0);
        let on_battery = self
            .read(UPOWER, SERVICE)
            .await?
            .get("OnBattery")
            .and_then(|value| value.downcast_ref::<bool>().ok())
            .unwrap_or(false);
        Ok(PowerState {
            battery_percent: percent.round().clamp(0.0, 100.0) as u8,
            state: state(number("State")),
            seconds_to_empty: seconds("TimeToEmpty"),
            seconds_to_full: seconds("TimeToFull"),
            on_external_power: !on_battery,
            warning: warning(number("WarningLevel")),
        })
    }

    /// Every property of one UPower object, in one call.
    async fn read(
        &self,
        path: &'static str,
        interface: &str,
    ) -> Result<HashMap<String, OwnedValue>, DaemonError> {
        let path = OwnedObjectPath::from(ObjectPath::from_static_str_unchecked(path));
        properties(self.bus, SERVICE, &path, interface)
            .await
            .map_err(|error| {
                if timed_out(&error) {
                    return failure(
                        "power_unavailable",
                        "UPower did not answer in time. Try again.",
                    );
                }
                log_warn(
                    "UPower does not answer a battery request",
                    serde_json::json!({"error": error.to_string()}),
                );
                failure(
                    "power_unavailable",
                    "UPower does not answer. Check that it runs on this machine, then try again.",
                )
            })
    }
}

fn failure(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}
