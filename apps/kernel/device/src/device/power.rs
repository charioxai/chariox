// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Battery and charging through UPower, the service the phone shell's battery indicator reads.
//! UPower's display device is the one battery the shell shows, combined from every battery the
//! machine has. Battery saving is Chariox's own (`battery_saving`).
use super::signals::{Place, Watched};
use super::{absent, log_warn, properties, refusals, running, timed_out};
use crate::error::DaemonError;
use crate::local::{
    BatteryState, BatteryWarning, DeviceAvailability, NotChargingReason, PowerState,
};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use zbus::fdo::DBusProxy;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};
use zbus::Connection;

const SERVICE: &str = "org.freedesktop.UPower";
const UPOWER: &str = "/org/freedesktop/UPower";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const DEVICE: &str = "org.freedesktop.UPower.Device";
// UpDeviceKind: what the display device stands for.
const KIND_BATTERY: u32 = 2;
const KIND_UPS: u32 = 3;
const NO_BATTERY_REASON: &str =
    "This machine has no battery, which is normal for a desktop or a server. It runs on external power.";

fn has_battery(props: &HashMap<String, OwnedValue>) -> bool {
    let present = props
        .get("IsPresent")
        .and_then(|value| value.downcast_ref::<bool>().ok())
        .unwrap_or(false);
    let kind = props
        .get("Type")
        .and_then(|value| value.downcast_ref::<u32>().ok())
        .unwrap_or(0);
    present && matches!(kind, KIND_BATTERY | KIND_UPS)
}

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

/// Decidegrees C (45.0 C) above which Linux JEITA drivers commonly pause charging.
const THERMAL_HIGH_DECIC: i64 = 450;
/// Decidegrees C (0.0 C) at or below which lithium cells pause charging.
const THERMAL_LOW_DECIC: i64 = 0;
/// Microamps (500 mA) at or below which a USB port is a standard slow source (SDP).
const WEAK_USB_LIMIT_UA: i64 = 500_000;

