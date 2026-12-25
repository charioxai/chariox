// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A private D-Bus for tests: the real daemon, a socket in the test's own directory.
use std::io::BufRead as _;
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use zbus::Connection;

/// A private `dbus-daemon` on a socket in the test's own directory, stopped on drop.
pub struct PrivateBus {
    child: Child,
    _dir: std::fs::File,
    pub address: String,
}

impl PrivateBus {
    pub fn start(dir: &std::path::Path, name: &str) -> Self {
        Self::start_daemon(Command::new("dbus-daemon"), dir, name)
    }

    pub fn start_daemon(mut daemon: Command, dir: &std::path::Path, name: &str) -> Self {
        // The isolated Vault environment can nest TMPDIR beyond the Unix socket
        // path limit. Both the daemon and the client use the same short Linux path.
        let handle = std::fs::File::open(dir).unwrap();
        let socket = format!(
            "/proc/{}/fd/{}/{name}",
            std::process::id(),
            handle.as_raw_fd()
        );
        let address = format!("unix:path={socket}");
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

    /// Owns `name` on this bus for as long as the returned connection lives, like the real service.
    pub async fn serve(&self, name: &str) -> Connection {
        let service = self.connect().await;
        service.request_name(name).await.unwrap();
        service
    }

    /// A service without its name yet. Whoever follows the bus reads a service as soon as it has
    /// its name, so a stand-in adds its objects before it asks for the name (`request_name`).
    pub async fn connect(&self) -> Connection {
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
