// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::local::{LocalDaemonRequest, LocalDaemonResponse, LOCAL_DAEMON_PROTOCOL_VERSION};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn agent_finished_cleanup_protocol_shape() {
    let bytes = include_bytes!("agent-finished-cleanup-1040.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "4818262cf4f2cc6ce3beae9466ba8025b98fb912b99fc9a186e9b7533eeecb0f"
    );
    let fixture: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for request in fixture["requests"].as_array().unwrap() {
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<LocalDaemonRequest>(request.clone()).unwrap()
            )
            .unwrap(),
            *request
        );
    }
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
