// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
        "263975437be819ae88304c82324c8e560a549726246e317d60165349a0e6b2ef"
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
