//! Local 1041: managed machine rental billed cost on `ControlPlaneResponse::Machine` and
//! `ControlPlaneMachineRow` (row 570).
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn machine_billed_cost_1041_snapshot_and_hash() {
    let bytes = include_bytes!("machine-billed-cost-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "e39d9712e32f9af1361b722fac2268009dc4da80f74db4b38eeaff276fd3ef74"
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
