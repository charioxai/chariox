// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Protocol 1040: device services, a phone's Wi-Fi, Bluetooth, mobile, sound, brightness and
//! battery controls, the `device` notification source of the machine's
//! own events, and the kernel resources `device_areas` and `device_area` a settings panel watches.
use super::*;

#[test]
fn device_1040_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1040);
    };
    let bytes = include_bytes!("device-1040.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "dfd42ab1743c8e9024e24a824ce59cdf3096d6481e08602a084860cb1aa6e724"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    for key in [
        "areas_request",
        "airplane_status_request",
        "airplane_set_enabled_request",
        "notifications_status_request",
        "notifications_set_do_not_disturb_request",
        "wifi_status_request",
        "wifi_set_enabled_request",
        "wifi_scan_request",
        "wifi_connect_request",
        "wifi_connect_password_request",
        "wifi_connect_selection_request",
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
        "sound_set_ringer_volume_request",
        "sound_set_ringer_muted_request",
        "sound_set_default_request",
        "display_status_request",
        "display_set_brightness_request",
        "power_status_request",
        "device_resources_watch_request",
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
        "airplane_state",
        "notifications_state",
        "wifi_state",
        "bluetooth_state",
        "mobile_state",
        "mobile_state_roaming",
        "mobile_state_pin_required",
        "mobile_state_puk_required",
        "mobile_state_carrier_locked",
        "mobile_state_no_sim",
        "sound_state",
        "sound_state_with_ringer",
        "sound_state_no_devices",
        "display_state",
        "power_state",
        "power_state_discharging",
        "power_state_charging",
        "power_state_not_charging",
        "power_state_critical",
        "power_state_shutdown_imminent",
        "device_notification_sources",
    ] {
        let response: LocalDaemonResponse = serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            snapshot[key],
            "{key}"
        );
    }
    // What a watched device resource is answered and pushed with. A snapshot's data is the
    // reply of the request it stands for.
    for (key, reply) in [
        ("device_areas_changed_event", Some("areas")),
        ("device_area_changed_event", Some("power_state")),
        ("device_area_unchanged_event", None),
    ] {
        let event: crate::transport::kernel_protocol::KernelEvent =
            serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(serde_json::to_value(event).unwrap(), snapshot[key], "{key}");
        if let Some(reply) = reply {
            assert_eq!(
                snapshot[key]["body"]["snapshot"]["data"], snapshot[reply]["Device"],
                "{key}"
            );
        }
    }
}

#[test]
fn device_1040_lock_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1040);
    };
    let bytes = include_bytes!("device-lock-1040.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "db15a25453b9fdd8f2904bcedcb83ae5e0542832d7d00a96d0198f7c17a7960f"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    for key in [
        "lock_status_request",
        "lock_now_request",
        "lock_unlock_request",
        "lock_set_pin_request",
        "lock_change_pin_request",
        "lock_clear_pin_request",
        "lock_set_auto_lock_request",
        "lock_disable_auto_lock_request",
        "device_lock_watch_request",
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
        "lock_state_unlocked",
        "lock_state_locked_backoff",
        "lock_state_locked_cards",
        "lock_state_locked_dnd",
    ] {
        let response: LocalDaemonResponse = serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            snapshot[key],
            "{key}"
        );
    }
    let event: crate::transport::kernel_protocol::KernelEvent =
        serde_json::from_value(snapshot["device_lock_changed_event"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        snapshot["device_lock_changed_event"]
    );
    assert_eq!(
        snapshot["device_lock_changed_event"]["body"]["snapshot"]["data"],
        snapshot["lock_state_locked_backoff"]["Device"]
    );
}

#[test]
fn device_1041_lock_notifications_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1041);
    };
    let bytes = include_bytes!("device-lock-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "db7b4c2569b4d3764506b598e4b4c45e10717e11caafb293e155d8e29ed7810f"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let response: LocalDaemonResponse =
        serde_json::from_value(snapshot["lock_state_locked_with_notifications"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        snapshot["lock_state_locked_with_notifications"]
    );
}

#[test]
fn device_1042_lock_screen_cards_origin_label_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1042);
    };
    let bytes = include_bytes!("device-lock-1042.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "893080b4ec51db8e8a80c18b9a50bd2610695d16426ff310eafb935613712b72"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let response: LocalDaemonResponse =
        serde_json::from_value(snapshot["lock_state_locked_with_origin_labels"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        snapshot["lock_state_locked_with_origin_labels"]
    );
}

#[test]
fn device_1073_lock_screen_sound_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1073);
    };
    let bytes = include_bytes!("device-lock-1073.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "d38aa35248c7d9c1f86aafd1dd450eed8575eee96649abd319fa127e088d2752"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let response: LocalDaemonResponse =
        serde_json::from_value(snapshot["lock_state_locked_with_sound"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        snapshot["lock_state_locked_with_sound"]
    );
    for name in ["pause_request", "resume_request"] {
        let request: crate::local::LocalDaemonRequest =
            serde_json::from_value(snapshot[name].clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), snapshot[name]);
    }
}

