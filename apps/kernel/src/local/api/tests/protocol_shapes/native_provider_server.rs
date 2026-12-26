// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What OpenCode's own window asks of the server of its agent, at home and on the link to a worker.
//! No shape has a place for the server's password.
use super::*;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use sha2::{Digest, Sha256};

fn reads_back<T: serde::de::DeserializeOwned + serde::Serialize>(shapes: &serde_json::Value) {
    for (name, wire) in shapes.as_object().unwrap() {
        let parsed: T = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(&serde_json::to_value(&parsed).unwrap(), wire, "{name}");
    }
}

#[test]
fn native_provider_server_snapshot_and_hash() {
    let bytes = include_bytes!("native-provider-server-1069.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "2e60cebf1a71717f32818d9bb4f7641a44e218e4e80bfca79454aa9c7ad72d02"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["relayPeer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    reads_back::<LocalDaemonRequest>(&fixture["requests"]);
    reads_back::<LocalDaemonResponse>(&fixture["responses"]);
    reads_back::<RelayPeerRequest>(&fixture["peer_requests"]);
    reads_back::<RelayPeerResponse>(&fixture["peer_responses"]);
}
