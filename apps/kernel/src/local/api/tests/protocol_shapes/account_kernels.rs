// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn account_kernel_directory_protocol_shapes_and_hash() {
    let bytes = include_bytes!("account-kernels-1015.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "8cca698d17b77873dd49d4d726632dccaa13f2195ed17cdd39a15146d9c2be5e"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    for wire in fixture["responses"].as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "CloudAccountKernels": {"action":"unlink","target_id":"row","agent_id":"forged"}
        }))
        .is_err()
    );
}
