use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{DeviceArea, DeviceAvailability, DeviceResult, LocalDaemonResponse};

/// The request exactly as a client sends it, and as an agent submits it through
/// `chariox.kernel_request`. A kernel under test has no buses of its own, so every bus-backed area is
/// absent and the test machine's own NetworkManager or BlueZ is never asked.
#[test]
fn device_areas_answer_every_area_in_order_without_reaching_the_test_machines_services() {
    let harness = LocalRouterTestHarness::new();
    let request =
        serde_json::from_value(serde_json::json!({"Device": {"command": {"op": "areas"}}}))
            .expect("the device request parses from its wire form");
    let response = harness
        .dispatch_as_user("alice", request)
        .expect("device areas are served");
    let LocalDaemonResponse::Device {
        result: DeviceResult::Areas { areas },
    } = response
    else {
        panic!("unexpected device response");
    };
    assert!(areas.iter().any(|status| status.area == DeviceArea::Notifications && matches!(&status.availability, DeviceAvailability::Available {service} if service == "Chariox")));
    let answered: Vec<_> = areas
        .iter()
        .filter(|status| status.area != DeviceArea::Notifications)
        .map(|status| match &status.availability {
            DeviceAvailability::Absent { reason } => (status.area, reason.as_str()),
            DeviceAvailability::Available { service } => {
                panic!("{:?} reached the test machine's {service}", status.area)
            }
        })
        .collect();
    let no_system_bus = "This machine has no D-Bus system bus.";
    assert_eq!(
        answered,
        [
            (DeviceArea::Network, no_system_bus),
            (DeviceArea::Bluetooth, no_system_bus),
            (DeviceArea::Modem, no_system_bus),
            (
                DeviceArea::Sound,
                "PipeWire is not running for this kernel's user."
            ),
            (DeviceArea::Display, "This machine has no screen backlight."),
            (DeviceArea::Power, no_system_bus),
            (
                DeviceArea::Contacts,
                "This machine has no D-Bus session bus."
            ),
            (DeviceArea::Lock, no_system_bus),
            (DeviceArea::Airplane, no_system_bus),
            (DeviceArea::Camera, "No camera detected on this machine."),
            (DeviceArea::Location, no_system_bus),
        ]
    );
}
