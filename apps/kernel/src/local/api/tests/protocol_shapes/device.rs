//! Protocol 1034: device services, a phone's Wi-Fi, Bluetooth, mobile, sound, brightness and
//! battery controls and its address book, and the `device` notification source of the machine's
//! own events.
use super::*;

#[test]
fn device_1034_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1034);
    };
    let bytes = include_bytes!("device-1034.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "46e111c89fcc369cec1f4a910024dc5b8dfff072b78e04cb919bec62ab61ebd9"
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
        "sound_status_request",
        "sound_set_volume_request",
        "sound_set_muted_request",
        "sound_set_default_request",
        "display_status_request",
        "display_set_brightness_request",
        "power_status_request",
        "contacts_list_request",
        "contacts_list_query_request",
        "contacts_get_request",
        "contacts_create_request",
        "contacts_create_number_only_request",
        "contacts_update_request",
        "contacts_delete_request",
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
        "sound_state",
        "sound_state_no_devices",
        "display_state",
        "power_state",
        "power_state_discharging",
        "power_state_charging",
        "power_state_not_charging",
        "power_state_critical",
        "power_state_shutdown_imminent",
        "contacts_list",
        "contacts_list_empty",
        "contacts_contact",
        "contacts_contact_number_only",
        "contacts_deleted",
        "device_notification_sources",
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
        serde_json::json!({"Device": {"command": {"op": "contacts"}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "status"}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "list", "limit": -1}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "list", "name": "Ana"}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "get"}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "create", "name": "Ana"}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "create", "name": "Ana", "phones": ["+34 612 345 678"], "emails": []}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "create", "name": "Ana", "phones": [{"number": "+34 612 345 678", "label": "fax"}], "emails": []}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "create", "name": "Ana", "phones": [], "emails": [{"address": "ana@example.org", "label": "mobile"}]}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "create", "name": "Ana", "phones": [], "emails": [], "photo": "ana.jpg"}}}),
        serde_json::json!({"Device": {"command": {"op": "contacts", "action": "update", "name": "Ana", "phones": [], "emails": []}}}),
        serde_json::json!({"Device": {"command": {"op": "sound"}}}),
        serde_json::json!({"Device": {"command": {"op": "sound", "action": "set_volume", "percent": 40}}}),
        serde_json::json!({"Device": {"command": {"op": "sound", "action": "set_volume", "target": "speaker", "percent": 40}}}),
        serde_json::json!({"Device": {"command": {"op": "sound", "action": "set_volume", "target": "output", "percent": 256}}}),
        serde_json::json!({"Device": {"command": {"op": "sound", "action": "set_default", "target": "output", "id": "46"}}}),
        serde_json::json!({"Device": {"command": {"op": "display", "action": "set_brightness"}}}),
        serde_json::json!({"Device": {"command": {"op": "display", "action": "set_brightness", "percent": -1}}}),
        serde_json::json!({"Device": {"command": {"op": "power", "action": "set_charging", "on": false}}}),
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
