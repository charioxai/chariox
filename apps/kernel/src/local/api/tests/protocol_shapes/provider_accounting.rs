//! MP-08 / MP-10 / MP-11: accounting wire bound to the current protocol contract.
use super::*;
use sha2::{Digest, Sha256};
#[test]
fn mp08_mp10_mp11_provider_accounting_wire_is_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );
    let request = LocalDaemonRequest::GetSessionUsage(crate::local::GetSessionUsageRequest {
        session_id: "session".into(),
    });
    let usage = crate::usage_accounting::Usage {
        input: Some(100),
        cached_input: Some(40),
        output: Some(10),
        reasoning: Some(6),
        ..Default::default()
    };
    let run = crate::provider::ProviderRunTokenUsage {
        accounting: Some(usage),
        turn_accounting: Some(usage),
        ..Default::default()
    };
    let response = LocalDaemonResponse::SessionUsage {
        report: crate::usage_accounting::report::from_turns("session", vec![]),
    };
    let mut pending_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "pending-run",
        "session".into(),
        Some("agent".into()),
        "codex".into(),
    );
    pending_run.set_model("codex/gpt-6.1-sol");
    pending_run.set_pending_turn_accounting_prompt(Some("home-prompt".into()));
    let mut pending = serde_json::to_value(pending_run).unwrap();
    for field in ["started_at_ms", "last_activity_at_ms"] {
        *pending
            .get_mut(field)
            .expect("runtime timestamp is serialized") = serde_json::json!(1234);
    }
    assert_eq!(pending["turn_accounting_pending"], "home-prompt");
    assert!(pending["usage"]["turn_accounting"].is_null());
    let restored: crate::provider::RuntimeProviderRun =
        serde_json::from_value(pending.clone()).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), pending);
    let encoded =
        serde_json::to_vec(&serde_json::json!([request, run, response, pending])).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&encoded)),
        "93abd081f9c1367e5a008246d1ae8a690ff3c5d36b2d310940bcd20ad2c3b392"
    );
}
