// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tempfile::TempDir;

use super::state::{
    conflict_copy_path, is_conflict_copy_path, validate_sync_root, FolderSyncPeerRecord,
    FolderSyncRecord,
};
use super::worker::{FolderSyncPeerBridge, FolderSyncService, PeerFuture};
use crate::local::FolderSyncState;
use crate::machine_files::{serve, Machine, PeerFiles, PeerLink, StateGuard};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

type ReadChunkHook = Arc<dyn Fn(u64) + Send + Sync>;

struct InMemoryPeerBridge {
    machine_name: String,
    machine: Machine,
    peer_service: Arc<FolderSyncService>,
    peer_machine: Machine,
    online: Arc<AtomicBool>,
    on_read_chunk: std::sync::Mutex<Option<ReadChunkHook>>,
}

impl FolderSyncPeerBridge for InMemoryPeerBridge {
    fn local_machine_name(&self) -> String {
        self.machine_name.clone()
    }

    fn machine(&self) -> Machine {
        self.machine.clone()
    }

    fn send_peer_request(
        &self,
        _kernel_id: &str,
        _machine_name: &str,
        request: RelayPeerRequest,
    ) -> PeerFuture {
        let online = Arc::clone(&self.online);
        let peer_service = Arc::clone(&self.peer_service);
        let peer_machine = self.peer_machine.clone();
        let self_machine_name = self.machine_name.clone();
        Box::pin(async move {
            if !online.load(Ordering::SeqCst) {
                return Err("peer disconnected".to_owned());
            }
            match request {
                RelayPeerRequest::GetFolderSyncManifest { sync_id } => {
                    let Ok((machine_name, entries)) = peer_service.manifest_for_peer(&sync_id)
                    else {
                        return Ok(RelayPeerResponse::FileRefused {
                            reason: format!("peer is not enrolled in synced folder `{sync_id}`"),
                        });
                    };
                    Ok(RelayPeerResponse::FolderSyncManifest {
                        sync_id,
                        machine_name,
                        entries,
                    })
                }
                RelayPeerRequest::FolderSyncNotify { sync_id } => {
                    peer_service.notify_from_peer(&sync_id)?;
                    Ok(RelayPeerResponse::FolderSyncNotified)
                }
                RelayPeerRequest::JoinFolderSyncPeer {
                    sync_id,
                    name,
                    local_path,
                    peer_kernel_id,
                    peer_machine,
                    peer_path,
                    ignore_patterns,
                } => {
                    let record = FolderSyncRecord {
                        sync_id: sync_id.clone(),
                        name,
                        local_path,
                        paused: false,
                        ignore_patterns,
                        peers: vec![FolderSyncPeerRecord {
                            kernel_id: peer_kernel_id,
                            machine: peer_machine,
                            remote_path: peer_path,
                            state: FolderSyncState::Syncing,
                            last_synced_ms: None,
                            error: None,
                            baseline: BTreeMap::new(),
                        }],
                        entries: BTreeMap::new(),
                        next_clock: 0,
                        pending_files: 0,
                        last_synced_ms: None,
                    };
                    let joined_name = if self_machine_name == "laptop" {
                        "workstation".to_owned()
                    } else {
                        "laptop".to_owned()
                    };
                    match peer_service.register_joined_sync(record) {
                        Ok(summary) => Ok(RelayPeerResponse::FolderSyncPeerJoined {
                            sync_id,
                            machine_name: joined_name,
                            local_path: summary.path,
                        }),
                        Err(reason) => Ok(RelayPeerResponse::FileRefused { reason }),
                    }
                }
                other => Ok(serve(&peer_machine, other)),
            }
        })
    }

    fn peer_files(&self, _kernel_id: &str, machine_name: &str) -> Result<PeerFiles, String> {
        let online = Arc::clone(&self.online);
        let peer_machine = self.peer_machine.clone();
        let hook = self.on_read_chunk.lock().expect("hook").clone();
        let link: PeerLink = Arc::new(move |request| {
            let online = Arc::clone(&online);
            let peer_machine = peer_machine.clone();
            let hook = hook.clone();
            Box::pin(async move {
                if !online.load(Ordering::SeqCst) {
                    return Err(crate::error::DaemonError::RelayTransport {
                        operation: "folder sync test",
                        code: "offline".into(),
                        message: "peer offline".into(),
                        retryable: true,
                    });
                }
                if let (Some(cb), RelayPeerRequest::ReadMachineFile { offset, .. }) =
                    (&hook, &request)
                {
                    cb(*offset);
                }
                Ok(serve(&peer_machine, request))
            })
        });
        Ok(PeerFiles::new(machine_name, link))
    }
}

fn setup_pair() -> (
    TempDir,
    Arc<FolderSyncService>,
    Arc<FolderSyncService>,
    Arc<AtomicBool>,
    std::path::PathBuf,
    std::path::PathBuf,
    String,
) {
    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    let online = Arc::new(AtomicBool::new(true));

    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });

    svc_a.attach(state_a, bridge_a);
    svc_b.attach(state_b, bridge_b);

    let sync_id = "sync-test-1".to_owned();
    let rec_a = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: dir_a.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-b".into(),
            machine: "workstation".into(),
            remote_path: dir_b.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    let rec_b = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: dir_b.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-a".into(),
            machine: "laptop".into(),
            remote_path: dir_a.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    svc_a.register_sync(rec_a, true).unwrap();
    svc_b.register_sync(rec_b, true).unwrap();

    (tmp, svc_a, svc_b, online, dir_a, dir_b, sync_id)
}

#[test]
fn conflict_copy_naming_and_detection_follow_contract() {
    let generated = conflict_copy_path("notes/Roadmap.md", "MacBook Pro", 1_797_292_800_000);
    assert!(generated.starts_with("notes/Roadmap (conflict, MacBook Pro, 2026-12-15 "));
    assert!(generated.ends_with(").md"));
    assert!(is_conflict_copy_path(&generated));
    assert!(!is_conflict_copy_path("notes/Roadmap.md"));
}

#[test]
fn state_guard_and_symlink_root_are_refused() {
    let tmp = TempDir::new().unwrap();
    let protected_vault = tmp.path().join("vault.db");
    fs::write(&protected_vault, b"secret").unwrap();
    let guard = StateGuard::new(Some(&protected_vault.to_string_lossy()));

    // Refuses folder containing the Vault (check_replace)
    assert!(validate_sync_root(&tmp.path().to_string_lossy(), &guard, false).is_err());

    // Refuses symlink root
    let real_dir = tmp.path().join("real");
    let link_dir = tmp.path().join("link");
    fs::create_dir_all(&real_dir).unwrap();
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
    assert!(
        validate_sync_root(&link_dir.to_string_lossy(), &StateGuard::default(), false).is_err()
    );
}

