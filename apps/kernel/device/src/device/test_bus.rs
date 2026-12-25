// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A private D-Bus for device tests: the real daemon, a socket in the test's own directory.
use std::process::Command;
use std::time::Duration;
use zbus::Connection;

/// A private `dbus-daemon` on a socket in the test's own directory, stopped on drop.
pub struct PrivateBus {
    inner: crate::device_shared::test_bus::PrivateBus,
    pub address: String,
}

impl PrivateBus {
    pub fn start(dir: &std::path::Path, name: &str) -> Self {
        Self::start_daemon(Command::new("dbus-daemon"), dir, name)
    }

    fn start_daemon(daemon: Command, dir: &std::path::Path, name: &str) -> Self {
        let inner = crate::device_shared::test_bus::PrivateBus::start_daemon(daemon, dir, name);
        let address = inner.address.clone();
        Self { inner, address }
    }

    /// A machine whose system and session bus are both this bus and which has no device files.
    /// Its waits are long enough for a busy test machine; a test of a wait shortens that one.
    pub fn environment(&self, dir: &std::path::Path) -> super::DeviceEnvironment {
        let wait = Duration::from_secs(10);
        super::DeviceEnvironment {
            settings_dir: dir.join("device"),
            system_bus: super::BusAddress::At(self.address.clone()),
            session_bus: super::BusAddress::At(self.address.clone()),
            session_programs: Vec::new(),
            backlight_dir: dir.join("no-backlight"),
            power_supply_dir: dir.join("no-power-supply"),
            drm_dir: dir.join("no-display-output"),
            input_class_dir: dir.join("no-input-class"),
            input_dir: dir.join("no-input"),
            runtime_dir: None,
            tool_path: None,
            rfkill: dir.join("no-rfkill"),
            rfkill_dir: dir.join("no-rfkill-state"),
            modem_guard_state: dir.join("no-modem-guard"),
            lock_state_path: dir.join("device-lock.json"),
            devices: Default::default(),
            ringer_volume_path: Some(dir.join("call-volume.json")),
            battery_mode_path: None,
            waits: super::DeviceWaits {
                call: wait,
                wifi_join: wait,
                bluetooth_link: wait,
                bluetooth_unblock: wait,
                bluetooth_scan: Duration::from_secs(120),
                shell_notify: wait,
                event_hold: Duration::from_secs(5),
                connectivity_revert: super::connectivity_guard::DEFAULT_CONNECTIVITY_REVERT_WAIT,
                connectivity_revert_retry: Duration::from_millis(10),
            },
        }
    }

    /// Owns `name` on this bus for as long as the returned connection lives, like the real service.
    pub async fn serve(&self, name: &str) -> Connection {
        self.inner.serve(name).await
    }

    /// A service without its name yet. Whoever follows the bus reads a service as soon as it has
    /// its name, so a stand-in adds its objects before it asks for the name (`request_name`).
    pub async fn connect(&self) -> Connection {
        self.inner.connect().await
    }
}

#[cfg(test)]
#[tokio::test]
async fn wifi_bus_connects_inside_deep_vault_test_directories() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("nested".repeat(20));
    std::fs::create_dir(&dir).unwrap();
    let bus = PrivateBus::start(&dir, "system");
    let _service = bus.serve("org.freedesktop.NetworkManager").await;
    assert!(dir.join("system").exists());
}

/// A busy machine can stop the daemon between making its socket's file and listening on it.
#[cfg(test)]
#[tokio::test]
async fn a_bus_is_ready_only_once_it_listens_and_not_when_its_file_is_there() {
    let temp = tempfile::tempdir().unwrap();
    let mut slow = Command::new("sh");
    slow.args([
        "-c",
        r#"for arg; do case "$arg" in --address=unix:path=*) file="${arg#--address=unix:path=}";; esac; done
        : > "$file" && sleep 0.5 && rm "$file" && exec dbus-daemon "$@""#,
        "sh",
    ]);

    let bus = PrivateBus::start_daemon(slow, temp.path(), "system");

    let _service = bus.serve("org.freedesktop.NetworkManager").await;
}
