//! A disk running out of room (OF-39): idle temp folders are trimmed, and
//! harder while a volume is below its floor. The kernel deletes nothing but its
//! own scratch, decides nothing about content and sends no agent a prompt about
//! disk space: what fills a disk is often outside every agent.
use super::*;
use crate::durable_state::messages::forget::LeftWords;
use crate::durable_state::storage_maintenance::StorageFingerprint;
use crate::runtime::process_resources;
use std::collections::BTreeMap;
use std::time::Instant;

pub const CHECK_EVERY: Duration = Duration::from_secs(60);
pub const PRESSURE_CHECK_EVERY: Duration = Duration::from_secs(10);
// Age-based retention advances even when no file has changed.
pub const IDLE_RECHECK: Duration = Duration::from_secs(15 * 60);
pub const TRIM_EVERY: Duration = Duration::from_secs(60);
pub const STORAGE_COMPACT_EVERY: Duration = Duration::from_secs(60);
/// Under pressure an item nothing wrote for this long goes, however long the
/// usual window is.
pub const PRESSURE_IDLE: Duration = Duration::from_secs(60);
/// A volume that stays below its floor is logged at most this often.
pub const LOG_EVERY: Duration = Duration::from_secs(60);
/// Row 1935: the one rewrite of the state file gives way to a write that arrives while SQLite
/// builds the copy, in this many passes, and then goes through; a failed one is tried again
/// after the pause.
pub const REWRITES_THAT_GIVE_WAY: u32 = 30;
pub const REWRITE_AFTER_FAILURE: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
pub struct Pace {
    pub trimmed: Option<Instant>,
    pub last_idle: Option<(Instant, StorageFingerprint)>,
    pub storage_compacted: Option<Instant>,
    pub storage_pressure_active: bool,
    pub storage_had_progress: bool,
    pub logged: Option<Instant>,
    pub left_words_gone: bool,
    pub left_words_tries: u32,
    pub left_words_failed: Option<Instant>,
}

pub struct StorageMaintenanceRun {
    pub reclaimed_bytes: u64,
    pub had_progress: bool,
    pub idle: Option<StorageFingerprint>,
}

pub struct DiskScanOutcome {
    pub unhelped_short: Vec<ShortVolume>,
    pub pressure_active: bool,
    pub storage: Option<StorageMaintenanceRun>,
}

/// A volume below its floor: free bytes against the floor.
pub struct ShortVolume {
    pub free: u64,
    pub floor: u64,
}

/// A blocking syscall already in progress may finish after shutdown; it must
/// not begin another scan or trim once the owning maintenance task is gone.
pub struct ScanCancellation(pub Arc<std::sync::atomic::AtomicBool>);

impl Drop for ScanCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub fn due(slot: &mut Option<Instant>, every: Duration) -> bool {
    if slot.is_some_and(|at| at.elapsed() < every) {
        return false;
    }
    *slot = Some(Instant::now());
    true
}