#[tokio::test]
async fn converges_add_edit_rename_delete_and_skips_symlinks() {
    let (_tmp, svc_a, svc_b, _online, dir_a, dir_b, sync_id) = setup_pair();

    // Add + symlink skip on A
    fs::create_dir_all(dir_a.join("docs")).unwrap();
    fs::write(dir_a.join("docs/alpha.md"), b"# Alpha v1\n").unwrap();
    std::os::unix::fs::symlink("/etc/hosts", dir_a.join("escape-link")).unwrap();

    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir_b.join("docs/alpha.md")).unwrap(),
        "# Alpha v1\n"
    );
    assert!(!dir_b.join("escape-link").exists());

    // Edit on B -> converges back to A
    fs::write(dir_b.join("docs/alpha.md"), b"# Alpha v2 from B\n").unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir_a.join("docs/alpha.md")).unwrap(),
        "# Alpha v2 from B\n"
    );

    // Rename on A -> B renames cleanly without losing bytes
    fs::rename(dir_a.join("docs/alpha.md"), dir_a.join("docs/renamed.md")).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(!dir_b.join("docs/alpha.md").exists());
    assert_eq!(
        fs::read_to_string(dir_b.join("docs/renamed.md")).unwrap(),
        "# Alpha v2 from B\n"
    );

    // Delete on B -> A deletes cleanly
    fs::remove_file(dir_b.join("docs/renamed.md")).unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(!dir_a.join("docs/renamed.md").exists());

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn offline_concurrent_edits_materialize_visible_conflict_copy_and_auto_clear() {
    let (_tmp, svc_a, svc_b, online, dir_a, dir_b, sync_id) = setup_pair();

    fs::write(dir_a.join("Roadmap.md"), b"Base content\n").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();

    // Disconnect peers and edit concurrently on both machines
    online.store(false, Ordering::SeqCst);
    fs::write(dir_a.join("Roadmap.md"), b"Offline edit on laptop\n").unwrap();
    fs::write(dir_b.join("Roadmap.md"), b"Offline edit on workstation\n").unwrap();

    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        svc_a.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Offline
    );

    // Reconnect -> both sides converge holding both versions without silent loss
    online.store(true, Ordering::SeqCst);
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();

    let status_a = svc_a.get_sync_status(&sync_id).unwrap();
    let status_b = svc_b.get_sync_status(&sync_id).unwrap();
    assert_eq!(status_a.state, FolderSyncState::Conflict);
    assert_eq!(status_b.state, FolderSyncState::Conflict);
    assert_eq!(status_a.conflicts.len(), 1);
    assert_eq!(status_a.conflicts, status_b.conflicts);

    let conflict_rel = &status_a.conflicts[0];
    assert!(conflict_rel.contains(" (conflict, "));
    let a_main = fs::read_to_string(dir_a.join("Roadmap.md")).unwrap();
    let a_conf = fs::read_to_string(dir_a.join(conflict_rel)).unwrap();
    let b_main = fs::read_to_string(dir_b.join("Roadmap.md")).unwrap();
    let b_conf = fs::read_to_string(dir_b.join(conflict_rel)).unwrap();
    assert_eq!(a_main, b_main);
    assert_eq!(a_conf, b_conf);
    assert_ne!(a_main, a_conf);
    let both = [a_main.as_str(), a_conf.as_str()];
    assert!(both.contains(&"Offline edit on laptop\n"));
    assert!(both.contains(&"Offline edit on workstation\n"));

    // Deleting the conflict copy in Files auto-clears the Conflict state back to Synced
    fs::remove_file(dir_a.join(conflict_rel)).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        svc_a.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced
    );
    assert_eq!(
        svc_b.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced
    );

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn offline_edit_vs_delete_preserves_edited_file_and_pause_remove_are_non_destructive() {
    let (_tmp, svc_a, svc_b, online, dir_a, dir_b, sync_id) = setup_pair();

    fs::write(dir_a.join("budget.csv"), b"Item,Cost\nBase,10\n").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();

    // Offline: A deletes budget.csv, B edits it -> reconnect preserves B's edit on both
    online.store(false, Ordering::SeqCst);
    fs::remove_file(dir_a.join("budget.csv")).unwrap();
    fs::write(dir_b.join("budget.csv"), b"Item,Cost\nUpdated,42\n").unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    online.store(true, Ordering::SeqCst);
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir_a.join("budget.csv")).unwrap(),
        "Item,Cost\nUpdated,42\n"
    );
    assert_eq!(
        fs::read_to_string(dir_b.join("budget.csv")).unwrap(),
        "Item,Cost\nUpdated,42\n"
    );

    // Pause prevents syncing; Remove leaves plain files intact on disk
    assert_eq!(
        svc_b.set_paused(&sync_id, true).unwrap().state,
        FolderSyncState::Paused
    );
    fs::write(dir_a.join("paused.txt"), b"held").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(!dir_b.join("paused.txt").exists());

    svc_b.set_paused(&sync_id, false).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir_b.join("paused.txt")).unwrap(),
        "held"
    );

    svc_b.remove_sync(&sync_id).unwrap();
    assert!(dir_b.join("budget.csv").exists());
    assert!(dir_b.join("paused.txt").exists());

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn same_size_edit_with_the_pulled_timestamp_reaches_the_other_machine() {
    let (_tmp, svc_a, svc_b, _online, dir_a, dir_b, sync_id) = setup_pair();
    fs::write(dir_a.join("same.md"), b"before").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    let path = dir_b.join("same.md");
    assert_eq!(fs::read(&path).unwrap(), b"before");
    let pulled = fs::metadata(&path).unwrap().modified().unwrap();

    // Reproduce two saves in one filesystem clock tick without racing the clock.
    fs::write(&path, b"edited").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(pulled)
        .unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(fs::read(dir_a.join("same.md")).unwrap(), b"edited");
    assert!(svc_a
        .get_sync_status(&sync_id)
        .unwrap()
        .conflicts
        .is_empty());
    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn immediate_edit_after_initial_pull_fast_forwards_without_false_conflict() {
    let (_tmp, svc_a, svc_b, _online, dir_a, dir_b, sync_id) = setup_pair();

    fs::write(dir_a.join("a.md"), b"v1 from A").unwrap();

    // B pulls v1 from A while A's baseline for B is still empty (A has not polled B yet).
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(fs::read_to_string(dir_b.join("a.md")).unwrap(), "v1 from A");

    // B immediately edits a.md before A ever sees B at v1.
    fs::write(dir_b.join("a.md"), b"v2 from B").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    // A reconciles against B: causal ancestor_sha256s proves B's v2 descends from A's v1.
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(fs::read_to_string(dir_a.join("a.md")).unwrap(), "v2 from B");
    let status_a = svc_a.get_sync_status(&sync_id).unwrap();
    assert_eq!(status_a.state, FolderSyncState::Synced);
    assert!(status_a.conflicts.is_empty());

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn local_save_during_delayed_multi_chunk_pull_is_preserved_as_conflict() {
    let tmp = TempDir::new().unwrap();
    let root_a = tmp.path().join("a");
    let root_b = tmp.path().join("b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    let online = Arc::new(AtomicBool::new(true));
    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "MacBook Pro".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "Linux Workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    svc_a.attach(state_a, bridge_a.clone());
    svc_b.attach(state_b, bridge_b);

    let sync_id = "fsync-inflight".to_owned();
    let rec_a = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: root_a.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-b".into(),
            machine: "Linux Workstation".into(),
            remote_path: root_b.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    let rec_b = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: root_b.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-a".into(),
            machine: "MacBook Pro".into(),
            remote_path: root_a.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    svc_a.register_sync(rec_a, true).unwrap();
    svc_b.register_sync(rec_b, true).unwrap();

    // Converge v1 on both machines (larger than SLICE_BYTES so pull spans multiple chunks).
    let size = (crate::project_environment::IMPORT_CHUNK_BYTES as usize) * 2 + 1024;
    let v1 = vec![b'1'; size];
    let v2 = vec![b'2'; size];
    let v3 = vec![b'3'; size];
    fs::write(root_a.join("big.bin"), &v1).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(fs::read(root_b.join("big.bin")).unwrap(), v1);

    // B saves multi-chunk v2; while A is mid-transfer pulling v2, user saves v3 on A.
    fs::write(root_b.join("big.bin"), &v2).unwrap();
    let injected = Arc::new(AtomicBool::new(false));
    let injected_cb = Arc::clone(&injected);
    let target_a = root_a.join("big.bin");
    let v3_cb = v3.clone();
    *bridge_a.on_read_chunk.lock().unwrap() = Some(Arc::new(move |offset| {
        if offset > 0 && !injected_cb.swap(true, Ordering::SeqCst) {
            fs::write(&target_a, &v3_cb).unwrap();
        }
    }));

    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(
        injected.load(Ordering::SeqCst),
        "multi-chunk hook must fire"
    );
    // In-flight local edit v3 must NEVER be overwritten by v2!
    assert_eq!(fs::read(root_a.join("big.bin")).unwrap(), v3);

    // Next reconcile passes converge both machines with a conflict copy preserving v2 and v3.
    *bridge_a.on_read_chunk.lock().unwrap() = None;
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();

    let status_a = svc_a.get_sync_status(&sync_id).unwrap();
    assert_eq!(status_a.state, FolderSyncState::Conflict);
    assert_eq!(status_a.conflicts.len(), 1);
    let conflict_rel = &status_a.conflicts[0];
    let a_main = fs::read(root_a.join("big.bin")).unwrap();
    let a_conf = fs::read(root_a.join(conflict_rel)).unwrap();
    let b_main = fs::read(root_b.join("big.bin")).unwrap();
    let b_conf = fs::read(root_b.join(conflict_rel)).unwrap();
    assert_eq!(a_main, b_main);
    assert_eq!(a_conf, b_conf);
    assert!(
        (a_main == v2 && a_conf == v3) || (a_main == v3 && a_conf == v2),
        "both v2 and v3 must survive without silent loss"
    );

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn directory_to_file_and_file_to_directory_transitions_converge_without_blocking() {
    let (_tmp, svc_a, svc_b, _online, dir_a, dir_b, sync_id) = setup_pair();

    // Start with directory `notes/a.md` synced on both machines.
    fs::create_dir_all(dir_a.join("notes")).unwrap();
    fs::write(dir_a.join("notes/a.md"), b"inside dir").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir_b.join("notes/a.md")).unwrap(),
        "inside dir"
    );

    // B removes `notes/` directory and creates regular file `notes`.
    fs::remove_dir_all(dir_b.join("notes")).unwrap();
    fs::write(dir_b.join("notes"), b"now a regular file").unwrap();

    // A must delete `notes/a.md` and prune `notes/` BEFORE pulling file `notes`.
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(dir_a.join("notes").is_file());
    assert_eq!(
        fs::read_to_string(dir_a.join("notes")).unwrap(),
        "now a regular file"
    );
    assert_eq!(
        svc_a.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced
    );

    // Reverse transition: B removes file `notes` and creates directory `notes/b.md`.
    fs::remove_file(dir_b.join("notes")).unwrap();
    fs::create_dir_all(dir_b.join("notes")).unwrap();
    fs::write(dir_b.join("notes/b.md"), b"back to dir").unwrap();

    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(dir_a.join("notes").is_dir());
    assert_eq!(
        fs::read_to_string(dir_a.join("notes/b.md")).unwrap(),
        "back to dir"
    );
    assert_eq!(
        svc_a.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced
    );

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn long_filename_near_component_limit_converges_without_enametoolong() {
    let (_tmp, svc_a, svc_b, _online, dir_a, dir_b, sync_id) = setup_pair();

    // 230-byte valid filename: prepending a prefix + digest to the original name would exceed
    // the 255-byte filesystem component limit and fail with ENAMETOOLONG.
    let long_name = format!("{}.md", "a".repeat(227));
    assert_eq!(long_name.len(), 230);
    fs::write(dir_a.join(&long_name), b"long basename payload").unwrap();

    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();

    assert_eq!(
        fs::read_to_string(dir_b.join(&long_name)).unwrap(),
        "long basename payload"
    );
    assert_eq!(
        svc_b.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced
    );

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn row2599_removed_peer_stops_sync_without_removing_local_files() {
    let (tmp, a, b, online, dir_a, _, id) = setup_pair();
    a.reconcile_once_for_test(&id).await.unwrap();
    b.remove_sync(&id).unwrap();
    fs::write(dir_a.join("keep.txt"), b"mine").unwrap();
    a.reconcile_once_for_test(&id).await.unwrap();
    let stopped = a.get_sync_status(&id).unwrap();
    assert_eq!(stopped.state, FolderSyncState::Paused);
    assert_eq!(stopped.peers[0].state, FolderSyncState::Paused);
    assert_eq!(
        stopped.peers[0].error.as_deref(),
        Some("workstation stopped syncing this folder.")
    );
    // A watcher wake or a later outage must not start another request.
    online.store(false, Ordering::SeqCst);
    a.reconcile_once_for_test(&id).await.unwrap();
    assert_eq!(a.get_sync_status(&id).unwrap().peers, stopped.peers);
    let restored = super::state::load_records(&tmp.path().join("state-a"));
    assert_eq!(restored[0].summary().peers, stopped.peers);
    assert_eq!(fs::read(dir_a.join("keep.txt")).unwrap(), b"mine");
}

#[tokio::test(start_paused = true)]
async fn row2599_offline_peer_waits_for_reconnection() {
    let (_tmp, a, _b, online, _, _, id) = setup_pair();
    online.store(false, Ordering::SeqCst);
    tokio::task::yield_now().await;
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Offline
    );
    online.store(true, Ordering::SeqCst);
    tokio::time::advance(std::time::Duration::from_secs(8)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Offline
    );
    a.links_restored(Some(&["kernel-b".into()]));
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );
}

#[tokio::test(start_paused = true)]
async fn joining_worker_waits_for_the_creator_to_register_the_folder() {
    let (tmp, a, b, _, _, _, id) = setup_pair();
    let joined = super::state::load_records(&tmp.path().join("state-b"))
        .pop()
        .unwrap();
    let original = super::state::load_records(&tmp.path().join("state-a"))
        .pop()
        .unwrap();
    a.remove_sync(&id).unwrap();
    b.register_joined_sync(joined).unwrap();
    assert!(!b.accept_peer_request(&id, "wrong-kernel"));
    b.links_restored(None);
    tokio::task::yield_now().await;
    assert_eq!(
        b.get_sync_status(&id).unwrap().state,
        FolderSyncState::Syncing
    );
    a.register_sync(original, true).unwrap();
    assert!(b.accept_peer_request(&id, "kernel-a"));
    tokio::task::yield_now().await;
    assert_eq!(
        b.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );
}

#[tokio::test(start_paused = true)]
async fn row2599_transient_failure_recovers_without_a_link_event() {
    let (_tmp, a, _b, online, _, _, id) = setup_pair();
    online.store(false, Ordering::SeqCst);
    tokio::task::yield_now().await;
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Offline
    );
    online.store(true, Ordering::SeqCst);
    tokio::time::advance(std::time::Duration::from_secs(90)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );
}

#[tokio::test(start_paused = true)]
async fn row2599_absent_creator_does_not_strand_a_joining_worker() {
    let (tmp, a, b, _, _, _, id) = setup_pair();
    let joined = super::state::load_records(&tmp.path().join("state-b"))
        .pop()
        .unwrap();
    let original = super::state::load_records(&tmp.path().join("state-a"))
        .pop()
        .unwrap();
    a.remove_sync(&id).unwrap();
    b.register_joined_sync(joined).unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(180)).await;
    tokio::task::yield_now().await;
    let summary = b.get_sync_status(&id).unwrap();
    assert_eq!(summary.state, FolderSyncState::Paused);
    assert!(summary.peers[0].error.is_some());

    // A creator that was still registering other machines can now finish the join.
    a.register_sync(original, true).unwrap();
    assert!(b.accept_peer_request(&id, "kernel-a"));
    tokio::task::yield_now().await;
    assert_eq!(
        b.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );
}

