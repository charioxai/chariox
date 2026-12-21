// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The device parts that had no kernel trait before device service v1: sensors, power, display and lock. Each has
//! a generic implementation (what the kernel did, or "unsupported" where it did nothing) and a socket client.

use super::wire::services::{display, lock, power, sensors};
use super::Service;
use crate::error::DaemonError;
use std::path::{Path, PathBuf};

/// Proximity now; ambient light and orientation are reserved names in v1.
pub trait Sensors: Send + Sync {
    fn proximity(&self) -> Result<sensors::Proximity, DaemonError>;
}

/// Battery and CPU boost hints; suspend and wake locks are reserved names in v1.
pub trait Power: Send + Sync {
    fn battery(&self) -> Result<power::Battery, DaemonError>;
    /// Asks for a short CPU boost; the generic machine has none and says so.
    fn boost(&self, reason: &str, millis: u32) -> Result<(), DaemonError>;
}

/// Panel geometry and cutout, and the backlight level; rotation is a reserved name in v1.
pub trait Display: Send + Sync {
    /// The panel, when the device describes it. `None` on a machine without a description.
    fn panel(&self) -> Result<Option<display::Panel>, DaemonError>;
    fn backlight(&self) -> Result<display::Backlight, DaemonError>;
}

/// Whether the screen shows anything.
pub trait Lock: Send + Sync {
    fn screen(&self) -> Result<lock::Screen, DaemonError>;
    /// The kiosk state file the generic implementation reads, so the lock service can watch it.
    fn watched_file(&self) -> Option<PathBuf> {
        None
    }
    /// The pack's socket, so the lock service can subscribe to its screen events.
    #[cfg(unix)]
    fn events(&self) -> Option<super::PackClient> {
        None
    }
}

/// No sensor reading in the generic kernel (the kiosk session reads iio-sensor-proxy itself).
pub struct GenericSensors;

impl Sensors for GenericSensors {
    fn proximity(&self) -> Result<sensors::Proximity, DaemonError> {
        Err(super::unsupported(
            Service::Sensors,
            "This machine has no proximity sensor the kernel reads.",
        ))
    }
}

/// The battery from `/sys/class/power_supply` (the first supply of type `Battery`); no boost.
pub struct GenericPower {
    power_supply_dir: PathBuf,
}

