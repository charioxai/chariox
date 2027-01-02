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
        "b110e20fe74f9ed3c64541d7eb5c09fa99be3108cb8892c98074dc00a4f9e3f1"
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
