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
/// `{"screen_blanked": bool, "pid": u32, "in_use": bool, "uses": u64}`. It counts only while the process `pid` that
/// wrote it lives.
pub const KIOSK_SCREEN_STATE_FILE: &str = "chariox-kiosk-screen.json";
/// Runtime signal file written by the kernel when "Hey phone" accepts the owner's voice so
/// `kiosk_screen.py` wakes the locked display immediately.
pub const KIOSK_WAKE_TALK_FILE: &str = "chariox-kiosk-wake-talk";
/// Runtime state file written by the kernel on every `LockTalk` change so `kiosk_screen.py`
/// knows whether the phone is actively listening vs agent speaking/working.
pub const KIOSK_TALK_STATE_FILE: &str = "chariox-kiosk-talk-state";

#[derive(serde::Deserialize)]
struct KioskScreenState {
    #[serde(default)]
    screen_blanked: bool,
    #[serde(default)]
    pid: Option<u32>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[serde(default)]
    in_use: Option<bool>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[serde(default)]
    uses: u64,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[serde(default)]
    talk_pressed_ms: Option<u64>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[serde(default)]
    talk_stop_ms: Option<u64>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[serde(default)]
    talk_cancel_ms: Option<u64>,
}

impl KioskScreenState {
    /// A file without a `pid` has no writer to outlive.
    fn writer_lives(&self) -> bool {
        self.pid
            .is_none_or(|pid| pid != 0 && Path::new(&format!("/proc/{pid}")).exists())
    }
}

/// `CLOCK_BOOTTIME` in milliseconds, the clock of the key handler's `talk_pressed_ms`.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub fn since_boot_ms() -> Option<u64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime only writes the timespec it is given.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
        return None;
    }
    Some(u64::try_from(now.tv_sec).ok()? * 1000 + u64::try_from(now.tv_nsec).ok()? / 1_000_000)
}

/// Whether a person uses the kiosk's screen (row 1524). The kiosk session learns it from its compositor, which sees
/// every touch and key wherever it lands, and from the videos that ask to keep the screen on.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScreenUse {
    /// No kiosk session has run on this machine since it started.
    #[default]
    NoKiosk,
    /// `uses` grows whenever a use starts, so a short one between two reads still counts.
    InUse {
        uses: u64,
        pid: u32,
    },
    Idle {
        uses: u64,
    },
    /// The kiosk session ended, or it cannot tell.
    Unknown,
}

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
        let Some(dir) = runtime_dir else {
            return false;
        };
        let Ok(bytes) = std::fs::read(dir.join(KIOSK_SCREEN_STATE_FILE)) else {
            return false;
        };
        let Ok(parsed) = serde_json::from_slice::<KioskScreenState>(&bytes) else {
            return false;
        };
        parsed.screen_blanked && parsed.writer_lives()
    }

    /// The moment (`CLOCK_BOOTTIME` in milliseconds) of the double press the phone listens after, or `None` once it is
    /// over, whether the screen is dark, the latest Power-key send timestamp (`talk_stop_ms`), and the latest
    /// Power-key double-press cancel timestamp (`talk_cancel_ms`).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn read_talk_signals(runtime_dir: &Path) -> (Option<u64>, bool, Option<u64>, Option<u64>) {
        let state = std::fs::read(runtime_dir.join(KIOSK_SCREEN_STATE_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<KioskScreenState>(&bytes).ok())
            .filter(KioskScreenState::writer_lives);
        state.map_or((None, false, None, None), |state| {
            (
                state.talk_pressed_ms,
                state.screen_blanked,
                state.talk_stop_ms,
                state.talk_cancel_ms,
            )
        })
    }

    /// The moment (`CLOCK_BOOTTIME` in milliseconds) of the double press the phone listens after, or `None` once it is
    /// over, whether the screen is dark, and the latest monotonic Power-key talk-stop timestamp.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn read_talk_state(runtime_dir: &Path) -> (Option<u64>, bool, Option<u64>) {
        let (pressed, blanked, stop, _) = Self::read_talk_signals(runtime_dir);
        (pressed, blanked, stop)
    }

    /// Atomically publishes whether the phone is actively listening vs agent speaking/working
    /// (correlated with `talk_pressed_ms`) so `kiosk_screen.py` separates the "listens" rows
    /// from the "agent speaks or works" rows without stale updates clobbering a new double press.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn write_talk_state(
        runtime_dir: Option<&Path>,
        listening: bool,
        active: bool,
        talk_pressed_ms: Option<u64>,
    ) -> bool {
        let Some(dir) = runtime_dir.filter(|path| path.is_dir()) else {
            return false;
        };
        let Some(now_ms) = since_boot_ms() else {
            return false;
        };
        let target = dir.join(KIOSK_TALK_STATE_FILE);
        let pid = std::process::id();
        let tmp = dir.join(format!(".{KIOSK_TALK_STATE_FILE}.tmp.{pid}"));
        let pressed_field = match talk_pressed_ms {
            Some(ms) => format!(",\"talk_pressed_ms\":{ms}"),
            None => String::new(),
        };
        let payload = format!(
            "{{\"listening\":{listening},\"active\":{active},\"pid\":{pid},\"updated_ms\":{now_ms}{pressed_field}}}\n"
        );
        if std::fs::write(&tmp, payload.as_bytes()).is_err() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &target).is_ok()
    }

    /// The moment (`CLOCK_BOOTTIME` in milliseconds) of the double press the phone listens after, or `None` once it is
    /// over, and whether the screen is dark.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn read_talk_press(runtime_dir: &Path) -> (Option<u64>, bool) {
        let (pressed, blanked, _) = Self::read_talk_state(runtime_dir);
        (pressed, blanked)
    }

    /// Atomically signals `kiosk_screen.py` to light the locked display for an accepted "Hey phone" turn.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn request_wake_talk(runtime_dir: Option<&Path>) -> bool {
        let Some(dir) = runtime_dir.filter(|path| path.is_dir()) else {
            return false;
        };
        let Some(now_ms) = since_boot_ms() else {
            return false;
        };
        let target = dir.join(KIOSK_WAKE_TALK_FILE);
        let tmp = dir.join(format!(
            ".{KIOSK_WAKE_TALK_FILE}.tmp.{}",
            std::process::id()
        ));
        let payload = format!("{{\"wake_talk_ms\":{now_ms}}}\n");
        if std::fs::write(&tmp, payload.as_bytes()).is_err() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &target).is_ok()
    }

    /// Whether a person uses the screen. Only a live writer that says so counts as use.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn read_use(runtime_dir: Option<&Path>) -> ScreenUse {
        let Some(dir) = runtime_dir else {
            return ScreenUse::NoKiosk;
        };
        let bytes = match std::fs::read(dir.join(KIOSK_SCREEN_STATE_FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return ScreenUse::NoKiosk;
            }
            Err(_) => return ScreenUse::Unknown,
        };
        match serde_json::from_slice::<KioskScreenState>(&bytes) {
            Ok(state) if state.writer_lives() => match (state.in_use, state.pid) {
                (Some(true), Some(pid)) => ScreenUse::InUse {
                    uses: state.uses,
                    pid,
                },
                (Some(false), Some(_)) => ScreenUse::Idle { uses: state.uses },
                _ => ScreenUse::Unknown,
            },
            _ => ScreenUse::Unknown,
        }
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