#[tokio::test]
async fn row2965_peer_stop_notifies_other_machine_quickly_and_resume_reenrolls() {
    let (_tmp, a, b, _online, dir_a, dir_b, id) = setup_pair();
    a.reconcile_once_for_test(&id).await.unwrap();
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );

    // Stopping on machine B notifies machine A without waiting for a local file edit.
    b.remove_sync(&id).unwrap();

    let mut stopped = a.get_sync_status(&id).unwrap();
    for _ in 0..40 {
        if stopped.state == FolderSyncState::Paused
            && stopped.peers[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("stopped syncing"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        stopped = a.get_sync_status(&id).unwrap();
    }
    assert_eq!(stopped.state, FolderSyncState::Paused);
    assert_eq!(stopped.peers[0].state, FolderSyncState::Paused);
    assert_eq!(
        stopped.peers[0].error.as_deref(),
        Some("workstation stopped syncing this folder.")
    );

    // Syncing again re-enrolls machine B and copies new files.
    fs::write(dir_a.join("after-resume.txt"), b"synced again").unwrap();
    a.resume_sync(&id, "kernel-a").await.unwrap();
    a.reconcile_once_for_test(&id).await.unwrap();
    b.reconcile_once_for_test(&id).await.unwrap();

    assert_eq!(
        fs::read_to_string(dir_b.join("after-resume.txt")).unwrap(),
        "synced again"
    );
    assert_eq!(
        a.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );
    assert_eq!(
        b.get_sync_status(&id).unwrap().state,
        FolderSyncState::Synced
    );

    a.shutdown();
    b.shutdown();
}

#[derive(Clone)]
struct MeshNode {
    machine_name: String,
    machine: Machine,
    service: Arc<FolderSyncService>,
    online: Arc<AtomicBool>,
}

struct MeshPeerBridge {
    local_kernel_id: String,
    local_machine_name: String,
    local_machine: Machine,
    peers: BTreeMap<String, MeshNode>,
}

impl FolderSyncPeerBridge for MeshPeerBridge {
    fn local_machine_name(&self) -> String {
        self.local_machine_name.clone()
    }

    fn machine(&self) -> Machine {
        self.local_machine.clone()
    }

    fn send_peer_request(
        &self,
        kernel_id: &str,
        _machine_name: &str,
        request: RelayPeerRequest,
    ) -> PeerFuture {
        let sender_kernel_id = self.local_kernel_id.clone();
        let target = self.peers.get(kernel_id).cloned();
        Box::pin(async move {
            let Some(target) = target else {
                return Err(format!("unknown peer `{sender_kernel_id}`"));
            };
            if !target.online.load(Ordering::SeqCst) {
                return Err("peer disconnected".to_owned());
            }
            match request {
                RelayPeerRequest::GetFolderSyncManifest { sync_id } => {
                    if !target
                        .service
                        .accept_peer_request(&sync_id, &sender_kernel_id)
                    {
                        return Ok(RelayPeerResponse::FileRefused {
                            reason: format!("peer is not enrolled in synced folder `{sync_id}`"),
                        });
                    }
                    let Ok((machine_name, entries)) = target.service.manifest_for_peer(&sync_id)
                    else {
                        return Ok(RelayPeerResponse::FileRefused {
                            reason: format!("peer is not enrolled in synced folder `{sync_id}`"),
                        });
                    };
                    Ok(RelayPeerResponse::FolderSyncManifest {
                        sync_id,
                        machine_name,
                        entries,
                    })
                }
                RelayPeerRequest::FolderSyncNotify { sync_id } => {
                    target.service.notify_from_peer(&sync_id)?;
                    Ok(RelayPeerResponse::FolderSyncNotified)
                }
                RelayPeerRequest::JoinFolderSyncPeer {
                    sync_id,
                    name,
                    local_path,
                    peer_kernel_id: _,
                    peer_machine,
                    peer_path,
                    ignore_patterns,
                } => {
                    let record = FolderSyncRecord {
                        sync_id: sync_id.clone(),
                        name,
                        local_path,
                        paused: false,
                        ignore_patterns,
                        peers: vec![FolderSyncPeerRecord {
                            kernel_id: sender_kernel_id,
                            machine: peer_machine,
                            remote_path: peer_path,
                            state: FolderSyncState::Syncing,
                            last_synced_ms: None,
                            error: None,
                            baseline: BTreeMap::new(),
                        }],
                        entries: BTreeMap::new(),
                        next_clock: 0,
                        pending_files: 0,
                        last_synced_ms: None,
                    };
                    match target.service.register_joined_sync(record) {
                        Ok(summary) => Ok(RelayPeerResponse::FolderSyncPeerJoined {
                            sync_id,
                            machine_name: target.machine_name,
                            local_path: summary.path,
                        }),
                        Err(reason) => Ok(RelayPeerResponse::FileRefused { reason }),
                    }
                }
                other => Ok(serve(&target.machine, other)),
            }
        })
    }

    fn peer_files(&self, kernel_id: &str, machine_name: &str) -> Result<PeerFiles, String> {
        let target = self
            .peers
            .get(kernel_id)
            .cloned()
            .ok_or_else(|| format!("unknown peer `{kernel_id}`"))?;
        let link: PeerLink = Arc::new(move |request| {
            let target = target.clone();
            Box::pin(async move {
                if !target.online.load(Ordering::SeqCst) {
                    return Err(crate::error::DaemonError::RelayTransport {
                        operation: "folder sync test",
                        code: "offline".into(),
                        message: "peer offline".into(),
                        retryable: true,
                    });
                }
                Ok(serve(&target.machine, request))
            })
        });
        Ok(PeerFiles::new(machine_name, link))
    }
}

struct TrioFixture {
    _tmp: TempDir,
    a: Arc<FolderSyncService>,
    b: Arc<FolderSyncService>,
    c: Arc<FolderSyncService>,
    online_a: Arc<AtomicBool>,
    online_b: Arc<AtomicBool>,
    online_c: Arc<AtomicBool>,
    dir_a: std::path::PathBuf,
    dir_b: std::path::PathBuf,
    dir_c: std::path::PathBuf,
    id: String,
}

fn setup_trio() -> TrioFixture {
    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let dir_c = tmp.path().join("machine-c");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::create_dir_all(&dir_c).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard.clone());
    let machine_c = Machine::new(guard);

    let online_a = Arc::new(AtomicBool::new(true));
    let online_b = Arc::new(AtomicBool::new(true));
    let online_c = Arc::new(AtomicBool::new(true));

    let a = Arc::new(FolderSyncService::default());
    let b = Arc::new(FolderSyncService::default());
    let c = Arc::new(FolderSyncService::default());

    let node_a = MeshNode {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        service: Arc::clone(&a),
        online: Arc::clone(&online_a),
    };
    let node_b = MeshNode {
        machine_name: "workstation".into(),
        machine: machine_b.clone(),
        service: Arc::clone(&b),
        online: Arc::clone(&online_b),
    };
    let node_c = MeshNode {
        machine_name: "builder".into(),
        machine: machine_c.clone(),
        service: Arc::clone(&c),
        online: Arc::clone(&online_c),
    };

    a.attach(
        tmp.path().join("state-a"),
        Arc::new(MeshPeerBridge {
            local_kernel_id: "kernel-a".into(),
            local_machine_name: "laptop".into(),
            local_machine: machine_a,
            peers: BTreeMap::from([
                ("kernel-b".into(), node_b.clone()),
                ("kernel-c".into(), node_c.clone()),
            ]),
        }),
    );
    b.attach(
        tmp.path().join("state-b"),
        Arc::new(MeshPeerBridge {
            local_kernel_id: "kernel-b".into(),
            local_machine_name: "workstation".into(),
            local_machine: machine_b,
            peers: BTreeMap::from([("kernel-a".into(), node_a.clone())]),
        }),
    );
    c.attach(
        tmp.path().join("state-c"),
        Arc::new(MeshPeerBridge {
            local_kernel_id: "kernel-c".into(),
            local_machine_name: "builder".into(),
            local_machine: machine_c,
            peers: BTreeMap::from([("kernel-a".into(), node_a)]),
        }),
    );

    let id = "sync-trio-1".to_owned();
    let rec_a = FolderSyncRecord {
        sync_id: id.clone(),
        name: "Notes".into(),
        local_path: dir_a.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![
            FolderSyncPeerRecord {
                kernel_id: "kernel-b".into(),
                machine: "workstation".into(),
                remote_path: dir_b.to_string_lossy().into_owned(),
                state: FolderSyncState::Syncing,
                last_synced_ms: None,
                error: None,
                baseline: BTreeMap::new(),
            },
            FolderSyncPeerRecord {
                kernel_id: "kernel-c".into(),
                machine: "builder".into(),
                remote_path: dir_c.to_string_lossy().into_owned(),
                state: FolderSyncState::Syncing,
                last_synced_ms: None,
                error: None,
                baseline: BTreeMap::new(),
            },
        ],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    let rec_b = FolderSyncRecord {
        sync_id: id.clone(),
        name: "Notes".into(),
        local_path: dir_b.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-a".into(),
            machine: "laptop".into(),
            remote_path: dir_a.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    let rec_c = FolderSyncRecord {
        sync_id: id.clone(),
        name: "Notes".into(),
        local_path: dir_c.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-a".into(),
            machine: "laptop".into(),
            remote_path: dir_a.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    a.register_sync(rec_a, true).unwrap();
    b.register_sync(rec_b, true).unwrap();
    c.register_sync(rec_c, true).unwrap();

    TrioFixture {
        _tmp: tmp,
        a,
        b,
        c,
        online_a,
        online_b,
        online_c,
        dir_a,
        dir_b,
        dir_c,
        id,
    }
}

#[tokio::test]
async fn row2965_partial_resume_unpauses_and_reconciles_restored_peer_when_another_peer_fails() {
    let t = setup_trio();
    let _ = (&t.online_a, &t.online_b);
    t.a.reconcile_once_for_test(&t.id).await.unwrap();
    assert_eq!(
        t.a.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Synced
    );

    // Both B and C stop syncing so A pauses the whole group.
    t.b.remove_sync(&t.id).unwrap();
    t.c.remove_sync(&t.id).unwrap();
    t.a.reconcile_once_for_test(&t.id).await.unwrap();
    let paused = t.a.get_sync_status(&t.id).unwrap();
    assert!(paused.paused);
    assert_eq!(paused.state, FolderSyncState::Paused);

    // Take C offline, then resume on A: B re-enrolls while C fails.
    t.online_c.store(false, Ordering::SeqCst);
    fs::write(t.dir_b.join("from-b-while-c-offline.txt"), b"from B").unwrap();
    let err = t.a.resume_sync(&t.id, "kernel-a").await.unwrap_err();
    assert!(err.contains("builder"), "unexpected resume error: {err}");

    let partial = t.a.get_sync_status(&t.id).unwrap();
    assert!(
        !partial.paused,
        "partial resume must unpause the group so restored peers reconcile"
    );
    let peer_b = partial
        .peers
        .iter()
        .find(|p| p.machine == "workstation")
        .unwrap();
    let peer_c = partial
        .peers
        .iter()
        .find(|p| p.machine == "builder")
        .unwrap();
    assert_ne!(peer_b.state, FolderSyncState::Paused);
    assert!(peer_b.error.is_none());
    assert_eq!(peer_c.state, FolderSyncState::Paused);
    assert!(peer_c
        .error
        .as_deref()
        .is_some_and(|e| e.contains("builder")));

    // A's background worker (woken by resume_sync) must now pull B's local change even though C
    // is still offline, leaving B Synced and C Paused with its error.
    let mut after_pull = t.a.get_sync_status(&t.id).unwrap();
    for _ in 0..80 {
        let b_synced = after_pull
            .peers
            .iter()
            .find(|p| p.machine == "workstation")
            .is_some_and(|p| p.state == FolderSyncState::Synced);
        if b_synced && t.dir_a.join("from-b-while-c-offline.txt").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        after_pull = t.a.get_sync_status(&t.id).unwrap();
    }
    assert_eq!(
        fs::read_to_string(t.dir_a.join("from-b-while-c-offline.txt")).unwrap(),
        "from B"
    );
    assert_eq!(
        after_pull
            .peers
            .iter()
            .find(|p| p.machine == "workstation")
            .unwrap()
            .state,
        FolderSyncState::Synced
    );
    assert_eq!(
        after_pull
            .peers
            .iter()
            .find(|p| p.machine == "builder")
            .unwrap()
            .state,
        FolderSyncState::Paused
    );

    // Once C returns, a second resume restores C without disturbing B.
    t.online_c.store(true, Ordering::SeqCst);
    t.a.resume_sync(&t.id, "kernel-a").await.unwrap();
    let mut all_synced = t.a.get_sync_status(&t.id).unwrap();
    for _ in 0..80 {
        if all_synced.state == FolderSyncState::Synced
            && t.dir_c.join("from-b-while-c-offline.txt").exists()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        all_synced = t.a.get_sync_status(&t.id).unwrap();
    }
    assert_eq!(
        fs::read_to_string(t.dir_c.join("from-b-while-c-offline.txt")).unwrap(),
        "from B"
    );
    assert_eq!(all_synced.state, FolderSyncState::Synced);

    t.a.shutdown();
    t.b.shutdown();
    t.c.shutdown();
}

#[tokio::test]
async fn row2965_sequential_peer_resumes_preserve_previously_restored_participant() {
    let t = setup_trio();
    let _ = (&t.online_a, &t.online_b, &t.online_c);
    t.a.reconcile_once_for_test(&t.id).await.unwrap();
    assert_eq!(
        t.a.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Synced
    );

    // Creator A stops syncing; surviving participants B and C notice and pause.
    t.a.remove_sync(&t.id).unwrap();
    t.b.reconcile_once_for_test(&t.id).await.unwrap();
    t.c.reconcile_once_for_test(&t.id).await.unwrap();
    assert_eq!(
        t.b.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Paused
    );
    assert_eq!(
        t.c.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Paused
    );

    // B resumes first, then C resumes; C must NOT overwrite A's restored membership for B.
    t.b.resume_sync(&t.id, "kernel-b").await.unwrap();
    assert!(t.a.accept_peer_request(&t.id, "kernel-b"));

    t.c.resume_sync(&t.id, "kernel-c").await.unwrap();
    assert!(
        t.a.accept_peer_request(&t.id, "kernel-b"),
        "C resuming must preserve B's restored membership on A"
    );
    assert!(
        t.a.accept_peer_request(&t.id, "kernel-c"),
        "C must be enrolled on A after resuming"
    );

    fs::write(t.dir_b.join("from-b.txt"), b"b ok").unwrap();
    fs::write(t.dir_c.join("from-c.txt"), b"c ok").unwrap();
    t.b.reconcile_once_for_test(&t.id).await.unwrap();
    t.c.reconcile_once_for_test(&t.id).await.unwrap();
    t.a.reconcile_once_for_test(&t.id).await.unwrap();

    assert_eq!(
        fs::read_to_string(t.dir_a.join("from-b.txt")).unwrap(),
        "b ok"
    );
    assert_eq!(
        fs::read_to_string(t.dir_a.join("from-c.txt")).unwrap(),
        "c ok"
    );
    assert_eq!(
        t.b.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Synced
    );
    assert_eq!(
        t.c.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Synced
    );
    assert_eq!(
        t.a.get_sync_status(&t.id).unwrap().state,
        FolderSyncState::Synced
    );

    t.a.shutdown();
    t.b.shutdown();
    t.c.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2965_concurrent_reconciles_on_same_folder_do_not_race_staging() {
    use std::sync::atomic::AtomicUsize;

    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    // Keep the link offline until both peers are registered so a multi-threaded worker on A
    // cannot probe B before B enrolls and receive FileRefused -> Paused.
    let online = Arc::new(AtomicBool::new(false));

    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let active_reads = Arc::new(AtomicUsize::new(0));
    let pulls_seen = Arc::new(AtomicUsize::new(0));
    let saw_overlap = Arc::new(AtomicBool::new(false));
    let read_hook: ReadChunkHook = {
        let active_reads = Arc::clone(&active_reads);
        let pulls_seen = Arc::clone(&pulls_seen);
        let saw_overlap = Arc::clone(&saw_overlap);
        Arc::new(move |offset| {
            if offset == 0 {
                pulls_seen.fetch_add(1, Ordering::SeqCst);
                let prev = active_reads.fetch_add(1, Ordering::SeqCst);
                if prev > 0 {
                    saw_overlap.store(true, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
                active_reads.fetch_sub(1, Ordering::SeqCst);
            }
        })
    };

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(Some(read_hook)),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });

    svc_a.attach(state_a, bridge_a);
    svc_b.attach(state_b, bridge_b);

    let sync_id = "sync-row2965-concurrent".to_owned();
    let rec_a = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: dir_a.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-b".into(),
            machine: "workstation".into(),
            remote_path: dir_b.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    let rec_b = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: dir_b.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-a".into(),
            machine: "laptop".into(),
            remote_path: dir_a.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    svc_a.register_sync(rec_a, true).unwrap();
    svc_b.register_sync(rec_b, true).unwrap();
    online.store(true, Ordering::SeqCst);
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    // Write a new file on B and trigger two concurrent reconciles on A. With the hook already
    // installed from construction, every pull pass (including A's background worker if woken)
    // is observed and must never overlap another pull on the same folder.
    let payload = vec![b'x'; 16 * 1024];
    fs::write(dir_b.join("shared.txt"), &payload).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    let a1 = Arc::clone(&svc_a);
    let a2 = Arc::clone(&svc_a);
    let id1 = sync_id.clone();
    let id2 = sync_id.clone();
    let t1 = tokio::spawn(async move { a1.reconcile_once_for_test(&id1).await });
    let t2 = tokio::spawn(async move { a2.reconcile_once_for_test(&id2).await });
    let (r1, r2) = tokio::join!(t1, t2);
    r1.unwrap().unwrap();
    r2.unwrap().unwrap();

    assert!(
        pulls_seen.load(Ordering::SeqCst) >= 1,
        "expected at least one pull of shared.txt to execute"
    );

    assert!(
        !saw_overlap.load(Ordering::SeqCst),
        "concurrent reconciles on the same folder must be serialized and never overlap pulls"
    );
    assert_eq!(fs::read(dir_a.join("shared.txt")).unwrap(), payload);
    assert_eq!(
        svc_a.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced,
        "concurrent reconciles must not fail staging rename and mark the peer Offline"
    );

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row2965_slot_replacement_mid_write_waits_for_inflight_blocking_io() {
    use std::sync::atomic::AtomicUsize;

    struct ClearHook;
    impl Drop for ClearHook {
        fn drop(&mut self) {
            crate::agent_file_copy::set_land_blocking_hook_for_test(None);
        }
    }
    let _clear = ClearHook;

    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    let online = Arc::new(AtomicBool::new(false));

    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });

    svc_a.attach(state_a.clone(), bridge_a);
    svc_b.attach(state_b, bridge_b);

    let sync_id = "sync-row2965-abort-write".to_owned();
    let mk_rec_a = || FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: dir_a.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-b".into(),
            machine: "workstation".into(),
            remote_path: dir_b.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    let rec_b = FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: "Notes".into(),
        local_path: dir_b.to_string_lossy().into_owned(),
        paused: false,
        ignore_patterns: vec![],
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-a".into(),
            machine: "laptop".into(),
            remote_path: dir_a.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        entries: BTreeMap::new(),
        next_clock: 0,
        pending_files: 0,
        last_synced_ms: None,
    };
    svc_a.register_sync(mk_rec_a(), true).unwrap();
    svc_b.register_sync(rec_b, true).unwrap();
    online.store(true, Ordering::SeqCst);
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    let payload = vec![b'z'; 32 * 1024];
    fs::write(dir_b.join("midwrite.bin"), &payload).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    // Pause the first worker's spawn_blocking destination write right inside `land()`.
    let in_blocking = Arc::new(AtomicUsize::new(0));
    let saw_overlap = Arc::new(AtomicBool::new(false));
    let first_entered = Arc::new(tokio::sync::Notify::new());
    let release_first = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let hook_fired = Arc::new(AtomicBool::new(false));

    {
        let in_blocking = Arc::clone(&in_blocking);
        let saw_overlap = Arc::clone(&saw_overlap);
        let first_entered = Arc::clone(&first_entered);
        let release_first = Arc::clone(&release_first);
        let hook_fired = Arc::clone(&hook_fired);
        let dir_a_str = dir_a.to_string_lossy().into_owned();
        crate::agent_file_copy::set_land_blocking_hook_for_test(Some(Arc::new(move |dest| {
            if !dest.starts_with(&dir_a_str) {
                return;
            }
            let concurrent = in_blocking.fetch_add(1, Ordering::SeqCst);
            if concurrent > 0 {
                saw_overlap.store(true, Ordering::SeqCst);
            }
            if !hook_fired.swap(true, Ordering::SeqCst) {
                first_entered.notify_one();
                let (lock, cvar) = &*release_first;
                let mut released = lock.lock().expect("release lock");
                while !*released {
                    released = cvar.wait(released).expect("release wait");
                }
            }
            in_blocking.fetch_sub(1, Ordering::SeqCst);
        })));
    }

    // Wake A's worker to start pulling `midwrite.bin` and wait until its spawn_blocking write begins.
    svc_a.notify_from_peer(&sync_id).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), first_entered.notified())
        .await
        .expect("worker 1 must enter spawn_blocking destination write");

    // While worker 1 is mid-write in spawn_blocking, replace its slot via register_sync AND
    // also drive an immediate reconcile on the replacement slot. Neither may enter spawn_blocking
    // while worker 1's write is still running.
    svc_a.register_sync(mk_rec_a(), true).unwrap();
    let replacement_probe = {
        let svc_a = Arc::clone(&svc_a);
        let id = sync_id.clone();
        tokio::spawn(async move { svc_a.reconcile_once_for_test(&id).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !saw_overlap.load(Ordering::SeqCst),
        "replacement worker must not enter destination write while old worker's spawn_blocking write is still running"
    );

    // Release worker 1's blocked write and let replacement worker finish cleanly.
    {
        let (lock, cvar) = &*release_first;
        *lock.lock().expect("release lock") = true;
        cvar.notify_all();
    }
    replacement_probe.await.unwrap().unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert!(
        !saw_overlap.load(Ordering::SeqCst),
        "no overlapping blocking writes must occur across slot replacement"
    );
    assert_eq!(fs::read(dir_a.join("midwrite.bin")).unwrap(), payload);
    assert_eq!(
        svc_a.get_sync_status(&sync_id).unwrap().state,
        FolderSyncState::Synced
    );

    // Also verify remove_sync while mid-write does not resurrect the deleted state file on disk.
    let payload2 = vec![b'y'; 32 * 1024];
    fs::write(dir_b.join("after-remove.bin"), &payload2).unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    let entered2 = Arc::new(tokio::sync::Notify::new());
    let release2 = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let fired2 = Arc::new(AtomicBool::new(false));
    {
        let entered2 = Arc::clone(&entered2);
        let release2 = Arc::clone(&release2);
        let fired2 = Arc::clone(&fired2);
        let dir_a_str = dir_a.to_string_lossy().into_owned();
        crate::agent_file_copy::set_land_blocking_hook_for_test(Some(Arc::new(move |dest| {
            if !dest.starts_with(&dir_a_str) {
                return;
            }
            if !fired2.swap(true, Ordering::SeqCst) {
                entered2.notify_one();
                let (lock, cvar) = &*release2;
                let mut released = lock.lock().expect("release2 lock");
                while !*released {
                    released = cvar.wait(released).expect("release2 wait");
                }
            }
        })));
    }
    svc_a.notify_from_peer(&sync_id).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), entered2.notified())
        .await
        .expect("worker must enter second blocking write");
    svc_a.remove_sync(&sync_id).unwrap();
    {
        let (lock, cvar) = &*release2;
        *lock.lock().expect("release2 lock") = true;
        cvar.notify_all();
    }
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    assert!(
        super::state::load_records(&state_a).is_empty(),
        "cooperatively stopped worker after remove_sync must not resurrect deleted sync record"
    );

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn row2965_pause_mid_reconcile_does_not_mark_peer_synced_or_clear_pending() {
    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    let online = Arc::new(AtomicBool::new(false));
    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    svc_a.attach(
        state_a.clone(),
        Arc::clone(&bridge_a) as Arc<dyn FolderSyncPeerBridge>,
    );
    svc_b.attach(state_b, bridge_b);

    let sync_id = "sync-row2965-pause-mid".to_owned();
    let mk_rec =
        |local: &std::path::Path, peer_id: &str, peer_name: &str, remote: &std::path::Path| {
            FolderSyncRecord {
                sync_id: sync_id.clone(),
                name: "Docs".into(),
                local_path: local.to_string_lossy().into_owned(),
                paused: false,
                ignore_patterns: vec![],
                peers: vec![FolderSyncPeerRecord {
                    kernel_id: peer_id.into(),
                    machine: peer_name.into(),
                    remote_path: remote.to_string_lossy().into_owned(),
                    state: FolderSyncState::Syncing,
                    last_synced_ms: None,
                    error: None,
                    baseline: BTreeMap::new(),
                }],
                entries: BTreeMap::new(),
                next_clock: 0,
                pending_files: 0,
                last_synced_ms: None,
            }
        };
    svc_a
        .register_sync(mk_rec(&dir_a, "kernel-b", "workstation", &dir_b), true)
        .unwrap();
    svc_b
        .register_sync(mk_rec(&dir_b, "kernel-a", "laptop", &dir_a), true)
        .unwrap();
    online.store(true, Ordering::SeqCst);
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    // Write two files on B; pause A as soon as A begins reading the first file.
    fs::write(dir_b.join("a.txt"), b"first file").unwrap();
    fs::write(dir_b.join("b.txt"), b"second file").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    let paused_once = Arc::new(AtomicBool::new(false));
    {
        let svc_a_hook = Arc::clone(&svc_a);
        let id_hook = sync_id.clone();
        let paused_once = Arc::clone(&paused_once);
        *bridge_a.on_read_chunk.lock().expect("hook") = Some(Arc::new(move |_| {
            if !paused_once.swap(true, Ordering::SeqCst) {
                let _ = svc_a_hook.set_paused(&id_hook, true);
            }
        }));
    }

    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    *bridge_a.on_read_chunk.lock().expect("hook") = None;
    assert!(
        !dir_a.join("b.txt").exists(),
        "second file must not be pulled after pausing mid-reconcile"
    );

    let persisted = super::state::load_records(&state_a);
    assert_eq!(persisted.len(), 1);
    assert!(
        persisted[0].pending_files > 0,
        "pausing mid-reconcile must preserve remaining pending_files, got {}",
        persisted[0].pending_files
    );
    assert_ne!(
        persisted[0].peers[0].state,
        FolderSyncState::Synced,
        "pausing mid-reconcile must never persist peer state as Synced"
    );

    // Resuming while the peer has not finished reconciling must show Syncing, never Synced!
    online.store(false, Ordering::SeqCst);
    let resumed = svc_a.set_paused(&sync_id, false).unwrap();
    assert_eq!(
        resumed.state,
        FolderSyncState::Syncing,
        "resuming after mid-reconcile pause must not claim Synced while remaining files are unpulled"
    );
    assert_eq!(resumed.peers[0].state, FolderSyncState::Syncing);

    // Once back online and reconciled, b.txt arrives and state truthfully becomes Synced.
    online.store(true, Ordering::SeqCst);
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir_a.join("b.txt")).unwrap(),
        "second file"
    );
    let done = svc_a.get_sync_status(&sync_id).unwrap();
    assert_eq!(done.state, FolderSyncState::Synced);
    assert_eq!(done.pending_files, 0);

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn row2965_local_change_during_pull_does_not_mark_synced_before_rescan() {
    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    let online = Arc::new(AtomicBool::new(false));
    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    svc_a.attach(
        state_a.clone(),
        Arc::clone(&bridge_a) as Arc<dyn FolderSyncPeerBridge>,
    );
    svc_b.attach(state_b, bridge_b);

    let sync_id = "sync-row2965-rescan-pending".to_owned();
    let mk_rec =
        |local: &std::path::Path, peer_id: &str, peer_name: &str, remote: &std::path::Path| {
            FolderSyncRecord {
                sync_id: sync_id.clone(),
                name: "Docs".into(),
                local_path: local.to_string_lossy().into_owned(),
                paused: false,
                ignore_patterns: vec![],
                peers: vec![FolderSyncPeerRecord {
                    kernel_id: peer_id.into(),
                    machine: peer_name.into(),
                    remote_path: remote.to_string_lossy().into_owned(),
                    state: FolderSyncState::Syncing,
                    last_synced_ms: None,
                    error: None,
                    baseline: BTreeMap::new(),
                }],
                entries: BTreeMap::new(),
                next_clock: 0,
                pending_files: 0,
                last_synced_ms: None,
            }
        };
    svc_a
        .register_sync(mk_rec(&dir_a, "kernel-b", "workstation", &dir_b), true)
        .unwrap();
    svc_b
        .register_sync(mk_rec(&dir_b, "kernel-a", "laptop", &dir_a), true)
        .unwrap();
    online.store(true, Ordering::SeqCst);
    fs::write(dir_a.join("doc.txt"), b"v1").unwrap();
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();
    assert_eq!(fs::read_to_string(dir_b.join("doc.txt")).unwrap(), "v1");

    // B updates doc.txt; while A is pulling it, A edits doc.txt locally so pull sees DestinationChangedInFlight.
    fs::write(dir_b.join("doc.txt"), b"v2-remote").unwrap();
    svc_b.reconcile_once_for_test(&sync_id).await.unwrap();

    let edited_once = Arc::new(AtomicBool::new(false));
    {
        let dir_a_hook = dir_a.clone();
        let edited_once = Arc::clone(&edited_once);
        *bridge_a.on_read_chunk.lock().expect("hook") = Some(Arc::new(move |_| {
            if !edited_once.swap(true, Ordering::SeqCst) {
                fs::write(dir_a_hook.join("doc.txt"), b"v2-local-concurrent").unwrap();
            }
        }));
    }

    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    *bridge_a.on_read_chunk.lock().expect("hook") = None;

    // Before any follow-up rescan completes, neither live status nor persisted state may say Synced.
    let status = svc_a.get_sync_status(&sync_id).unwrap();
    assert_eq!(
        status.state,
        FolderSyncState::Syncing,
        "skipped pull due to concurrent local edit must stay Syncing until rescan completes"
    );
    assert!(
        status.pending_files > 0,
        "pending_files must remain > 0 until rescan completes"
    );
    let persisted = super::state::load_records(&state_a);
    assert_eq!(persisted[0].peers[0].state, FolderSyncState::Syncing);
    assert!(persisted[0].pending_files > 0);

    // Follow-up rescan resolves the concurrent edit cleanly (keeping both copies via conflict resolution).
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    let after_rescan = svc_a.get_sync_status(&sync_id).unwrap();
    assert_ne!(after_rescan.state, FolderSyncState::Offline);
    assert_eq!(after_rescan.pending_files, 0);

    svc_a.shutdown();
    svc_b.shutdown();
}

