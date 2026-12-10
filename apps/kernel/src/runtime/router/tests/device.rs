use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{DeviceArea, DeviceAvailability, DeviceResult, LocalDaemonResponse};

/// The request exactly as a client sends it, and as an agent submits it through `chariox.kernel_request`.
#[test]
fn device_areas_answer_every_area_in_order_with_a_service_or_a_reason() {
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
    assert_eq!(
        areas.iter().map(|status| status.area).collect::<Vec<_>>(),
        DeviceArea::ALL.to_vec()
    );
    for status in areas {
        match status.availability {
            DeviceAvailability::Available { service } => assert!(!service.is_empty()),
            DeviceAvailability::Absent { reason } => {
                assert!(reason.ends_with('.'), "{:?}: {reason}", status.area)
            }
        }
    }
}
