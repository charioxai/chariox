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
        "c0608f557a7d5610a281316758e6dfbab136df201f61cabb0c7c15b2b4580782"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    for (key, event) in snapshot["events"].as_object().unwrap() {
        let parsed: crate::transport::kernel_protocol::KernelEvent =
            serde_json::from_value(event.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), event, "{key}");
    }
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
        serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {"kind": "agent", "instruction": "i", "x": 1}}}}),
        // The call agent is the phone's own: a client names no Room or agent for it.
        serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {"kind": "agent", "session_id": "s", "instruction": "i"}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_policy", "policy": {"call_agent": {"session_id": "s", "agent_id": "a"}}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_policy", "policy": {"call_agent": {"provider": "claude", "model": "m", "account_id": null, "session_id": "s"}}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_audio_route", "call_id": "c", "muted": true}}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(request.clone()).is_err(),
            "{request}"
        );
    }
}