impl KernelRuntimeState {
    pub fn disk_volume_floor(&self) -> fn(&std::path::Path) -> Option<(u64, u64, u64)> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = self.disk_volume_probe {
            return probe;
        }
        process_resources::volume_floor
    }

    /// One pass at a time, paced from completion rather than its start. A slow
    /// scan never accumulates more work.
    pub async fn run_disk_maintenance(&self) {
        let mut pace = Pace::default();
        loop {
            self.tend_disk(&mut pace).await;
            self.remove_left_words(&mut pace).await;
            self.continue_orphaned_conversation_purge().await;
            let wait = if pace.storage_pressure_active
                || self
                    .owned
                    .operational_history_store
                    .has_pending_orphaned_purge()
            {
                PRESSURE_CHECK_EVERY
            } else {
                CHECK_EVERY
            };
            tokio::time::sleep(wait).await;
        }
    }

    pub async fn tend_disk(&self, pace: &mut Pace) {
        let trim = due(&mut pace.trimmed, TRIM_EVERY);
        let compact_storage = due(&mut pace.storage_compacted, STORAGE_COMPACT_EVERY);
        let allow_pressure_storage =
            compact_storage || !pace.storage_pressure_active || pace.storage_had_progress;
        let last_idle = pace
            .last_idle
            .filter(|(at, _)| !pace.storage_pressure_active && at.elapsed() < IDLE_RECHECK);
        let state = self.clone();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _cancel_scan = ScanCancellation(cancelled.clone());
        // All filesystem work shares one awaited blocking job. In particular,
        // periodic trims cannot overlap the pressure scan or another pass.
        let scan = tokio::task::spawn_blocking(move || {
            if cancelled.load(Ordering::Acquire) {
                return DiskScanOutcome {
                    unhelped_short: Vec::new(),
                    pressure_active: false,
                    storage: None,
                };
            }
            let mut freed = 0;
            let mut storage = None;
            if trim {
                freed += Self::trim_temp(agent_temp_idle()).bytes;
            }
            if compact_storage
                && !cancelled.load(Ordering::Acquire)
                && !last_idle.is_some_and(|(_, previous)| {
                    state.owned.durable_state_store.storage_file_fingerprint() == Some(previous)
                })
            {
                let run = state.maintain_durable_storage();
                freed += run.reclaimed_bytes;
                storage = Some(run);
            }
            let volume_floor = state.disk_volume_floor();
            let short = state.volumes_below_floor(|path| {
                (!cancelled.load(Ordering::Acquire))
                    .then(|| volume_floor(path))
                    .flatten()
            });
            if cancelled.load(Ordering::Acquire) || short.is_empty() {
                return DiskScanOutcome {
                    unhelped_short: Vec::new(),
                    pressure_active: false,
                    storage,
                };
            }
            freed += Self::trim_temp(PRESSURE_IDLE).bytes;
            if storage.is_none() && allow_pressure_storage && !cancelled.load(Ordering::Acquire) {
                let run = state.maintain_durable_storage();
                freed += run.reclaimed_bytes;
                storage = Some(run);
            }
            DiskScanOutcome {
                unhelped_short: if freed > 0 { Vec::new() } else { short },
                pressure_active: true,
                storage,
            }
        })
        .await;
        match scan {
            Ok(outcome) => {
                pace.storage_pressure_active = outcome.pressure_active;
                if let Some(run) = outcome.storage {
                    pace.storage_compacted = Some(Instant::now());
                    pace.storage_had_progress = run.had_progress;
                    pace.last_idle = run.idle.map(|files| (Instant::now(), files));
                }
                if !outcome.unhelped_short.is_empty() && due(&mut pace.logged, LOG_EVERY) {
                    for volume in outcome.unhelped_short {
                        // The kernel asks no agent about disk space; this is the
                        // only trace of a volume the trim could not help.
                        tracing::warn!(
                            free_bytes = volume.free,
                            floor_bytes = volume.floor,
                            "a volume is below its free-space floor and trimming idle scratch freed nothing"
                        );
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, "disk maintenance scan failed; retrying next pass")
            }
        }
    }

    /// Row 1935: what an older version left of deleted texts goes with one rewrite of the state
    /// file. It runs here, long after the kernel is ready, and gives way to other writes.
    pub async fn remove_left_words(&self, pace: &mut Pace) {
        let resting = pace
            .left_words_failed
            .is_some_and(|at| at.elapsed() < REWRITE_AFTER_FAILURE);
        if pace.left_words_gone || resting {
            return;
        }
        let state = self.clone();
        let give_way = pace.left_words_tries < REWRITES_THAT_GIVE_WAY;
        let tried = tokio::task::spawn_blocking(move || {
            state
                .owned
                .durable_state_store
                .finish_removing_left_words(give_way)
        })
        .await;
        let reason = match tried {
            Ok(Ok(LeftWords::Gone)) => {
                pace.left_words_gone = true;
                return;
            }
            Ok(Ok(LeftWords::GaveWay)) => {
                pace.left_words_tries += 1;
                return;
            }
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        pace.left_words_failed = Some(Instant::now());
        crate::logging::warn_with_fields(
            "daemon.messages",
            "the state file could not be written anew after deleted texts; trying again later",
            serde_json::json!({ "reason": reason }),
        );
    }

    /// Row 2594: finishes any leftover deleted-conversation purge that exceeded the
    /// bounded startup budget on a large database, in small non-blocking chunks.
    pub async fn continue_orphaned_conversation_purge(&self) {
        if !self
            .owned
            .operational_history_store
            .has_pending_orphaned_purge()
        {
            return;
        }
        let state = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let live_sessions: std::collections::BTreeSet<String> = state
                .owned
                .session_store
                .list_all_sessions()
                .into_iter()
                .map(|session| session.id().to_string())
                .collect();
            let config = state.owned.config_projection.snapshot();
            let Ok(surviving) = state
                .owned
                .durable_state_store
                .surviving_session_ids(&config.daemon_id, &live_sessions)
            else {
                return;
            };
            let mut has_more = false;
            match state
                .owned
                .operational_history_store
                .purge_orphaned_sessions_bounded(&surviving, 5_000, Duration::from_millis(500))
            {
                Ok(outcome) => has_more |= outcome.has_more,
                Err(_) => has_more = true,
            }
            match state
                .owned
                .durable_state_store
                .purge_deleted_sessions_leftovers(&config.daemon_id, &surviving, 64)
            {
                Ok(outcome) => has_more |= outcome.has_more,
                Err(_) => has_more = true,
            }
            let artifact_index = config.operational_artifact_index_path();
            if artifact_index.exists() {
                match crate::artifacts::OperationalArtifactStore::open(
                    config.operational_artifact_root(),
                    artifact_index,
                )
                .and_then(|store| store.purge_orphaned_sessions_bounded(&surviving, 64))
                {
                    Ok((_, more)) => has_more |= more,
                    Err(_) => has_more = true,
                }
            }
            state
                .owned
                .operational_history_store
                .set_pending_orphaned_purge(has_more);
        })
        .await;
    }

    pub fn maintain_durable_storage(&self) -> StorageMaintenanceRun {
        let now_ms = crate::session::unix_epoch_ms();
        match self.owned.durable_state_store.maintain_storage(
            now_ms,
            crate::durable_state::storage_maintenance::StorageRetentionPolicy::default(),
        ) {
            Ok(outcome) => {
                let reclaimed_bytes = outcome
                    .reclaimed_pages
                    .saturating_mul(outcome.gauges.page_size);
                let had_progress = outcome.reclaimed_pages > 0
                    || outcome.pruned_tasks > 0
                    || outcome.pruned_obligations > 0
                    || outcome.pruned_registrations > 0
                    || outcome.compacted_tasks > 0;
                crate::logging::info_with_fields(
                    "durable_state.maintenance",
                    "completed durable storage maintenance",
                    serde_json::json!({
                        "pruned_tasks": outcome.pruned_tasks,
                        "pruned_obligations": outcome.pruned_obligations,
                        "pruned_registrations": outcome.pruned_registrations,
                        "compacted_tasks": outcome.compacted_tasks,
                        "incremental_vacuum_supported": outcome.incremental_vacuum_supported,
                        "reclaimed_pages": outcome.reclaimed_pages,
                        "reclaimed_bytes": reclaimed_bytes,
                        "db_bytes": outcome.gauges.db_bytes,
                        "file_bytes": outcome.gauges.file_bytes,
                        "wal_bytes": outcome.gauges.wal_bytes,
                        "page_size": outcome.gauges.page_size,
                        "page_count": outcome.gauges.page_count,
                        "freelist_pages": outcome.gauges.freelist_pages,
                        "reclaimable_bytes": outcome.gauges.reclaimable_bytes,
                        "agent_tasks_total": outcome.gauges.agent_tasks_total,
                        "agent_tasks_active": outcome.gauges.agent_tasks_active,
                        "agent_tasks_settled": outcome.gauges.agent_tasks_settled,
                        "agent_obligations_open": outcome.gauges.agent_obligations_open,
                        "agent_obligations_closed": outcome.gauges.agent_obligations_closed,
                        "agent_registrations_total": outcome.gauges.agent_registrations_total,
                        "agent_registrations_live": outcome.gauges.agent_registrations_live,
                        "agent_registrations_closed": outcome.gauges.agent_registrations_closed,
                    }),
                );
                StorageMaintenanceRun {
                    reclaimed_bytes,
                    had_progress,
                    idle: if had_progress {
                        None
                    } else {
                        self.owned.durable_state_store.storage_file_fingerprint()
                    },
                }
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "durable_state.maintenance",
                    "durable storage maintenance failed",
                    serde_json::json!({ "error": error.to_string() }),
                );
                StorageMaintenanceRun {
                    reclaimed_bytes: 0,
                    had_progress: false,
                    idle: None,
                }
            }
        }
    }

    pub fn trim_temp(idle: Duration) -> crate::agent_temp::Trimmed {
        let Some(root) = crate::agent_temp::private_root() else {
            return Default::default();
        };
        // A new kernel has no agent scratch yet. Scanning every process's mappings
        // then can read megabytes without there being anything to trim.
        let Ok(mut entries) = std::fs::read_dir(&root) else {
            return Default::default();
        };
        if entries.next().is_none() {
            return Default::default();
        }
        let Some(held) = crate::agent_temp::held_paths() else {
            return Default::default();
        };
        crate::agent_temp::trim(&root, std::time::SystemTime::now(), idle, &held)
    }

    /// The volumes holding a live agent's workspace or scratch that are below
    /// their floor, each once.
    pub fn volumes_below_floor(
        &self,
        volume_floor: impl Fn(&std::path::Path) -> Option<(u64, u64, u64)>,
    ) -> Vec<ShortVolume> {
        let mut short = BTreeMap::new();
        for agent in self.owned.agent_store.list_agents() {
            if agent.archived() || agent.remote_execution().is_some() {
                continue;
            }
            let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
                continue;
            };
            let workspace =
                std::path::PathBuf::from(agent.worktree_id().unwrap_or(session.worktree_id()));
            let temp = crate::agent_temp::dir(session.id(), agent.id());
            for (volume, free, floor) in [Some(workspace), temp]
                .into_iter()
                .flatten()
                .filter_map(|path| volume_floor(&path))
                .filter(|(_, free, floor)| free < floor)
            {
                short.insert(volume, ShortVolume { free, floor });
            }
        }
        short.into_values().collect()
    }
}

pub fn agent_temp_idle() -> Duration {
    crate::agent_temp::idle_window()
}
