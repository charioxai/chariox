// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Background managed prompt-attachment cleanup and chunked pre-index backfill worker (Row 3100).
//!
//! Neither prompt senders nor Room deleters wait on attachment reference lookups or disk
//! unlinks. Candidate paths are recorded in `pending_managed_attachment_deletes` (atomically
//! before row deletion on Room purge, or enqueued asynchronously for consumed upload-cache
//! sources) and reaped here using O(1) indexed lookups against `managed_attachment_refs`.
//!
//! For databases upgraded from pre-index releases, one-time background backfill scans
//! historical tables in small bounded chunks (releasing locks and yielding between chunks);
//! pending deletes stay queued and pre-index files are never deleted until backfill finishes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

use super::KernelRuntimeState;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::history::OperationalHistoryStore;
use crate::prompt_attachment_storage::ref_index::PendingAttachmentDelete;
use crate::prompt_attachment_storage::{
    normalize_managed_attachment_path, remove_unreferenced_managed_attachment_files,
};

const BACKFILL_CHUNK_SIZE: usize = 200;
const BACKFILL_CHUNK_PAUSE: Duration = Duration::from_millis(5);
const PENDING_DELETE_BATCH_SIZE: usize = 64;
const UNLINK_RETRY_BACKOFF: Duration = Duration::from_secs(5);

struct AttachmentCleanupInner {
    wake: Arc<Notify>,
    queued_sources: Arc<Mutex<Vec<PathBuf>>>,
    started: AtomicBool,
    shutdown: Arc<AtomicBool>,
}

impl Drop for AttachmentCleanupInner {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.wake.notify_waiters();
    }
}

#[derive(Clone)]
pub struct AttachmentCleanupCoordinator {
    inner: Arc<AttachmentCleanupInner>,
}

impl Default for AttachmentCleanupCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl AttachmentCleanupCoordinator {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(AttachmentCleanupInner {
                wake: Arc::new(Notify::new()),
                queued_sources: Arc::new(Mutex::new(Vec::new())),
                started: AtomicBool::new(false),
                shutdown: Arc::new(AtomicBool::new(false)),
            }),
        }
    }

    pub fn push_upload_cache_sources(&self, sources: Vec<PathBuf>) {
        if sources.is_empty() {
            return;
        }
        self.inner
            .queued_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(sources);
        self.inner.wake.notify_one();
    }

    pub fn notify(&self) {
        self.inner.wake.notify_one();
    }

    fn take_queued_sources(queued: &Mutex<Vec<PathBuf>>) -> Vec<PathBuf> {
        std::mem::take(
            &mut *queued
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn restore_queued_sources(queued: &Mutex<Vec<PathBuf>>, sources: Vec<PathBuf>) {
        if sources.is_empty() {
            return;
        }
        let mut guard = queued
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut restored = sources;
        restored.append(&mut *guard);
        *guard = restored;
    }
}

impl KernelRuntimeState {
    /// Starts the background attachment backfill and pending-deletion reaper once per runtime.
    pub fn start_attachment_cleanup_worker(&self) {
        let inner = &self.owned.attachment_cleanup.inner;
        if inner
            .started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            inner.started.store(false, Ordering::Release);
            return;
        };
        let durable = self.owned.durable_state_store.clone();
        let history = self.owned.operational_history_store.clone();
        let legacy_root = self
            .owned
            .config_projection
            .snapshot()
            .session_history_root();
        let wake = Arc::clone(&inner.wake);
        let queued_sources = Arc::clone(&inner.queued_sources);
        let shutdown = Arc::clone(&inner.shutdown);
        handle.spawn(async move {
            run_attachment_cleanup_worker(
                durable,
                history,
                legacy_root,
                wake,
                queued_sources,
                shutdown,
            )
            .await;
        });
    }

    /// Runs one full synchronous backfill + pending-delete drain pass (used by tests to
    /// assert deterministic post-reap state without flaky sleeps).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn drain_attachment_cleanup_for_tests(&self) -> Result<usize, DaemonError> {
        let durable = self.owned.durable_state_store.clone();
        let history = self.owned.operational_history_store.clone();
        let legacy_root = self
            .owned
            .config_projection
            .snapshot()
            .session_history_root();
        let queued = AttachmentCleanupCoordinator::take_queued_sources(
            &self.owned.attachment_cleanup.inner.queued_sources,
        );
        tokio::task::spawn_blocking(move || {
            persist_queued_sources(&durable, queued)?;
            while !durable.is_managed_attachment_index_ready()? {
                durable.backfill_managed_attachment_refs_chunk(BACKFILL_CHUNK_SIZE)?;
            }
            while !history.is_managed_attachment_index_ready()? {
                history.backfill_managed_attachment_refs_chunk(BACKFILL_CHUNK_SIZE)?;
            }
            let mut total_removed = 0usize;
            loop {
                let outcome = reap_pending_batch(&durable, &history, &legacy_root)?;
                total_removed += outcome.removed_files;
                if outcome.processed == 0 || outcome.had_retryable_error {
                    break;
                }
            }
            Ok(total_removed)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "attachment_cleanup.drain_for_tests",
            message: error.to_string(),
        })?
    }
}

