//! Transport direct r2: remote CLI WebRTC connect (`offer`), kernel-to-kernel direct
//! connect/renew (`PeerDirectConnect`, `PeerDirectRenew`), and relay-issued TURN/STUN ICE
//! server envelopes (`daemon_ice_servers`, `client_connected.ice_servers`).
use super::*;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use chariox_relay::protocol::RelayEnvelope;
use sha2::{Digest, Sha256};

#[test]
fn transport_direct_1080_snapshot_and_hash() {
    let bytes = include_bytes!("transport-direct-1080.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "e7f5320114ef299f60ed7c6884ccb40060333675e8d90e7a056f7c4ae357b022"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["protocol_version"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["relay_peer_protocol_version"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    for shape in fixture["peer_requests"].as_array().unwrap() {
        let request: RelayPeerRequest = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *shape);
    }
    for shape in fixture["peer_responses"].as_array().unwrap() {
        let response: RelayPeerResponse = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), *shape);
    }
    for shape in fixture["relay_envelopes"].as_array().unwrap() {
        let envelope: RelayEnvelope = serde_json::from_value(shape.clone()).unwrap();
        assert_eq!(serde_json::to_value(envelope).unwrap(), *shape);
    }
    assert_eq!(
        fixture["local_terminal_connect"].as_array().unwrap().len(),
        2
    );
}
