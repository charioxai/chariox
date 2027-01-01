// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn session_outline_delta_snapshot_and_hash() {
    let bytes = include_bytes!("session-outline-delta-1014.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "1e88542037eef2b5af17f3d8e6f3aa9a6e2458d212c860346976fcd22110c077"
    );
    let expected: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(expected["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    let request: LocalDaemonRequest = serde_json::from_value(expected["request"].clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), expected["request"]);
    for variant in ["full", "delta"] {
        let response: LocalDaemonResponse =
            serde_json::from_value(expected[variant].clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), expected[variant]);
    }
}
