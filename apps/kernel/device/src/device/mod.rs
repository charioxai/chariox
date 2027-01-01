// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Device services: a phone's system controls (Wi-Fi, Bluetooth, mobile data, sound, brightness,
//! battery) on the standard Linux services the desktop shell uses, so Chariox and the
//! phone's own apps always see the same state. Clients and agents reach them through one kernel
//! request (`LocalDaemonRequest::Device`).
use crate::error::DaemonError;
use crate::local::{
    BluetoothCommand, DeviceArea, DeviceAreaStatus, DeviceAvailability, DeviceCommand,
    DeviceResult, BLUETOOTH_LINK_WAIT, WIFI_JOIN_WAIT,
};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{fdo::DBusProxy, names::BusName, Connection};

mod address_book;
mod airplane;
#[cfg(test)]
mod airplane_tests;
mod battery_saving;
mod bluetooth;
#[cfg(any(test, feature = "test-support"))]
pub mod bluetooth_tests;
pub mod camera;
mod camera_colour;
mod camera_deleted;
#[cfg(test)]
mod camera_deleted_tests;
mod camera_linux;
mod camera_media;
mod camera_mock;
mod camera_pack;
mod camera_settle;
#[cfg(test)]
mod camera_tests;
mod camera_thermal;
pub use camera_thermal::hottest_celsius;
mod camera_viewfinder;
pub mod connectivity_guard;
mod display;
#[cfg(test)]
mod display_tests;
mod event_kinds;
mod events;
#[cfg(test)]
mod events_tests;
mod location;
pub mod lock;
mod mobile;
#[cfg(test)]
mod mobile_tests;
mod modem_guard;
mod network;
#[cfg(any(test, feature = "test-support"))]
pub mod network_tests;
mod pairing;
mod panel;
#[cfg(test)]
mod panel_tests;
mod phone_number;
mod power;
#[cfg(test)]
mod power_tests;
mod preferences;
mod refusals;
mod shell;
#[cfg(test)]
mod shell_tests;
mod signals;
mod sound;
mod sound_quiet;
#[cfg(test)]
mod sound_quiet_tests;
#[cfg(test)]
mod sound_tests;
mod spoken_turns;
mod telephony_health;
#[cfg(test)]
mod telephony_health_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod test_bus;
#[cfg(any(test, feature = "test-support"))]
pub mod test_services;
#[cfg(any(test, feature = "test-support"))]
pub mod test_shell;
#[cfg(test)]
mod tests;

pub fn modem_silence() -> DaemonError {
    mobile::modem_silence()
}

pub fn modem_was_silent(error: &DaemonError) -> bool {
    mobile::modem_was_silent(error)
}

pub use event_kinds::{BatteryQuestion, DeviceCondition, DeviceEvent, DeviceSignal};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub use lock::{TalkDisplayToken, TalkKeySignal, TalkStopSource};
pub use pairing::{PairingAnswer, PairingAsk, PairingAsker, PairingQuestion, PAIRING_ANSWER_WAIT};
pub use panel::{Followed, PanelWatch};
use panel::{Panels, Tell};
pub use shell::{Shell, ShellAlert};

/// Where this machine's buses and device files are, and how long its services may take. Tests
/// point it at private buses and shorten the waits.
pub fn same_phone_number(one: &str, other: &str) -> bool {
    phone_number::same_number(one, other)
}

#[derive(Debug, Clone)]
pub struct DeviceEnvironment {
    pub settings_dir: PathBuf,
    pub system_bus: BusAddress,
    pub session_bus: BusAddress,
    /// Where the session bus finds the programs it can start; they are there before a session is.
    pub session_programs: Vec<PathBuf>,
    /// `/sys/class/backlight` on Linux.
    pub backlight_dir: PathBuf,
    /// `/sys/class/drm` on Linux: the graphics cards' display outputs.
    pub drm_dir: PathBuf,
    /// `/sys/class/input` on Linux: which input devices have a power key.
    pub input_class_dir: PathBuf,
    /// `/dev/input` on Linux.
    pub input_dir: PathBuf,
    /// `/sys/class/power_supply` on Linux.
    pub power_supply_dir: PathBuf,
    /// The kernel user's `XDG_RUNTIME_DIR`, where PipeWire's socket lives.
    pub runtime_dir: Option<PathBuf>,
    /// The `PATH` the desktop's own tools are found on: PipeWire's `pw-dump` and `wpctl`.
    pub tool_path: Option<OsString>,
    /// `/dev/rfkill` on Linux: the radio switches the phone shell flips.
    pub rfkill: PathBuf,
    /// `/sys/class/rfkill` on Linux: what each radio switch is set to.
    pub rfkill_dir: PathBuf,
    /// `/sys/kernel/chariox_modem_guard/state` on the phone image: what became of a crashed modem.
    pub modem_guard_state: PathBuf,
    /// Durable state file for Chariox's screen-lock PIN, lock state, and known screen identities.
    pub lock_state_path: PathBuf,
    /// The device packs of the machine (device service v1): which parts a pack serves, and its device values.
    pub devices: std::sync::Arc<crate::device_interface::DeviceRegistry>,
    /// Shared persisted call/ringer volume state file (`~/.config/chariox/call-volume.json`).
    pub ringer_volume_path: Option<PathBuf>,
    /// Where the machine's own services read the battery mode. The device pack makes its
    /// directory.
    pub battery_mode_path: Option<PathBuf>,
    pub waits: DeviceWaits,
}

/// How long device services wait for what is outside the kernel, so no request hangs on a stuck
/// service or a device that never answers.
#[derive(Debug, Clone, Copy)]
pub struct DeviceWaits {
    /// One D-Bus call to a system service, or one run of a desktop tool: the 25 seconds D-Bus
    /// clients customarily give a call.
    pub call: Duration,
    /// A Wi-Fi join, from asking NetworkManager until the network has accepted or refused the phone.
    pub wifi_join: Duration,
    /// One Bluetooth pairing or connection call, which BlueZ answers only when the device has.
    pub bluetooth_link: Duration,
    /// How long switching Bluetooth on keeps asking BlueZ to power a radio whose block was just
    /// lifted: BlueZ brings the adapter back in that moment and refuses meanwhile.
    pub bluetooth_unblock: Duration,
    /// A Bluetooth scan ends by itself after this long: scanning takes radio time from the
    /// devices already connected, and the phone shell also scans only while its panel is open.
    pub bluetooth_scan: Duration,
    /// One call to the shell's notification service. Short: an Inbox card is already stored when
    /// the shell is asked to show it, and a stuck shell must not hold up the cards after it.
    pub shell_notify: Duration,
    /// How long a change of the device (connectivity lost, a headset gone) must last before it
    /// is an event: what flaps back within it says nothing.
    pub event_hold: Duration,
    /// How long a remote or agent connectivity disable waits for owner confirmation before
    /// automatically turning connectivity back on.
    pub connectivity_revert: Duration,
    /// Backoff between retries when restoring connectivity during an auto-revert.
    pub connectivity_revert_retry: Duration,
}

impl Default for DeviceWaits {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(25),
            wifi_join: WIFI_JOIN_WAIT,
            bluetooth_link: BLUETOOTH_LINK_WAIT,
            bluetooth_unblock: Duration::from_secs(5),
            bluetooth_scan: Duration::from_secs(120),
            shell_notify: Duration::from_secs(5),
            event_hold: Duration::from_secs(5),
            connectivity_revert: connectivity_guard::DEFAULT_CONNECTIVITY_REVERT_WAIT,
            connectivity_revert_retry: connectivity_guard::DEFAULT_CONNECTIVITY_REVERT_RETRY,
        }
    }
}

