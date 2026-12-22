//! Row 1473: what the person kept on an App's first-use card for one of their agents, listed and ended
//! from Settings > Apps.
use crate::local::*;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn app_agent_permissions_contract_snapshot() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = [
        json!({"ListAppAgentPermissions":{"installation_id":"todo"}}),
        json!({"RevokeAppAgentPermission":{"installation_id":"todo","agent_id":"agent-planner"}}),
    ];
    for value in &requests {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *value);
    }
    let responses = [
        json!({"AppAgentPermissions":{"installation_id":"todo","permissions":[
        {"agent_id":"agent-planner","agent_name":"Planner in Ops Room","decision":"always","decided_at_ms":5},
        {"agent_id":"agent-gone","agent_name":"","decision":"deny","decided_at_ms":7}]}}),
    ];
    for value in &responses {
        let response: LocalDaemonResponse = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), *value);
    }
    let snapshot = json!({"local_protocol":LOCAL_DAEMON_PROTOCOL_VERSION,"requests":requests,"responses":responses});
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("app-agent-permissions-1042.json")).unwrap();
    assert_eq!(snapshot, expected);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "d0301e97a0a47314b8f3fb4e20449ccb3cba192945eede79cc55fe520b60d09c"
    );
    // Only the person ends a kept answer, and only by agent: no field names a decision or an owner.
    for forged in [
        json!({"RevokeAppAgentPermission":{"installation_id":"todo","agent_id":"a","decision":"always"}}),
        json!({"RevokeAppAgentPermission":{"installation_id":"todo","agent_id":"a","owner":"someone-else"}}),
        json!({"ListAppAgentPermissions":{"installation_id":"todo","agent_id":"a"}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
