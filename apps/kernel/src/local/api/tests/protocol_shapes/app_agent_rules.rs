// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1769: what an App's actions do, the person's switch for each group, and the frame of the card that asks.
use crate::local::*;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn app_agent_rules_contract_snapshot() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = [
        json!({"ListAppAgentRules":{"installation_id":"mail"}}),
        json!({"SetAppAgentRule":{"installation_id":"mail","change":{"switch":{"group":"send","value":"off"}}}}),
        json!({"SetAppAgentRule":{"installation_id":"mail","change":{"end_exception":{"exception_id":"exception-1"}}}}),
    ];
    for value in &requests {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *value);
    }
    let responses = [json!({"AppAgentRules":{"installation_id":"mail","groups":[
        {"id":"draft","name":"Write drafts","does":"change","start":"allow","value":"allow"},
        {"id":"send","name":"Send mail","does":"change","labels":["reaches_people"],"start":"ask","value":"off"}],
        "exceptions":[
        {"exception_id":"exception-1","group":"send","agent_id":"agent-1","agent_name":"Planner","scope":{"accountId":"work"},"created_at_ms":5,"uses":2,"last_used_ms":7},
        {"exception_id":"exception-2","group":"erase","agent_id":"agent-2","agent_name":"","created_at_ms":5,"uses":0}]}})];
    for value in &responses {
        let response: LocalDaemonResponse = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), *value);
    }
    let frame = json!({"installation_id":"github","app_id":"com.chariox.github","app_name":"GitHub","publisher_id":"com.chariox","publisher_name":"Chariox","action_name":"merge_pull_request","group_name":"Merge pull requests","labels":["permanent"],"input":"{\n  \"number\": 7\n}",
        "preview":[{"label":"Repository","value":"charioxai/drill"},{"label":"Method","value":"squash"}]});
    let parsed: AppConfirmationFrame = serde_json::from_value(frame.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), frame);
    let snapshot = json!({"local_protocol":LOCAL_DAEMON_PROTOCOL_VERSION,"requests":requests,"responses":responses,"confirmation_frame":frame});
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("app-agent-rules.json")).unwrap();
    assert_eq!(snapshot, expected);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "b0d334797018ce8d77d1a993a6be340fe169bce1b9b246ada2dab4778b11737d"
    );
    // Three values only, one change at a time, and no field that names who asks.
    for forged in [
        json!({"SetAppAgentRule":{"installation_id":"mail","change":{"switch":{"group":"send","value":"always"}}}}),
        json!({"SetAppAgentRule":{"installation_id":"mail","change":{"switch":{"group":"send","value":"allow","agent_id":"agent-1"}}}}),
        json!({"SetAppAgentRule":{"installation_id":"mail","change":{"add_exception":{"group":"send","agent_id":"agent-1"}}}}),
        json!({"SetAppAgentRule":{"installation_id":"mail","owner":"someone-else","change":{"end_exception":{"exception_id":"e"}}}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