#[derive(Debug, Clone)]
pub enum BusAddress {
    /// The machine's own system or session bus.
    Default,
    /// A bus at this D-Bus address (`unix:path=...`).
    At(String),
}

impl DeviceEnvironment {
    pub fn of_this_machine(settings_dir: PathBuf) -> Self {
        Self {
            settings_dir,
            system_bus: BusAddress::Default,
            session_bus: BusAddress::Default,
            session_programs: [
                "/usr/share",
                "/usr/local/share",
                "/run/current-system/sw/share",
            ]
            .map(|share| PathBuf::from(share).join("dbus-1/services"))
            .into(),
            backlight_dir: PathBuf::from("/sys/class/backlight"),
            drm_dir: PathBuf::from("/sys/class/drm"),
            input_class_dir: PathBuf::from("/sys/class/input"),
            input_dir: PathBuf::from("/dev/input"),
            power_supply_dir: PathBuf::from("/sys/class/power_supply"),
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            tool_path: std::env::var_os("PATH"),
            rfkill: PathBuf::from("/dev/rfkill"),
            rfkill_dir: PathBuf::from("/sys/class/rfkill"),
            modem_guard_state: PathBuf::from("/sys/kernel/chariox_modem_guard/state"),
            lock_state_path: crate::config::default_state_dir().join("device-lock.json"),
            devices: crate::device_interface::DeviceRegistry::of_this_machine(),
            ringer_volume_path: default_ringer_volume_path(),
            battery_mode_path: Some(PathBuf::from("/run/chariox-battery/mode")),
            waits: DeviceWaits::default(),
        }
    }

    /// Where the screen state comes from: the device pack's lock program, else the kiosk session's state file.
    pub fn screen_state(&self) -> std::sync::Arc<dyn crate::device_interface::Lock> {
        self.devices.lock(self.runtime_dir.clone())
    }

    /// A machine whose buses and device files would be in `dir` and are not there: every area
    /// is absent. A kernel under test gets this, so it never reaches the test machine's own
    /// NetworkManager or BlueZ.
    #[cfg(any(test, feature = "test-support"))]
    pub fn without_buses(dir: &std::path::Path) -> Self {
        let absent = |name: &str| BusAddress::At(format!("unix:path={}", dir.join(name).display()));
        Self {
            settings_dir: dir.join("device"),
            system_bus: absent("no-system-bus"),
            session_bus: absent("no-session-bus"),
            session_programs: Vec::new(),
            backlight_dir: dir.join("no-backlight"),
            drm_dir: dir.join("no-display-output"),
            input_class_dir: dir.join("no-input-class"),
            input_dir: dir.join("no-input"),
            power_supply_dir: dir.join("no-power-supply"),
            runtime_dir: None,
            tool_path: None,
            rfkill: dir.join("no-rfkill"),
            rfkill_dir: dir.join("no-rfkill-state"),
            modem_guard_state: dir.join("no-modem-guard"),
            lock_state_path: dir.join("device-lock.json"),
            devices: Default::default(),
            ringer_volume_path: Some(dir.join("call-volume.json")),
            battery_mode_path: None,
            waits: DeviceWaits::default(),
        }
    }
}

fn default_ringer_volume_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    ringer_volume_path(
        std::path::Path::new(&home),
        std::path::Path::new("/usr/local/libexec/chariox/chariox-ringd"),
    )
}

fn ringer_volume_path(home: &std::path::Path, daemon: &std::path::Path) -> Option<PathBuf> {
    // Match ringd's expanduser path even when XDG_CONFIG_HOME is set.
    daemon
        .is_file()
        .then(|| home.join(".config/chariox/call-volume.json"))
}

#[derive(Clone, Copy)]
enum Bus {
    System,
    Session,
}

/// Shared D-Bus connections for one `DeviceServices` instance so repeated reads
/// and concurrent panel watchers do not open and SASL-authenticate a fresh
/// system/session socket on every request or panel.
#[derive(Default)]
struct BusPool {
    system_rpc: tokio::sync::Mutex<Option<Connection>>,
    session_rpc: tokio::sync::Mutex<Option<Connection>>,
    system_watch: tokio::sync::Mutex<Weak<Connection>>,
    session_watch: tokio::sync::Mutex<Weak<Connection>>,
}

impl BusPool {
    async fn connect_rpc(
        &self,
        environment: &DeviceEnvironment,
        bus: Bus,
        call: Duration,
    ) -> Result<Connection, String> {
        // Non-default timeouts (e.g. Bluetooth pairing/connect) stay isolated so
        // they never replace or stall the standard-timeout shared RPC connection.
        if call != environment.waits.call {
            return environment.connect(bus, call).await;
        }
        let slot = match bus {
            Bus::System => &self.system_rpc,
            Bus::Session => &self.session_rpc,
        };
        let mut guard = slot.lock().await;
        if let Some(existing) = guard.as_ref().filter(|conn| !conn.is_closed()) {
            return Ok(existing.clone());
        }
        let connection = environment.connect(bus, call).await?;
        *guard = Some(connection.clone());
        Ok(connection)
    }

    /// Weakly-shared connection for signal watchers: concurrent panel/event
    /// followers share one socket per bus, and dropping the last watcher closes it.
    async fn connect_watch(
        &self,
        environment: &DeviceEnvironment,
        bus: Bus,
    ) -> Result<Arc<Connection>, String> {
        let slot = match bus {
            Bus::System => &self.system_watch,
            Bus::Session => &self.session_watch,
        };
        let mut guard = slot.lock().await;
        if let Some(existing) = guard.upgrade().filter(|conn| !conn.is_closed()) {
            return Ok(existing);
        }
        let connection = Arc::new(environment.connect(bus, environment.waits.call).await?);
        *guard = Arc::downgrade(&connection);
        Ok(connection)
    }
}

