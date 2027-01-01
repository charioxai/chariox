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
        "83512d7d110a0fb5ba78898d6e58c06b6cbe38c9a013010825f2dc2f3f4f2c56"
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
