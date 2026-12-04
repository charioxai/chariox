//! Local 1024: the person document's sync (docs/PROTOCOL.md, "The person document"): one
//! request carries entries both ways; the `person_doc` kernel resource carries the kernel's
//! sequence as its revision.
use crate::local::*;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn person_doc_1024_snapshot_and_hash() {
    let bytes = include_bytes!("person-doc-1024.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "d5caf89339fcdf878cb4019fe0204620feb75971daec12df6115cf1e6f5e88e2"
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
    let resource = &fixture["resource"];
    assert_eq!(
        resource["revision"],
        resource["data"]["sequence"].to_string()
    );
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
