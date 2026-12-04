//! A Room-wide terminal list names the machines it could not ask; a list every machine answered has no such field.
use super::*;
use crate::local::RoomTerminalResult;
use sha2::{Digest, Sha256};

#[test]
fn room_terminal_list_unavailable_snapshot_and_hash() {
    let bytes = include_bytes!("room-terminal-list-unavailable-1016.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "e85a1377a94f0e845b7250bbfdef50f5f4493798e67c114c59ec9d2f9fa9a8c3"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["relayPeer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    for name in ["partial_list", "full_list"] {
        let wire = fixture[name].clone();
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), wire, "{name}");
    }
    let LocalDaemonResponse::RoomTerminal {
        result: RoomTerminalResult::Listed { unavailable, .. },
    } = serde_json::from_value(fixture["partial_list"].clone()).unwrap()
    else {
        panic!("the partial list is a terminal list");
    };
    assert_eq!(unavailable.len(), 1);
    assert_eq!(unavailable[0].host_agent, "worker-agent");
}
