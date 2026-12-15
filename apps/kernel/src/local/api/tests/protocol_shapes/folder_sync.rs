use super::*;
use crate::local::{
    CreateFolderSyncRequest, FolderSyncMachineTarget, FolderSyncPeerSummary, FolderSyncState,
    FolderSyncSummary, GetFolderSyncStatusRequest, ListFolderSyncsRequest, LocalDaemonRequest,
    LocalDaemonResponse, RemoveFolderSyncRequest, SetFolderSyncPausedRequest,
};
use crate::transport::relay_peer::{
    FolderSyncManifestEntry, RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
};

#[test]
fn row1172_folder_sync_local_1040_and_peer_463_shapes_are_pinned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );

    let create = CreateFolderSyncRequest {
        name: Some("Notes".into()),
        path: "~/Notes".into(),
        machines: vec![FolderSyncMachineTarget {
            machine: "MacBook Pro".into(),
            path: "~/Notes".into(),
        }],
        ignore_patterns: vec![".DS_Store".into()],
    };
    let reqs = serde_json::json!({
        "create": LocalDaemonRequest::CreateFolderSync(create.clone()),
        "list": LocalDaemonRequest::ListFolderSyncs(ListFolderSyncsRequest {}),
        "status": LocalDaemonRequest::GetFolderSyncStatus(GetFolderSyncStatusRequest { sync_id: "fsync-1".into() }),
        "pause": LocalDaemonRequest::SetFolderSyncPaused(SetFolderSyncPausedRequest { sync_id: "fsync-1".into(), paused: true }),
        "remove": LocalDaemonRequest::RemoveFolderSync(RemoveFolderSyncRequest { sync_id: "fsync-1".into() }),
    });
    assert_eq!(
        reqs["create"],
        serde_json::json!({
            "CreateFolderSync": {
                "name": "Notes",
                "path": "~/Notes",
                "machines": [{"machine": "MacBook Pro", "path": "~/Notes"}],
                "ignore_patterns": [".DS_Store"]
            }
        })
    );

    let summary = FolderSyncSummary {
        sync_id: "fsync-1".into(),
        name: "Notes".into(),
        path: "/home/alice/Notes".into(),
        state: FolderSyncState::Conflict,
        paused: false,
        machine_count: 2,
        peers: vec![FolderSyncPeerSummary {
            machine: "MacBook Pro".into(),
            path: "/Users/alice/Notes".into(),
            state: FolderSyncState::Synced,
            last_synced_ms: Some(1_797_292_800_000),
            error: None,
        }],
        conflicts: vec!["Roadmap (conflict, MacBook Pro, 2026-12-15 01-00-00).md".into()],
        pending_files: 0,
        last_synced_ms: Some(1_797_292_800_000),
    };
    let resps = serde_json::json!({
        "sync": LocalDaemonResponse::FolderSync { sync: summary.clone() },
        "syncs": LocalDaemonResponse::FolderSyncs { syncs: vec![summary] },
        "removed": LocalDaemonResponse::FolderSyncRemoved { sync_id: "fsync-1".into() },
    });
    assert_eq!(resps["sync"]["FolderSync"]["sync"]["state"], "conflict");
    assert_eq!(resps["sync"]["FolderSync"]["sync"]["machine_count"], 2);
    assert_eq!(resps["removed"]["FolderSyncRemoved"]["sync_id"], "fsync-1");

    let peer_reqs = vec![
        RelayPeerRequest::JoinFolderSyncPeer {
            sync_id: "fsync-1".into(),
            name: "Notes".into(),
            local_path: "~/Notes".into(),
            peer_kernel_id: "kernel-1".into(),
            peer_machine: "Linux Workstation".into(),
            peer_path: "/home/alice/Notes".into(),
            ignore_patterns: vec![],
        },
        RelayPeerRequest::GetFolderSyncManifest {
            sync_id: "fsync-1".into(),
        },
        RelayPeerRequest::FolderSyncNotify {
            sync_id: "fsync-1".into(),
        },
    ];
    let peer_resps = vec![
        RelayPeerResponse::FolderSyncPeerJoined {
            sync_id: "fsync-1".into(),
            machine_name: "MacBook Pro".into(),
            local_path: "/Users/alice/Notes".into(),
        },
        RelayPeerResponse::FolderSyncManifest {
            sync_id: "fsync-1".into(),
            machine_name: "MacBook Pro".into(),
            entries: vec![FolderSyncManifestEntry {
                rel_path: "Roadmap.md".into(),
                sha256: Some("abc".into()),
                size: 42,
                modified_ms: 1_797_292_800_000,
                deleted: false,
                rev_clock: 1,
                last_writer: "MacBook Pro".into(),
                renamed_from: None,
                deleted_sha256: None,
                ancestor_sha256s: vec!["prev".into()],
            }],
        },
        RelayPeerResponse::FolderSyncNotified,
    ];
    for req in peer_reqs {
        let json = serde_json::to_value(&req).unwrap();
        let back: RelayPeerRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, req);
    }
    for resp in peer_resps {
        let json = serde_json::to_value(&resp).unwrap();
        let back: RelayPeerResponse = serde_json::from_value(json).unwrap();
        assert_eq!(back, resp);
    }
}
