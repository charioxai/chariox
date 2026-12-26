// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 845: cross-kernel workflow start peer request, response, and refusal wire shapes.
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use sha2::{Digest, Sha256};

#[test]
fn peer_workflow_start_shapes_are_bound_to_protocol1040() {
    let bytes = include_bytes!("peer-workflow-start-1040.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "bbc3a8a7f342e4f7f4fdc1f9d3c065e05e0b8e792792a0bd0a83dfd066a4184d"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        fixture["local"],
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
    );
    assert_eq!(
        fixture["peer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    let request: RelayPeerRequest =
        serde_json::from_value(fixture["start_request"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        fixture["start_request"]
    );
    for key in ["started_response", "refused_response"] {
        let response: RelayPeerResponse = serde_json::from_value(fixture[key].clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), fixture[key]);
    }
}
