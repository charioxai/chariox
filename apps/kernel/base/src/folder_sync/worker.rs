// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Asynchronous folder-sync coordinator and per-folder reconciliation worker.
use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use sha2::{Digest, Sha256};
use tokio::sync::{watch, Notify};

use super::reconcile::{plan_reconcile, SyncAction};
use super::scan::{apply_local_scan, scan_disk, sha256_file, validate_rel_path, HashCache};
use super::state::{
    delete_record, load_records, now_ms, save_record, validate_sync_root, BaselineEntry,
    FolderSyncEntryRecord, FolderSyncRecord,
};
use super::FOLDER_SYNC_PEER_TIMEOUT;
use crate::agent_file_copy::{pull, CancelToken, Control, CopyOptions, CANCELED};
use crate::local::{FolderSyncState, FolderSyncSummary};
use crate::machine_files::{FileSource, Machine, PeerFiles};
use crate::transport::relay_peer::{FolderSyncManifestEntry, RelayPeerRequest, RelayPeerResponse};

#[cfg(test)]
type RefreshScanHook = Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
static REFRESH_SCAN_HOOK: std::sync::OnceLock<Mutex<Option<RefreshScanHook>>> =
    std::sync::OnceLock::new();

#[cfg(test)]
pub(super) fn set_refresh_scan_hook_for_test(hook: Option<RefreshScanHook>) {
    let cell = REFRESH_SCAN_HOOK.get_or_init(|| Mutex::new(None));
    *cell.lock().expect("refresh scan hook") = hook;
}

fn watch_debounce() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return Duration::from_millis(40);
    }
    Duration::from_millis(200)
}

fn pull_link_window() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return Duration::from_secs(2);
    }
    Duration::from_secs(15)
}

pub type PeerFuture = Pin<Box<dyn Future<Output = Result<RelayPeerResponse, String>> + Send>>;

/// Connects the generic `FolderSyncService` to the kernel's machine identity, `StateGuard`,
/// and encrypted same-owner `relay_peer` transport (or an in-memory harness in unit tests).
pub trait FolderSyncPeerBridge: Send + Sync {
    fn local_machine_name(&self) -> String;
    fn machine(&self) -> Machine;
    fn send_peer_request(
        &self,
        kernel_id: &str,
        machine_name: &str,
        request: RelayPeerRequest,
    ) -> PeerFuture;
    fn peer_files(&self, kernel_id: &str, machine_name: &str) -> Result<PeerFiles, String>;
    /// Signals live `kernel_resource_feed` watchers when synced-folder state changes.
    fn notify_change(&self) {}
}

struct SyncSlot {
    record: Mutex<FolderSyncRecord>,
    cached_hashes: Mutex<HashCache>,
    reconcile_lock: Arc<tokio::sync::Mutex<()>>,
    notify: Notify,
    creator_ready: Notify,
    stop: watch::Sender<bool>,
    cancel: CancelToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Default)]
pub struct FolderSyncService {
    state_dir: OnceLock<PathBuf>,
    bridge: Mutex<Option<Arc<dyn FolderSyncPeerBridge>>>,
    slots: Mutex<BTreeMap<String, Arc<SyncSlot>>>,
    /// Per-folder reconciliation locks keyed by canonical local root path so an in-flight
    /// blocking disk write finishes before a replacement or re-created sync on the same folder
    /// can begin reconciling.
    folder_locks: Mutex<BTreeMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>,
    /// Serializes `<sync_id>.json` writes and deletes so a cooperatively stopping worker can never
    /// resurrect a removed sync record or overwrite a replacement slot's record.
    persist_lock: Mutex<()>,
}

impl FolderSyncService {
    fn current_bridge(&self) -> Option<Arc<dyn FolderSyncPeerBridge>> {
        self.bridge.lock().ok().and_then(|guard| guard.clone())
    }

    /// Attaches the state directory and peer bridge, restoring every persisted synced folder and
    /// starting its background watcher/reconciler.
    pub fn attach(self: &Arc<Self>, state_dir: PathBuf, bridge: Arc<dyn FolderSyncPeerBridge>) {
        let _ = self.state_dir.set(state_dir.clone());
        if let Ok(mut guard) = self.bridge.lock() {
            if guard.is_none() {
                *guard = Some(bridge);
            }
        }
        let restored = load_records(&state_dir);
        for record in restored {
            self.spawn_worker(self.insert_slot(record, None), false);
        }
    }

    fn require_bridge(&self) -> Result<Arc<dyn FolderSyncPeerBridge>, String> {
        self.current_bridge()
            .ok_or_else(|| "folder sync service is not initialized yet".to_owned())
    }

    fn persist_slot(&self, slot: &Arc<SyncSlot>, record: &FolderSyncRecord) -> Result<(), String> {
        let persisted = {
            let _guard = self.persist_lock.lock().expect("folder sync persist lock");
            if *slot.stop.borrow() {
                false
            } else {
                if let Some(dir) = self.state_dir.get() {
                    save_record(dir, record)?;
                }
                true
            }
        };
        if persisted {
            if let Some(bridge) = self.current_bridge() {
                bridge.notify_change();
            }
        }
        Ok(())
    }

