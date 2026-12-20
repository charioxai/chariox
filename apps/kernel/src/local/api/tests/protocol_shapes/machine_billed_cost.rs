//! Local 1041: managed machine rental billed cost on `ControlPlaneResponse::Machine` and
//! `ControlPlaneMachineRow` (row 570).
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn machine_billed_cost_1041_snapshot_and_hash() {
    let bytes = include_bytes!("machine-billed-cost-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "fb9e5fb47bbe7508edf3574cb259fd6b70f6fffe8f1fb1a001642724e34f62f5"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);

    for wire in fixture["responses"].as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *wire);
    }

    // Strict schema: unknown fields inside `billed_cost` are rejected.
    let mut extra = fixture["responses"][0].clone();
    extra["ControlPlane"]["result"]["billed_cost"]["extra"] = serde_json::json!(true);
    assert!(serde_json::from_value::<LocalDaemonResponse>(extra).is_err());
}
