//! Protocol 1026 (row 1029): phone call requests and replies.
use super::*;

#[test]
fn calls_1026_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1026);
    };
    let bytes = include_bytes!("calls-1026.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "52866153611f2b50234e320a9b61a3d6a0307debf6ff546a700bced32910de0e"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    for (key, request) in snapshot["requests"].as_object().unwrap() {
        let parsed: crate::local::LocalDaemonRequest =
            serde_json::from_value(request.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), request, "{key}");
    }
    for (key, response) in snapshot["responses"].as_object().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), response, "{key}");
    }
}

#[test]
fn call_requests_refuse_unknown_fields() {
    for request in [
        serde_json::json!({"Call": {"command": {"op": "hangup", "call_id": "c", "extra": 1}}}),
        serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {"kind": "agent", "session_id": "s", "instruction": "i", "x": 1}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_audio_route", "call_id": "c", "muted": true}}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(request.clone()).is_err(),
            "{request}"
        );
    }
}