pub struct FinishingTalkGuard(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for FinishingTalkGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub struct DeviceServices {
    environment: DeviceEnvironment,
    buses: Arc<BusPool>,
    bluetooth_scan: bluetooth::Scan,
    connectivity_guard: connectivity_guard::ConnectivityGuard,
    connectivity_persist_lock: tokio::sync::Mutex<()>,
    pub lock: lock::LockController,
    call_active_tx: tokio::sync::watch::Sender<bool>,
    camera: std::sync::Arc<camera::CameraController>,
    location: location::Controller,
    panels: Panels,
    battery_low: std::sync::atomic::AtomicBool,
    finishing_talks: Arc<std::sync::atomic::AtomicUsize>,
    radio_lock: tokio::sync::Mutex<()>,
    notification_lock: tokio::sync::Mutex<()>,
    battery_saving: battery_saving::BatterySaving,
    #[cfg(any(test, feature = "test-support"))]
    pub test_data_cut: std::sync::atomic::AtomicBool,
}

/// How long a ringing call waits to learn whether it cut this machine's mobile data.
const MOBILE_DATA_WAIT: Duration = Duration::from_secs(3);
const DATA_CUT_WAIT: Duration = Duration::from_millis(150);

/// The system service behind each bus-backed area: its bus name and the name a person knows.
const NETWORK: (&str, &str) = ("org.freedesktop.NetworkManager", "NetworkManager");
const BLUETOOTH: (&str, &str) = ("org.bluez", "BlueZ");
const MODEM: (&str, &str) = ("org.freedesktop.ModemManager1", "ModemManager");
const POWER: (&str, &str) = ("org.freedesktop.UPower", "UPower");
const LOGIND: &str = "org.freedesktop.login1";
const ADDRESS_BOOK: &str = "org.gnome.evolution.dataserver.AddressBook10";

impl DeviceServices {
    pub fn new(environment: DeviceEnvironment) -> Self {
        let lock = lock::LockController::new(environment.lock_state_path.clone());
        let (call_active_tx, _) = tokio::sync::watch::channel(false);
        let camera = std::sync::Arc::new(camera::CameraController::for_environment(
            &environment.settings_dir,
            environment.runtime_dir.clone(),
            environment.tool_path.clone(),
            environment.waits.call,
            &environment.devices,
        ));
        Self {
            bluetooth_scan: bluetooth::Scan::lasting(environment.waits.bluetooth_scan),
            connectivity_guard: connectivity_guard::ConnectivityGuard::new(),
            connectivity_persist_lock: tokio::sync::Mutex::new(()),
            lock,
            call_active_tx,
            camera,
            environment,
            buses: Arc::new(BusPool::default()),
            location: location::Controller::default(),
            panels: Panels::new(),
            battery_low: Default::default(),
            finishing_talks: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            radio_lock: tokio::sync::Mutex::new(()),
            notification_lock: tokio::sync::Mutex::new(()),
            battery_saving: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_data_cut: Default::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_mock_camera(environment: DeviceEnvironment, save_dir: PathBuf) -> Self {
        let lock = lock::LockController::new(environment.lock_state_path.clone());
        let (call_active_tx, _) = tokio::sync::watch::channel(false);
        let camera = std::sync::Arc::new(
            camera::CameraController::with_mock_backend(&environment.settings_dir, save_dir)
                .with_tool_path(environment.tool_path.clone()),
        );
        Self {
            bluetooth_scan: bluetooth::Scan::lasting(environment.waits.bluetooth_scan),
            connectivity_guard: connectivity_guard::ConnectivityGuard::new(),
            connectivity_persist_lock: tokio::sync::Mutex::new(()),
            lock,
            call_active_tx,
            camera,
            environment,
            buses: Arc::new(BusPool::default()),
            location: location::Controller::default(),
            panels: Panels::new(),
            battery_low: Default::default(),
            finishing_talks: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            radio_lock: tokio::sync::Mutex::new(()),
            notification_lock: tokio::sync::Mutex::new(()),
            battery_saving: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_data_cut: Default::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_mock_camera_idle_timeout(
        environment: DeviceEnvironment,
        save_dir: PathBuf,
        idle_timeout: Duration,
    ) -> Self {
        let lock = lock::LockController::new(environment.lock_state_path.clone());
        let (call_active_tx, _) = tokio::sync::watch::channel(false);
        let camera = std::sync::Arc::new(
            camera::CameraController::with_mock_backend(&environment.settings_dir, save_dir)
                .with_viewfinder_idle_timeout(idle_timeout),
        );
        Self {
            bluetooth_scan: bluetooth::Scan::lasting(environment.waits.bluetooth_scan),
            connectivity_guard: connectivity_guard::ConnectivityGuard::new(),
            connectivity_persist_lock: tokio::sync::Mutex::new(()),
            lock,
            call_active_tx,
            camera,
            environment,
            buses: Arc::new(BusPool::default()),
            location: location::Controller::default(),
            panels: Panels::new(),
            battery_low: Default::default(),
            finishing_talks: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            radio_lock: tokio::sync::Mutex::new(()),
            notification_lock: tokio::sync::Mutex::new(()),
            battery_saving: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_data_cut: Default::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn device_environment_settings_dir(&self) -> &std::path::Path {
        &self.environment.settings_dir
    }

    pub fn connectivity_revert_wait(&self) -> Duration {
        self.environment.waits.connectivity_revert
    }

    pub fn connectivity_guard(&self) -> &connectivity_guard::ConnectivityGuard {
        &self.connectivity_guard
    }

    async fn write_pending_connectivity_revert_locked(
        &self,
        pending: Option<&connectivity_guard::PendingConnectivityRevert>,
    ) -> Result<(), DaemonError> {
        let path = self
            .environment
            .settings_dir
            .join(connectivity_guard::CONNECTIVITY_REVERT_FILE);
        match pending {
            Some(entry) if !entry.is_empty() => {
                self.save_setting(connectivity_guard::CONNECTIVITY_REVERT_FILE, entry)
                    .await
            }
            _ => match tokio::fs::remove_file(path).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => {
                    log_warn(
                        "Could not remove pending connectivity revert file",
                        serde_json::json!({"error": error.to_string()}),
                    );
                    Ok(())
                }
            },
        }
    }

    pub async fn save_pending_connectivity_revert(
        &self,
        pending: Option<&connectivity_guard::PendingConnectivityRevert>,
    ) -> Result<(), DaemonError> {
        let _lock = self.connectivity_persist_lock.lock().await;
        self.write_pending_connectivity_revert_locked(pending).await
    }

    /// Serializes disk persistence against the current in-memory `ConnectivityGuard` snapshot so
    /// concurrent confirmations, manual restores, and rollbacks can never overwrite newer state.
    pub async fn sync_pending_connectivity_revert(&self) -> Result<(), DaemonError> {
        let _lock = self.connectivity_persist_lock.lock().await;
        let current = self.connectivity_guard.current_snapshot().await;
        self.write_pending_connectivity_revert_locked(current.as_ref())
            .await
    }

    pub async fn load_pending_connectivity_revert(
        &self,
    ) -> Result<Option<connectivity_guard::PendingConnectivityRevert>, DaemonError> {
        let _lock = self.connectivity_persist_lock.lock().await;
        let loaded: Option<connectivity_guard::PendingConnectivityRevert> = self
            .setting(connectivity_guard::CONNECTIVITY_REVERT_FILE)
            .await?;
        Ok(loaded.filter(|entry| !entry.is_empty()))
    }

    /// Drives connectivity restoration with bounded backoff retries until every pending radio is
    /// restored or the generation is cancelled by manual re-enable or a newer cut.
    pub async fn drive_connectivity_recovery(
        self: std::sync::Arc<Self>,
        generation: u64,
        initial: connectivity_guard::PendingConnectivityRevert,
        mut cancel_rx: tokio::sync::oneshot::Receiver<()>,
    ) {
        let mut snapshot = initial;
        let mut round = 0usize;
        while !snapshot.is_empty() {
            match self.revert_steps(snapshot).await {
                Ok(()) => {
                    let _ = self.connectivity_guard.confirm_generation(generation).await;
                    let _ = self.sync_pending_connectivity_revert().await;
                    return;
                }
                Err((remaining, _error)) => {
                    if !self
                        .connectivity_guard
                        .update_remaining(generation, remaining)
                        .await
                    {
                        let _ = self.sync_pending_connectivity_revert().await;
                        return;
                    }
                    let _ = self.sync_pending_connectivity_revert().await;
                    let backoff = connectivity_guard::recovery_backoff(
                        self.environment.waits.connectivity_revert_retry,
                        round,
                    );
                    round = round.saturating_add(1);
                    tokio::select! {
                        _ = &mut cancel_rx => return,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    match self
                        .connectivity_guard
                        .current_for_generation(generation)
                        .await
                    {
                        Some(next) => snapshot = next,
                        None => return,
                    }
                }
            }
        }
    }

    /// Restores any connectivity cut that was still awaiting confirmation when the kernel
    /// restarted, keeping bounded retries running until connectivity is back.
    pub async fn recover_pending_connectivity_revert(self: std::sync::Arc<Self>) {
        match self.load_pending_connectivity_revert().await {
            Ok(Some(pending)) => {
                log_warn(
                    "Recovering unconfirmed connectivity change after startup",
                    serde_json::json!({
                        "airplane": pending.airplane,
                        "wifi": pending.wifi,
                        "mobile": pending.mobile,
                    }),
                );
                if let Some((generation, snapshot, cancel_rx)) =
                    self.connectivity_guard.seed_recovery(pending).await
                {
                    self.drive_connectivity_recovery(generation, snapshot, cancel_rx)
                        .await;
                }
            }
            Ok(None) => {}
            Err(error) => {
                log_warn(
                    "Could not inspect pending connectivity revert file at startup",
                    serde_json::json!({"error": error.to_string()}),
                );
            }
        }
    }

    /// Restores saved connectivity switches in safe order (airplane off, then Wi-Fi on, then
    /// mobile data on), retrying transient D-Bus errors without mutating the durable revert file.
    #[allow(clippy::result_large_err)]
    pub async fn revert_steps(
        &self,
        mut snapshot: connectivity_guard::PendingConnectivityRevert,
    ) -> Result<(), (connectivity_guard::PendingConnectivityRevert, DaemonError)> {
        let retry_wait = self.environment.waits.connectivity_revert_retry;
        let mut last_error: Option<DaemonError> = None;
        let steps: [(bool, DeviceCommand, &str); 3] = [
            (
                snapshot.airplane,
                DeviceCommand::Airplane(crate::local::AirplaneCommand::SetEnabled {
                    enabled: false,
                }),
                "airplane",
            ),
            (
                snapshot.wifi,
                DeviceCommand::Wifi(crate::local::WifiCommand::SetEnabled { enabled: true }),
                "wifi",
            ),
            (
                snapshot.mobile,
                DeviceCommand::Mobile(crate::local::MobileCommand::SetDataEnabled { on: true }),
                "mobile",
            ),
        ];
        for (needed, command, label) in steps {
            if !needed {
                continue;
            }
            let mut restored = false;
            for attempt in 0..3 {
                match self.handle(command.clone()).await {
                    Ok(_) => {
                        restored = true;
                        break;
                    }
                    Err(error) => {
                        log_warn(
                            "Connectivity auto-revert step failed",
                            serde_json::json!({
                                "step": label,
                                "attempt": attempt + 1,
                                "error": error.to_string(),
                            }),
                        );
                        last_error = Some(error);
                        if attempt < 2 && !retry_wait.is_zero() {
                            tokio::time::sleep(retry_wait).await;
                        }
                    }
                }
            }
            if restored {
                match label {
                    "airplane" => snapshot.airplane = false,
                    "wifi" => snapshot.wifi = false,
                    "mobile" => snapshot.mobile = false,
                    _ => {}
                }
            }
        }
        if snapshot.is_empty() {
            Ok(())
        } else {
            Err((
                snapshot,
                last_error.unwrap_or_else(|| DaemonError::MachineRequest {
                    code: "connectivity_revert_failed".into(),
                    message: "Could not restore every connectivity switch automatically.".into(),
                }),
            ))
        }
    }

    pub fn warm_camera_discovery(&self) {
        self.camera.warm_discovery_async();
    }

    pub fn stop_camera_preview(&self) {
        self.camera.stop_preview();
    }

    pub async fn handle_camera_for_actor(
        &self,
        command: crate::local::CameraCommand,
        actor: &str,
    ) -> Result<crate::local::CameraResult, DaemonError> {
        let result = self.camera.run(command, actor, &self.panels).await;
        if let Err(DaemonError::MachineRequest { code, .. }) = &result {
            log_warn(
                "Device camera request refused",
                serde_json::json!({"code": code}),
            );
        }
        result
    }

    pub async fn preview_camera_frame_only(
        &self,
    ) -> Result<crate::local::CameraPreviewFrame, DaemonError> {
        let result = self.camera.preview_frame_only(&self.panels).await;
        if let Err(DaemonError::MachineRequest { code, .. }) = &result {
            log_warn(
                "Device camera request refused",
                serde_json::json!({"code": code}),
            );
        }
        result
    }

    pub async fn read_camera_media_preview(
        &self,
        path: &str,
        max_dimension: Option<u32>,
    ) -> Result<crate::local::CameraResult, DaemonError> {
        let result = self.camera.read_media_preview(path, max_dimension).await;
        if let Err(DaemonError::MachineRequest { code, .. }) = &result {
            log_warn(
                "Device camera request refused",
                serde_json::json!({"code": code}),
            );
        }
        result
    }

    pub async fn wait_camera_change(&self, since_revision: u64, timeout: Duration) -> (bool, u64) {
        self.camera.wait_for_change(since_revision, timeout).await
    }

    pub fn spoken_turns(&self) -> &spoken_turns::SpokenTurns {
        self.lock.spoken_turns()
    }

    pub fn is_locked(&self) -> bool {
        self.lock.is_locked()
    }

    pub fn locked_message(&self) -> &'static str {
        self.lock.locked_message()
    }

    pub fn locked_since_ms(&self) -> Option<u64> {
        self.lock.locked_since_ms()
    }

    pub fn lock_snapshot(&self) -> crate::local::LockState {
        self.lock.snapshot()
    }

    pub fn subscribe_lock_changes(&self) -> tokio::sync::watch::Receiver<bool> {
        self.lock.subscribe_lock_changes()
    }

    pub fn subscribe_pin_wait_cancelled(&self) -> tokio::sync::watch::Receiver<u64> {
        self.lock.subscribe_pin_wait_cancelled()
    }

    pub fn subscribe_talk_signal(&self) -> tokio::sync::watch::Receiver<lock::TalkKeySignal> {
        self.lock.subscribe_talk_signal()
    }

    pub fn talk_signal(&self) -> lock::TalkKeySignal {
        self.lock.talk_signal()
    }

    pub fn taken_talk_press(&self) -> u64 {
        self.lock.taken_talk_press()
    }

    pub fn note_talk_press_taken(&self, pressed_ms: u64) {
        self.lock.note_talk_press_taken(pressed_ms);
    }

    pub fn begin_unkeyed_talk_start_ms(&self) -> u64 {
        self.lock.begin_unkeyed_talk_start_ms()
    }

    pub fn stop_talk_from_power(&self) {
        self.lock.stop_talk_from_power();
    }

    /// Signals `kiosk_screen.py` to wake the locked display for an accepted "Hey phone" turn.
    pub fn wake_talk_screen(&self) -> bool {
        crate::device_interface::KioskScreenFile::request_wake_talk(
            self.environment.runtime_dir.as_deref(),
        )
    }

    /// Publishes the kernel's authoritative Talk state (`chariox-kiosk-talk-state`) beside
    /// `chariox-kiosk-wake-talk` so `kiosk_screen.py` ends Talk only on Power or kernel state.
    pub fn report_kiosk_talk_state(&self, active: bool, talk_pressed_ms: Option<u64>) -> bool {
        crate::device_interface::KioskScreenFile::write_talk_state(
            self.environment.runtime_dir.as_deref(),
            active,
            talk_pressed_ms,
        )
    }

    /// Atomically checks that `owner` still holds Talk display ownership and writes
    /// `chariox-kiosk-talk-state` under the same lock, preventing a stale owner from ending a
    /// newer turn's talk state.
    pub fn report_kiosk_talk_state_for(
        &self,
        owner: lock::TalkDisplayToken,
        active: bool,
        talk_pressed_ms: Option<u64>,
    ) -> bool {
        self.lock.with_talk_owner(owner, || {
            self.report_kiosk_talk_state(active, talk_pressed_ms)
        })
    }

    pub fn cancel_pin_wait(&self) {
        self.lock.cancel_pin_wait();
    }

    pub fn set_call_active(&self, active: bool) {
        let _ = self.call_active_tx.send_if_modified(|current| {
            if *current == active {
                false
            } else {
                *current = active;
                true
            }
        });
        self.lock.set_call_active(active);
    }

    pub async fn watch_quiet_playback(&self) {
        sound_quiet::watch(
            self.environment.runtime_dir.as_deref(),
            self.environment.tool_path.as_deref(),
            self.environment.waits.call,
            self.call_active_tx.subscribe(),
        )
        .await;
    }

    pub fn talk_active_or_just_ended(&self, grace: std::time::Duration) -> bool {
        self.lock.talk_active_or_just_ended(grace)
    }

    pub fn talk(&self) -> Option<crate::local::LockTalk> {
        self.lock.talk()
    }

    pub fn claim_talk_display(&self) -> lock::TalkDisplayToken {
        self.lock.claim_talk_display()
    }

    pub fn owns_talk_display(&self, owner: lock::TalkDisplayToken) -> bool {
        self.lock.owns_talk_display(owner)
    }

    pub fn show_talk_for(
        &self,
        owner: lock::TalkDisplayToken,
        talk: Option<crate::local::LockTalk>,
    ) {
        if self.lock.set_talk_for(owner, talk) {
            self.panels.tell_at_once(Followed::Area(DeviceArea::Lock));
        }
    }

    pub fn clear_talk_for(&self, owner: lock::TalkDisplayToken) -> bool {
        let cleared = self.lock.set_talk_for(owner, None);
        if cleared {
            self.panels.tell_at_once(Followed::Area(DeviceArea::Lock));
        }
        cleared
    }

    pub fn show_talk(&self, talk: Option<crate::local::LockTalk>) {
        if self.lock.set_talk(talk) {
            self.panels.tell_at_once(Followed::Area(DeviceArea::Lock));
        }
    }

    /// The second press can be held long, which does not lock: what the phone hears shows on its lock screen only.
    pub async fn lock_to_talk(&self) {
        self.lock.lock_from_power_or_sleep().await;
    }

    pub fn talk_to(&self) -> Option<crate::local::LockTalkAgent> {
        self.lock.talk_to()
    }

    pub fn talk_in_progress(&self) -> bool {
        self.lock.talk_in_progress()
    }

    pub async fn lock_from_auto_timer(&self) -> bool {
        self.lock.lock_from_auto_timer().await
    }

    pub fn talks_while_locked(&self) -> bool {
        self.lock.talks_while_locked()
    }

    pub fn hey_phone_while_locked(&self) -> bool {
        self.lock.hey_phone_while_locked()
    }

    pub fn subscribe_lock_policy_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.lock.subscribe_policy_changes()
    }

    pub fn subscribe_hey_phone_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.lock.subscribe_hey_phone_changes()
    }

    pub fn set_hey_phone_status(&self, status: Option<String>) {
        if self.lock.set_hey_phone_status(status) {
            self.panels.tell_at_once(Followed::Area(DeviceArea::Lock));
        }
    }

    pub fn mark_voice_unlocked_turn(&self, prompt_id: &str) {
        self.lock.mark_voice_unlocked_turn(prompt_id);
    }

    pub fn is_voice_unlocked_turn(&self, prompt_id: &str) -> bool {
        self.lock.is_voice_unlocked_turn(prompt_id)
    }

    /// PipeWire `node.name` of the current default audio input, or `None` when no input exists.
    pub async fn default_input_source_name(&self) -> Option<String> {
        let sound = sound::Sound::find(
            self.environment.runtime_dir.as_deref(),
            self.environment.tool_path.as_deref(),
            self.environment.waits.call,
            None,
        )
        .ok()?;
        sound.default_input_source_name().await.ok().flatten()
    }

    /// Presence and default status of a specific PipeWire `Audio/Source` `node.name`
    /// from one `pw-dump`. `None` when PipeWire could not be queried.
    pub async fn input_source_status(&self, node_name: &str) -> Option<sound::InputSourceStatus> {
        let sound = sound::Sound::find(
            self.environment.runtime_dir.as_deref(),
            self.environment.tool_path.as_deref(),
            self.environment.waits.call,
            None,
        )
        .ok()?;
        sound.input_source_status(node_name).await.ok()
    }

    /// The machine warned that its battery is low, or that this is over.
    pub fn note_battery_low(&self, low: bool) {
        self.battery_low
            .store(low, std::sync::atomic::Ordering::SeqCst);
    }

    /// Marks one background talk finish as in flight so `speech_rest` keeps the speech model
    /// loaded even when no talk card is on screen (`cal1` 1014670 #7).
    pub fn begin_finishing_talk(&self) -> FinishingTalkGuard {
        self.finishing_talks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        FinishingTalkGuard(Arc::clone(&self.finishing_talks))
    }

    pub fn finishing_talks(&self) -> usize {
        self.finishing_talks
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a model for speech may stay loaded. `on_call`: somebody talks in a call.
    pub fn speech_rest(&self, on_call: bool) -> crate::speech_rest::Rest {
        let finishing_now = self.finishing_talks() > 0;
        if finishing_now {
            return crate::speech_rest::Rest::InUse;
        }
        let talks_while_locked = self.talks_while_locked() || self.hey_phone_while_locked();
        if !talks_while_locked {
            return crate::speech_rest::Rest::Soon;
        }
        use crate::local::LockTalkState::*;
        let talks_now = self.talk().is_some_and(|talk| {
            matches!(
                talk.state,
                Listening | Understanding | Heard | Thinking | Answering
            )
        });
        crate::speech_rest::Machine {
            talks_while_locked,
            in_use: on_call || talks_now,
            memory_short: crate::speech_rest::memory_is_short(),
            battery_low: self.battery_low.load(std::sync::atomic::Ordering::SeqCst),
            hottest_celsius: camera_thermal::hottest_celsius(),
        }
        .rest()
    }

    pub fn is_pin_configured(&self) -> bool {
        self.lock.is_pin_configured()
    }

    /// PipeWire's own recorder (`pw-record`) or player (`pw-play`) and where it finds this device's sound, or `None`
    /// without one.
    pub fn sound_tool(&self, name: &str) -> Option<(PathBuf, PathBuf)> {
        let runtime_dir = self.environment.runtime_dir.clone()?;
        let tools = self.environment.tool_path.as_deref()?;
        let tool = std::env::split_paths(tools)
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())?;
        Some((tool, runtime_dir))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_shell_lock_for_test(&self, locked: bool) {
        self.lock.set_shell_observation(Some(locked), None);
    }

    /// Whether the person uses Chariox on this machine's own screen, as on a phone.
    pub fn has_own_screen(&self) -> bool {
        self.lock.has_own_screen()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_own_screen_for_test(&self) {
        self.lock.set_own_screen_for_test();
    }

    /// Checks the PIN of the person at this device for something other than the lock itself.
    pub async fn confirm_pin(&self, pin: crate::local::DevicePin) -> Result<(), DaemonError> {
        self.lock.confirm_pin(pin).await
    }

    pub fn record_device_screen_thumbprint(&self, thumbprint: &str) {
        self.lock.record_screen_thumbprint(thumbprint);
    }

    /// The owner's runtime folder, where the screen program's socket lies.
    pub fn runtime_dir(&self) -> Option<&std::path::Path> {
        self.environment.runtime_dir.as_deref()
    }

    pub fn is_device_screen_thumbprint(&self, thumbprint: &str) -> bool {
        self.lock.is_screen_thumbprint(thumbprint)
    }

    pub async fn watch_lock_state(&self) {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
        let tell = Tell::from_sender(tx);
        let watch = lock::linux::watch_shell_lock(&self.environment, &self.buses, &self.lock, tell);
        let forward = async {
            while rx.recv().await.is_some() {
                self.panels.tell(Followed::Area(DeviceArea::Lock));
            }
        };
        tokio::join!(watch, forward);
    }

    pub async fn handle(&self, command: DeviceCommand) -> Result<DeviceResult, DaemonError> {
        self.handle_with_wifi(command, |_, _| async { Ok(None) })
            .await
    }

    pub async fn handle_with_wifi<F>(
        &self,
        command: DeviceCommand,
        password: impl FnOnce(String, Option<String>) -> F,
    ) -> Result<DeviceResult, DaemonError>
    where
        F: std::future::Future<Output = Result<Option<zeroize::Zeroizing<String>>, DaemonError>>,
    {
        self.handle_asking(command, password, None).await
    }

    /// Runs `command`, asking the person through `password` for a Wi-Fi join and through
    /// `pairing` for what BlueZ asks while it pairs a device. Without `pairing` nobody answers:
    /// a pairing that asks anything does not happen.
    pub async fn handle_asking<F>(
        &self,
        command: DeviceCommand,
        password: impl FnOnce(String, Option<String>) -> F,
        pairing: Option<PairingAsker>,
    ) -> Result<DeviceResult, DaemonError>
    where
        F: std::future::Future<Output = Result<Option<zeroize::Zeroizing<String>>, DaemonError>>,
    {
        let changes = command.area().filter(|_| !command.is_read());
        let changes_areas = matches!(
            command,
            DeviceCommand::Lock(
                crate::local::LockCommand::SetPin { .. }
                    | crate::local::LockCommand::ClearPin { .. }
            )
        );
        // A second client must not change a switch halfway through saving or restoring it.
        let _radio_lock = match command {
            DeviceCommand::Airplane(_)
            | DeviceCommand::Wifi(crate::local::WifiCommand::SetEnabled { .. })
            | DeviceCommand::Mobile(crate::local::MobileCommand::SetDataEnabled { .. })
            | DeviceCommand::Bluetooth(BluetoothCommand::SetEnabled { .. }) => {
                Some(self.radio_lock.lock().await)
            }
            _ => None,
        };
        let result = self.run(command, password, pairing).await;
        // The message can name a network or a device. Only the reason code is public.
        if let Err(DaemonError::MachineRequest { code, .. }) = &result {
            log_warn("Device request refused", serde_json::json!({"code": code}));
        }
        // Said whether the change went through or not: a refused one may have changed part of
        // what the panel shows, and the service itself says nothing of a change made here in
        // some areas.
        if let Some(area) = changes {
            self.panels.tell(Followed::Area(area));
            if area == DeviceArea::Airplane {
                for radio in [
                    DeviceArea::Network,
                    DeviceArea::Modem,
                    DeviceArea::Bluetooth,
                ] {
                    self.panels.tell(Followed::Area(radio));
                }
            }
            if area == DeviceArea::Notifications {
                self.panels.tell(Followed::Area(DeviceArea::Lock));
            }
        }
        if changes_areas {
            self.panels.tell(Followed::Areas);
        }
        result
    }

    /// Follows what the panel of `followed` shows for as long as the returned watch lives.
    /// Nothing of an area is followed while nobody watches it.
    pub fn follow(&self, followed: Followed) -> PanelWatch {
        let environment = self.environment.clone();
        let buses = Arc::clone(&self.buses);
        let lock = self.lock.clone();
        let camera = self.camera.clone();
        if followed == Followed::Area(DeviceArea::Location) {
            let mut location = self.location.subscribe();
            return self.panels.follow(followed, move |tell| async move {
                while location.changed().await.is_ok() {
                    tell.changed()
                }
            });
        }
        self.panels.follow(followed, move |tell| async move {
            follow_source(&environment, &buses, &lock, &camera, followed, &tell).await
        })
    }

    /// Whether a large download would cost mobile data now. `None` where the machine does not say.
    pub async fn over_mobile_data(&self) -> Option<bool> {
        let asked = async {
            let system = self.system(self.environment.waits.call).await.ok()?;
            mobile::counts_bytes(&system).await
        };
        tokio::time::timeout(MOBILE_DATA_WAIT, asked)
            .await
            .ok()
            .flatten()
    }

    /// Whether the network has taken away the mobile data this machine reaches the internet over. Asked while a call
    /// rings, so services that do not answer at once count as "not known": `false`.
    pub async fn mobile_data_cut(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_data_cut.load(std::sync::atomic::Ordering::SeqCst) {
            return true;
        }
        let asked = async {
            let system = self.system(self.environment.waits.call).await.ok()?;
            Some(mobile::data_cut(&system).await)
        };
        tokio::time::timeout(DATA_CUT_WAIT, asked)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    async fn run<F>(
        &self,
        command: DeviceCommand,
        password: impl FnOnce(String, Option<String>) -> F,
        pairing: Option<PairingAsker>,
    ) -> Result<DeviceResult, DaemonError>
    where
        F: std::future::Future<Output = Result<Option<zeroize::Zeroizing<String>>, DaemonError>>,
    {
        let waits = self.environment.waits;
        match command {
            DeviceCommand::Airplane(command) => self.airplane(command).await,
            DeviceCommand::Notifications(command) => self.notifications(command).await,
            DeviceCommand::Areas => Ok(DeviceResult::Areas {
                areas: self.areas().await,
            }),
            DeviceCommand::Wifi(command) => {
                let system = self.system(waits.call).await?;
                let wifi = network::Wifi::new(&system, waits.wifi_join)
                    .run(command, password)
                    .await?;
                Ok(DeviceResult::Wifi { wifi })
            }
            DeviceCommand::Bluetooth(command) => {
                let call = match command {
                    // BlueZ answers a pairing once the person has answered its question too.
                    BluetoothCommand::Pair { .. } => waits.bluetooth_link + PAIRING_ANSWER_WAIT,
                    BluetoothCommand::Connect { .. } => waits.bluetooth_link,
                    _ => waits.call,
                };
                let system = self.system(call).await?;
                let bluetooth =
                    bluetooth::Bluetooth::new(&system, &self.bluetooth_scan, &self.environment)
                        .run(command, pairing)
                        .await?;
                Ok(DeviceResult::Bluetooth { bluetooth })
            }
            DeviceCommand::Mobile(command) => {
                let system = self.system(waits.call).await?;
                let mobile = mobile::Mobile::new(&system).run(command).await?;
                Ok(DeviceResult::Mobile { mobile })
            }
            DeviceCommand::Sound(command) => {
                let sound = self
                    .sound()
                    .map_err(sound::Missing::refusal)?
                    .run(command)
                    .await?;
                Ok(DeviceResult::Sound { sound })
            }
            DeviceCommand::Display(command) => {
                let display = display::Display::new(&self.environment.backlight_dir)
                    .run(command, self.system(waits.call))
                    .await?;
                Ok(DeviceResult::Display { display })
            }
            DeviceCommand::Power(command) => {
                let system = self.system(waits.call).await?;
                let mut power = power::Power::new(&system, &self.environment.power_supply_dir)
                    .status()
                    .await?;
                if let crate::local::PowerCommand::SetBatterySaving { enabled } = command {
                    self.set_battery_saving(enabled, power.battery_percent)
                        .await?;
                }
                power.battery_saving = Some(self.battery_saving_on().await);
                Ok(DeviceResult::Power { power })
            }
            DeviceCommand::Lock(command) => {
                let system = self.connect(Bus::System, waits.call).await.ok();
                let session = self.connect(Bus::Session, waits.call).await.ok();
                let observed = lock::linux::probe_shell_and_screen(
                    system.as_ref(),
                    session.as_ref(),
                    &self.environment.backlight_dir,
                    self.environment.screen_state(),
                )
                .await;
                let lock = self
                    .lock
                    .run_command(
                        command,
                        Some(observed),
                        lock::linux::lock_desktop_shell(system.as_ref(), session.as_ref()),
                    )
                    .await?;
                Ok(DeviceResult::Lock {
                    lock: Box::new(lock),
                })
            }
            DeviceCommand::Location(command) => self.location_for(command, None).await,
            DeviceCommand::SignIns(_) => Err(sign_ins_elsewhere()),
            DeviceCommand::Camera(command) => {
                let camera = self.handle_camera_for_actor(command, "ui").await?;
                Ok(DeviceResult::Camera {
                    camera: Box::new(camera),
                })
            }
        }
    }

    /// The system bus for one request; every call made on it ends within `call`.
    async fn system(&self, call: Duration) -> Result<Connection, DaemonError> {
        self.request_bus(Bus::System, call).await
    }

    /// A bus for one request; every call made on it ends within `call`.
    async fn request_bus(&self, bus: Bus, call: Duration) -> Result<Connection, DaemonError> {
        self.connect(bus, call)
            .await
            .map_err(|message| DaemonError::MachineRequest {
                code: "device_bus_unavailable".into(),
                message,
            })
    }

    async fn areas(&self) -> Vec<DeviceAreaStatus> {
        let system = self.bus(Bus::System).await;
        let session = self.bus(Bus::Session).await;
        let mut areas = Vec::with_capacity(DeviceArea::ALL.len());
        for area in DeviceArea::ALL {
            let availability = match area {
                DeviceArea::Notifications => DeviceAvailability::Available {
                    service: "Chariox".into(),
                },
                DeviceArea::Airplane => match running(&system, NETWORK).await {
                    DeviceAvailability::Available { .. } => match running(&system, BLUETOOTH).await
                    {
                        DeviceAvailability::Available { .. } => DeviceAvailability::Available {
                            service: "NetworkManager and BlueZ".into(),
                        },
                        missing => missing,
                    },
                    missing => missing,
                },
                DeviceArea::Network => running(&system, NETWORK).await,
                DeviceArea::Bluetooth => running(&system, BLUETOOTH).await,
                DeviceArea::Modem if modem_guard::stopped(&self.environment.modem_guard_state) => {
                    absent(modem_guard::STOPPED)
                }
                DeviceArea::Modem => running(&system, MODEM).await,
                DeviceArea::Power => power::availability(&system).await,
                DeviceArea::Display => self.display(&system).await,
                DeviceArea::Sound => match self.sound() {
                    Ok(_) => DeviceAvailability::Available {
                        service: "PipeWire".into(),
                    },
                    Err(missing) => absent(missing.reason()),
                },
                DeviceArea::Lock => self.lock_availability(&system, &session).await,
                DeviceArea::Camera => self.camera.availability().await,
                DeviceArea::Location => location::availability(&system).await,
            };
            areas.push(DeviceAreaStatus { area, availability });
        }
        areas
    }

    async fn lock_availability(
        &self,
        system: &Result<DBusProxy<'static>, String>,
        session: &Result<DBusProxy<'static>, String>,
    ) -> DeviceAvailability {
        if self.lock.is_pin_configured() {
            return DeviceAvailability::Available {
                service: "Chariox lock".into(),
            };
        }
        if matches!(
            running(session, lock::linux::SCREENSAVER).await,
            DeviceAvailability::Available { .. }
        ) {
            return DeviceAvailability::Available {
                service: "Chariox lock (ScreenSaver)".into(),
            };
        }
        if display::Panel::find(&self.environment.backlight_dir).is_some()
            && matches!(
                running(system, (LOGIND, "logind")).await,
                DeviceAvailability::Available { .. }
            )
        {
            return DeviceAvailability::Available {
                service: "Chariox lock (logind)".into(),
            };
        }
        if let Err(reason) = system {
            return absent(reason);
        }
        absent("This machine has no screen lock or backlight.")
    }

    async fn display(&self, system: &Result<DBusProxy<'static>, String>) -> DeviceAvailability {
        let Some(panel) = display::Panel::find(&self.environment.backlight_dir) else {
            return absent("This machine has no screen backlight.");
        };
        match running(system, (LOGIND, "logind")).await {
            DeviceAvailability::Available { .. } => DeviceAvailability::Available {
                service: format!("logind backlight {}", panel.name),
            },
            missing => missing,
        }
    }

    fn sound(&self) -> Result<sound::Sound, sound::Missing> {
        sound::Sound::find(
            self.environment.runtime_dir.as_deref(),
            self.environment.tool_path.as_deref(),
            self.environment.waits.call,
            self.environment.ringer_volume_path.as_deref(),
        )
    }

    /// Best-effort check of whether this machine's default PipeWire audio input is muted.
    /// Returns `None` when PipeWire or its tools are absent, unavailable, or have no default input.
    pub async fn default_input_muted(&self) -> Option<bool> {
        let sound = sound::Sound::find(
            self.environment.runtime_dir.as_deref(),
            self.environment.tool_path.as_deref(),
            self.environment.waits.call.min(Duration::from_secs(2)),
            None,
        )
        .ok()?;
        sound.default_input_muted().await.ok().flatten()
    }

    async fn bus(&self, bus: Bus) -> Result<DBusProxy<'static>, String> {
        let label = match bus {
            Bus::System => "system",
            Bus::Session => "session",
        };
        let connection = self.connect(bus, self.environment.waits.call).await?;
        DBusProxy::new(&connection).await.map_err(|error| {
            log_debug(
                "the D-Bus bus does not answer",
                serde_json::json!({"bus": label, "error": error.to_string()}),
            );
            format!("The D-Bus {label} bus does not answer. Try again.")
        })
    }

    async fn connect(&self, bus: Bus, call: Duration) -> Result<Connection, String> {
        self.buses.connect_rpc(&self.environment, bus, call).await
    }
}

/// The services whose start and stop change which areas the machine has.
static AREA_SERVICES: [signals::Watched; 5] = [
    signals::Watched::running(NETWORK),
    signals::Watched::running(BLUETOOTH),
    signals::Watched::running(MODEM),
    power::PRESENCE,
    signals::Watched::running((LOGIND, "logind")),
];

/// Says every change of what the panel of `followed` shows, from the source that costs the
/// least for it: the service's own signals, PipeWire's monitor, the backlight's file or
/// the modem guard's.
async fn follow_source(
    environment: &DeviceEnvironment,
    buses: &BusPool,
    lock: &lock::LockController,
    camera: &std::sync::Arc<camera::CameraController>,
    followed: Followed,
    tell: &Tell,
) {
    let on_system = |watched: &'static [signals::Watched]| {
        signals::tell_changes(environment, buses, Bus::System, watched, tell)
    };
    match followed {
        Followed::Areas => tokio::select! {
            () = on_system(&AREA_SERVICES) => {}
            () = modem_guard::follow(&environment.modem_guard_state, tell) => {}
        },
        Followed::Area(DeviceArea::Notifications | DeviceArea::Location) => {}
        Followed::Area(DeviceArea::Airplane) => on_system(airplane::PANEL).await,
        Followed::Area(DeviceArea::Network) => on_system(network::PANEL).await,
        Followed::Area(DeviceArea::Bluetooth) => on_system(bluetooth::PANEL).await,
        Followed::Area(DeviceArea::Modem) => on_system(mobile::PANEL).await,
        Followed::Area(DeviceArea::Power) => on_system(power::PANEL).await,
        Followed::Area(DeviceArea::Sound) => {
            sound::follow(
                environment.runtime_dir.as_deref(),
                environment.tool_path.as_deref(),
                environment.waits.call,
                environment.ringer_volume_path.as_deref(),
                tell,
            )
            .await;
        }
        Followed::Area(DeviceArea::Display) => {
            display::follow(&environment.backlight_dir, tell).await;
        }
        Followed::AddressBook => {
            if let Ok(session) = buses.connect_watch(environment, Bus::Session).await {
                address_book::follow(&session, tell).await;
            }
        }
        Followed::Area(DeviceArea::Lock) => {
            lock::linux::watch_shell_lock(environment, buses, lock, tell.clone()).await;
        }
        Followed::Area(DeviceArea::Camera) => {
            let mut rx = camera.subscribe();
            while rx.changed().await.is_ok() {
                tell.changed();
            }
        }
    }
}

impl DeviceEnvironment {
    /// A connection whose every method call ends within `call`; zbus itself waits without end.
    async fn connect(&self, bus: Bus, call: Duration) -> Result<Connection, String> {
        use zbus::connection::Builder;
        let (address, label) = match bus {
            Bus::System => (&self.system_bus, "system"),
            Bus::Session => (&self.session_bus, "session"),
        };
        let builder = match (address, bus) {
            (BusAddress::Default, Bus::System) => Builder::system(),
            (BusAddress::Default, Bus::Session) => Builder::session(),
            (BusAddress::At(address), _) => Builder::address(address.as_str()),
        };
        let connecting = async { builder?.method_timeout(call).build().await };
        match tokio::time::timeout(call, connecting).await {
            Ok(Ok(connection)) => Ok(connection),
            Ok(Err(error)) => {
                log_debug(
                    "no D-Bus bus to connect to",
                    serde_json::json!({"bus": label, "error": error.to_string()}),
                );
                Err(format!("This machine has no D-Bus {label} bus."))
            }
            Err(_) => Err(format!("The D-Bus {label} bus does not answer. Try again.")),
        }
    }
}

#[zbus::proxy(interface = "org.freedesktop.DBus.Properties")]
trait Properties {
    fn get_all(&self, interface_name: &str) -> zbus::Result<HashMap<String, OwnedValue>>;
}

/// Every property of one interface of an object, in one call.
async fn properties(
    bus: &Connection,
    service: &'static str,
    path: &OwnedObjectPath,
    interface: &str,
) -> zbus::Result<HashMap<String, OwnedValue>> {
    PropertiesProxy::builder(bus)
        .destination(service)?
        .path(path.clone())?
        .build()
        .await?
        .get_all(interface)
        .await
}

/// A proxy that asks the service for each property it reads. These proxies live for one
/// request, where zbus's property cache would cost a signal subscription and a `GetAll` each.
async fn uncached<'a, T: From<zbus::Proxy<'a>>>(
    builder: zbus::proxy::Builder<'a, T>,
) -> zbus::Result<T> {
    builder.cache_properties(CacheProperties::No).build().await
}

/// Whether a service's refusal is zbus giving up on a call after the connection's time limit.
fn timed_out(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::InputOutput(error) if error.kind() == std::io::ErrorKind::TimedOut)
}

/// The person's sign-ins belong to the runtime, which has the account and knows who asks.
fn sign_ins_elsewhere() -> DaemonError {
    DaemonError::MachineRequest {
        code: "sign_ins_refused".into(),
        message: "Other devices are signed in on this phone's own screen only.".into(),
    }
}

/// The D-Bus error name of a service's refusal.
fn refusal_name(error: &zbus::Error) -> Option<String> {
    match error {
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        // zbus turns the standard D-Bus errors of a property read or write into its own type.
        zbus::Error::FDO(error) => Some(zbus::DBusError::name(error.as_ref()).to_string()),
        _ => None,
    }
}

/// A call on an object the service removed since listing it: a network that left range, a saved
/// connection just deleted.
fn vanished(error: &zbus::Error) -> bool {
    matches!(
        refusal_name(error).as_deref(),
        Some(
            "org.freedesktop.DBus.Error.UnknownObject"
                | "org.freedesktop.DBus.Error.UnknownMethod"
                | "org.freedesktop.DBus.Error.UnknownInterface"
        )
    )
}

/// The component of device services in the kernel's log. A refusal tells the person plain words
/// and sends them here for the reason, so what a service itself said is written here: its error
/// text, never a Wi-Fi password, a SIM PIN or a contact.
const LOG_COMPONENT: &str = "daemon.device";

fn log_warn(message: &str, fields: serde_json::Value) {
    crate::logging::warn_with_fields(LOG_COMPONENT, message, fields);
}

fn log_info(message: &str, fields: serde_json::Value) {
    crate::logging::info_with_fields(LOG_COMPONENT, message, fields);
}

fn log_debug(message: &str, fields: serde_json::Value) {
    crate::logging::debug_with_fields(LOG_COMPONENT, message, fields);
}

/// What the log tells of a refusal that may quote the person's own data, such as a contact or
/// the text of an Inbox card: its D-Bus name, never its text.
fn error_name(error: &zbus::Error) -> String {
    match (refusal_name(error), error) {
        (Some(name), _) => name,
        (None, zbus::Error::InputOutput(error)) => error.kind().to_string(),
        (None, _) => "the bus connection failed".to_owned(),
    }
}

/// Whether the kernel's log, as a test captured it, holds a device record with this message
/// that carries these words of the service.
#[cfg(any(test, feature = "test-support"))]
pub fn logged(log: &crate::logging::capture::LogCapture, message: &str, said: &str) -> bool {
    let start = format!("{LOG_COMPONENT} {message} ");
    log.records()
        .iter()
        .any(|record| record.starts_with(&start) && record.contains(said))
}

fn absent(reason: impl Into<String>) -> DeviceAvailability {
    DeviceAvailability::Absent {
        reason: reason.into(),
    }
}

/// A system service counts only while it runs: a stopped NetworkManager controls nothing.
async fn running(
    bus: &Result<DBusProxy<'static>, String>,
    (name, service): (&str, &str),
) -> DeviceAvailability {
    let bus = match bus {
        Ok(bus) => bus,
        Err(reason) => return absent(reason.clone()),
    };
    match bus.name_has_owner(bus_name(name)).await {
        Ok(true) => DeviceAvailability::Available {
            service: service.into(),
        },
        Ok(false) => absent(format!("{service} is not running on this machine.")),
        Err(error) => could_not_ask(service, &error),
    }
}

fn could_not_ask(service: &str, error: &zbus::fdo::Error) -> DeviceAvailability {
    log_debug(
        "D-Bus did not say whether the service is there",
        serde_json::json!({"service": service, "error": error.to_string()}),
    );
    absent(format!(
        "D-Bus did not say whether {service} is there. Try again."
    ))
}

fn bus_name(name: &str) -> BusName<'_> {
    BusName::try_from(name).expect("device service bus names are valid constants")
}