struct ReapBatchOutcome {
    processed: usize,
    #[cfg(any(test, feature = "test-support"))]
    removed_files: usize,
    had_retryable_error: bool,
}

fn persist_queued_sources(
    durable: &DurableKernelStateStore,
    sources: Vec<PathBuf>,
) -> Result<usize, DaemonError> {
    if sources.is_empty() {
        return Ok(0);
    }
    let roots = durable.attachment_roots();
    let mut normalized = BTreeSet::new();
    for source in sources {
        if let Some(raw) = source.to_str() {
            if let Some(path) = normalize_managed_attachment_path(raw, &roots) {
                normalized.insert(path);
            }
        }
    }
    durable.enqueue_pending_managed_attachment_deletes(&normalized)
}

fn reap_pending_batch(
    durable: &DurableKernelStateStore,
    history: &OperationalHistoryStore,
    legacy_root: &std::path::Path,
) -> Result<ReapBatchOutcome, DaemonError> {
    let durable_pending =
        durable.list_pending_managed_attachment_deletes(PENDING_DELETE_BATCH_SIZE)?;
    let history_pending =
        history.list_pending_managed_attachment_deletes(PENDING_DELETE_BATCH_SIZE)?;
    let mut durable_versions: BTreeMap<PathBuf, i64> = BTreeMap::new();
    for entry in durable_pending {
        durable_versions.insert(entry.path, entry.enqueued_at_ms);
    }
    let mut history_versions: BTreeMap<PathBuf, i64> = BTreeMap::new();
    for entry in history_pending {
        history_versions.insert(entry.path, entry.enqueued_at_ms);
    }
    let mut pending = BTreeSet::new();
    pending.extend(durable_versions.keys().cloned());
    pending.extend(history_versions.keys().cloned());
    if pending.is_empty() {
        return Ok(ReapBatchOutcome {
            processed: 0,
            #[cfg(any(test, feature = "test-support"))]
            removed_files: 0,
            had_retryable_error: false,
        });
    }

    // Ensure queued operational history appends have indexed their references before checking.
    history.flush_pending_appends_for_cleanup()?;

    let roots = durable.attachment_roots();
    let legacy_referenced = if legacy_root.exists() {
        crate::history::SessionHistoryStore::new(legacy_root.to_path_buf())
            .and_then(|store| store.collect_remaining_managed_attachment_paths(&roots))?
    } else {
        BTreeSet::new()
    };

    let mut settled_durable: Vec<PendingAttachmentDelete> = Vec::new();
    let mut settled_history: Vec<PendingAttachmentDelete> = Vec::new();
    #[cfg(any(test, feature = "test-support"))]
    let mut removed_files = 0usize;
    let mut had_retryable_error = false;
    let empty_refs = BTreeSet::new();

    let mut record_settled = |path: &PathBuf| {
        if let Some(&enqueued_at_ms) = durable_versions.get(path) {
            settled_durable.push(PendingAttachmentDelete {
                path: path.clone(),
                enqueued_at_ms,
            });
        }
        if let Some(&enqueued_at_ms) = history_versions.get(path) {
            settled_history.push(PendingAttachmentDelete {
                path: path.clone(),
                enqueued_at_ms,
            });
        }
    };

    for path in &pending {
        let mut referenced = durable.is_managed_attachment_referenced(path)?
            || history.is_managed_attachment_referenced(path)?
            || legacy_referenced.contains(path);
        if !referenced {
            // Flush any history appends that arrived mid-batch and re-check both stores
            // immediately before unlinking so a concurrent re-reference cannot lose the file.
            history.flush_pending_appends_for_cleanup()?;
            referenced = durable.is_managed_attachment_referenced(path)?
                || history.is_managed_attachment_referenced(path)?;
        }
        if referenced {
            record_settled(path);
            continue;
        }
        let mut single = BTreeSet::new();
        single.insert(path.clone());
        match remove_unreferenced_managed_attachment_files(&single, &empty_refs, &roots) {
            Ok(_removed) => {
                #[cfg(any(test, feature = "test-support"))]
                {
                    removed_files += _removed;
                }
                record_settled(path);
            }
            Err(failures) => {
                had_retryable_error = true;
                crate::logging::warn_with_fields(
                    "kernel.attachment_cleanup",
                    "failed to remove unreferenced managed prompt attachment; will retry",
                    serde_json::json!({
                        "path": path.display().to_string(),
                        "failures": failures,
                    }),
                );
            }
        }
    }

    if !settled_durable.is_empty() {
        durable.clear_pending_managed_attachment_deletes(&settled_durable)?;
    }
    if !settled_history.is_empty() {
        history.clear_pending_managed_attachment_deletes(&settled_history)?;
    }

    Ok(ReapBatchOutcome {
        processed: pending.len(),
        #[cfg(any(test, feature = "test-support"))]
        removed_files,
        had_retryable_error,
    })
}