fn read_sysfs_string(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_sysfs_i64(path: &Path) -> Option<i64> {
    read_sysfs_string(path)?
        .split_whitespace()
        .next()?
        .parse::<i64>()
        .ok()
}

fn is_battery_supply(name: &str, supply_type: Option<&str>) -> bool {
    if supply_type.is_some_and(|kind| kind.eq_ignore_ascii_case("battery")) {
        return true;
    }
    let low = name.to_ascii_lowercase();
    low.contains("bq27411") || low.contains("bat")
}

fn is_external_supply(name: &str, supply_type: Option<&str>) -> bool {
    if supply_type.is_some_and(|kind| {
        matches!(
            kind.to_ascii_uppercase().as_str(),
            "USB" | "USB_DCP" | "USB_CDP" | "USB_PD" | "MAINS"
        )
    }) {
        return true;
    }
    let low = name.to_ascii_lowercase();
    low.contains("usb") || low.contains("pmi8998") || low.contains("smbchg")
}

fn is_thermal_health(health: &str) -> bool {
    matches!(
        health.trim().to_ascii_lowercase().as_str(),
        "overheat" | "warm" | "cold" | "cool" | "hot"
    )
}

/// Explain why a plugged-in battery is not actively charging from Linux `power_supply` sysfs
/// (falling back to UPower's temperature reading when sysfs is absent).
pub fn classify_not_charging_reason(
    sys_power_supply: &Path,
    state: BatteryState,
    battery_percent: u8,
    on_external_power: bool,
    upower_temp_c: Option<f64>,
) -> Option<NotChargingReason> {
    if !on_external_power || !matches!(state, BatteryState::NotCharging | BatteryState::Discharging)
    {
        return None;
    }

    let mut paused = false;
    let mut thermal = false;
    let mut charge_limit = false;
    let mut weak_usb = false;

    if let Ok(entries) = fs::read_dir(sys_power_supply) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let supply_type = read_sysfs_string(&path.join("type"));

            if is_battery_supply(&name, supply_type.as_deref()) {
                if read_sysfs_i64(&path.join("input_suspend")) == Some(1)
                    || read_sysfs_i64(&path.join("charging_enabled")) == Some(0)
                    || read_sysfs_string(&path.join("charge_behaviour")).is_some_and(|beh| {
                        beh.contains("[inhibit-charge]") || beh.contains("[force-discharge]")
                    })
                {
                    paused = true;
                }
                if read_sysfs_string(&path.join("health"))
                    .is_some_and(|health| is_thermal_health(&health))
                    || read_sysfs_i64(&path.join("temp"))
                        .is_some_and(|t| t >= THERMAL_HIGH_DECIC || t <= THERMAL_LOW_DECIC)
                {
                    thermal = true;
                }
                if read_sysfs_i64(&path.join("charge_control_end_threshold")).is_some_and(|thr| {
                    (1..=99).contains(&thr) && i64::from(battery_percent) >= thr.saturating_sub(1)
                }) {
                    charge_limit = true;
                } else if let (Some(limit), Some(max_limit)) = (
                    read_sysfs_i64(&path.join("charge_control_limit")),
                    read_sysfs_i64(&path.join("charge_control_limit_max")),
                ) {
                    if limit > 0 && max_limit > 0 && limit >= max_limit {
                        charge_limit = true;
                    }
                }
            }

            if is_external_supply(&name, supply_type.as_deref()) {
                let online = read_sysfs_i64(&path.join("online")).unwrap_or(1) != 0;
                if online {
                    if read_sysfs_i64(&path.join("input_suspend")) == Some(1)
                        || read_sysfs_i64(&path.join("charging_enabled")) == Some(0)
                    {
                        paused = true;
                    }
                    if read_sysfs_string(&path.join("health"))
                        .is_some_and(|health| is_thermal_health(&health))
                    {
                        thermal = true;
                    }
                    if read_sysfs_i64(&path.join("input_current_limit"))
                        .or_else(|| read_sysfs_i64(&path.join("current_max")))
                        .is_some_and(|limit| (1..=WEAK_USB_LIMIT_UA).contains(&limit))
                        || read_sysfs_string(&path.join("usb_type"))
                            .is_some_and(|usb_type| usb_type.contains("[SDP]"))
                    {
                        weak_usb = true;
                    }
                }
            }
        }
    }

    // UPower reports 0.0 when no temperature sensor is exposed; treat >= 45.0 C or < 0.0 C as thermal.
    if !thermal
        && upower_temp_c.is_some_and(|temp| temp.is_finite() && (temp >= 45.0 || temp < 0.0))
    {
        thermal = true;
    }

    if paused {
        return Some(NotChargingReason::Paused);
    }
    if thermal {
        return Some(NotChargingReason::Thermal);
    }
    if charge_limit {
        return Some(NotChargingReason::ChargeLimit);
    }
    if state == BatteryState::Discharging {
        return Some(NotChargingReason::WeakCharger);
    }
    if battery_percent >= 98 {
        return Some(NotChargingReason::Full);
    }
    if weak_usb {
        return Some(NotChargingReason::WeakCharger);
    }
    None
}

/// The display device says each change of the battery's state, warning level and charge.
pub const WATCHED: Watched = Watched {
    service: super::POWER,
    objects: Place::At(DISPLAY_DEVICE),
    properties: &[(DEVICE, &["IsPresent", "State", "WarningLevel"])],
    levels: &[(DEVICE, "Percentage")],
    signals: &[],
    object_manager: None,
};

/// What changes whether this machine has a battery at all (row 1827): UPower starting or
/// stopping, or the display device's presence or kind changing (e.g., removable battery or UPS).
pub const PRESENCE: Watched = Watched {
    service: super::POWER,
    objects: Place::At(DISPLAY_DEVICE),
    properties: &[(DEVICE, &["IsPresent", "Type"])],
    levels: &[],
    signals: &[],
    object_manager: None,
};

