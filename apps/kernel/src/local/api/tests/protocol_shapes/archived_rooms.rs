use super::*;

#[test]
fn archived_rooms_1030_snapshot_and_hash() {
    let bytes = include_bytes!("archived-rooms-1030.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "ce3e28804165a2893bef2a6c7f1d9ab9a9bfa84ce7f232bbfd8fce1f7e225262"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["peer_protocol"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    let rooms: Vec<crate::local::ArchivedSessionSummary> =
        serde_json::from_value(fixture["archived_rooms"]["rooms"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(rooms).unwrap(),
        fixture["archived_rooms"]["rooms"]
    );
    let request: LocalDaemonRequest = serde_json::from_value(fixture["restore"].clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), fixture["restore"]);
}
