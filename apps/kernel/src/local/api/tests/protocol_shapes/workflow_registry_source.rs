// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Catalog entry + version provenance on workflow copies, runs, and room run summaries.
use crate::runtime::projection::RoomWorkflowRunSummary;
use crate::session::{WorkflowRegistrySource, WorkflowRun};
use crate::workflow_code::WorkflowRegistryEntryMetadata;
use sha2::{Digest, Sha256};

// Local 1041 (row 844): catalog `registry_source` on workflow definitions, runs, and room run
// summaries, plus `version` on `WorkflowRegistryEntryMetadata`.
#[test]
fn workflow_registry_source_is_bound_to_protocol1041() {
    let bytes = include_bytes!("workflow-registry-source-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "e3bc1f6f54fb5a72e42c582e1f21327a16ebdc82e789f48bf0a2ac19178f8835"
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
    let source: WorkflowRegistrySource =
        serde_json::from_value(fixture["registry_source"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(source).unwrap(),
        fixture["registry_source"]
    );
    let entry: WorkflowRegistryEntryMetadata =
        serde_json::from_value(fixture["registry_entry"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(entry).unwrap(),
        fixture["registry_entry"]
    );
    let summary: RoomWorkflowRunSummary =
        serde_json::from_value(fixture["room_run_summary"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(summary).unwrap(),
        fixture["room_run_summary"]
    );
    for key in ["workflow_run", "workflow_run_non_catalog"] {
        let run: WorkflowRun = serde_json::from_value(fixture[key].clone()).unwrap();
        assert_eq!(serde_json::to_value(run).unwrap(), fixture[key]);
    }
}