#[tokio::test]
async fn row2965_remove_and_replace_during_refresh_local_slot_never_resurrect_or_clobber() {
    let tmp = TempDir::new().expect("tempdir");
    let dir_a = tmp.path().join("machine-a");
    let dir_b = tmp.path().join("machine-b");
    let state_a = tmp.path().join("state-a");
    let state_b = tmp.path().join("state-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::write(dir_a.join("note.txt"), b"v1").unwrap();

    let guard = StateGuard::default();
    let machine_a = Machine::new(guard.clone());
    let machine_b = Machine::new(guard);
    let online = Arc::new(AtomicBool::new(false));
    let svc_a = Arc::new(FolderSyncService::default());
    let svc_b = Arc::new(FolderSyncService::default());

    let bridge_a = Arc::new(InMemoryPeerBridge {
        machine_name: "laptop".into(),
        machine: machine_a.clone(),
        peer_service: Arc::clone(&svc_b),
        peer_machine: machine_b.clone(),
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    let bridge_b = Arc::new(InMemoryPeerBridge {
        machine_name: "workstation".into(),
        machine: machine_b,
        peer_service: Arc::clone(&svc_a),
        peer_machine: machine_a,
        online: Arc::clone(&online),
        on_read_chunk: std::sync::Mutex::new(None),
    });
    svc_a.attach(
        state_a.clone(),
        Arc::clone(&bridge_a) as Arc<dyn FolderSyncPeerBridge>,
    );
    svc_b.attach(state_b, bridge_b);

    let sync_id = "sync-row2965-persist-race".to_owned();
    let mk_rec = |name: &str| FolderSyncRecord {
        sync_id: sync_id.clone(),
        name: name.into(),
        local_path: dir_a.to_string_lossy().into_owned(),
        peers: vec![FolderSyncPeerRecord {
            kernel_id: "kernel-b".into(),
            machine: "workstation".into(),
            remote_path: dir_b.to_string_lossy().into_owned(),
            state: FolderSyncState::Syncing,
            last_synced_ms: None,
            error: None,
            baseline: BTreeMap::new(),
        }],
        ignore_patterns: Vec::new(),
        paused: true,
        last_synced_ms: None,
        pending_files: 0,
        entries: BTreeMap::new(),
        next_clock: 0,
    };

    // Part 1: remove_sync runs after scan_disk and before persist inside refresh_local_slot;
    // the exiting slot must never resurrect `<sync_id>.json` on disk.
    svc_a.register_sync(mk_rec("v1"), false).unwrap();
    assert_eq!(super::state::load_records(&state_a).len(), 1);
    fs::write(dir_a.join("note.txt"), b"v2-triggers-persist").unwrap();

    let fired_remove = Arc::new(AtomicBool::new(false));
    {
        let svc_hook = Arc::clone(&svc_a);
        let target_id = sync_id.clone();
        let fired = Arc::clone(&fired_remove);
        super::worker::set_refresh_scan_hook_for_test(Some(Arc::new(move |id| {
            if id == target_id && !fired.swap(true, Ordering::SeqCst) {
                svc_hook.remove_sync(&target_id).unwrap();
            }
        })));
    }
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    super::worker::set_refresh_scan_hook_for_test(None);
    assert!(fired_remove.load(Ordering::SeqCst));
    assert!(
        super::state::load_records(&state_a).is_empty(),
        "refresh_local_slot on a removed slot must not resurrect deleted <sync_id>.json"
    );

    // Part 2: register_sync replaces the slot with `v2` after scan_disk and before persist
    // inside the old slot's refresh_local_slot; the old slot must not clobber `v2` with `v1`.
    svc_a.register_sync(mk_rec("v1"), false).unwrap();
    fs::write(dir_a.join("note.txt"), b"v3-triggers-persist").unwrap();

    let fired_replace = Arc::new(AtomicBool::new(false));
    {
        let svc_hook = Arc::clone(&svc_a);
        let target_id = sync_id.clone();
        let fired = Arc::clone(&fired_replace);
        let replacement = mk_rec("v2-replacement");
        super::worker::set_refresh_scan_hook_for_test(Some(Arc::new(move |id| {
            if id == target_id && !fired.swap(true, Ordering::SeqCst) {
                svc_hook.register_sync(replacement.clone(), false).unwrap();
            }
        })));
    }
    svc_a.reconcile_once_for_test(&sync_id).await.unwrap();
    super::worker::set_refresh_scan_hook_for_test(None);
    assert!(fired_replace.load(Ordering::SeqCst));
    let records = super::state::load_records(&state_a);
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].name, "v2-replacement",
        "stopped old slot must not overwrite replacement slot's persisted record"
    );

    svc_a.shutdown();
    svc_b.shutdown();
}
