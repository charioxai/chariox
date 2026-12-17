use super::*;

/// Row 1134 (`docs/ASSISTANTS.md`): one `Assistants` request with an `action`, one result with a `kind`.
#[test]
fn assistants_protocol_shapes_and_hash() {
    let bytes = include_bytes!("assistants-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "b75685f2c36e29ecc844eb78f9708d11a2c6d0601d489333b745eef5aee4a998"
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
