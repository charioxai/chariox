// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local 1026: the person document's sync (docs/PROTOCOL.md, "The person document"): one
//! request carries entries both ways; the `person_doc` kernel resource carries the kernel's
//! sequence and the appearance preview an agent shows; the agents' appearance tools.
use crate::local::*;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn person_doc_1026_snapshot_and_hash() {
    let bytes = include_bytes!("person-doc-1026.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "0b16fffbcb62bcddca76992cb83f9a02f8bb98989ee3897713d9d5e1569c37c0"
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
    let resources = fixture["resources"].as_array().unwrap();
    assert_eq!(resources[0]["data"]["preview"], serde_json::Value::Null);
    let preview = crate::appearance::Preview {
        tokens: [("accent", "#ff0000"), ("pane-keyword", "#123456")]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
        seconds: 20,
        ends_at_ms: 1_764_806_520_000,
        by: "designer".into(),
    };
    assert_eq!(
        serde_json::to_value(preview).unwrap(),
        resources[1]["data"]["preview"]
    );
    let tools: Vec<serde_json::Value> =
        crate::runtime::state::appearance_tools::appearance_tool_specs()
            .into_iter()
            .map(|spec| json!({"name": spec.name, "input_schema": spec.input_schema}))
            .collect();
    assert_eq!(json!(tools), fixture["agent_tools"]);
    // A sync names its cursor and its entries; the kernel keeps nothing else about the client.
    for forged in [
        json!({"SyncPersonDoc":{"entries":[]}}),
        json!({"SyncPersonDoc":{"after":0}}),
        json!({"SyncPersonDoc":{"after":0,"entries":[],"client_id":"phone"}}),
        json!({"SyncPersonDoc":{"after":-1,"entries":[]}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
