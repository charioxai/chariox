// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::local::{LocalDaemonResponse, LOCAL_DAEMON_PROTOCOL_VERSION};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn exec_timeout_phase_protocol_shape() {
    let bytes = include_bytes!("exec-timeout-phase-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "d0e13282488e9cdd1ac15c9629bce67967c98a1563af866c04c5803bcb081fad"
    );
    let fixture: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for response in fixture["responses"].as_array().unwrap() {
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<LocalDaemonResponse>(response.clone()).unwrap()
            )
            .unwrap(),
            *response
        );
    }
}
