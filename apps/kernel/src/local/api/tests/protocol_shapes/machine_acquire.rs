// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Owner machine acquisition: the options, acquire, status and release requests and their answers.
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn machine_acquire_snapshot_and_hash() {
    let bytes = include_bytes!("machine-acquire-1015.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "c72df4f9feb24537075dbe16f2833cba105286c97b674c7cf5c2f6bc1c2c827d"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["protocol_version"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["relay_peer_protocol_version"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    for shape in fixture["requests"].as_array().unwrap() {
        let request: LocalDaemonRequest = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *shape);
    }
    for shape in fixture["responses"].as_array().unwrap() {
        let response: LocalDaemonResponse = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), *shape);
    }
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"MachineAcquisition":{"action":"options","token":"must-not-travel"}})
    )
    .is_err());
    assert!(serde_json::from_value::<LocalDaemonResponse>(
        serde_json::json!({"MachineAcquisition":{"result":{"request_id":"try-1","status":"allocated","message":"ok","unexpected":true}}})
    )
    .is_err());
}

#[test]
fn machine_option_architecture_snapshot_and_hash() {
    let bytes = include_bytes!("machine-option-architecture-1049.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "e2a729d7bc96555d3f93dce6b7d7e90a14451182623aa9d23519d5d590c20152"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["protocol_version"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["relay_peer_protocol_version"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    for shape in fixture["requests"].as_array().unwrap() {
        let request: LocalDaemonRequest = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *shape);
    }
    for shape in fixture["responses"].as_array().unwrap() {
        let response: LocalDaemonResponse = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), *shape);
    }
}

/// A response carries exactly one of `option` (a named choice) and `offer` (the service's default);
/// decoding keeps which one, and the quoted terms with it, even when the value is null.
#[test]
fn machine_acquire_answer_keeps_named_option_apart_from_service_default() {
    use crate::local::{MachineAcquisitionChoice, MachineAcquisitionResult};
    let fixture: serde_json::Value =
        serde_json::from_slice(include_bytes!("machine-acquire-1015.json")).unwrap();
    let mut chosen = Vec::new();
    for shape in fixture["responses"].as_array().unwrap() {
        let response: LocalDaemonResponse = serde_json::from_value(shape.clone()).unwrap();
        if let LocalDaemonResponse::MachineAcquisition {
            result: MachineAcquisitionResult::Acquired { chosen: choice, .. },
        } = response
        {
            chosen.push(choice);
        }
    }
    assert_eq!(
        chosen.len(),
        4,
        "named option, service default, null offer, null option"
    );
    assert!(
        matches!(&chosen[0], MachineAcquisitionChoice::Option { option: Some(option) } if option.class_id == "small")
    );
    assert!(
        matches!(&chosen[1], MachineAcquisitionChoice::ServiceDefault { offer: Some(offer) } if offer.terms.amount == "0.01" && offer.machine_type == "Standard")
    );
    assert!(matches!(
        &chosen[2],
        MachineAcquisitionChoice::ServiceDefault { offer: None }
    ));
    assert!(matches!(
        &chosen[3],
        MachineAcquisitionChoice::Option { option: None }
    ));
    // A response with both, or neither, is not a choice.
    let allocation = fixture["responses"][1]["MachineAcquisition"]["result"]["allocation"].clone();
    let estimate = fixture["responses"][1]["MachineAcquisition"]["result"]["estimate"].clone();
    for extra in [
        serde_json::json!({"option": null, "offer": null}),
        serde_json::json!({}),
    ] {
        let mut result = serde_json::json!({"allocation": allocation, "estimate": estimate});
        result
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let answer = serde_json::json!({"MachineAcquisition": {"result": result}});
        assert!(serde_json::from_value::<LocalDaemonResponse>(answer).is_err());
    }
}

#[test]
fn service_machine_reasons_are_opaque_and_rows_remain_strict() {
    for (reason, state) in [
        ("copy_failed", "failed"),
        ("hard_stop", "stopped"),
        ("rental_failed", "failed"),
        ("service_capacity_unavailable", "failed"),
    ] {
        let input = serde_json::json!({"allocation_ref":"machine", "name":"Build box", "state":state,
            "revision":3,"since":"2026-11-22T08:00:00Z","kernel_id":null,"machine_id":null,
            "available_actions":["delete"],"class_id":"small","region":"eu",
            "created_at":"2026-11-22T07:00:00Z","hard_stop_at":null,"reason":reason});
        let row: crate::local::ControlPlaneMachineRow =
            serde_json::from_value(input.clone()).unwrap();
        let output = serde_json::to_value(row).unwrap();
        assert_eq!(output["reason"], reason);
        assert_eq!(output["state"], state);
        assert_eq!(output["class_id"], "small");
        assert_eq!(output["available_actions"], serde_json::json!(["delete"]));
        // The service owns reason codes; the row shape and reason value type stay strict.
        let mut extra = input.clone();
        extra["unrecognized_field"] = "value".into();
        assert!(serde_json::from_value::<crate::local::ControlPlaneMachineRow>(extra).is_err());
        for invalid in [serde_json::json!(1), serde_json::json!({"code": "failed"})] {
            let mut malformed = input.clone();
            malformed["reason"] = invalid;
            assert!(
                serde_json::from_value::<crate::local::ControlPlaneMachineRow>(malformed).is_err()
            );
        }
    }
}