async fn run_attachment_cleanup_worker(
    durable: DurableKernelStateStore,
    history: OperationalHistoryStore,
    legacy_root: PathBuf,
    wake: Arc<Notify>,
    queued_sources: Arc<Mutex<Vec<PathBuf>>>,
    shutdown: Arc<AtomicBool>,
) {
    let mut last_reap_error: Option<String> = None;
    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }

        // 1. Persist any newly queued upload-cache sources before processing.
        let sources = AttachmentCleanupCoordinator::take_queued_sources(&queued_sources);
        if !sources.is_empty() {
            let durable_for_enqueue = durable.clone();
            let sources_for_persist = sources.clone();
            let persisted = tokio::task::spawn_blocking(move || {
                persist_queued_sources(&durable_for_enqueue, sources_for_persist)
            })
            .await;
            let persist_error = match persisted {
                Ok(Ok(_)) => None,
                Ok(Err(error)) => Some(error.to_string()),
                Err(error) => Some(error.to_string()),
            };
            if let Some(error) = persist_error {
                AttachmentCleanupCoordinator::restore_queued_sources(&queued_sources, sources);
                crate::logging::warn_with_fields(
                    "kernel.attachment_cleanup",
                    "failed to persist queued upload-cache attachment deletes; will retry",
                    serde_json::json!({ "error": error }),
                );
                tokio::select! {
                    _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                    _ = wake.notified() => {}
                }
                continue;
            }
        }

        if shutdown.load(Ordering::Acquire) {
            break;
        }

        // 2. Finish one-time chunked pre-index backfill with locks released and pauses between
        //    chunks. Pending deletes stay safely queued until BOTH stores are completely indexed.
        let mut backfill_step_ran = false;
        let durable_ready_res = {
            let d = durable.clone();
            tokio::task::spawn_blocking(move || d.is_managed_attachment_index_ready()).await
        };
        let durable_ready = match durable_ready_res {
            Ok(Ok(ready)) => ready,
            Ok(Err(error)) => {
                crate::logging::warn_with_fields(
                    "kernel.attachment_cleanup",
                    "failed to check durable attachment index readiness; backing off",
                    serde_json::json!({ "error": error.to_string() }),
                );
                tokio::select! {
                    _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                    _ = wake.notified() => {}
                }
                continue;
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "kernel.attachment_cleanup",
                    "durable attachment readiness task panicked; backing off",
                    serde_json::json!({ "error": error.to_string() }),
                );
                tokio::select! {
                    _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                    _ = wake.notified() => {}
                }
                continue;
            }
        };
        if !durable_ready {
            let d = durable.clone();
            let step = tokio::task::spawn_blocking(move || {
                d.backfill_managed_attachment_refs_chunk(BACKFILL_CHUNK_SIZE)
            })
            .await;
            match step {
                Ok(Ok(_)) => backfill_step_ran = true,
                Ok(Err(error)) => {
                    crate::logging::warn_with_fields(
                        "kernel.attachment_cleanup",
                        "durable attachment backfill chunk failed; backing off",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                        _ = wake.notified() => {}
                    }
                    continue;
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "kernel.attachment_cleanup",
                        "durable attachment backfill task panicked; backing off",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                        _ = wake.notified() => {}
                    }
                    continue;
                }
            }
        } else {
            let history_ready_res = {
                let h = history.clone();
                tokio::task::spawn_blocking(move || h.is_managed_attachment_index_ready()).await
            };
            let history_ready = match history_ready_res {
                Ok(Ok(ready)) => ready,
                Ok(Err(error)) => {
                    crate::logging::warn_with_fields(
                        "kernel.attachment_cleanup",
                        "failed to check history attachment index readiness; backing off",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                        _ = wake.notified() => {}
                    }
                    continue;
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "kernel.attachment_cleanup",
                        "history attachment readiness task panicked; backing off",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                        _ = wake.notified() => {}
                    }
                    continue;
                }
            };
            if !history_ready {
                let h = history.clone();
                let step = tokio::task::spawn_blocking(move || {
                    h.backfill_managed_attachment_refs_chunk(BACKFILL_CHUNK_SIZE)
                })
                .await;
                match step {
                    Ok(Ok(_)) => backfill_step_ran = true,
                    Ok(Err(error)) => {
                        crate::logging::warn_with_fields(
                            "kernel.attachment_cleanup",
                            "history attachment backfill chunk failed; backing off",
                            serde_json::json!({ "error": error.to_string() }),
                        );
                        tokio::select! {
                            _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                            _ = wake.notified() => {}
                        }
                        continue;
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "kernel.attachment_cleanup",
                            "history attachment backfill task panicked; backing off",
                            serde_json::json!({ "error": error.to_string() }),
                        );
                        tokio::select! {
                            _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                            _ = wake.notified() => {}
                        }
                        continue;
                    }
                }
            }
        }

        if backfill_step_ran {
            tokio::time::sleep(BACKFILL_CHUNK_PAUSE).await;
            continue;
        }

        if shutdown.load(Ordering::Acquire) {
            break;
        }

        // 3. Both stores are fully indexed: reap pending deletions in bounded batches.
        let d = durable.clone();
        let h = history.clone();
        let legacy = legacy_root.clone();
        let outcome =
            tokio::task::spawn_blocking(move || reap_pending_batch(&d, &h, &legacy)).await;
        match outcome {
            Ok(Ok(batch)) if batch.processed > 0 && !batch.had_retryable_error => {
                last_reap_error = None;
                // Immediately check if another batch is queued (after yielding).
                tokio::task::yield_now().await;
                continue;
            }
            Ok(Ok(batch)) if batch.had_retryable_error => {
                last_reap_error = None;
                tokio::select! {
                    _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                    _ = wake.notified() => {}
                }
                continue;
            }
            Ok(Ok(_)) => {
                last_reap_error = None;
            }
            Ok(Err(error)) => {
                let message = error.to_string();
                if last_reap_error.as_deref() != Some(message.as_str()) {
                    last_reap_error = Some(message.clone());
                    crate::logging::warn_with_fields(
                        "kernel.attachment_cleanup",
                        "background attachment cleanup step failed",
                        serde_json::json!({ "error": message }),
                    );
                }
                tokio::select! {
                    _ = tokio::time::sleep(UNLINK_RETRY_BACKOFF) => {}
                    _ = wake.notified() => {}
                }
                continue;
            }
            _ => {}
        }

        if shutdown.load(Ordering::Acquire) {
            break;
        }

        // Check queued_sources again before sleeping to avoid missing a concurrent push.
        let has_more_sources = !queued_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        if has_more_sources {
            continue;
        }

        wake.notified().await;
    }
}
