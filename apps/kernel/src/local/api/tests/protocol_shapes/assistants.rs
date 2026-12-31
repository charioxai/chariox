// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// Row 1134 (`docs/ASSISTANTS.md`): one `Assistants` request with an `action`, one result with a `kind`.
#[test]
fn assistants_protocol_shapes_and_hash() {
    let bytes = include_bytes!("assistants-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "8f5e2155e73b2aa7f69d6c4d0378f2736c5a5e35a2d595ef75a387f2c23e3c7b"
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
    // An assistant is made with a provider; an unknown action is refused, not guessed.
    for refused in [
        serde_json::json!({"Assistants": {"action": "create"}}),
        serde_json::json!({"Assistants": {"action": "rename_all"}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(refused).is_err());
    }
}
