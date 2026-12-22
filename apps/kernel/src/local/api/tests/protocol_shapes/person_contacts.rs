//! Protocol 1052: the person's contacts, on every machine the person owns.
use super::*;

#[test]
fn person_contacts_1052_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1052);
    };
    let bytes = include_bytes!("person-contacts-1052.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "b77c74255366d2a580a835812b23e6290c1c461f31a2c1e8ae0b55a0e8eb9d45"
    );
    let snapshot: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(bytes).unwrap();
    for (key, shape) in snapshot {
        let read = if key.ends_with("_request") {
            let request: crate::local::LocalDaemonRequest =
                serde_json::from_value(shape.clone()).unwrap();
            serde_json::to_value(request)
        } else if key.ends_with("_event") {
            let event: crate::transport::kernel_protocol::KernelEvent =
                serde_json::from_value(shape.clone()).unwrap();
            serde_json::to_value(event)
        } else {
            let response: LocalDaemonResponse = serde_json::from_value(shape.clone()).unwrap();
            serde_json::to_value(response)
        };
        assert_eq!(read.unwrap(), shape, "{key}");
    }
}

#[test]
fn person_contacts_refuse_unknown_actions_and_fields() {
    for command in [
        serde_json::json!({}),
        serde_json::json!({"action": "status"}),
        serde_json::json!({"action": "list", "limit": -1}),
        serde_json::json!({"action": "list", "name": "Ana"}),
        serde_json::json!({"action": "get"}),
        serde_json::json!({"action": "create", "name": "Ana"}),
        serde_json::json!({"action": "create", "contact": {"name": "Ana", "phones": ["612 345 678"]}}),
        serde_json::json!({"action": "create", "contact": {"name": "Ana", "phones": [{"number": "1", "label": "fax"}]}}),
        serde_json::json!({"action": "update", "id": "a"}),
        serde_json::json!({"action": "undo_import"}),
        serde_json::json!({"action": "export_vcard", "extra": true}),
        serde_json::json!({"action": "answer_book_gone"}),
    ] {
        let request = serde_json::json!({"PersonContacts": {"command": command}});
        let read = serde_json::from_value::<crate::local::LocalDaemonRequest>(request);
        assert!(read.is_err(), "{command}");
    }
}
