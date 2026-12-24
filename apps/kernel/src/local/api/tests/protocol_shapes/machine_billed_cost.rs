// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local 1041: managed machine rental billed cost on `ControlPlaneResponse::Machine` and
//! `ControlPlaneMachineRow` (row 570).
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn machine_billed_cost_1041_snapshot_and_hash() {
    let bytes = include_bytes!("machine-billed-cost-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "250d7d117c7f310393a2c77677a9d72ae83f7e0cf52e1738ee3adffa3057658d"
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
