// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::local::{LocalDaemonRequest, LocalDaemonResponse, LOCAL_DAEMON_PROTOCOL_VERSION};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn agent_release_notes_protocol_shape() {
    let bytes = include_bytes!("agent-release-notes.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "0ed768ea18bc884c2b54b38d10ae46b6b5d799dfc4bd1178a72f244548f0ffc5"
    );
    let fixture: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    let request = &fixture["requests"][0];
    let response = &fixture["responses"][0];
    assert_eq!(
        serde_json::to_value(
            serde_json::from_value::<LocalDaemonRequest>(request.clone()).unwrap()
        )
        .unwrap(),
        *request
    );
    assert_eq!(
        serde_json::to_value(
            serde_json::from_value::<LocalDaemonResponse>(response.clone()).unwrap()
        )
        .unwrap(),
        *response
    );
}
