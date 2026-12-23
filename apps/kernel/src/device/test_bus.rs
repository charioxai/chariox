// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A private D-Bus for device tests: the real daemon, a socket in the test's own directory.
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use zbus::Connection;

/// A private `dbus-daemon` on a socket in the test's own directory, stopped on drop.
pub(crate) struct PrivateBus {
    child: Child,
    _dir: std::fs::File,
    pub(crate) address: String,
}

impl PrivateBus {
    pub(crate) fn start(dir: &std::path::Path, name: &str) -> Self {
        // The isolated Vault environment can nest TMPDIR beyond the Unix socket
        // path limit. Both the daemon and the client use the same short Linux path.
        let handle = std::fs::File::open(dir).unwrap();
        let path = format!(
            "/proc/{}/fd/{}/{name}",
            std::process::id(),
            handle.as_raw_fd()
        );
        let address = format!("unix:path={path}");
        // The standard session config lists the host's activatable services, including its
        // address book. Only services supplied by the test should exist on this bus.
        let config = dir.join(format!("{name}.conf"));
        std::fs::write(
            &config,
            r#"<busconfig>
                <type>session</type>
                <listen>unix:tmpdir=/tmp</listen>
                <policy context="default">
                    <allow own="*"/>
                    <allow send_destination="*"/>
                    <allow receive_sender="*"/>
                </policy>
            </busconfig>"#,
        )
        .unwrap();
        let child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile"])
            .arg(format!("--address={address}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("device tests need dbus-daemon (Debian package dbus-daemon)");
        let deadline = Instant::now() + Duration::from_secs(10);
        // The socket file is there a moment before the daemon listens on it.
        while std::os::unix::net::UnixStream::connect(&path).is_err() {
            assert!(
                Instant::now() < deadline,
                "dbus-daemon does not listen on {path}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self {
            child,
            address,
            _dir: handle,
        }
    }

    /// A machine whose system and session bus are both this bus and which has no device files.
    /// Its waits are long enough for a busy test machine; a test of a wait shortens that one.
    pub(crate) fn environment(&self, dir: &std::path::Path) -> super::DeviceEnvironment {
        let wait = Duration::from_secs(10);
        super::DeviceEnvironment {
            settings_dir: dir.join("device"),
            system_bus: super::BusAddress::At(self.address.clone()),
            session_bus: super::BusAddress::At(self.address.clone()),
            backlight_dir: dir.join("no-backlight"),
            drm_dir: dir.join("no-display-output"),
            input_class_dir: dir.join("no-input-class"),
            input_dir: dir.join("no-input"),
            power_supply_dir: dir.join("no-power-supply"),
            runtime_dir: None,
            tool_path: None,
            rfkill: dir.join("no-rfkill"),
            rfkill_dir: dir.join("no-rfkill-state"),
            lock_state_path: dir.join("device-lock.json"),
            devices: Default::default(),
            ringer_volume_path: Some(dir.join("call-volume.json")),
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
    pub(crate) async fn serve(&self, name: &str) -> Connection {
        let service = self.connect().await;
        service.request_name(name).await.unwrap();
        service
    }

    /// A service without its name yet. Whoever follows the bus reads a service as soon as it has
    /// its name, so a stand-in adds its objects before it asks for the name (`request_name`).
    pub(crate) async fn connect(&self) -> Connection {
        zbus::connection::Builder::address(self.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn wifi_bus_connects_inside_deep_vault_test_directories() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("nested".repeat(20));
    std::fs::create_dir(&dir).unwrap();
    let bus = PrivateBus::start(&dir, "system");
    let _service = bus.serve("org.freedesktop.NetworkManager").await;
    assert!(dir.join("system").exists());
}
