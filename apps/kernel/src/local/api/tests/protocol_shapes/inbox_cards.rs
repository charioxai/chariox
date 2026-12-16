//! Local 1041 (row 1247): the Inbox as the Notification Center lists it, for an agent or the CLI
//! acting for the person.
use crate::local::*;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn inbox_cards_1041_snapshot_and_hash() {
    let bytes = include_bytes!("inbox-cards-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "11ce86a6e923d93e20f688283e93947baf8ff6d5e52447f538f5104e1de35f0c"
    );
}

#[test]
fn inbox_cards_round_trip_and_refuse_unknown_filters() {
    let bytes = include_bytes!("inbox-cards-1041.json");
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
    let bare: LocalDaemonRequest = serde_json::from_value(json!({"ListInboxCards": {}})).unwrap();
    assert_eq!(
        bare,
        LocalDaemonRequest::ListInboxCards(ListInboxCardsRequest::default())
    );
    for forged in [
        json!({"ListInboxCards": {"filter": {"owner": "someone-else"}}}),
        json!({"ListInboxCards": {"filter": {"section": "muted"}}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
