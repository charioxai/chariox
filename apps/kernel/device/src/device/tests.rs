// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::test_bus::PrivateBus;
use super::*;
use crate::test_support::TestTempDir;

fn availability(result: DeviceResult) -> Vec<(DeviceArea, DeviceAvailability)> {
    let DeviceResult::Areas { areas } = result else {
        panic!("expected the areas");
    };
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

/// The screen knows a stopped modem by the kernel's own words.
#[test]
fn the_screen_knows_the_reason_of_a_stopped_modem() {
    let shell =
        include_str!("../../../../../packages/ui-shell/src/terminal-os/data/use-phone-status.ts");
    assert!(shell.contains(super::modem_guard::STOPPED));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn areas_report_the_services_this_phone_runs() {
    let temp = TestTempDir::new("device-areas-phone");
    let system = PrivateBus::start(temp.path(), "system");
    let session = PrivateBus::start(temp.path(), "session");
    let _network = system.serve("org.freedesktop.NetworkManager").await;
    let _bluetooth = system.serve("org.bluez").await;
    let _modem = system.serve("org.freedesktop.ModemManager1").await;
    let _power = super::test_services::UPowerWorld::charging_at(80.0)
        .serve(&system)
        .await;
    let _logind = system.serve("org.freedesktop.login1").await;
    let backlight = temp.path().join("backlight");
    std::fs::create_dir_all(backlight.join("ae94000.dsi.0")).unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let _pipewire = std::os::unix::net::UnixListener::bind(runtime.join("pipewire-0")).unwrap();
    let tools = temp.path().join("bin");
    std::fs::create_dir_all(&tools).unwrap();
    for tool in ["pw-dump", "wpctl"] {
        let path = tools.join(tool);
        let body = if tool == "pw-dump" {
            "#!/bin/sh\nprintf '[]\\n'\n"
        } else {
            ""
        };
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        if tool == "pw-dump" {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let services = DeviceServices::new(DeviceEnvironment {
        session_bus: BusAddress::At(session.address.clone()),
        backlight_dir: backlight,
        runtime_dir: Some(runtime),
        tool_path: Some(tools.into_os_string()),
        ..system.environment(temp.path())
    });

    assert_eq!(
        availability(services.handle(DeviceCommand::Areas).await.unwrap()),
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
            (DeviceArea::Lock, available("Chariox lock (logind)")),
            (DeviceArea::Airplane, available("NetworkManager and BlueZ")),
            (DeviceArea::Notifications, available("Chariox")),
            (
                DeviceArea::Camera,
                DeviceAvailability::Absent {
                    reason: "No camera detected on this machine.".into()
                }
            ),
            (DeviceArea::Location, available("ModemManager")),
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
        session_bus: BusAddress::At(session.address.clone()),
        ..system.environment(temp.path())
    });

    let areas = availability(services.handle(DeviceCommand::Areas).await.unwrap());

    assert!(areas.contains(&(DeviceArea::Notifications, available("Chariox"))));
    let reasons: Vec<_> = areas
        .iter()
        .filter(|(area, _)| *area != DeviceArea::Notifications)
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
                DeviceArea::Lock,
                "This machine has no screen lock or backlight."
            ),
            (
                DeviceArea::Airplane,
                "NetworkManager is not running on this machine."
            ),
            (DeviceArea::Camera, "No camera detected on this machine."),
            (
                DeviceArea::Location,
                "ModemManager is not running on this machine."
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_bus_names_the_missing_bus() {
    let temp = TestTempDir::new("device-areas-no-bus");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));

    for (area, availability) in availability(services.handle(DeviceCommand::Areas).await.unwrap()) {
        if area == DeviceArea::Notifications {
            assert_eq!(availability, available("Chariox"));
            continue;
        }
        let DeviceAvailability::Absent { reason } = availability else {
            panic!("{area:?} must be absent without a bus");
        };
        // Plain words only: what the bus library said goes to the log.
        let expected = match area {
            DeviceArea::Sound => "PipeWire is not running for this kernel's user.",
            DeviceArea::Display => "This machine has no screen backlight.",
            DeviceArea::Camera => "No camera detected on this machine.",
            _ => "This machine has no D-Bus system bus.",
        };
        assert_eq!(reason, expected, "{area:?}");
    }
}