    fn folder_lock(&self, local_path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let key = fs::canonicalize(local_path).unwrap_or_else(|_| local_path.to_path_buf());
        let mut locks = self.folder_locks.lock().expect("folder locks");
        locks.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = locks.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn insert_slot(
        &self,
        record: FolderSyncRecord,
        reconcile_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    ) -> Arc<SyncSlot> {
        let (stop, cancel) = CancelToken::new();
        let reconcile_lock =
            reconcile_lock.unwrap_or_else(|| self.folder_lock(Path::new(&record.local_path)));
        let slot = Arc::new(SyncSlot {
            record: Mutex::new(record),
            cached_hashes: Mutex::new(HashCache::new()),
            reconcile_lock,
            notify: Notify::new(),
            creator_ready: Notify::new(),
            stop,
            cancel,
            task: Mutex::new(None),
        });
        let sync_id = slot.record.lock().expect("sync record").sync_id.clone();
        self.slots
            .lock()
            .expect("sync slots")
            .insert(sync_id, Arc::clone(&slot));
        slot
    }

    pub fn check_no_overlap(
        &self,
        canonical: &Path,
        ignore_sync_id: Option<&str>,
    ) -> Result<(), String> {
        let canonical_str = canonical.to_string_lossy();
        let slots = self.slots.lock().expect("sync slots");
        for existing in slots.values() {
            let rec = existing.record.lock().expect("sync record");
            if ignore_sync_id.is_some_and(|id| id == rec.sync_id) {
                continue;
            }
            let existing_path = Path::new(&rec.local_path);
            if canonical.starts_with(existing_path) || existing_path.starts_with(canonical) {
                return Err(format!(
                    "`{canonical_str}` overlaps with existing synced folder `{}` (`{}`)",
                    rec.name, rec.local_path
                ));
            }
        }
        Ok(())
    }

    pub fn accept_peer_request(&self, sync_id: &str, kernel_id: &str) -> bool {
        let Ok(slot) = self.get_slot(sync_id) else {
            return false;
        };
        let rec = slot.record.lock().expect("sync record");
        let Some(peer) = rec.peers.iter().find(|peer| peer.kernel_id == kernel_id) else {
            return false;
        };
        slot.creator_ready.notify_one();
        if peer.state == FolderSyncState::Offline {
            slot.notify.notify_one();
        }
        true
    }

    /// Registers a newly created or peer-joined synced folder, validates its root with `StateGuard`,
    /// performs an initial local scan, persists state outside the folder, and starts its worker.
    pub fn register_sync(
        self: &Arc<Self>,
        record: FolderSyncRecord,
        create_if_missing: bool,
    ) -> Result<FolderSyncSummary, String> {
        self.register(record, create_if_missing, false)
    }

    pub fn register_joined_sync(
        self: &Arc<Self>,
        mut record: FolderSyncRecord,
    ) -> Result<FolderSyncSummary, String> {
        let bridge = self.require_bridge()?;
        let machine = bridge.machine();
        let canonical = validate_sync_root(&record.local_path, machine.guard(), true)?;
        let canonical_str = canonical.to_string_lossy().into_owned();
        let existing = self
            .slots
            .lock()
            .expect("sync slots")
            .get(&record.sync_id)
            .cloned();
        if let Some(slot) = existing {
            let merged_summary = {
                let mut rec = slot.record.lock().expect("sync record");
                let preserves_other_peer = rec.local_path == canonical_str
                    && rec.peers.iter().any(|existing_peer| {
                        !record
                            .peers
                            .iter()
                            .any(|incoming| incoming.kernel_id == existing_peer.kernel_id)
                    });
                if !*slot.stop.borrow() && preserves_other_peer {
                    for incoming in std::mem::take(&mut record.peers) {
                        if let Some(peer) = rec
                            .peers
                            .iter_mut()
                            .find(|peer| peer.kernel_id == incoming.kernel_id)
                        {
                            peer.machine = incoming.machine;
                            peer.remote_path = incoming.remote_path;
                            peer.state = FolderSyncState::Syncing;
                            peer.error = None;
                            peer.baseline.clear();
                        } else {
                            rec.peers.push(incoming);
                        }
                    }
                    rec.paused = false;
                    self.persist_slot(&slot, &rec)?;
                    Some(rec.summary())
                } else {
                    None
                }
            };
            if let Some(summary) = merged_summary {
                slot.creator_ready.notify_one();
                slot.notify.notify_one();
                return Ok(summary);
            }
        }
        self.register(record, true, true)
    }

    fn register(
        self: &Arc<Self>,
        mut record: FolderSyncRecord,
        create_if_missing: bool,
        wait_for_creator: bool,
    ) -> Result<FolderSyncSummary, String> {
        let bridge = self.require_bridge()?;
        let machine = bridge.machine();
        let canonical = validate_sync_root(&record.local_path, machine.guard(), create_if_missing)?;
        let canonical_str = canonical.to_string_lossy().into_owned();

        // Prevent two sync groups from targeting overlapping folder trees on the same machine.
        self.check_no_overlap(&canonical, Some(&record.sync_id))?;

        record.local_path = canonical_str;
        let mut cached = HashCache::new();
        let disk = scan_disk(
            &canonical,
            machine.guard(),
            &record.ignore_patterns,
            &mut cached,
        )?;
        apply_local_scan(&mut record, &disk, &bridge.local_machine_name());

        let summary = record.summary();
        let sync_id = record.sync_id.clone();

        // Stop any replaced slot cooperatively BEFORE persisting the replacement record under
        // `persist_lock` so an exiting worker cannot overwrite `<sync_id>.json` with stale state
        // and any in-flight blocking disk write finishes before the replacement reconciles.
        let prev_lock = if let Some(prev) = self.slots.lock().expect("sync slots").remove(&sync_id)
        {
            let _ = prev.stop.send(true);
            let _ = prev.task.lock().expect("sync task").take();
            if Path::new(&prev.record.lock().expect("sync record").local_path) == canonical {
                Some(Arc::clone(&prev.reconcile_lock))
            } else {
                Some(self.folder_lock(&canonical))
            }
        } else {
            Some(self.folder_lock(&canonical))
        };

        {
            let _guard = self.persist_lock.lock().expect("folder sync persist lock");
            if let Some(dir) = self.state_dir.get() {
                save_record(dir, &record)?;
            }
        }
        if let Some(bridge) = self.current_bridge() {
            bridge.notify_change();
        }

        let slot = self.insert_slot(record, prev_lock);
        *slot.cached_hashes.lock().expect("cached hashes") = cached;
        self.spawn_worker(slot, wait_for_creator);
        Ok(summary)
    }

    /// Lists all synced folders on this machine, refreshing local conflict/file state first.
    pub fn list_syncs(&self) -> Vec<FolderSyncSummary> {
        let slots: Vec<Arc<SyncSlot>> = self
            .slots
            .lock()
            .expect("sync slots")
            .values()
            .cloned()
            .collect();
        let mut out = Vec::with_capacity(slots.len());
        for slot in slots {
            self.refresh_local_slot(&slot);
            out.push(slot.record.lock().expect("sync record").summary());
        }
        out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.sync_id.cmp(&b.sync_id)));
        out
    }

    pub fn get_sync_status(&self, sync_id: &str) -> Result<FolderSyncSummary, String> {
        let slot = self.get_slot(sync_id)?;
        self.refresh_local_slot(&slot);
        let summary = slot.record.lock().expect("sync record").summary();
        Ok(summary)
    }

    pub fn set_paused(&self, sync_id: &str, paused: bool) -> Result<FolderSyncSummary, String> {
        let slot = self.get_slot(sync_id)?;
        let summary = {
            let mut rec = slot.record.lock().expect("sync record");
            let was_paused = rec.paused;
            rec.paused = paused;
            if !paused {
                for peer in &mut rec.peers {
                    if peer.state == FolderSyncState::Paused
                        || (was_paused && peer.state == FolderSyncState::Synced)
                    {
                        peer.state = FolderSyncState::Syncing;
                        peer.error = None;
                    }
                }
            }
            self.persist_slot(&slot, &rec)?;
            rec.summary()
        };
        if !paused {
            slot.notify.notify_one();
        }
        Ok(summary)
    }

    /// Resumes a paused synced folder. Any peer that stopped syncing on its own side (marked
    /// `Paused` with an error) is re-enrolled via `JoinFolderSyncPeer` with a fresh baseline
    /// before syncing resumes.
    pub async fn resume_sync(
        &self,
        sync_id: &str,
        local_kernel_id: &str,
    ) -> Result<FolderSyncSummary, String> {
        let bridge = self.require_bridge()?;
        let slot = self.get_slot(sync_id)?;
        let (name, local_path, ignore_patterns, stopped_peers) = {
            let rec = slot.record.lock().expect("sync record");
            let stopped: Vec<(String, String, String)> = rec
                .peers
                .iter()
                .filter(|peer| peer.state == FolderSyncState::Paused && peer.error.is_some())
                .map(|peer| {
                    (
                        peer.kernel_id.clone(),
                        peer.machine.clone(),
                        peer.remote_path.clone(),
                    )
                })
                .collect();
            (
                rec.name.clone(),
                rec.local_path.clone(),
                rec.ignore_patterns.clone(),
                stopped,
            )
        };

        let local_machine = bridge.local_machine_name();
        let mut reenrolled: Vec<(String, String, String)> = Vec::with_capacity(stopped_peers.len());
        let mut failed_peers: Vec<(String, String)> = Vec::new();
        for (peer_kernel_id, peer_machine, remote_path) in stopped_peers {
            let reply = bridge
                .send_peer_request(
                    &peer_kernel_id,
                    &peer_machine,
                    RelayPeerRequest::JoinFolderSyncPeer {
                        sync_id: sync_id.to_owned(),
                        name: name.clone(),
                        local_path: remote_path,
                        peer_kernel_id: local_kernel_id.to_owned(),
                        peer_machine: local_machine.clone(),
                        peer_path: local_path.clone(),
                        ignore_patterns: ignore_patterns.clone(),
                    },
                )
                .await;
            match reply {
                Ok(RelayPeerResponse::FolderSyncPeerJoined {
                    machine_name,
                    local_path: joined_path,
                    ..
                }) => {
                    reenrolled.push((peer_kernel_id, machine_name, joined_path));
                }
                Ok(RelayPeerResponse::FileRefused { reason }) => {
                    failed_peers.push((
                        peer_kernel_id,
                        format!("`{peer_machine}` refused folder sync: {reason}"),
                    ));
                }
                Ok(_) => {
                    failed_peers.push((
                        peer_kernel_id,
                        format!(
                            "`{peer_machine}` answered with an unexpected folder sync response"
                        ),
                    ));
                }
                Err(err) => {
                    failed_peers.push((
                        peer_kernel_id,
                        format!("could not reach `{peer_machine}`: {err}"),
                    ));
                }
            }
        }

        if let Some((_, first_err)) = failed_peers.first().cloned() {
            let mut rec = slot.record.lock().expect("sync record");
            for (peer_kernel_id, machine_name, joined_path) in &reenrolled {
                if let Some(peer) = rec
                    .peers
                    .iter_mut()
                    .find(|peer| peer.kernel_id == *peer_kernel_id)
                {
                    peer.machine = machine_name.clone();
                    peer.remote_path = joined_path.clone();
                    peer.state = FolderSyncState::Syncing;
                    peer.error = None;
                    peer.baseline.clear();
                }
            }
            for (peer_kernel_id, peer_err) in &failed_peers {
                if let Some(peer) = rec
                    .peers
                    .iter_mut()
                    .find(|peer| peer.kernel_id == *peer_kernel_id)
                {
                    peer.state = FolderSyncState::Paused;
                    peer.error = Some(peer_err.clone());
                }
            }
            let any_active = rec
                .peers
                .iter()
                .any(|peer| peer.state != FolderSyncState::Paused);
            if any_active {
                // At least one peer is back online and syncing; unpause the group so the
                // worker reconciles restored peers while failed peers remain Paused with errors.
                rec.paused = false;
            }
            let _ = self.persist_slot(&slot, &rec);
            drop(rec);
            if any_active {
                slot.notify.notify_one();
            }
            return Err(first_err);
        }

        let summary = {
            let mut rec = slot.record.lock().expect("sync record");
            for (peer_kernel_id, machine_name, joined_path) in reenrolled {
                if let Some(peer) = rec
                    .peers
                    .iter_mut()
                    .find(|peer| peer.kernel_id == peer_kernel_id)
                {
                    peer.machine = machine_name;
                    peer.remote_path = joined_path;
                    peer.state = FolderSyncState::Syncing;
                    peer.error = None;
                    peer.baseline.clear();
                }
            }
            let was_paused = rec.paused;
            rec.paused = false;
            for peer in &mut rec.peers {
                if peer.state == FolderSyncState::Paused
                    || (was_paused && peer.state == FolderSyncState::Synced)
                {
                    peer.state = FolderSyncState::Syncing;
                    peer.error = None;
                }
            }
            self.persist_slot(&slot, &rec)?;
            rec.summary()
        };
        slot.notify.notify_one();
        Ok(summary)
    }

    /// Removes sync metadata and stops the watcher without ever deleting files in the folder.
    /// Wakes each peer best-effort so other machines notice within seconds instead of staying
    /// green `Synced` until their next local file edit.
    pub fn remove_sync(&self, sync_id: &str) -> Result<(), String> {
        let slot = self
            .slots
            .lock()
            .expect("sync slots")
            .remove(sync_id)
            .ok_or_else(|| format!("no synced folder `{sync_id}` on this machine"))?;
        let peers: Vec<(String, String)> = {
            let rec = slot.record.lock().expect("sync record");
            rec.peers
                .iter()
                .map(|peer| (peer.kernel_id.clone(), peer.machine.clone()))
                .collect()
        };
        // Stop cooperatively so any in-flight blocking disk write finishes before the per-folder
        // reconcile lock releases; serialize delete with `persist_lock` so an exiting worker can
        // never resurrect `<sync_id>.json`.
        let _ = slot.stop.send(true);
        let _ = slot.task.lock().expect("sync task").take();
        {
            let _guard = self.persist_lock.lock().expect("folder sync persist lock");
            if let Some(dir) = self.state_dir.get() {
                delete_record(dir, sync_id);
            }
        }
        if let Some(bridge) = self.current_bridge() {
            bridge.notify_change();
            if !peers.is_empty() {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let sid = sync_id.to_owned();
                    for (peer_kernel_id, peer_machine) in peers {
                        let bridge = Arc::clone(&bridge);
                        let sid = sid.clone();
                        handle.spawn(async move {
                            let _ = bridge
                                .send_peer_request(
                                    &peer_kernel_id,
                                    &peer_machine,
                                    RelayPeerRequest::FolderSyncNotify { sync_id: sid },
                                )
                                .await;
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Builds an up-to-date manifest of this machine's local folder to answer a peer's
    /// `GetFolderSyncManifest` request.
    pub fn manifest_for_peer(
        &self,
        sync_id: &str,
    ) -> Result<(String, Vec<FolderSyncManifestEntry>), String> {
        let bridge = self.require_bridge()?;
        let slot = self.get_slot(sync_id)?;
        self.refresh_local_slot(&slot);
        let rec = slot.record.lock().expect("sync record");
        let entries = rec
            .entries
            .values()
            .map(FolderSyncEntryRecord::to_manifest_entry)
            .collect();
        Ok((bridge.local_machine_name(), entries))
    }

    /// Our relay connection came back, or the inventory saw specific peers return.
    pub fn links_restored(&self, appeared: Option<&[String]>) {
        for slot in self.slots.lock().expect("sync slots").values() {
            let rec = slot.record.lock().expect("sync record");
            if !rec.paused
                && appeared.is_none_or(|ids| {
                    rec.peers.iter().any(|peer| {
                        peer.state != FolderSyncState::Paused && ids.contains(&peer.kernel_id)
                    })
                })
            {
                slot.notify.notify_one();
            }
        }
    }

    /// Wakes the sync worker immediately when a peer pushes `FolderSyncNotify`.
    pub fn notify_from_peer(&self, sync_id: &str) -> Result<(), String> {
        let slot = self.get_slot(sync_id)?;
        slot.notify.notify_one();
        Ok(())
    }

    /// Runs one synchronous local-scan + peer-reconcile cycle for deterministic drills/tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn reconcile_once_for_test(&self, sync_id: &str) -> Result<(), String> {
        let bridge = self.require_bridge()?;
        let slot = self.get_slot(sync_id)?;
        self.reconcile_slot(&slot, &bridge).await;
        Ok(())
    }

    pub fn shutdown(&self) {
        let slots: Vec<Arc<SyncSlot>> = self
            .slots
            .lock()
            .expect("sync slots")
            .values()
            .cloned()
            .collect();
        for slot in slots {
            let _ = slot.stop.send(true);
            if let Some(handle) = slot.task.lock().expect("sync task").take() {
                handle.abort();
            }
        }
        // Release the runtime bridge so the KernelRuntimeState -> FolderSyncService -> bridge
        // cycle breaks on shutdown and durable state ownership is released cleanly.
        if let Ok(mut guard) = self.bridge.lock() {
            *guard = None;
        }
    }

    fn get_slot(&self, sync_id: &str) -> Result<Arc<SyncSlot>, String> {
        self.slots
            .lock()
            .expect("sync slots")
            .get(sync_id)
            .cloned()
            .ok_or_else(|| format!("no synced folder `{sync_id}` on this machine"))
    }

    fn refresh_local_slot(&self, slot: &Arc<SyncSlot>) -> bool {
        let Ok(bridge) = self.require_bridge() else {
            return false;
        };
        let machine = bridge.machine();
        let (root_path, ignore_patterns) = {
            let rec = slot.record.lock().expect("sync record");
            (PathBuf::from(&rec.local_path), rec.ignore_patterns.clone())
        };
        let mut cached = slot.cached_hashes.lock().expect("cached hashes");
        let Ok(disk) = scan_disk(&root_path, machine.guard(), &ignore_patterns, &mut cached) else {
            return false;
        };
        drop(cached);
        #[cfg(test)]
        {
            let hook = REFRESH_SCAN_HOOK
                .get()
                .and_then(|cell| cell.lock().expect("refresh scan hook").clone());
            if let Some(hook) = hook {
                let sync_id = slot.record.lock().expect("sync record").sync_id.clone();
                hook(&sync_id);
            }
        }
        let mut rec = slot.record.lock().expect("sync record");
        let changed = apply_local_scan(&mut rec, &disk, &bridge.local_machine_name());
        if changed {
            let _ = self.persist_slot(slot, &rec);
        }
        changed
    }

    fn spawn_worker(self: &Arc<Self>, slot: Arc<SyncSlot>, wait_for_creator: bool) {
        let service = Arc::clone(self);
        let worker_slot = Arc::clone(&slot);
        let mut stop_rx = slot.stop.subscribe();
        let handle = tokio::spawn(async move {
            let Some(bridge) = service.current_bridge() else {
                return;
            };
            let local_root = PathBuf::from(
                worker_slot
                    .record
                    .lock()
                    .expect("sync record")
                    .local_path
                    .clone(),
            );
            let _watcher = start_folder_watcher(&local_root, Arc::clone(&worker_slot));

            // The creator registers after the join reply. Give it one peer timeout,
            // then check the folder even if the creator never makes a request.
            let mut late_creator = false;
            if wait_for_creator {
                tokio::select! {
                    _ = stop_rx.changed() => return,
                    _ = worker_slot.creator_ready.notified() => {}
                    _ = tokio::time::sleep(FOLDER_SYNC_PEER_TIMEOUT) => late_creator = true,
                }
            }
            service.reconcile_slot(&worker_slot, &bridge).await;

            let mut retry = FOLDER_SYNC_PEER_TIMEOUT;
            loop {
                let offline = {
                    let record = worker_slot.record.lock().expect("sync record");
                    !record.paused
                        && record
                            .peers
                            .iter()
                            .any(|peer| peer.state == FolderSyncState::Offline)
                };
                if !offline {
                    retry = FOLDER_SYNC_PEER_TIMEOUT;
                }
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = worker_slot.creator_ready.notified(), if late_creator => {
                        late_creator = false;
                        // A creator enrolling several machines may finish after our first probe.
                        let mut record = worker_slot.record.lock().expect("sync record");
                        if let [peer] = record.peers.as_mut_slice() {
                            if peer.state == FolderSyncState::Paused && peer.last_synced_ms.is_none() {
                                peer.state = FolderSyncState::Syncing;
                                peer.error = None;
                                record.paused = false;
                            }
                        }
                    }
                    // A timed-out RPC need not cause a reconnect event. Back off while
                    // the peer is away, but let a real link or file event wake us sooner.
                    _ = tokio::time::sleep(retry), if offline => {
                        retry = retry.saturating_mul(2).min(Duration::from_millis(
                            crate::runtime::machine_presence::RECONNECTING_WINDOW_MS,
                        ));
                    }
                    _ = worker_slot.notify.notified() => {
                        if !worker_slot.record.lock().expect("sync record").paused {
                            tokio::time::sleep(watch_debounce()).await;
                        }
                    }
                }

                if *stop_rx.borrow() {
                    break;
                }

                let paused = worker_slot.record.lock().expect("sync record").paused;
                if paused {
                    continue;
                }
                service.reconcile_slot(&worker_slot, &bridge).await;
            }
        });
        *slot.task.lock().expect("sync task") = Some(handle);
    }

    async fn reconcile_slot(&self, slot: &Arc<SyncSlot>, bridge: &Arc<dyn FolderSyncPeerBridge>) {
        // Serialize reconciliation per folder so concurrent passes never stage and rename the
        // same deterministic `.chariox-sync-stage-<digest>` path at once.
        let _reconcile_guard = slot.reconcile_lock.lock().await;
        if *slot.stop.borrow() {
            return;
        }
        let local_changed = self.refresh_local_slot(slot);
        if *slot.stop.borrow() {
            return;
        }
        let (sync_id, local_root, peers_snapshot, paused) = {
            let rec = slot.record.lock().expect("sync record");
            (
                rec.sync_id.clone(),
                PathBuf::from(&rec.local_path),
                rec.peers
                    .iter()
                    .filter(|p| p.state != FolderSyncState::Paused)
                    .map(|p| {
                        (
                            p.kernel_id.clone(),
                            p.machine.clone(),
                            p.remote_path.clone(),
                        )
                    })
                    .collect::<Vec<_>>(),
                rec.paused,
            )
        };
        if paused || *slot.stop.borrow() {
            return;
        }

        let local_machine = bridge.local_machine_name();
        let machine = bridge.machine();
        let mut stop_rx = slot.stop.subscribe();

        for (peer_kernel_id, peer_machine, remote_root) in peers_snapshot {
            if *slot.stop.borrow() {
                return;
            }
            let manifest_res = tokio::select! {
                biased;
                _ = stop_rx.wait_for(|&stopped| stopped) => return,
                res = bridge.send_peer_request(
                    &peer_kernel_id,
                    &peer_machine,
                    RelayPeerRequest::GetFolderSyncManifest {
                        sync_id: sync_id.clone(),
                    },
                ) => res,
            };
            if *slot.stop.borrow() {
                return;
            }

            let (remote_machine_name, remote_entries) = match manifest_res {
                Ok(RelayPeerResponse::FolderSyncManifest {
                    machine_name,
                    entries,
                    ..
                }) => (machine_name, entries),
                Ok(RelayPeerResponse::FileRefused { reason }) => {
                    self.peer_refused(slot, &peer_kernel_id, reason);
                    continue;
                }
                Ok(_) => {
                    self.mark_peer_offline(
                        slot,
                        &peer_kernel_id,
                        format!("{peer_machine} sent an unexpected sync response"),
                    );
                    continue;
                }
                Err(err) => {
                    self.mark_peer_offline(
                        slot,
                        &peer_kernel_id,
                        format!("{peer_machine} is offline ({err}); sync will resume when it reconnects"),
                    );
                    continue;
                }
            };

            let plan = {
                let rec = slot.record.lock().expect("sync record");
                let baseline = rec
                    .peers
                    .iter()
                    .find(|p| p.kernel_id == peer_kernel_id)
                    .map(|p| p.baseline.clone())
                    .unwrap_or_default();
                plan_reconcile(
                    &local_machine,
                    &remote_machine_name,
                    &rec.entries,
                    &remote_entries,
                    &baseline,
                )
            };

            let disk_actions = plan
                .actions
                .iter()
                .filter(|a| !matches!(a, SyncAction::ConvergeBaseline { .. }))
                .count() as u64;

            if disk_actions > 0 {
                let mut rec = slot.record.lock().expect("sync record");
                rec.pending_files = disk_actions;
                if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id) {
                    peer.state = FolderSyncState::Syncing;
                    peer.error = None;
                }
                drop(rec);
                bridge.notify_change();
            }

            let peer_files = if disk_actions > 0 {
                match bridge.peer_files(&peer_kernel_id, &remote_machine_name) {
                    Ok(pf) => Some(pf),
                    Err(err) => {
                        self.mark_peer_offline(slot, &peer_kernel_id, err);
                        continue;
                    }
                }
            } else {
                None
            };

            let mut peer_failed: Option<String> = None;
            let mut should_notify = local_changed || plan.notify_peer;
            let mut should_rescan = false;
            let mut rescan_pending: u64 = 0;
            let mut paused_mid_pass = false;
            let mut remaining = disk_actions;

            for action in plan.actions {
                if *slot.stop.borrow() {
                    return;
                }
                if slot.record.lock().expect("sync record").paused {
                    paused_mid_pass = true;
                    break;
                }
                match action {
                    SyncAction::ConvergeBaseline { rel_path, baseline } => {
                        let mut rec = slot.record.lock().expect("sync record");
                        if let Some(peer) =
                            rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id)
                        {
                            peer.baseline.insert(rel_path.clone(), baseline);
                        }
                        if let Some(entry) = rec.entries.get_mut(&rel_path) {
                            entry.renamed_from = None;
                        }
                    }
                    SyncAction::LocalRename {
                        from_rel,
                        to_rel,
                        remote,
                    } => {
                        let from_abs = local_root.join(&from_rel);
                        let to_abs = local_root.join(&to_rel);
                        let from_matches = remote.sha256.as_deref().is_some_and(|want| {
                            fs::symlink_metadata(&from_abs)
                                .map(|m| m.is_file() && !m.file_type().is_symlink())
                                .unwrap_or(false)
                                && sha256_file(&from_abs)
                                    .map(|got| got == want)
                                    .unwrap_or(false)
                        });
                        let to_absent = matches!(
                            fs::symlink_metadata(&to_abs),
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound
                        );
                        if !from_matches || !to_absent {
                            should_rescan = true;
                            rescan_pending = rescan_pending.saturating_add(1);
                            remaining = remaining.saturating_sub(1);
                            continue;
                        }
                        if let Some(parent) = to_abs.parent() {
                            if let Err(err) = fs::create_dir_all(parent) {
                                peer_failed = Some(format!("cannot create parent dir: {err}"));
                                break;
                            }
                        }
                        if let Err(err) = fs::rename(&from_abs, &to_abs) {
                            peer_failed =
                                Some(format!("rename `{from_rel}` -> `{to_rel}` failed: {err}"));
                            break;
                        }
                        prune_empty_parents(&local_root, from_abs.parent());
                        self.record_pulled_entry(slot, &peer_kernel_id, &to_rel, &remote);
                        self.record_deleted_entry(
                            slot,
                            &peer_kernel_id,
                            &from_rel,
                            remote.rev_clock,
                        );
                        remaining = remaining.saturating_sub(1);
                    }
                    SyncAction::PullFile {
                        rel_path,
                        expected_local_sha256,
                        remote,
                    } => {
                        let Some(pf) = peer_files.as_ref() else {
                            continue;
                        };
                        match pull_remote_file_checked(
                            pf,
                            &machine,
                            &PullSpec {
                                remote_root: &remote_root,
                                local_root: &local_root,
                                remote_rel: &rel_path,
                                local_rel: &rel_path,
                                expect_sha256: remote.sha256.as_deref(),
                            },
                            expected_local_sha256.as_deref(),
                            &slot.cancel,
                        )
                        .await
                        {
                            Ok(PullOutcome::Published) => {
                                self.record_pulled_entry(slot, &peer_kernel_id, &rel_path, &remote);
                            }
                            Ok(PullOutcome::DestinationChangedInFlight) => {
                                should_rescan = true;
                                rescan_pending = rescan_pending.saturating_add(1);
                                should_notify = true;
                            }
                            Err(_) if *slot.stop.borrow() => return,
                            Err(err) => {
                                peer_failed = Some(err);
                                break;
                            }
                        }
                        remaining = remaining.saturating_sub(1);
                    }
                    SyncAction::DeleteLocal {
                        rel_path,
                        expected_local_sha256,
                        remote,
                    } => {
                        let target = local_root.join(&rel_path);
                        let safe_to_delete = match fs::symlink_metadata(&target) {
                            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                                match (&expected_local_sha256, sha256_file(&target)) {
                                    (Some(expected), Ok(actual)) => actual == *expected,
                                    (None, _) => true,
                                    _ => false,
                                }
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
                            _ => false,
                        };
                        if safe_to_delete {
                            let _ = fs::remove_file(&target);
                            prune_empty_parents(&local_root, target.parent());
                            self.record_deleted_entry(
                                slot,
                                &peer_kernel_id,
                                &rel_path,
                                remote.rev_clock,
                            );
                        } else {
                            // Local file changed concurrently during reconcile -> re-scan next pass.
                            should_rescan = true;
                            rescan_pending = rescan_pending.saturating_add(1);
                            should_notify = true;
                        }
                        remaining = remaining.saturating_sub(1);
                    }
                    SyncAction::ConflictSaveLocalThenPull {
                        rel_path,
                        conflict_rel_path,
                        local,
                        remote,
                    } => {
                        let Some(pf) = peer_files.as_ref() else {
                            continue;
                        };
                        match pull_remote_file_stage(
                            pf,
                            &machine,
                            &PullSpec {
                                remote_root: &remote_root,
                                local_root: &local_root,
                                remote_rel: &rel_path,
                                local_rel: &rel_path,
                                expect_sha256: remote.sha256.as_deref(),
                            },
                            &slot.cancel,
                        )
                        .await
                        {
                            Ok(staged) => {
                                if *slot.stop.borrow() {
                                    let _ = fs::remove_file(&staged);
                                    return;
                                }
                                let target = local_root.join(&rel_path);
                                if destination_matches_planned(
                                    &target,
                                    local.sha256.as_deref(),
                                    remote.sha256.as_deref(),
                                ) {
                                    if let Err(err) = copy_local_to_conflict(
                                        &local_root,
                                        &rel_path,
                                        &conflict_rel_path,
                                        local.sha256.as_deref(),
                                    ) {
                                        let _ = fs::remove_file(&staged);
                                        peer_failed = Some(err);
                                        break;
                                    }
                                    self.record_local_conflict_copy(
                                        slot,
                                        &conflict_rel_path,
                                        &local,
                                    );
                                    if let Err(err) = fs::rename(&staged, &target) {
                                        let _ = fs::remove_file(&staged);
                                        peer_failed =
                                            Some(format!("cannot publish `{rel_path}`: {err}"));
                                        break;
                                    }
                                    self.record_pulled_entry(
                                        slot,
                                        &peer_kernel_id,
                                        &rel_path,
                                        &remote,
                                    );
                                    should_notify = true;
                                } else {
                                    let _ = fs::remove_file(&staged);
                                    should_rescan = true;
                                    rescan_pending = rescan_pending.saturating_add(1);
                                    should_notify = true;
                                }
                            }
                            Err(_) if *slot.stop.borrow() => return,
                            Err(err) => {
                                peer_failed = Some(err);
                                break;
                            }
                        }
                        remaining = remaining.saturating_sub(1);
                    }
                    SyncAction::ConflictPullRemoteAsCopy {
                        rel_path,
                        conflict_rel_path,
                        remote,
                        ..
                    } => {
                        let Some(pf) = peer_files.as_ref() else {
                            continue;
                        };
                        let conflict_abs = local_root.join(&conflict_rel_path);
                        let already_present = remote.sha256.as_deref().is_some_and(|want| {
                            sha256_file(&conflict_abs)
                                .map(|got| got == want)
                                .unwrap_or(false)
                        });
                        if !already_present {
                            match pull_remote_file_checked(
                                pf,
                                &machine,
                                &PullSpec {
                                    remote_root: &remote_root,
                                    local_root: &local_root,
                                    remote_rel: &rel_path,
                                    local_rel: &conflict_rel_path,
                                    expect_sha256: remote.sha256.as_deref(),
                                },
                                None,
                                &slot.cancel,
                            )
                            .await
                            {
                                Ok(PullOutcome::Published) => {}
                                Ok(PullOutcome::DestinationChangedInFlight) => {
                                    should_rescan = true;
                                    rescan_pending = rescan_pending.saturating_add(1);
                                    should_notify = true;
                                    remaining = remaining.saturating_sub(1);
                                    continue;
                                }
                                Err(_) if *slot.stop.borrow() => return,
                                Err(err) => {
                                    peer_failed = Some(err);
                                    break;
                                }
                            }
                        }
                        self.record_conflict_copy_from_remote(slot, &conflict_rel_path, &remote);
                        should_notify = true;
                        remaining = remaining.saturating_sub(1);
                    }
                }
                slot.record.lock().expect("sync record").pending_files = remaining;
            }

            if *slot.stop.borrow() {
                return;
            }
            if let Some(reason) = peer_failed {
                self.mark_peer_offline(slot, &peer_kernel_id, reason);
                continue;
            }

            let mut skip_notify_because_paused = false;
            let mut wake_for_unfinished = should_rescan;
            {
                let mut rec = slot.record.lock().expect("sync record");
                if paused_mid_pass || rec.paused {
                    // Never claim Synced or zero pending work when a pass was interrupted by pause.
                    let is_paused = rec.paused;
                    let pending = remaining.saturating_add(rescan_pending);
                    rec.pending_files = if pending > 0 { pending } else { 1 };
                    if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id)
                    {
                        peer.machine = remote_machine_name.clone();
                        peer.state = if is_paused {
                            FolderSyncState::Paused
                        } else {
                            FolderSyncState::Syncing
                        };
                        peer.error = None;
                    }
                    skip_notify_because_paused = is_paused;
                    if !is_paused {
                        wake_for_unfinished = true;
                    }
                    let _ = self.persist_slot(slot, &rec);
                } else if should_rescan {
                    // A local edit happened mid-pass; stay Syncing until the follow-up rescan completes.
                    rec.pending_files = rescan_pending.max(1);
                    if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id)
                    {
                        peer.machine = remote_machine_name.clone();
                        peer.state = FolderSyncState::Syncing;
                        peer.error = None;
                    }
                    let _ = self.persist_slot(slot, &rec);
                } else {
                    let ts = now_ms();
                    rec.pending_files = 0;
                    rec.last_synced_ms = Some(ts);
                    if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id)
                    {
                        peer.machine = remote_machine_name.clone();
                        peer.state = FolderSyncState::Synced;
                        peer.last_synced_ms = Some(ts);
                        peer.error = None;
                    }
                    let _ = self.persist_slot(slot, &rec);
                }
            }

            if should_notify && !skip_notify_because_paused {
                let notify_res = tokio::select! {
                    biased;
                    _ = stop_rx.wait_for(|&stopped| stopped) => return,
                    res = bridge.send_peer_request(
                        &peer_kernel_id,
                        &remote_machine_name,
                        RelayPeerRequest::FolderSyncNotify {
                            sync_id: sync_id.clone(),
                        },
                    ) => res,
                };
                if *slot.stop.borrow() {
                    return;
                }
                if let Ok(RelayPeerResponse::FileRefused { reason }) = notify_res {
                    self.peer_refused(slot, &peer_kernel_id, reason);
                }
            }
            if wake_for_unfinished {
                slot.notify.notify_one();
            }
        }
    }

    fn peer_refused(&self, slot: &Arc<SyncSlot>, peer_kernel_id: &str, reason: String) {
        let mut rec = slot.record.lock().expect("sync record");
        if reason != super::not_enrolled_reason(&rec.sync_id) {
            drop(rec);
            return self.mark_peer_offline(slot, peer_kernel_id, reason);
        }
        if let Some(peer) = rec
            .peers
            .iter_mut()
            .find(|peer| peer.kernel_id == peer_kernel_id)
        {
            let label = peer.machine.trim();
            let message = if label.is_empty() {
                "The other machine stopped syncing this folder.".to_owned()
            } else {
                format!("{label} stopped syncing this folder.")
            };
            peer.state = FolderSyncState::Paused;
            peer.error = Some(message);
        }
        if rec
            .peers
            .iter()
            .all(|peer| peer.state == FolderSyncState::Paused)
        {
            rec.paused = true;
            rec.pending_files = 0;
        }
        let _ = self.persist_slot(slot, &rec);
    }

    fn mark_peer_offline(&self, slot: &Arc<SyncSlot>, peer_kernel_id: &str, reason: String) {
        let mut rec = slot.record.lock().expect("sync record");
        rec.pending_files = 0;
        if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id) {
            peer.state = FolderSyncState::Offline;
            peer.error = Some(reason);
        }
        let _ = self.persist_slot(slot, &rec);
    }

    fn record_pulled_entry(
        &self,
        slot: &Arc<SyncSlot>,
        peer_kernel_id: &str,
        rel_path: &str,
        remote: &FolderSyncManifestEntry,
    ) {
        // The published bytes can be edited before we record the pull. Only
        // a scan can associate a digest with the local file's timestamps.
        slot.cached_hashes
            .lock()
            .expect("cached hashes")
            .remove(rel_path);
        let mut rec = slot.record.lock().expect("sync record");
        let prev_local_sha = rec
            .entries
            .get(rel_path)
            .filter(|e| !e.deleted)
            .and_then(|e| e.sha256.clone());
        let mut ancestors = Vec::new();
        for sha in &remote.ancestor_sha256s {
            super::state::push_ancestor_sha256(&mut ancestors, sha.clone());
        }
        if let Some(prev) = prev_local_sha {
            if remote.sha256.as_deref() != Some(prev.as_str()) {
                super::state::push_ancestor_sha256(&mut ancestors, prev);
            }
        }
        rec.next_clock = rec.next_clock.max(remote.rev_clock).saturating_add(1);
        rec.entries.insert(
            rel_path.to_owned(),
            FolderSyncEntryRecord {
                rel_path: rel_path.to_owned(),
                sha256: remote.sha256.clone(),
                size: remote.size,
                modified_ms: remote.modified_ms,
                deleted: false,
                rev_clock: remote.rev_clock,
                last_writer: remote.last_writer.clone(),
                renamed_from: None,
                deleted_sha256: None,
                ancestor_sha256s: ancestors,
            },
        );
        if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id) {
            peer.baseline.insert(
                rel_path.to_owned(),
                BaselineEntry {
                    sha256: remote.sha256.clone(),
                    deleted: false,
                    rev_clock: remote.rev_clock,
                },
            );
        }
    }

    fn record_deleted_entry(
        &self,
        slot: &Arc<SyncSlot>,
        peer_kernel_id: &str,
        rel_path: &str,
        rev_clock: u64,
    ) {
        slot.cached_hashes
            .lock()
            .expect("cached hashes")
            .remove(rel_path);
        let mut rec = slot.record.lock().expect("sync record");
        rec.next_clock = rec.next_clock.max(rev_clock).saturating_add(1);
        rec.entries.insert(
            rel_path.to_owned(),
            FolderSyncEntryRecord {
                rel_path: rel_path.to_owned(),
                sha256: None,
                size: 0,
                modified_ms: now_ms(),
                deleted: true,
                rev_clock,
                last_writer: String::new(),
                renamed_from: None,
                deleted_sha256: None,
                ancestor_sha256s: Vec::new(),
            },
        );
        if let Some(peer) = rec.peers.iter_mut().find(|p| p.kernel_id == peer_kernel_id) {
            peer.baseline.insert(
                rel_path.to_owned(),
                BaselineEntry {
                    sha256: None,
                    deleted: true,
                    rev_clock,
                },
            );
        }
    }

    fn record_local_conflict_copy(
        &self,
        slot: &Arc<SyncSlot>,
        conflict_rel_path: &str,
        local: &FolderSyncEntryRecord,
    ) {
        slot.cached_hashes
            .lock()
            .expect("cached hashes")
            .remove(conflict_rel_path);
        let mut rec = slot.record.lock().expect("sync record");
        rec.next_clock = rec.next_clock.saturating_add(1);
        let clock = rec.next_clock;
        rec.entries.insert(
            conflict_rel_path.to_owned(),
            FolderSyncEntryRecord {
                rel_path: conflict_rel_path.to_owned(),
                sha256: local.sha256.clone(),
                size: local.size,
                modified_ms: local.modified_ms,
                deleted: false,
                rev_clock: clock,
                last_writer: local.last_writer.clone(),
                renamed_from: None,
                deleted_sha256: None,
                ancestor_sha256s: Vec::new(),
            },
        );
    }

    fn record_conflict_copy_from_remote(
        &self,
        slot: &Arc<SyncSlot>,
        conflict_rel_path: &str,
        remote: &FolderSyncManifestEntry,
    ) {
        slot.cached_hashes
            .lock()
            .expect("cached hashes")
            .remove(conflict_rel_path);
        let mut rec = slot.record.lock().expect("sync record");
        rec.next_clock = rec.next_clock.saturating_add(1);
        let clock = rec.next_clock;
        rec.entries.insert(
            conflict_rel_path.to_owned(),
            FolderSyncEntryRecord {
                rel_path: conflict_rel_path.to_owned(),
                sha256: remote.sha256.clone(),
                size: remote.size,
                modified_ms: remote.modified_ms,
                deleted: false,
                rev_clock: clock,
                last_writer: remote.last_writer.clone(),
                renamed_from: None,
                deleted_sha256: None,
                ancestor_sha256s: Vec::new(),
            },
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PullOutcome {
    Published,
    DestinationChangedInFlight,
}

fn destination_matches_planned(
    target: &Path,
    expected_local_sha256: Option<&str>,
    incoming_sha256: Option<&str>,
) -> bool {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return false;
            }
            let Ok(actual) = sha256_file(target) else {
                return false;
            };
            if incoming_sha256.is_some_and(|want| actual == want) {
                return true;
            }
            expected_local_sha256.is_some_and(|want| actual == want)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => expected_local_sha256.is_none(),
        Err(_) => false,
    }
}

