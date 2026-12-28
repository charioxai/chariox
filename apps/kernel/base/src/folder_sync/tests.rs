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
