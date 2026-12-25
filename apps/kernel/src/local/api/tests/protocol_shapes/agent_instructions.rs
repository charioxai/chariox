// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local 1090: an agent may carry lasting instructions, set at spawn or through its config.
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn agent_instructions_1090_snapshot_and_hash() {
    let bytes = include_bytes!("agent-instructions-1090.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "abf6c640af04e27c0e5acc30eaa4bfdbd420abc3782568af86eefb127012186c"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    for wire in fixture["instructions"].as_array().unwrap() {
        let parsed: crate::agent::AgentInstructions = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
}