struct PullSpec<'a> {
    remote_root: &'a str,
    local_root: &'a Path,
    remote_rel: &'a str,
    local_rel: &'a str,
    expect_sha256: Option<&'a str>,
}

async fn pull_remote_file_stage(
    peer_files: &PeerFiles,
    machine: &Machine,
    spec: &PullSpec<'_>,
    cancel: &CancelToken,
) -> Result<PathBuf, String> {
    validate_rel_path(spec.remote_rel)?;
    validate_rel_path(spec.local_rel)?;
    let remote_abs = join_remote_path(spec.remote_root, spec.remote_rel);
    let local_abs = spec.local_root.join(spec.local_rel);
    if let Some(parent) = local_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create folder `{}`: {err}", parent.display()))?;
    }
    let mut hasher = Sha256::new();
    hasher.update(spec.local_rel.as_bytes());
    hasher.update(b"\0");
    hasher.update(spec.expect_sha256.unwrap_or("pending").as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    let staged_abs = local_abs.with_file_name(format!(
        "{}{}",
        super::scan::SYNC_STAGE_PREFIX,
        &digest[..32]
    ));
    let staged_str = staged_abs.to_string_lossy().into_owned();
    let options = CopyOptions {
        overwrite: true,
        expect_sha256: spec.expect_sha256.map(str::to_owned),
        control: Control {
            cancel: cancel.clone(),
            link_window: Some(pull_link_window()),
            resume: true,
            ..Control::default()
        },
    };
    let source = FileSource::Peer(peer_files.clone());
    pull(&source, &remote_abs, machine, &staged_str, &options).await?;
    if cancel.is_raised() {
        let _ = fs::remove_file(&staged_abs);
        return Err(CANCELED.to_owned());
    }
    Ok(staged_abs)
}