#[test]
fn device_1040_sim_puk_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1040);
    };
    let bytes = include_bytes!("device-sim-puk-1040.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "fad9bc334b583b6d60cdbd74b5db3e79ca303f8100dc8e79b96a5370732b1728"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let request: crate::local::LocalDaemonRequest =
        serde_json::from_value(snapshot["mobile_unlock_sim_puk_request"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        snapshot["mobile_unlock_sim_puk_request"]
    );
}

#[test]
fn device_rejects_unknown_operations_and_fields() {
    for invalid in [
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
        serde_json::json!({"Device": {"command": {"op": "mobile", "action": "unlock_sim_puk"}}}),
        serde_json::json!({"Device": {"command": {"op": "mobile", "action": "unlock_sim_puk", "puk": "87654321"}}}),
        serde_json::json!({"Device": {"command": {"op": "mobile", "action": "unlock_sim_puk", "puk": "87654321", "new_pin": "2468", "extra": true}}}),
        serde_json::json!({"Device": {"command": {"op": "lock"}}}),
        serde_json::json!({"Device": {"command": {"op": "lock", "action": "unlock"}}}),
        serde_json::json!({"Device": {"command": {"op": "lock", "action": "set_pin"}}}),
        serde_json::json!({"Device": {"command": {"op": "lock", "action": "clear_pin"}}}),
        serde_json::json!({"Device": {"command": {"op": "lock", "action": "set_auto_lock", "seconds": -5}}}),
        serde_json::json!({"Device": {"command": {"op": "lock", "action": "set_auto_lock", "seconds": 60, "extra": true}}}),
        serde_json::json!({"Device": {"command": {"op": "areas"}, "extra": true}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn device_camera_1041_round_trip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1041);
    };
    for valid in [
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "status"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "list"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "set_settings", "lens": "front", "flash": "off", "timer_seconds": 3, "zoom_tenths": 15, "mode": "photo"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "capture_photo", "lens": "back"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "capture_video", "duration_seconds": 3}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "undo_delete", "path": "/home/me/Pictures/Camera/IMG_1.jpg"}}}),
    ] {
        let req: crate::local::LocalDaemonRequest = serde_json::from_value(valid.clone()).unwrap();
        assert_eq!(serde_json::to_value(req).unwrap(), valid);
    }
    for invalid in [
        serde_json::json!({"Device": {"command": {"op": "camera"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "set_settings", "lens": "side"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "set_policy", "allow_agents": "ask"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "undo_delete"}}}),
        serde_json::json!({"Device": {"command": {"op": "camera", "action": "status", "extra": true}}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn power_state_not_charging_reason_roundtrip() {
    for reason in ["thermal", "charge_limit", "paused", "weak_charger", "full"] {
        let value = serde_json::json!({
            "Device": {
                "result": {
                    "op": "power",
                    "power": {
                        "battery_percent": 86,
                        "state": "not_charging",
                        "on_external_power": true,
                        "warning": "none",
                        "not_charging_reason": reason
                    }
                }
            }
        });
        let response: LocalDaemonResponse = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), value, "{reason}");
    }
    let invalid = serde_json::json!({
        "Device": {
            "result": {
                "op": "power",
                "power": {
                    "battery_percent": 86,
                    "state": "not_charging",
                    "on_external_power": true,
                    "warning": "none",
                    "not_charging_reason": "unknown_reason"
                }
            }
        }
    });
    assert!(serde_json::from_value::<LocalDaemonResponse>(invalid).is_err());
}

#[test]
fn battery_saving_1068_round_trips_and_is_absent_from_an_older_kernel() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1068) };
    let request = serde_json::json!({"Device": {"command": {
        "op": "power", "action": "set_battery_saving", "enabled": true
    }}});
    let parsed: crate::local::LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), request);
    for invalid in [
        serde_json::json!({"op": "power", "action": "set_battery_saving"}),
        serde_json::json!({"op": "power", "action": "set_battery_saving", "enabled": true, "until": 80}),
    ] {
        assert!(serde_json::from_value::<crate::local::DeviceCommand>(invalid).is_err());
    }
    let mut state = serde_json::json!({
        "battery_percent": 20, "state": "discharging", "on_external_power": false, "warning": "low"
    });
    let older: crate::local::PowerState = serde_json::from_value(state.clone()).unwrap();
    assert_eq!(older.battery_saving, None);
    assert_eq!(serde_json::to_value(older).unwrap(), state);
    state["battery_saving"] = true.into();
    let newer: crate::local::PowerState = serde_json::from_value(state.clone()).unwrap();
    assert_eq!(serde_json::to_value(newer).unwrap(), state);
    let action = serde_json::json!({
        "kind": "turn_on_battery_saving", "kernel_id": "phone", "label": "Turn on", "dismiss_label": "Not now"
    });
    let parsed: crate::local::PersonInboxNoticeAction =
        serde_json::from_value(action.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), action);
}

