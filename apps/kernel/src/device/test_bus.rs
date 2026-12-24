// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A private D-Bus for device tests: the real daemon, a socket in the test's own directory.
use std::io::BufRead as _;
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use zbus::Connection;

/// A private `dbus-daemon` on a socket in the test's own directory, stopped on drop.
pub(crate) struct PrivateBus {
    child: Child,
    _dir: std::fs::File,
    pub(crate) address: String,
}

impl PrivateBus {
    pub(crate) fn start(dir: &std::path::Path, name: &str) -> Self {
        Self::start_daemon(Command::new("dbus-daemon"), dir, name)
    }

    fn start_daemon(mut daemon: Command, dir: &std::path::Path, name: &str) -> Self {
        // The isolated Vault environment can nest TMPDIR beyond the Unix socket
        // path limit. Both the daemon and the client use the same short Linux path.
        let handle = std::fs::File::open(dir).unwrap();
        let socket = format!(
            "/proc/{}/fd/{}/{name}",
            std::process::id(),
            handle.as_raw_fd()
        );
        let address = format!("unix:path={socket}");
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
        let mut child = daemon
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .arg(format!("--address={address}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("device tests need dbus-daemon (Debian package dbus-daemon)");
        // The socket's file is there before the daemon listens on it, and a connection made in
        // between is refused. The daemon says its address once it takes connections.
        let mut said = std::io::BufReader::new(child.stdout.take().unwrap());
        let (listening, listens) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = said.read_line(&mut line);
            let _ = listening.send(read.is_ok() && !line.is_empty());
        });
        let bus = Self {
            child,
            address,
            _dir: handle,
        };
        assert_eq!(
            listens.recv_timeout(Duration::from_secs(10)),
            Ok(true),
            "dbus-daemon did not open {socket:?}"
        );
        bus
    }

    /// A machine whose system and session bus are both this bus and which has no device files.
    /// Its waits are long enough for a busy test machine; a test of a wait shortens that one.
    pub(crate) fn environment(&self, dir: &std::path::Path) -> super::DeviceEnvironment {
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

/// A busy machine can stop the daemon between making its socket's file and listening on it.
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
