//! Protocol 1034: device services, a phone's Wi-Fi, Bluetooth and mobile controls.
use super::*;

#[test]
fn device_1034_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1034);
    };
    let bytes = include_bytes!("device-1034.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "b65c2bad592686abff0b643e3b64eec513711df3670975f3c63f546cb973417c"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    for key in [
        "areas_request",
        "wifi_status_request",
        "wifi_set_enabled_request",
        "wifi_scan_request",
        "wifi_connect_request",
        "wifi_connect_password_request",
        "wifi_forget_request",
        "bluetooth_status_request",
        "bluetooth_set_enabled_request",
        "bluetooth_set_discovering_request",
        "bluetooth_pair_request",
        "bluetooth_connect_request",
        "bluetooth_disconnect_request",
        "bluetooth_forget_request",
        "mobile_status_request",
        "mobile_set_data_enabled_request",
        "mobile_set_data_roaming_request",
        "mobile_unlock_sim_request",
    ] {
        let request: crate::local::LocalDaemonRequest =
            serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            snapshot[key],
            "{key}"
        );
    }
    for key in [
        "areas",
        "wifi_state",
        "bluetooth_state",
        "mobile_state",
        "mobile_state_roaming",
        "mobile_state_pin_required",
        "mobile_state_puk_required",
        "mobile_state_carrier_locked",
        "mobile_state_no_sim",
    ] {
        let response: LocalDaemonResponse = serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            snapshot[key],
            "{key}"
        );
    }
}

#[test]
fn device_rejects_unknown_operations_and_fields() {
    for invalid in [
        serde_json::json!({"Device": {"command": {"op": "sound"}}}),
        serde_json::json!({"Device": {"command": {"op": "wifi", "action": "hotspot"}}}),
        serde_json::json!({"Device": {"command": {"op": "wifi", "action": "connect"}}}),
        serde_json::json!({"Device": {"command": {"op": "wifi", "action": "set_enabled", "enabled": true, "extra": true}}}),
        serde_json::json!({"Device": {"command": {"op": "bluetooth", "action": "pair"}}}),
        serde_json::json!({"Device": {"command": {"op": "mobile", "action": "unlock_sim"}}}),
        serde_json::json!({"Device": {"command": {"op": "areas"}, "extra": true}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}