#[test]
fn location_1047_commands_round_trip_and_reject_individual_grants() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1047) };
    for action in [
        serde_json::json!({"action":"status"}),
        serde_json::json!({"action":"set_enabled","enabled":true}),
        serde_json::json!({"action":"set_agents","allowed":true}),
        serde_json::json!({"action":"current"}),
        serde_json::json!({"action":"summary"}),
        serde_json::json!({"action":"start","interval_s":5}),
        serde_json::json!({"action":"track","offset":0}),
        serde_json::json!({"action":"stop"}),
    ] {
        let mut command = action;
        command["op"] = "location".into();
        let wire = serde_json::json!({"Device":{"command":command}});
        let request: crate::local::LocalDaemonRequest =
            serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), wire);
    }
    assert!(serde_json::from_value::<crate::local::DeviceCommand>(
        serde_json::json!({"op":"location","action":"set_agents","allowed":true,"agent_id":"one"})
    )
    .is_err());
}

#[test]
fn phone_sign_ins_1084_round_trip() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1084) };
    for action in [
        serde_json::json!({"action":"status"}),
        serde_json::json!({"action":"show_code","code":"KTRW-4H7M"}),
        serde_json::json!({"action":"approve","code":"KTRW-4H7M","pin":"2580"}),
        serde_json::json!({"action":"refuse","code":"KTRW-4H7M"}),
        serde_json::json!({"action":"allow","pin":"2580"}),
        serde_json::json!({"action":"disallow"}),
        serde_json::json!({"action":"sign_out","id":"s1"}),
    ] {
        let mut command = action;
        command["op"] = "sign_ins".into();
        let wire = serde_json::json!({"Device":{"command":command}});
        let request: crate::local::LocalDaemonRequest =
            serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), wire);
    }
    let device = serde_json::json!({
        "id": "s1", "device": "Firefox on Windows", "place": "Ghent, Belgium", "phone_name": "Sam's phone",
        "signed_in_at": "2026-12-23T19:21:00.000Z", "expires_at": "2027-01-22T19:21:00.000Z"
    });
    let waiting = serde_json::json!({
        "code": "KTRW-4H7M", "device": "Firefox on Windows", "requested_at": "2026-12-23T19:20:00.000Z",
        "expires_at": "2026-12-23T19:30:00.000Z", "signed_in_for_days": 30, "approved": false
    });
    for sign_ins in [
        serde_json::json!({"kind":"state","permission":"waiting","pin_configured":true,"devices":[device]}),
        serde_json::json!({"kind":"waiting","waiting":waiting}),
        serde_json::json!({"kind":"approved","device":"Firefox on Windows"}),
        serde_json::json!({"kind":"refused","device":"Firefox on Windows"}),
        serde_json::json!({"kind":"done"}),
    ] {
        let wire = serde_json::json!({"Device":{"result":{"op":"sign_ins","sign_ins":sign_ins}}});
        let response: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), wire);
    }
    let sign_out = serde_json::json!({"SetInboxCardState":{"card_ids":["phone-sign-in:signed_in:4000:s1"],"change":{"sign_out":{}}}});
    let request: crate::local::LocalDaemonRequest =
        serde_json::from_value(sign_out.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), sign_out);
    for invalid in [
        serde_json::json!({"op":"sign_ins","action":"approve","code":"KTRW-4H7M"}),
        serde_json::json!({"op":"sign_ins","action":"allow"}),
        serde_json::json!({"op":"sign_ins","action":"status","extra":true}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::DeviceCommand>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn device_1101_lock_talk_to_round_trip() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1101) };
    let wire = serde_json::json!({
        "Device": {
            "result": {
                "op": "lock",
                "lock": {
                    "pin_configured": false,
                    "locked": false,
                    "chariox_locked": false,
                    "shell_locked": false,
                    "screen_blanked": false,
                    "failed_attempts": 0,
                    "enforced_for_client": true,
                    "do_not_disturb": false,
                    "talk_to": {
                        "session_id": "hidden-asst-2",
                        "agent_id": "agent-asst-2"
                    }
                }
            }
        }
    });
    let response: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(response).unwrap(), wire);
}
