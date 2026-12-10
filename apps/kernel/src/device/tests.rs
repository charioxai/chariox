use super::*;
use crate::test_support::TestTempDir;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A private `dbus-daemon` on a socket in the test's own directory, stopped on drop.
struct PrivateBus {
    child: Child,
    address: String,
}

impl PrivateBus {
    fn start(dir: &std::path::Path, name: &str) -> Self {
        let socket = dir.join(name);
        let address = format!("unix:path={}", socket.display());
        let child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile"])
            .arg(format!("--address={address}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("device tests need dbus-daemon (Debian package dbus-daemon)");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !socket.exists() {
            assert!(
                Instant::now() < deadline,
                "dbus-daemon did not open {socket:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { child, address }
    }

    /// Owns `name` on this bus for as long as the returned connection lives, like the real service.
    async fn serve(&self, name: &str) -> Connection {
        zbus::connection::Builder::address(self.address.as_str())
            .unwrap()
            .name(name)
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

fn availability(result: DeviceResult) -> Vec<(DeviceArea, DeviceAvailability)> {
    let DeviceResult::Areas { areas } = result;
    areas
        .into_iter()
        .map(|status| (status.area, status.availability))
        .collect()
}

fn available(service: &str) -> DeviceAvailability {
    DeviceAvailability::Available {
        service: service.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn areas_report_the_services_this_phone_runs() {
    let temp = TestTempDir::new("device-areas-phone");
    let system = PrivateBus::start(temp.path(), "system");
    let session = PrivateBus::start(temp.path(), "session");
    let _network = system.serve("org.freedesktop.NetworkManager").await;
    let _bluetooth = system.serve("org.bluez").await;
    let _modem = system.serve("org.freedesktop.ModemManager1").await;
    let _power = system.serve("org.freedesktop.UPower").await;
    let _logind = system.serve("org.freedesktop.login1").await;
    let _contacts = session
        .serve("org.gnome.evolution.dataserver.AddressBook10")
        .await;
    let backlight = temp.path().join("backlight");
    std::fs::create_dir_all(backlight.join("ae94000.dsi.0")).unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let _pipewire = std::os::unix::net::UnixListener::bind(runtime.join("pipewire-0")).unwrap();

    let services = DeviceServices::new(DeviceEnvironment {
        system_bus: BusAddress::At(system.address.clone()),
        session_bus: BusAddress::At(session.address.clone()),
        backlight_dir: backlight,
        runtime_dir: Some(runtime),
    });

    assert_eq!(
        availability(services.handle(DeviceCommand::Areas).await),
        vec![
            (DeviceArea::Network, available("NetworkManager")),
            (DeviceArea::Bluetooth, available("BlueZ")),
            (DeviceArea::Modem, available("ModemManager")),
            (DeviceArea::Sound, available("PipeWire")),
            (
                DeviceArea::Display,
                available("logind backlight ae94000.dsi.0")
            ),
            (DeviceArea::Power, available("UPower")),
            (DeviceArea::Contacts, available("evolution-data-server")),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_phone_services_says_what_is_missing() {
    let temp = TestTempDir::new("device-areas-server");
    let system = PrivateBus::start(temp.path(), "system");
    let session = PrivateBus::start(temp.path(), "session");
    let _logind = system.serve("org.freedesktop.login1").await;
    let services = DeviceServices::new(DeviceEnvironment {
        system_bus: BusAddress::At(system.address.clone()),
        session_bus: BusAddress::At(session.address.clone()),
        backlight_dir: temp.path().join("no-backlight"),
        runtime_dir: None,
    });

    let areas = availability(services.handle(DeviceCommand::Areas).await);

    let reasons: Vec<_> = areas
        .iter()
        .map(|(area, availability)| match availability {
            DeviceAvailability::Absent { reason } => (*area, reason.as_str()),
            other => panic!("{area:?} should be absent, got {other:?}"),
        })
        .collect();
    assert_eq!(
        reasons,
        vec![
            (
                DeviceArea::Network,
                "NetworkManager is not running on this machine."
            ),
            (
                DeviceArea::Bluetooth,
                "BlueZ is not running on this machine."
            ),
            (
                DeviceArea::Modem,
                "ModemManager is not running on this machine."
            ),
            (
                DeviceArea::Sound,
                "PipeWire is not running for this kernel's user."
            ),
            (DeviceArea::Display, "This machine has no screen backlight."),
            (DeviceArea::Power, "UPower is not running on this machine."),
            (
                DeviceArea::Contacts,
                "evolution-data-server is not installed for this kernel's user."
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_bus_names_the_missing_bus() {
    let temp = TestTempDir::new("device-areas-no-bus");
    let missing = format!("unix:path={}", temp.path().join("absent").display());
    let services = DeviceServices::new(DeviceEnvironment {
        system_bus: BusAddress::At(missing.clone()),
        session_bus: BusAddress::At(missing),
        backlight_dir: temp.path().join("no-backlight"),
        runtime_dir: None,
    });

    for (area, availability) in availability(services.handle(DeviceCommand::Areas).await) {
        let DeviceAvailability::Absent { reason } = availability else {
            panic!("{area:?} must be absent without a bus");
        };
        let expected = match area {
            DeviceArea::Sound => "PipeWire is not running",
            DeviceArea::Display => "no screen backlight",
            DeviceArea::Contacts => "This machine has no D-Bus session bus",
            _ => "This machine has no D-Bus system bus",
        };
        assert!(reason.contains(expected), "{area:?}: {reason}");
    }
}