async fn pull_remote_file_checked(
    peer_files: &PeerFiles,
    machine: &Machine,
    spec: &PullSpec<'_>,
    expected_local_sha256: Option<&str>,
    cancel: &CancelToken,
) -> Result<PullOutcome, String> {
    let staged_abs = pull_remote_file_stage(peer_files, machine, spec, cancel).await?;
    if cancel.is_raised() {
        let _ = fs::remove_file(&staged_abs);
        return Err(CANCELED.to_owned());
    }
    let local_abs = spec.local_root.join(spec.local_rel);
    if !destination_matches_planned(&local_abs, expected_local_sha256, spec.expect_sha256) {
        let _ = fs::remove_file(&staged_abs);
        return Ok(PullOutcome::DestinationChangedInFlight);
    }
    if let Err(err) = fs::rename(&staged_abs, &local_abs) {
        let _ = fs::remove_file(&staged_abs);
        return Err(format!("cannot publish `{}`: {err}", spec.local_rel));
    }
    Ok(PullOutcome::Published)
}

fn copy_local_to_conflict(
    local_root: &Path,
    src_rel: &str,
    conflict_rel: &str,
    expected_sha: Option<&str>,
) -> Result<(), String> {
    let src = local_root.join(src_rel);
    let dst = local_root.join(conflict_rel);
    if let Some(want) = expected_sha {
        if sha256_file(&dst).map(|got| got == want).unwrap_or(false) {
            return Ok(());
        }
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create conflict parent dir: {err}"))?;
    }
    let tmp = dst.with_file_name(format!(
        ".chariox-copy-conflict-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::copy(&src, &tmp).map_err(|err| format!("cannot save conflict copy: {err}"))?;
    fs::rename(&tmp, &dst).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("cannot publish conflict copy: {err}")
    })
}

fn join_remote_path(root: &str, rel: &str) -> String {
    let trimmed = root.trim_end_matches('/');
    if trimmed.is_empty() {
        format!("/{rel}")
    } else {
        format!("{trimmed}/{rel}")
    }
}

fn prune_empty_parents(root: &Path, mut current: Option<&Path>) {
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn start_folder_watcher(root: &Path, slot: Arc<SyncSlot>) -> Option<RecommendedWatcher> {
    let watch_slot = Arc::clone(&slot);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let relevant = match event {
            Ok(ev) if matches!(ev.kind, EventKind::Access(_)) => false,
            Ok(ev) => {
                ev.need_rescan()
                    || ev.paths.iter().any(|p| {
                        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
                        !name.starts_with(".chariox-copy-")
                            && !name.starts_with(super::scan::SYNC_STAGE_PREFIX)
                            && !name.ends_with(".chariox-partial")
                    })
            }
            Err(_) => true,
        };
        if relevant {
            watch_slot.notify.notify_one();
        }
    })
    .ok()?;
    let _ = watcher.watch(root, RecursiveMode::Recursive);
    Some(watcher)
}
