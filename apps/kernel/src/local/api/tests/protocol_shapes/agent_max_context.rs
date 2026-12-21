// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local 1009: an agent may carry a max context, set at spawn or through its config.
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn agent_max_context_1009_snapshot_and_hash() {
    let bytes = include_bytes!("agent-max-context-1009.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "07df9ff034f99c0d64a3af0de864f8b7b22f7c9b49a351d316d37c196706ad30"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
}

/// The setting is optional on every wire shape: a request without it is the provider's default.
#[test]
fn a_request_without_a_max_context_keeps_the_provider_default() {
    let spawn: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "SpawnAgent": {"session_id": "room", "alias": null, "model": null, "effort": null,
                       "worktree_id": null, "kernel_ref": null}
    }))
    .unwrap();
    let LocalDaemonRequest::SpawnAgent(spawn) = spawn else {
        panic!("not a spawn")
    };
    assert_eq!(spawn.max_context_tokens, None);
    let config: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "UpdateAgentConfig": {"session_id": "room", "agent_id": "agent"}
    }))
    .unwrap();
    let LocalDaemonRequest::UpdateAgentConfig(config) = config else {
        panic!("not a config update")
    };
    assert_eq!(
        (config.max_context_tokens, config.clear_max_context_tokens),
        (None, false)
    );
}
