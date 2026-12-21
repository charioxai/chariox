// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn archived_rooms_1041_snapshot_and_hash() {
    let bytes = include_bytes!("archived-rooms-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "9f1c35054d26411204b84c03c98612cf0af5336319d2fa7fc2822eff6c829d19"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["peer_protocol"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    let list_request: LocalDaemonRequest = serde_json::from_value(fixture["list"].clone()).unwrap();
    assert_eq!(serde_json::to_value(list_request).unwrap(), fixture["list"]);
    let listed_response: LocalDaemonResponse =
        serde_json::from_value(fixture["listed"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(listed_response).unwrap(),
        fixture["listed"]
    );
    let rooms: Vec<crate::local::ArchivedSessionSummary> =
        serde_json::from_value(fixture["archived_rooms"]["rooms"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(rooms).unwrap(),
        fixture["archived_rooms"]["rooms"]
    );
    let restore_request: LocalDaemonRequest =
        serde_json::from_value(fixture["restore"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(restore_request).unwrap(),
        fixture["restore"]
    );
}