impl GenericPower {
    pub fn new(power_supply_dir: PathBuf) -> Self {
        Self { power_supply_dir }
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

impl Power for GenericPower {
    fn battery(&self) -> Result<power::Battery, DaemonError> {
        let mut supplies: Vec<PathBuf> = std::fs::read_dir(&self.power_supply_dir)
            .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        supplies.sort();
        let Some(battery) = supplies
            .into_iter()
            .find(|dir| read_trimmed(&dir.join("type")).as_deref() == Some("Battery"))
        else {
            return Ok(power::Battery {
                present: false,
                percent: None,
                charging: power::Charging::Unknown,
            });
        };
        let percent = read_trimmed(&battery.join("capacity"))
            .and_then(|text| text.parse::<u8>().ok())
            .map(|value| value.min(100));
        let charging = match read_trimmed(&battery.join("status")).as_deref() {
            Some("Charging") => power::Charging::Charging,
            Some("Discharging") => power::Charging::Discharging,
            Some("Full") => power::Charging::Full,
            Some("Not charging") => power::Charging::NotCharging,
            _ => power::Charging::Unknown,
        };
        Ok(power::Battery {
            present: read_trimmed(&battery.join("present")).as_deref() != Some("0"),
            percent,
            charging,
        })
    }

    fn boost(&self, _reason: &str, _millis: u32) -> Result<(), DaemonError> {
        Err(super::unsupported(
            Service::Power,
            "This machine has no CPU boost the kernel can ask for.",
        ))
    }
}

/// The panel from the pack's `display.panel` data, the backlight from `/sys/class/backlight`.
pub struct GenericDisplay {
    panel: Option<display::Panel>,
    backlight_dir: PathBuf,
}

impl GenericDisplay {
    pub fn new(panel: Option<display::Panel>, backlight_dir: PathBuf) -> Self {
        Self {
            panel,
            backlight_dir,
        }
    }
}

impl Display for GenericDisplay {
    fn panel(&self) -> Result<Option<display::Panel>, DaemonError> {
        Ok(self.panel.clone())
    }

    fn backlight(&self) -> Result<display::Backlight, DaemonError> {
        let mut devices: Vec<PathBuf> = std::fs::read_dir(&self.backlight_dir)
            .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        devices.sort();
        let level = devices.into_iter().find_map(|dir| {
            let now = read_trimmed(&dir.join("brightness"))?.parse::<u64>().ok()?;
            let max = read_trimmed(&dir.join("max_brightness"))?
                .parse::<u64>()
                .ok()?;
            (max > 0).then(|| ((now.min(max) * 100 + max / 2) / max) as u8)
        });
        level
            .map(|percent| display::Backlight { percent })
            .ok_or_else(|| super::unsupported(Service::Display, "This machine has no backlight."))
    }
}

/// The kiosk session's screen state file, `chariox-kiosk-screen.json` in the owner's runtime directory:
/// `{"screen_blanked": bool, "pid": u32}`. It counts only while the process `pid` that wrote it lives.
pub const KIOSK_SCREEN_STATE_FILE: &str = "chariox-kiosk-screen.json";

/// The generic screen state: the kiosk session's state file (documented in `docs/DEVICE_SERVICE_V1.md`).
pub struct KioskScreenFile {
    runtime_dir: Option<PathBuf>,
}

impl KioskScreenFile {
    pub fn new(runtime_dir: Option<PathBuf>) -> Self {
        Self { runtime_dir }
    }

    /// Whether the file says the screen is blanked; a missing, unreadable or stale file says no.
    pub fn read_blanked(runtime_dir: Option<&Path>) -> bool {
        #[derive(serde::Deserialize)]
        struct KioskScreenState {
            #[serde(default)]
            screen_blanked: bool,
            #[serde(default)]
            pid: Option<u32>,
        }
        let Some(dir) = runtime_dir else {
            return false;
        };
        let Ok(bytes) = std::fs::read(dir.join(KIOSK_SCREEN_STATE_FILE)) else {
            return false;
        };
        let Ok(parsed) = serde_json::from_slice::<KioskScreenState>(&bytes) else {
            return false;
        };
        if let Some(pid) = parsed.pid {
            if pid == 0 || !Path::new(&format!("/proc/{pid}")).exists() {
                return false;
            }
        }
        parsed.screen_blanked
    }
}

impl Lock for KioskScreenFile {
    fn screen(&self) -> Result<lock::Screen, DaemonError> {
        Ok(lock::Screen {
            blanked: Self::read_blanked(self.runtime_dir.as_deref()),
        })
    }

    fn watched_file(&self) -> Option<PathBuf> {
        self.runtime_dir
            .as_ref()
            .map(|dir| dir.join(KIOSK_SCREEN_STATE_FILE))
    }
}

#[cfg(unix)]
mod socket {
    use super::super::PackClient;
    use super::*;
    use serde_json::Value;

    pub struct SocketSensors(PackClient);
    pub struct SocketPower(PackClient);
    pub struct SocketDisplay(PackClient);
    pub struct SocketLock(PackClient);

    impl SocketSensors {
        pub fn new(client: PackClient) -> Self {
            Self(client)
        }
    }

    impl SocketPower {
        pub fn new(client: PackClient) -> Self {
            Self(client)
        }
    }

    impl SocketDisplay {
        pub fn new(client: PackClient) -> Self {
            Self(client)
        }
    }

    impl SocketLock {
        pub fn new(client: PackClient) -> Self {
            Self(client)
        }
    }

    impl Sensors for SocketSensors {
        fn proximity(&self) -> Result<sensors::Proximity, DaemonError> {
            self.0.call(sensors::PROXIMITY, Value::Null)
        }
    }

    impl Power for SocketPower {
        fn battery(&self) -> Result<power::Battery, DaemonError> {
            self.0.call(power::BATTERY, Value::Null)
        }

        fn boost(&self, reason: &str, millis: u32) -> Result<(), DaemonError> {
            self.0.call::<Value>(
                power::BOOST,
                power::BoostParams {
                    reason: reason.into(),
                    millis,
                },
            )?;
            Ok(())
        }
    }

    impl Display for SocketDisplay {
        fn panel(&self) -> Result<Option<display::Panel>, DaemonError> {
            self.0.call(display::PANEL, Value::Null)
        }

        fn backlight(&self) -> Result<display::Backlight, DaemonError> {
            self.0.call(display::BACKLIGHT, Value::Null)
        }
    }

    impl Lock for SocketLock {
        fn screen(&self) -> Result<lock::Screen, DaemonError> {
            self.0.call(lock::SCREEN, Value::Null)
        }

        fn events(&self) -> Option<PackClient> {
            Some(self.0.clone())
        }
    }
}

#[cfg(unix)]
pub use socket::{SocketDisplay, SocketLock, SocketPower, SocketSensors};
