// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
        json!({"SetAppAgentPermission":{"installation_id":"todo","agent_id":"agent-planner","decision":"always"}}),
        json!({"SetAppAgentPermission":{"installation_id":"todo","agent_id":"agent-deployer","decision":"deny","machine":{"machine_id":"kernel-server","agent_label":"Deployer in Infra on Server"}}}),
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
        serde_json::from_str(include_str!("app-agent-permissions.json")).unwrap();
    assert_eq!(snapshot, expected);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "cb43ba88d5b3d8b8a2a1b89dbe250c0e17eb018b757897c46a1b39097f4050bd"
    );
    // Only the person ends or gives a kept answer, and only by agent: no field names an owner.
    for forged in [
        json!({"RevokeAppAgentPermission":{"installation_id":"todo","agent_id":"a","decision":"always"}}),
        json!({"RevokeAppAgentPermission":{"installation_id":"todo","agent_id":"a","owner":"someone-else"}}),
        json!({"ListAppAgentPermissions":{"installation_id":"todo","agent_id":"a"}}),
        json!({"SetAppAgentPermission":{"installation_id":"todo","agent_id":"a","decision":"allow_once"}}),
        json!({"SetAppAgentPermission":{"installation_id":"todo","agent_id":"a","decision":"always","owner":"someone-else"}}),
        json!({"SetAppAgentPermission":{"installation_id":"todo","agent_id":"a","decision":"always","machine":{"machine_id":"kernel-server"}}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