/// Whether this machine has a battery through UPower. Checking only that `org.freedesktop.UPower`
/// owns a bus name is not enough: desktops and VMs routinely run `upowerd` with no battery
/// (`IsPresent = false`), which would otherwise advertise `DeviceArea::Power` and leave
/// Settings -> Battery stuck loading forever.
pub async fn availability(bus: &Result<DBusProxy<'static>, String>) -> DeviceAvailability {
    match running(bus, super::POWER).await {
        DeviceAvailability::Available { .. } => {
            let Ok(proxy) = bus else {
                return absent("This machine has no D-Bus system bus.");
            };
            match Power::new(proxy.inner().connection(), Path::new(""))
                .read(DISPLAY_DEVICE, DEVICE)
                .await
            {
                Ok(battery) if has_battery(&battery) => DeviceAvailability::Available {
                    service: "UPower".into(),
                },
                Ok(_) => absent(NO_BATTERY_REASON),
                Err(DaemonError::MachineRequest { message, .. }) => absent(message),
                Err(error) => absent(error.to_string()),
            }
        }
        missing => missing,
    }
}

/// What the battery panel shows: the charge, whether it charges, its warning, and whether a
/// charger is plugged in.
pub const PANEL: &[Watched] = &[
    Watched {
        service: super::POWER,
        objects: Place::At(DISPLAY_DEVICE),
        properties: &[(
            DEVICE,
            &[
                "IsPresent",
                "Percentage",
                "State",
                "WarningLevel",
                "Temperature",
            ],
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
pub struct Battery {
    /// UPower warns that the charge is low, critical or about to run out.
    pub low: bool,
    pub full: bool,
    pub percent: u8,
    pub state: BatteryState,
}

/// The battery now; `None` on a machine without one and while UPower does not answer.
pub async fn battery(bus: &Connection) -> Option<Battery> {
    let power = Power::new(bus, Path::new("")).status().await.ok()?;
    Some(Battery {
        low: power.warning != BatteryWarning::None,
        full: power.state == BatteryState::Full,
        percent: power.battery_percent,
        state: power.state,
    })
}

pub struct Power<'a> {
    bus: &'a Connection,
    power_supply_dir: &'a Path,
}

impl<'a> Power<'a> {
    pub fn new(bus: &'a Connection, power_supply_dir: &'a Path) -> Self {
        Self {
            bus,
            power_supply_dir,
        }
    }

    pub async fn status(&self) -> Result<PowerState, DaemonError> {
        let battery = self.read(DISPLAY_DEVICE, DEVICE).await?;
        if !has_battery(&battery) {
            return Err(failure("power_no_battery", NO_BATTERY_REASON));
        }
        let number = |name: &str| {
            battery
                .get(name)
                .and_then(|value| value.downcast_ref::<u32>().ok())
                .unwrap_or(0)
        };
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
        let temperature = battery
            .get("Temperature")
            .and_then(|value| value.downcast_ref::<f64>().ok());
        let on_battery = self
            .read(UPOWER, SERVICE)
            .await?
            .get("OnBattery")
            .and_then(|value| value.downcast_ref::<bool>().ok())
            .unwrap_or(false);
        let battery_percent = percent.round().clamp(0.0, 100.0) as u8;
        let battery_state = state(number("State"));
        let on_external_power = !on_battery;
        let not_charging_reason = classify_not_charging_reason(
            self.power_supply_dir,
            battery_state,
            battery_percent,
            on_external_power,
            temperature,
        );
        Ok(PowerState {
            battery_percent,
            state: battery_state,
            seconds_to_empty: seconds("TimeToEmpty"),
            seconds_to_full: seconds("TimeToFull"),
            on_external_power,
            warning: warning(number("WarningLevel")),
            not_charging_reason,
            battery_saving: None,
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
                    return failure("power_unavailable", &refusals::BATTERY.timed_out());
                }
                log_warn(
                    "UPower does not answer a battery request",
                    serde_json::json!({"error": error.to_string()}),
                );
                failure("power_unavailable", &refusals::BATTERY.unanswered())
            })
    }
}

fn failure(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}
