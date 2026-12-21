// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A workflow node run names the provider run that ended its turn on the client wire.
use crate::session::WorkflowNodeRun;
use sha2::{Digest, Sha256};

// Local 1028 (row 723): `ran_on` on a node run; a node no provider run served has none.
#[test]
fn workflow_node_run_ran_on_is_bound_to_protocol1028() {
    let bytes = include_bytes!("workflow-node-ran-on-1028.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "e0e6ee60bdfd4e9db71b67979515781dbc3058189ee5d49fa4933219a77497e7"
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
    for key in ["node_run", "node_run_no_provider_run"] {
        let node_run: WorkflowNodeRun = serde_json::from_value(fixture[key].clone()).unwrap();
        assert_eq!(serde_json::to_value(node_run).unwrap(), fixture[key]);
    }
}
