// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded retention, compaction, and size/row-count gauges for durable agent
//! task history. A pass finds candidates on its own read connection; the sole
//! writer only re-checks and removes one small batch per transaction, so the
//! writes queued behind a batch commit before the next one starts.
use super::{
    agent_lifecycle::{AgentObligation, AgentTaskExecution, HANDING_OVER_REASON},
    messages, reclaim_unused_pages_on_connection, storage_full, DurableIncrementalReclaimOutcome,
    DurableKernelStateStore, DurableWriterHealth, DurableWriterRequest, FINISHED_RETENTION_MS,
};
use crate::error::DaemonError;
use rusqlite::{
    named_params, params, Connection, OpenFlags, OptionalExtension, Transaction,
    TransactionBehavior,
};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{mpsc, Arc, LazyLock};
use std::time::Duration;

/// Default retention window for settled tasks and closed obligations (24 hours).
pub const SETTLED_TASK_RETENTION_MS: u64 = FINISHED_RETENTION_MS;
/// Maximum recent settled tasks kept per `(room_id, agent_id)` within the age window.
pub const RETAINED_SETTLED_TASKS_PER_AGENT: usize = 64;
/// Upper bound on rows one writer transaction prunes or compacts.
pub const DEFAULT_WRITE_BATCH_LIMIT: usize = 32;
/// Upper bound on rows of each kind one pass prunes or compacts.
pub const DEFAULT_PASS_LIMIT: usize = 256;
/// Upper bound on freelist pages reclaimed per maintenance pass.
pub const DEFAULT_RECLAIM_PAGES: u32 = 512;
/// The pass's reader waits this long for a checkpoint that briefly locks the WAL index.
const READER_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageRetentionPolicy {
    pub settled_task_retention_ms: u64,
    pub max_retained_settled_tasks_per_agent: usize,
    pub batch_limit: usize,
    pub pass_limit: usize,
    pub reclaim_pages: u32,
}

impl Default for StorageRetentionPolicy {
    fn default() -> Self {
        Self {
            settled_task_retention_ms: SETTLED_TASK_RETENTION_MS,
            max_retained_settled_tasks_per_agent: RETAINED_SETTLED_TASKS_PER_AGENT,
            batch_limit: DEFAULT_WRITE_BATCH_LIMIT,
            pass_limit: DEFAULT_PASS_LIMIT,
            reclaim_pages: DEFAULT_RECLAIM_PAGES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DurableStorageGauges {
    pub db_bytes: u64,
    pub file_bytes: u64,
    pub wal_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_pages: u64,
    pub reclaimable_bytes: u64,
    pub agent_tasks_total: u64,
    pub agent_tasks_active: u64,
    pub agent_tasks_settled: u64,
    pub agent_obligations_open: u64,
    pub agent_obligations_closed: u64,
    pub agent_registrations_total: u64,
    pub agent_registrations_live: u64,
    pub agent_registrations_closed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DurableStorageMaintenanceOutcome {
    pub pruned_tasks: u64,
    pub pruned_obligations: u64,
    pub pruned_registrations: u64,
    pub compacted_tasks: u64,
    pub incremental_vacuum_supported: bool,
    pub reclaimed_pages: u64,
    pub gauges: DurableStorageGauges,
}

/// What one writer transaction removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Removed {
    pruned_tasks: u64,
    pruned_obligations: u64,
    pruned_registrations: u64,
    compacted_tasks: u64,
}

impl std::ops::AddAssign for Removed {
    fn add_assign(&mut self, other: Self) {
        self.pruned_tasks += other.pruned_tasks;
        self.pruned_obligations += other.pruned_obligations;
        self.pruned_registrations += other.pruned_registrations;
        self.compacted_tasks += other.compacted_tasks;
    }
}

/// The age and count rules that let a settled task go.
#[derive(Debug, Clone, Copy)]
pub struct TaskRetention {
    cutoff_ms: u64,
    keep_recent: usize,
}

/// Candidates the pass's reader found. The writer re-checks each one, inside its
/// transaction, against the same rule the reader used.
#[derive(Debug)]
pub enum MaintenanceBatch {
    PruneTasks {
        task_ids: Vec<String>,
        retention: TaskRetention,
    },
    CompactTasks {
        task_ids: Vec<String>,
        cutoff_ms: u64,
    },
    PruneRegistrations {
        ids: Vec<String>,
        cutoff_ms: u64,
    },
}

#[derive(Debug)]
pub enum StorageMaintenanceRequest {
    Batch {
        batch: MaintenanceBatch,
        response: mpsc::Sender<Result<Removed, DaemonError>>,
    },
    Reclaim {
        max_pages: u32,
        response: mpsc::Sender<Result<DurableIncrementalReclaimOutcome, DaemonError>>,
    },
    /// Row 1935: writes the file anew, once, after texts were deleted under an older version.
    RewriteFile {
        give_way: bool,
        response: mpsc::Sender<Result<bool, DaemonError>>,
    },
}

fn sql_error(operation: &'static str, error: rusqlite::Error) -> DaemonError {
    storage_full::observe(&error);
    DaemonError::LocalTransport {
        operation,
        message: error.to_string(),
    }
}

fn non_negative_u64(value: i64) -> u64 {
    value.max(0) as u64
}

fn sql_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Keep tasks referenced by live work or by conversation history. Each reference
/// lookup uses an index on the task.
fn settled_unpinned(task: &str) -> String {
    format!(
        "{task}.state IN ('done', 'cancelled')
         AND {task}.terminal_outcome_recorded = 1
         AND {task}.owes_resolution = 0
         AND {task}.pending_prompt_id IS NULL
         AND json_valid({task}.payload)
         AND COALESCE(json_extract({task}.payload, '$.reason'), '') != :handing_over
         AND NOT EXISTS (
             SELECT 1 FROM agent_registrations r
             WHERE r.task_id = {task}.task_id
               AND (NOT json_valid(r.payload) OR COALESCE(json_extract(r.payload, '$.live'), 0) != 0)
         )
         AND NOT EXISTS (
             SELECT 1 FROM agent_registrations r
             WHERE r.source_id = {task}.task_id
               AND (NOT json_valid(r.payload) OR COALESCE(json_extract(r.payload, '$.live'), 0) != 0)
         )
         AND NOT EXISTS (
             SELECT 1 FROM agent_wakes w
             WHERE w.task_id = {task}.task_id
               AND (NOT json_valid(w.payload)
                    OR json_extract(w.payload, '$.state') IN ('scheduled', 'starting', 'running', 'cancelling'))
         )
         AND NOT EXISTS (SELECT 1 FROM agent_held_turn_ends h WHERE h.task_id = {task}.task_id)
         AND NOT EXISTS (SELECT 1 FROM agent_interrupted_blocks b WHERE b.task_id = {task}.task_id)
         AND NOT EXISTS (SELECT 1 FROM agent_delegation_messages m WHERE m.task_id = {task}.task_id)
         AND NOT EXISTS (SELECT 1 FROM agent_reply_turns rt WHERE rt.task_id = {task}.task_id)"
    )
}

/// A settled, unpinned task that is older than the retention window or has at least
/// `keep_recent` newer settled, unpinned tasks of its agent. An agent's newest task is never
/// pruned: whether it has a task at all, and what its newest task is (ended, stopped by the
/// owner), stay true.
fn prunable_tasks_sql(key: &str, tail: &str) -> String {
    format!(
        "SELECT t.rowid, t.task_id, t.room_id, t.payload
         FROM agent_tasks t
         WHERE {key}
           AND {settled}
           AND t.rowid <> (SELECT MAX(latest.rowid) FROM agent_tasks latest
                           WHERE latest.room_id = t.room_id AND latest.agent_id = t.agent_id)
           AND (
               COALESCE(CAST(json_extract(t.payload, '$.last_progress_at_ms') AS INTEGER), 0) <= :cutoff_ms
               OR (SELECT COUNT(*) FROM (
                       SELECT 1 FROM agent_tasks newer INDEXED BY agent_tasks_room
                       WHERE newer.room_id = t.room_id
                         AND newer.agent_id = t.agent_id
                         AND newer.rowid > t.rowid
                         AND {newer_settled}
                       LIMIT :keep_recent
                   )) >= :keep_recent
           )
         {tail}",
        settled = settled_unpinned("t"),
        newer_settled = settled_unpinned("newer"),
    )
}

/// An old finished task holding closed obligations that no live registration still needs
/// (for example, a finished task pinned by one long-lived open obligation such as a timer).
fn compactable_tasks_sql(key: &str, tail: &str) -> String {
    format!(
        "SELECT t.rowid, t.task_id, t.payload
         FROM agent_tasks t
         WHERE {key}
           AND t.state IN ('done', 'cancelled')
           AND t.obligated = 1
           AND json_valid(t.payload)
           AND json_type(t.payload, '$.obligations') = 'array'
           AND COALESCE(CAST(json_extract(t.payload, '$.last_progress_at_ms') AS INTEGER), 0) <= :cutoff_ms
           AND NOT EXISTS (
               SELECT 1 FROM agent_registrations r
               WHERE r.task_id = t.task_id AND NOT json_valid(r.payload)
           )
           AND EXISTS (
               SELECT 1 FROM json_each(t.payload, '$.obligations') o
               WHERE o.type = 'object'
                 AND NOT (
                     json_extract(o.value, '$.status') IN ('open', 'settling')
                     OR (json_extract(o.value, '$.status') = 'failed'
                         AND json_extract(o.value, '$.dispatch_state') IS NOT 'rejected')
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM agent_registrations r
                     WHERE r.task_id = t.task_id
                       AND json_valid(r.payload)
                       AND COALESCE(json_extract(r.payload, '$.live'), 0) != 0
                       AND json_extract(r.payload, '$.obligation_id') = json_extract(o.value, '$.id')
                 )
           )
         {tail}"
    )
}

/// A closed, non-peer registration whose task is gone or finished before the window.
fn closed_registrations_sql(columns: &str, key: &str, tail: &str) -> String {
    format!(
        "SELECT {columns}
         FROM agent_registrations r
         LEFT JOIN agent_tasks t ON t.task_id = r.task_id
         WHERE {key}
           AND json_valid(r.payload)
           AND COALESCE(json_extract(r.payload, '$.live'), 0) = 0
           AND COALESCE(json_extract(r.payload, '$.peer'), 0) = 0
           AND (
               t.task_id IS NULL
               OR (
                   t.state IN ('done', 'cancelled')
                   AND json_valid(t.payload)
                   AND COALESCE(CAST(json_extract(t.payload, '$.last_progress_at_ms') AS INTEGER), 0) <= :cutoff_ms
               )
           )
         {tail}"
    )
}

const SCAN_KEY: &str = "t.rowid > :after";
const SCAN_TAIL: &str = "ORDER BY t.rowid ASC LIMIT :limit";
const ONE_TASK: &str = "t.task_id = :task_id";

static PRUNABLE_TASKS_SCAN: LazyLock<String> =
    LazyLock::new(|| prunable_tasks_sql(SCAN_KEY, SCAN_TAIL));
static PRUNABLE_TASK: LazyLock<String> = LazyLock::new(|| prunable_tasks_sql(ONE_TASK, ""));
static COMPACTABLE_TASKS_SCAN: LazyLock<String> =
    LazyLock::new(|| compactable_tasks_sql(SCAN_KEY, SCAN_TAIL));
static COMPACTABLE_TASK: LazyLock<String> = LazyLock::new(|| compactable_tasks_sql(ONE_TASK, ""));
static CLOSED_REGISTRATIONS_SCAN: LazyLock<String> = LazyLock::new(|| {
    closed_registrations_sql(
        "r.rowid, r.id",
        "r.rowid > :after",
        "ORDER BY r.rowid ASC LIMIT :limit",
    )
});
static DELETE_CLOSED_REGISTRATION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "DELETE FROM agent_registrations WHERE rowid IN ({})",
        closed_registrations_sql("r.rowid", "r.id = :id", "")
    )
});

const DELETE_CLOSED_REGISTRATION_LABEL: &str =
    "DELETE FROM agent_registration_labels WHERE registration_id = ?1";
const DELETE_TASK_REGISTRATION_LABELS: &str = "DELETE FROM agent_registration_labels WHERE registration_id IN (SELECT id FROM agent_registrations WHERE task_id = ?1)";
const DELETE_TASK_REGISTRATIONS: &str = "DELETE FROM agent_registrations WHERE task_id = ?1";
/// The other rows a pruned task leaves behind, each found through an index on the task.
const TASK_ROW_DELETES: [(&str, &str); 4] = [
    (
        "durable_state.maintenance.delete_wait_takeovers",
        "DELETE FROM agent_wait_takeovers WHERE task_id = ?1",
    ),
    (
        "durable_state.maintenance.delete_wait_takeover_ends",
        "DELETE FROM agent_wait_takeover_ends WHERE task_id = ?1",
    ),
    (
        "durable_state.maintenance.delete_progress",
        "DELETE FROM agent_progress_receipts WHERE task_id = ?1",
    ),
    (
        "durable_state.maintenance.delete_task_workflows",
        "DELETE FROM agent_task_workflows WHERE task_id = ?1",
    ),
];

/// A task's terminal occurrence goes with it, unless it settles a reply-requested inbox entry:
/// the task answering entry `<sequence>` is named `agent-event-<agent>-<sequence>`, so the entry
/// is read by its sequence (?3), not by scanning the room's inbox.
const DELETE_TERMINAL_OCCURRENCE: &str = "DELETE FROM agent_source_occurrences
     WHERE room_id = ?1
       AND source_id = ?2
       AND occurrence_id = 'task-terminal-' || ?2
       AND NOT EXISTS (
           SELECT 1 FROM agent_inbox i
           WHERE i.sequence = ?3
             AND i.room_id = ?1
             AND json_valid(i.payload)
             AND json_extract(i.payload, '$.reply_requested') = 1
             AND 'agent-event-' || i.agent_id || '-' || i.sequence = ?2
       )";

/// The inbox sequence a task started by an agent event is named after.
fn agent_event_sequence(task_id: &str) -> Option<i64> {
    let (_, sequence) = task_id.strip_prefix("agent-event-")?.rsplit_once('-')?;
    sequence.parse().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StorageFingerprint {
    database: (u64, std::time::SystemTime),
    wal: Option<(u64, std::time::SystemTime)>,
}

impl DurableKernelStateStore {
    /// An absent WAL is normal. If either file cannot be inspected, do not
    /// skip maintenance on the strength of incomplete information.
    pub fn storage_file_fingerprint(&self) -> Option<StorageFingerprint> {
        let db = fs::metadata(&self.path).ok()?;
        let mut path = self.path.as_os_str().to_os_string();
        path.push("-wal");
        let wal = match fs::metadata(path) {
            Ok(meta) => Some((meta.len(), meta.modified().ok()?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        Some(StorageFingerprint {
            database: (db.len(), db.modified().ok()?),
            wal,
        })
    }

    /// Runs one bounded retention, compaction, incremental-vacuum, and gauge pass. Scans
    /// and gauges read a snapshot on the pass's own connection; the writer only removes
    /// batches of at most `batch_limit` rows, each in its own transaction.
    pub fn maintain_storage(
        &self,
        now_ms: u64,
        policy: StorageRetentionPolicy,
    ) -> Result<DurableStorageMaintenanceOutcome, DaemonError> {
        let reader = self.open_maintenance_reader()?;
        let cutoff_ms = now_ms.saturating_sub(policy.settled_task_retention_ms);
        let retention = TaskRetention {
            cutoff_ms,
            keep_recent: policy.max_retained_settled_tasks_per_agent,
        };
        let mut removed = Removed::default();
        removed += self.drain(
            policy,
            |after, limit| scan_prunable_tasks(&reader, retention, after, limit),
            |task_ids| MaintenanceBatch::PruneTasks {
                task_ids,
                retention,
            },
            |batch| batch.pruned_tasks,
        )?;
        removed += self.drain(
            policy,
            |after, limit| scan_compactable_tasks(&reader, cutoff_ms, after, limit),
            |task_ids| MaintenanceBatch::CompactTasks {
                task_ids,
                cutoff_ms,
            },
            |batch| batch.compacted_tasks,
        )?;
        removed += self.drain(
            policy,
            |after, limit| scan_closed_registrations(&reader, cutoff_ms, after, limit),
            |ids| MaintenanceBatch::PruneRegistrations { ids, cutoff_ms },
            |batch| batch.pruned_registrations,
        )?;

        let reclaim = self.reclaim_maintenance_pages(policy.reclaim_pages)?;
        Ok(DurableStorageMaintenanceOutcome {
            pruned_tasks: removed.pruned_tasks,
            pruned_obligations: removed.pruned_obligations,
            pruned_registrations: removed.pruned_registrations,
            compacted_tasks: removed.compacted_tasks,
            incremental_vacuum_supported: reclaim.supported,
            reclaimed_pages: reclaim
                .free_pages_before
                .saturating_sub(reclaim.free_pages_after),
            gauges: collect_gauges(&reader, &self.path)?,
        })
    }

    /// Feeds one kind of candidate to the writer a batch at a time until the pass limit is
    /// reached or the reader finds no more. The cursor moves past candidates the writer
    /// skipped, so rows that stay pinned never starve the ones behind them.
    fn drain(
        &self,
        policy: StorageRetentionPolicy,
        mut scan: impl FnMut(i64, usize) -> Result<Vec<(i64, String)>, DaemonError>,
        batch: impl Fn(Vec<String>) -> MaintenanceBatch,
        progress: impl Fn(&Removed) -> u64,
    ) -> Result<Removed, DaemonError> {
        let pass_limit = policy.pass_limit as u64;
        let mut removed = Removed::default();
        let mut after = 0i64;
        while progress(&removed) < pass_limit {
            let remaining = pass_limit - progress(&removed);
            let limit = policy
                .batch_limit
                .min(usize::try_from(remaining).unwrap_or(usize::MAX));
            let candidates = scan(after, limit)?;
            let Some(&(last, _)) = candidates.last() else {
                break;
            };
            after = last;
            removed += self
                .run_maintenance_batch(batch(candidates.into_iter().map(|(_, id)| id).collect()))?;
        }
        Ok(removed)
    }

    fn run_maintenance_batch(&self, batch: MaintenanceBatch) -> Result<Removed, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::StorageMaintenance(Box::new(
                StorageMaintenanceRequest::Batch { batch, response },
            )))?;
        await_maintenance(receiver)
    }

    fn reclaim_maintenance_pages(
        &self,
        max_pages: u32,
    ) -> Result<DurableIncrementalReclaimOutcome, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::StorageMaintenance(Box::new(
                StorageMaintenanceRequest::Reclaim {
                    max_pages,
                    response,
                },
            )))?;
        await_maintenance(receiver)
    }

    /// Writes the whole file anew on the writer. False: a waiting write went first.
    pub fn rewrite_state_file(&self, give_way: bool) -> Result<bool, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::StorageMaintenance(Box::new(
                StorageMaintenanceRequest::RewriteFile { give_way, response },
            )))?;
        await_maintenance(receiver)
    }

    /// A pass reads on its own connection: a scan never holds the writer, and never holds
    /// the store's shared read connection that requests wait on.
    fn open_maintenance_reader(&self) -> Result<Connection, DaemonError> {
        let reader = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|error| sql_error("durable_state.maintenance.open_reader", error))?;
        reader
            .busy_timeout(READER_BUSY_TIMEOUT)
            .map_err(|error| sql_error("durable_state.maintenance.reader_timeout", error))?;
        Ok(reader)
    }

    /// Reads current database size and agent-lifecycle row-count gauges.
    #[cfg(any(test, feature = "test-support"))]
    pub fn durable_storage_gauges(&self) -> Result<DurableStorageGauges, DaemonError> {
        let connection = self.lock_connection("durable_state.storage_gauges")?;
        collect_gauges(&connection, &self.path)
    }
}

fn await_maintenance<T>(
    receiver: mpsc::Receiver<Result<T, DaemonError>>,
) -> Result<T, DaemonError> {
    super::await_writer_response(receiver).map_err(|error| DaemonError::LocalTransport {
        operation: "durable_state.maintenance.await",
        message: error.to_string(),
    })?
}

fn scan_candidates(
    reader: &Connection,
    sql: &str,
    params: &[(&str, &dyn rusqlite::ToSql)],
    operation: &'static str,
) -> Result<Vec<(i64, String)>, DaemonError> {
    let mut statement = reader
        .prepare_cached(sql)
        .map_err(|error| sql_error(operation, error))?;
    let rows = statement
        .query_map(params, |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| sql_error(operation, error))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| sql_error(operation, error))
}

fn scan_prunable_tasks(
    reader: &Connection,
    retention: TaskRetention,
    after: i64,
    limit: usize,
) -> Result<Vec<(i64, String)>, DaemonError> {
    scan_candidates(
        reader,
        &PRUNABLE_TASKS_SCAN,
        named_params! {
            ":after": after,
            ":limit": sql_i64(limit as u64),
            ":cutoff_ms": sql_i64(retention.cutoff_ms),
            ":keep_recent": sql_i64(retention.keep_recent as u64),
            ":handing_over": HANDING_OVER_REASON,
        },
        "durable_state.maintenance.scan_tasks",
    )
}

fn scan_compactable_tasks(
    reader: &Connection,
    cutoff_ms: u64,
    after: i64,
    limit: usize,
) -> Result<Vec<(i64, String)>, DaemonError> {
    scan_candidates(
        reader,
        &COMPACTABLE_TASKS_SCAN,
        named_params! {
            ":after": after,
            ":limit": sql_i64(limit as u64),
            ":cutoff_ms": sql_i64(cutoff_ms),
        },
        "durable_state.maintenance.scan_obligations",
    )
}

fn scan_closed_registrations(
    reader: &Connection,
    cutoff_ms: u64,
    after: i64,
    limit: usize,
) -> Result<Vec<(i64, String)>, DaemonError> {
    scan_candidates(
        reader,
        &CLOSED_REGISTRATIONS_SCAN,
        named_params! {
            ":after": after,
            ":limit": sql_i64(limit as u64),
            ":cutoff_ms": sql_i64(cutoff_ms),
        },
        "durable_state.maintenance.scan_registrations",
    )
}

pub fn execute(
    connection: &mut Connection,
    request: StorageMaintenanceRequest,
    health: &Arc<DurableWriterHealth>,
) {
    match request {
        StorageMaintenanceRequest::Batch { batch, response } => {
            let _ = response.send(run_batch(connection, &batch));
        }
        StorageMaintenanceRequest::Reclaim {
            max_pages,
            response,
        } => {
            let _ = response.send(reclaim_pages(connection, max_pages));
        }
        StorageMaintenanceRequest::RewriteFile { give_way, response } => {
            let health = Arc::clone(health);
            let write_waits = give_way.then_some(move || health.write_waits());
            let _ = response.send(
                messages::forget::rewrite_file(connection, write_waits)
                    .map_err(|error| sql_error("durable_state.maintenance.rewrite_file", error)),
            );
        }
    }
}

fn run_batch(
    connection: &mut Connection,
    batch: &MaintenanceBatch,
) -> Result<Removed, DaemonError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| sql_error("durable_state.maintenance.begin", error))?;
    let removed = match batch {
        MaintenanceBatch::PruneTasks {
            task_ids,
            retention,
        } => prune_settled_tasks(&tx, task_ids, *retention)?,
        MaintenanceBatch::CompactTasks {
            task_ids,
            cutoff_ms,
        } => compact_old_finished_task_obligations(&tx, task_ids, *cutoff_ms)?,
        MaintenanceBatch::PruneRegistrations { ids, cutoff_ms } => {
            prune_closed_registrations(&tx, ids, *cutoff_ms)?
        }
    };
    tx.commit()
        .map_err(|error| sql_error("durable_state.maintenance.commit", error))?;
    Ok(removed)
}

fn reclaim_pages(
    connection: &mut Connection,
    max_pages: u32,
) -> Result<DurableIncrementalReclaimOutcome, DaemonError> {
    let reclaim = reclaim_unused_pages_on_connection(connection, max_pages)?;
    if reclaim.free_pages_before > reclaim.free_pages_after {
        // Non-blocking passive checkpoint lets the main database file reflect
        // reclaimed pages without stalling readers.
        let _ = connection.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    }
    Ok(reclaim)
}

fn prune_settled_tasks(
    tx: &Transaction<'_>,
    task_ids: &[String],
    retention: TaskRetention,
) -> Result<Removed, DaemonError> {
    let mut removed = Removed::default();
    for task_id in task_ids {
        let still_prunable = tx
            .prepare_cached(&PRUNABLE_TASK)
            .and_then(|mut statement| {
                statement
                    .query_row(
                        named_params! {
                            ":task_id": task_id,
                            ":cutoff_ms": sql_i64(retention.cutoff_ms),
                            ":keep_recent": sql_i64(retention.keep_recent as u64),
                            ":handing_over": HANDING_OVER_REASON,
                        },
                        |row| Ok((row.get::<_, String>(2)?, row.get::<_, String>(3)?)),
                    )
                    .optional()
            })
            .map_err(|error| sql_error("durable_state.maintenance.select_task", error))?;
        let Some((room_id, payload)) = still_prunable else {
            continue;
        };
        let Ok(task) = serde_json::from_str::<AgentTaskExecution>(&payload) else {
            continue;
        };
        if task
            .obligations
            .iter()
            .any(AgentObligation::requires_resolution)
        {
            continue;
        }
        // The newest task per agent is excluded in SQL; a handover is never pruned.
        if task.handing_over() {
            continue;
        }
        tx.prepare_cached(DELETE_TASK_REGISTRATION_LABELS)
            .and_then(|mut statement| statement.execute([task_id]))
            .map_err(|error| {
                sql_error("durable_state.maintenance.delete_task_reg_labels", error)
            })?;
        let registrations = tx
            .prepare_cached(DELETE_TASK_REGISTRATIONS)
            .and_then(|mut statement| statement.execute([task_id]))
            .map_err(|error| sql_error("durable_state.maintenance.delete_task_regs", error))?;
        for (operation, sql) in TASK_ROW_DELETES {
            tx.prepare_cached(sql)
                .and_then(|mut statement| statement.execute([task_id]))
                .map_err(|error| sql_error(operation, error))?;
        }
        tx.prepare_cached(DELETE_TERMINAL_OCCURRENCE)
            .and_then(|mut statement| {
                statement.execute(params![room_id, task_id, agent_event_sequence(task_id)])
            })
            .map_err(|error| {
                sql_error("durable_state.maintenance.delete_source_occurrence", error)
            })?;
        let deleted = tx
            .execute("DELETE FROM agent_tasks WHERE task_id = ?1", [task_id])
            .map_err(|error| sql_error("durable_state.maintenance.delete_task", error))?;
        if deleted > 0 {
            removed.pruned_tasks += deleted as u64;
            removed.pruned_obligations += task.obligations.len() as u64;
            removed.pruned_registrations += registrations as u64;
        }
    }
    Ok(removed)
}

/// Removes closed obligations from retained old finished tasks.
fn compact_old_finished_task_obligations(
    tx: &Transaction<'_>,
    task_ids: &[String],
    cutoff_ms: u64,
) -> Result<Removed, DaemonError> {
    let mut removed = Removed::default();
    for task_id in task_ids {
        let payload: Option<String> = tx
            .prepare_cached(&COMPACTABLE_TASK)
            .and_then(|mut statement| {
                statement
                    .query_row(
                        named_params! {
                            ":task_id": task_id,
                            ":cutoff_ms": sql_i64(cutoff_ms),
                        },
                        |row| row.get(2),
                    )
                    .optional()
            })
            .map_err(|error| sql_error("durable_state.maintenance.select_obligations", error))?;
        let Some(payload) = payload else {
            continue;
        };
        let Ok(mut task) = serde_json::from_str::<AgentTaskExecution>(&payload) else {
            continue;
        };
        let live_obligation_ids: BTreeSet<String> = {
            let mut statement = tx
                .prepare_cached(
                    "SELECT json_extract(payload, '$.obligation_id')
                     FROM agent_registrations
                     WHERE task_id = ?1
                       AND json_valid(payload)
                       AND COALESCE(json_extract(payload, '$.live'), 0) != 0
                       AND json_extract(payload, '$.obligation_id') IS NOT NULL",
                )
                .map_err(|error| sql_error("durable_state.maintenance.live_obligations", error))?;
            let ids = statement
                .query_map([task_id], |row| row.get::<_, String>(0))
                .map_err(|error| sql_error("durable_state.maintenance.query_live_obs", error))?;
            ids.collect::<Result<BTreeSet<_>, _>>()
                .map_err(|error| sql_error("durable_state.maintenance.read_live_obs", error))?
        };
        let before = task.obligations.len();
        task.obligations.retain(|obligation| {
            obligation.requires_resolution() || live_obligation_ids.contains(&obligation.id)
        });
        let pruned = before.saturating_sub(task.obligations.len());
        if pruned == 0 {
            continue;
        }
        let encoded =
            serde_json::to_string(&task).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.maintenance.encode_compacted_task",
                message: error.to_string(),
            })?;
        tx.execute(
            "UPDATE agent_tasks SET payload = ?1 WHERE task_id = ?2",
            [&encoded, task_id],
        )
        .map_err(|error| sql_error("durable_state.maintenance.update_compacted_task", error))?;
        let roots = crate::prompt_attachment_storage::ref_index::active_attachment_roots();
        crate::prompt_attachment_storage::ref_index::replace_refs_from_json(
            tx,
            crate::prompt_attachment_storage::ref_index::OWNER_AGENT_TASK,
            task_id,
            (!task.room_id.is_empty()).then_some(task.room_id.as_str()),
            (!task.agent_id.is_empty()).then_some(task.agent_id.as_str()),
            &encoded,
            &roots,
        )
        .map_err(|error| {
            sql_error(
                "durable_state.maintenance.reindex_compacted_task_refs",
                error,
            )
        })?;
        removed.compacted_tasks += 1;
        removed.pruned_obligations += pruned as u64;
    }
    Ok(removed)
}

fn prune_closed_registrations(
    tx: &Transaction<'_>,
    ids: &[String],
    cutoff_ms: u64,
) -> Result<Removed, DaemonError> {
    let mut statement = tx
        .prepare_cached(&DELETE_CLOSED_REGISTRATION)
        .map_err(|error| sql_error("durable_state.maintenance.delete_closed_regs", error))?;
    let mut delete_label = tx
        .prepare_cached(DELETE_CLOSED_REGISTRATION_LABEL)
        .map_err(|error| sql_error("durable_state.maintenance.delete_closed_reg_labels", error))?;
    let mut removed = Removed::default();
    for id in ids {
        let deleted = statement
            .execute(named_params! { ":id": id, ":cutoff_ms": sql_i64(cutoff_ms) })
            .map_err(|error| sql_error("durable_state.maintenance.delete_closed_regs", error))?;
        if deleted > 0 {
            delete_label.execute([id]).map_err(|error| {
                sql_error("durable_state.maintenance.delete_closed_reg_labels", error)
            })?;
        }
        removed.pruned_registrations += deleted as u64;
    }
    Ok(removed)
}

fn collect_gauges(
    connection: &Connection,
    db_path: &Path,
) -> Result<DurableStorageGauges, DaemonError> {
    let page_size = non_negative_u64(
        connection
            .query_row("PRAGMA page_size", [], |row| row.get::<_, i64>(0))
            .map_err(|error| sql_error("durable_state.gauges.page_size", error))?,
    );
    let page_count = non_negative_u64(
        connection
            .query_row("PRAGMA page_count", [], |row| row.get::<_, i64>(0))
            .map_err(|error| sql_error("durable_state.gauges.page_count", error))?,
    );
    let freelist_pages = non_negative_u64(
        connection
            .query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))
            .map_err(|error| sql_error("durable_state.gauges.freelist_count", error))?,
    );
    let (tasks_total, tasks_active, tasks_settled) = connection
        .query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN state IS NULL OR state NOT IN ('done', 'cancelled') THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state IN ('done', 'cancelled') AND terminal_outcome_recorded = 1 AND owes_resolution = 0 THEN 1 ELSE 0 END), 0)
             FROM agent_tasks",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
        )
        .map_err(|error| sql_error("durable_state.gauges.agent_tasks", error))?;
    let (obligations_open, obligations_closed) = connection
        .query_row(
            "SELECT
                COALESCE(SUM(CASE
                    WHEN o.type = 'object' AND (
                        json_extract(o.value, '$.status') IN ('open', 'settling')
                        OR (json_extract(o.value, '$.status') = 'failed'
                            AND json_extract(o.value, '$.dispatch_state') IS NOT 'rejected')
                    ) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE
                    WHEN o.type = 'object' AND NOT (
                        json_extract(o.value, '$.status') IN ('open', 'settling')
                        OR (json_extract(o.value, '$.status') = 'failed'
                            AND json_extract(o.value, '$.dispatch_state') IS NOT 'rejected')
                    ) THEN 1 ELSE 0 END), 0)
             FROM agent_tasks t, json_each(t.payload, '$.obligations') o
             WHERE t.obligated = 1 AND json_valid(t.payload)",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| sql_error("durable_state.gauges.agent_obligations", error))?;
    let (registrations_total, registrations_live) = connection
        .query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN json_valid(payload) AND COALESCE(json_extract(payload, '$.live'), 0) != 0 THEN 1 ELSE 0 END), 0)
             FROM agent_registrations",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| sql_error("durable_state.gauges.agent_registrations", error))?;

    let file_bytes = fs::metadata(db_path).map(|meta| meta.len()).unwrap_or(0);
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_bytes = fs::metadata(Path::new(&wal_os))
        .map(|meta| meta.len())
        .unwrap_or(0);

    let agent_registrations_total = non_negative_u64(registrations_total);
    let agent_registrations_live = non_negative_u64(registrations_live);
    Ok(DurableStorageGauges {
        db_bytes: page_count.saturating_mul(page_size),
        file_bytes,
        wal_bytes,
        page_size,
        page_count,
        freelist_pages,
        reclaimable_bytes: freelist_pages.saturating_mul(page_size),
        agent_tasks_total: non_negative_u64(tasks_total),
        agent_tasks_active: non_negative_u64(tasks_active),
        agent_tasks_settled: non_negative_u64(tasks_settled),
        agent_obligations_open: non_negative_u64(obligations_open),
        agent_obligations_closed: non_negative_u64(obligations_closed),
        agent_registrations_total,
        agent_registrations_live,
        agent_registrations_closed: agent_registrations_total
            .saturating_sub(agent_registrations_live),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;

    fn seed_task(
        db: &Connection,
        task_id: &str,
        state: &str,
        last_progress_at_ms: u64,
        obligations: serde_json::Value,
    ) {
        let payload = serde_json::json!({
            "task_id": task_id,
            "room_id": "room-1",
            "owner_user_id": "owner-1",
            "agent_id": "agent-1",
            "prompt_id": task_id,
            "provider_run_id": "run-1",
            "revision": 2,
            "blocked_revision": 0,
            "state": state,
            "reason": "done",
            "obligations": obligations,
            "wait": null,
            "last_progress_at_ms": last_progress_at_ms,
            "correction_used": false,
            "pending_prompt_id": null,
        });
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,'room-1','agent-1',?1,?2,1)",
            params![task_id, payload.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn maintenance_prunes_orphaned_closed_registrations_and_preserves_peer_follows() {
        let temp = TestTempDir::new("storage-maintenance-regs");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;
        seed_task(
            &db,
            "old-peer-holder",
            "done",
            old_ms,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('peer-live','old-peer-holder',?1)",
            [serde_json::json!({
                "id": "peer-live",
                "task_id": "old-peer-holder",
                "source_id": "peer-agent",
                "obligation_id": null,
                "source_cursor": 0,
                "live": true,
                "peer": true,
            })
            .to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('orphan-dead','missing-task',?1)",
            [serde_json::json!({
                "id": "orphan-dead",
                "task_id": "missing-task",
                "source_id": "child-1",
                "obligation_id": null,
                "source_cursor": 0,
                "live": false,
                "peer": false,
            })
            .to_string()],
        )
        .unwrap();
        drop(db);

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.pruned_tasks, 0, "live peer registration pins task");
        assert_eq!(
            outcome.pruned_registrations, 1,
            "orphaned closed registration must be pruned"
        );
        let gauges = store.durable_storage_gauges().unwrap();
        assert_eq!(gauges.agent_tasks_total, 1);
        assert_eq!(gauges.agent_registrations_total, 1);
        assert_eq!(gauges.agent_registrations_live, 1);
        assert_eq!(gauges.agent_registrations_closed, 0);
    }

    #[test]
    fn row_3025_maintenance_prunes_closed_and_task_registration_labels_and_keeps_live_labels() {
        let temp = TestTempDir::new("storage-maintenance-reg-labels");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;
        // 1) Retained task pinned by a living registration whose label must stay.
        seed_task(
            &db,
            "old-peer-holder",
            "done",
            old_ms,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('peer-live','old-peer-holder',?1)",
            [serde_json::json!({
                "id": "peer-live",
                "task_id": "old-peer-holder",
                "source_id": "peer-agent",
                "obligation_id": null,
                "source_cursor": 0,
                "live": true,
                "peer": true,
            })
            .to_string()],
        )
        .unwrap();
        // 2) Closed orphaned registration pruned by `prune_closed_registrations`.
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('orphan-dead','missing-task',?1)",
            [serde_json::json!({
                "id": "orphan-dead",
                "task_id": "missing-task",
                "source_id": "child-1",
                "obligation_id": null,
                "source_cursor": 0,
                "live": false,
                "peer": false,
            })
            .to_string()],
        )
        .unwrap();
        // 3) Old finished task pruned by `prune_old_finished_tasks` (with a newer task above it).
        seed_task(&db, "old-done-task", "done", old_ms, serde_json::json!([]));
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('task-reg','old-done-task',?1)",
            [serde_json::json!({
                "id": "task-reg",
                "task_id": "old-done-task",
                "source_id": "peer-2",
                "obligation_id": null,
                "source_cursor": 0,
                "live": false,
                "peer": true,
            })
            .to_string()],
        )
        .unwrap();
        seed_task(
            &db,
            "newest-running",
            "working",
            old_ms + 100,
            serde_json::json!([]),
        );
        drop(db);

        store
            .set_agent_registration_label("peer-live", "agent worker-live")
            .unwrap();
        store
            .set_agent_registration_label("orphan-dead", "agent worker-orphan")
            .unwrap();
        store
            .set_agent_registration_label("task-reg", "agent worker-old-task")
            .unwrap();

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.pruned_tasks, 1, "old-done-task must be pruned");
        assert_eq!(
            outcome.pruned_registrations, 2,
            "both closed registrations must be pruned"
        );
        let labels = store
            .agent_registration_labels(&[
                "peer-live".into(),
                "orphan-dead".into(),
                "task-reg".into(),
            ])
            .unwrap();
        assert_eq!(
            labels.get("peer-live").map(String::as_str),
            Some("agent worker-live"),
            "living registration label must stay: {labels:?}"
        );
        assert!(
            !labels.contains_key("orphan-dead"),
            "closed orphaned registration label must be pruned: {labels:?}"
        );
        assert!(
            !labels.contains_key("task-reg"),
            "pruned task registration label must be pruned: {labels:?}"
        );
    }

    #[test]
    fn maintenance_is_idempotent_after_backlog_is_cleared() {
        let temp = TestTempDir::new("storage-maintenance-idempotent");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;
        for index in 0..10 {
            seed_task(
                &db,
                &format!("old-{index}"),
                "done",
                old_ms + index,
                serde_json::json!([]),
            );
        }
        // The agent's newest task is never pruned; keep a running one above the backlog.
        seed_task(
            &db,
            "newest-running",
            "working",
            old_ms + 100,
            serde_json::json!([]),
        );
        drop(db);

        let first = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(first.pruned_tasks, 10);
        assert_eq!(first.gauges.agent_tasks_total, 1);

        let second = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(second.pruned_tasks, 0);
        assert_eq!(second.pruned_obligations, 0);
        assert_eq!(second.pruned_registrations, 0);
        assert_eq!(second.compacted_tasks, 0);
    }

    fn seed_task_for(
        db: &Connection,
        agent_id: &str,
        task_id: &str,
        state: &str,
        reason: &str,
        last_progress_at_ms: u64,
        obligations: serde_json::Value,
    ) {
        let room_id = "room-1";
        let payload = serde_json::json!({
            "task_id": task_id,
            "room_id": room_id,
            "owner_user_id": "owner-1",
            "agent_id": agent_id,
            "prompt_id": task_id,
            "provider_run_id": "run-1",
            "revision": 2,
            "blocked_revision": 0,
            "state": state,
            "reason": reason,
            "obligations": obligations,
            "wait": null,
            "last_progress_at_ms": last_progress_at_ms,
            "correction_used": false,
            "pending_prompt_id": null,
        });
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,?2,?3,?1,?4,1)",
            params![task_id, room_id, agent_id, payload.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn maintenance_preserves_settled_reply_request_occurrences_and_monotonic_cursor() {
        let temp = TestTempDir::new("storage-maintenance-reply-occurrences");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;

        db.execute(
            "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(1,'room-1','agent-1','caller','occ-1',?1)",
            [serde_json::json!({"reply_requested": true, "state": "delivered"}).to_string()],
        )
        .unwrap();
        let reply_task_id = "agent-event-agent-1-1";
        seed_task_for(
            &db,
            "agent-1",
            reply_task_id,
            "done",
            "done",
            old_ms,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success,public_answer) VALUES('room-1',?1,?2,1,'\"ok\"')",
            params![reply_task_id, format!("task-terminal-{reply_task_id}")],
        )
        .unwrap();

        seed_task_for(
            &db,
            "agent-1",
            "ordinary-1",
            "done",
            "done",
            old_ms + 1,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success,public_answer) VALUES('room-1','ordinary-1','task-terminal-ordinary-1',1,'\"ok\"')",
            [],
        )
        .unwrap();
        // The agent's newest task is never pruned; keep a running one above both.
        seed_task_for(
            &db,
            "agent-1",
            "newest-running",
            "working",
            "working",
            old_ms + 2,
            serde_json::json!([]),
        );
        drop(db);

        let cursor_before = store.agent_source_cursor().unwrap();
        assert!(cursor_before >= 2);
        assert!(store.agent_unsettled_reply_recipients().unwrap().is_empty());

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.pruned_tasks, 2);
        assert!(
            store.agent_unsettled_reply_recipients().unwrap().is_empty(),
            "pruning a settled reply task must not delete the agent_source_occurrences row proving settlement"
        );
        assert!(
            store.agent_source_cursor().unwrap() >= cursor_before,
            "agent_source_cursor must stay monotonic after pruning the newest task occurrence"
        );
    }

    #[test]
    fn maintenance_handles_settled_and_unsettled_agent_reply_turns_correctly() {
        let temp = TestTempDir::new("storage-maintenance-reply-turns");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;

        // Seq 10: normal settled reply turn (settled in agent_source_occurrences, NO agent_reply_turn_outcomes row)
        db.execute(
            "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(10,'room-1','agent-1','caller','occ-10',?1)",
            [serde_json::json!({"reply_requested": true, "state": "delivered"}).to_string()],
        )
        .unwrap();
        seed_task_for(
            &db,
            "agent-1",
            "task-settled-normal",
            "done",
            "done",
            old_ms,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_reply_turns(sequence,task_id,started_by_request) VALUES(10,'task-settled-normal',0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success,public_answer) VALUES('room-1','agent-event-agent-1-10','reply-terminal-10',1,'\"ok\"')",
            [],
        )
        .unwrap();

        // Seq 11: unsettled reply turn (submitting/uncertain, seen=1 in agent_reply_turn_outcomes, NO occurrence yet)
        db.execute(
            "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(11,'room-1','agent-1','caller','occ-11',?1)",
            [serde_json::json!({"reply_requested": true, "state": "submitting"}).to_string()],
        )
        .unwrap();
        seed_task_for(
            &db,
            "agent-1",
            "task-unsettled-seen",
            "done",
            "done",
            old_ms + 1,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_reply_turns(sequence,task_id,started_by_request) VALUES(11,'task-unsettled-seen',0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_reply_turn_outcomes(sequence,success,public_answer,seen,reread) VALUES(11,1,'\"ok\"',1,0)",
            [],
        )
        .unwrap();

        // Seq 12: settled reply turn that ALSO had an agent_reply_turn_outcomes row
        db.execute(
            "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(12,'room-1','agent-1','caller','occ-12',?1)",
            [serde_json::json!({"reply_requested": true, "state": "delivered"}).to_string()],
        )
        .unwrap();
        seed_task_for(
            &db,
            "agent-1",
            "task-settled-with-outcome",
            "done",
            "done",
            old_ms + 2,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_reply_turns(sequence,task_id,started_by_request) VALUES(12,'task-settled-with-outcome',0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_reply_turn_outcomes(sequence,success,public_answer,seen,reread) VALUES(12,1,'\"ok\"',1,0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success,public_answer) VALUES('room-1','agent-event-agent-1-12','reply-terminal-12',1,'\"ok\"')",
            [],
        )
        .unwrap();
        // The agent's newest task is never pruned; keep a running one above the reply turns.
        seed_task_for(
            &db,
            "agent-1",
            "newest-running",
            "working",
            "working",
            old_ms + 3,
            serde_json::json!([]),
        );
        drop(db);

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.pruned_tasks, 0, "reply turns keep their tasks");
        let remaining = store.agent_tasks(Some("room-1"), Some("agent-1")).unwrap();
        assert_eq!(remaining.len(), 4);
        assert!(remaining.iter().any(|t| t.task_id == "task-unsettled-seen"));
        let db = Connection::open(store.path()).unwrap();
        let outcome_seqs: Vec<i64> = db
            .prepare("SELECT sequence FROM agent_reply_turn_outcomes ORDER BY sequence")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(outcome_seqs, vec![11, 12]);
        let answer: String = db
            .query_row(
                "SELECT public_answer FROM agent_reply_turn_outcomes WHERE sequence=12",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(answer, r#""ok""#);
    }

    #[test]
    fn maintenance_preserves_latest_resumed_task_above_pinned_stopped_by_owner_task() {
        let temp = TestTempDir::new("storage-maintenance-owner-stop-shield");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;

        // Older owner-stopped Done task pinned by a live peer registration.
        seed_task_for(
            &db,
            "agent-1",
            "old-pinned-stopped",
            "done",
            "Stopped by you",
            old_ms,
            serde_json::json!([]),
        );
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('pin-stop','old-pinned-stopped',?1)",
            [serde_json::json!({
                "id": "pin-stop",
                "task_id": "old-pinned-stopped",
                "source_id": "peer-1",
                "obligation_id": null,
                "source_cursor": 0,
                "live": true,
                "peer": true,
            })
            .to_string()],
        )
        .unwrap();
        seed_task_for(
            &db,
            "agent-1",
            "resumed-mid",
            "done",
            "done",
            old_ms + 1,
            serde_json::json!([]),
        );
        seed_task_for(
            &db,
            "agent-1",
            "resumed-latest",
            "done",
            "done",
            old_ms + 2,
            serde_json::json!([]),
        );
        drop(db);

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.pruned_tasks, 1, "only resumed-mid should prune");

        let remaining = store.agent_tasks(Some("room-1"), Some("agent-1")).unwrap();
        assert_eq!(
            remaining.last().map(|t| t.task_id.as_str()),
            Some("resumed-latest"),
            "latest resumed non-stopped task must stay so older pinned stopped_by_owner task never becomes tasks.last()"
        );
        assert!(!remaining.last().unwrap().stopped_by_owner());
    }

    #[test]
    fn maintenance_never_prunes_an_agents_newest_settled_task() {
        let temp = TestTempDir::new("storage-maintenance-keep-newest");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;

        // A sender whose only task is an old Done turn: delivery-failure notices look for a task
        // of the sender in the room to know it is an agent of this kernel.
        seed_task_for(
            &db,
            "sender",
            "sender-only",
            "done",
            "done",
            old_ms,
            serde_json::json!([]),
        );
        // An ancestor whose newest task was cancelled (not by the owner): decision holders treat
        // it as ended only while that cancelled task is its newest task.
        seed_task_for(
            &db,
            "ancestor",
            "ancestor-older-done",
            "done",
            "done",
            old_ms + 1,
            serde_json::json!([]),
        );
        seed_task_for(
            &db,
            "ancestor",
            "ancestor-newest-cancelled",
            "cancelled",
            "deadline reached",
            old_ms + 2,
            serde_json::json!([]),
        );
        drop(db);

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(
            outcome.pruned_tasks, 1,
            "only the ancestor's older Done task may be pruned"
        );
        let sender = store.agent_tasks(Some("room-1"), Some("sender")).unwrap();
        assert_eq!(
            sender.iter().map(|t| t.task_id.as_str()).collect::<Vec<_>>(),
            vec!["sender-only"],
            "an agent's newest settled task must stay so it is still known as an agent of this kernel"
        );
        let ancestor = store.agent_tasks(Some("room-1"), Some("ancestor")).unwrap();
        assert_eq!(
            ancestor.last().map(|t| t.task_id.as_str()),
            Some("ancestor-newest-cancelled"),
            "the newest task must stay tasks.last() so an ended agent stays ended"
        );
    }

    #[test]
    fn maintenance_does_not_starve_behind_unprunable_or_already_compacted_rows() {
        let temp = TestTempDir::new("storage-maintenance-no-starvation");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;

        // 4 older unprunable latest owner-stopped tasks occupy the lowest rowids.
        for i in 0..4 {
            seed_task_for(
                &db,
                &format!("stopped-agent-{i}"),
                &format!("stopped-task-{i}"),
                "cancelled",
                "Stopped by you",
                old_ms + i,
                serde_json::json!([]),
            );
        }
        // 3 prunable old tasks at higher rowids, below the agent's newest (never pruned) task.
        for i in 0..4 {
            seed_task_for(
                &db,
                "agent-prunable",
                &format!("prunable-{i}"),
                "done",
                "done",
                old_ms + 10 + i,
                serde_json::json!([]),
            );
        }
        // 4 older already-compacted obligated tasks (only 1 open obligation, 0 closed) at lower rowids.
        let open_only = serde_json::json!([{
            "id": "ob-open",
            "kind": "timer",
            "status": "open",
            "dispatch_state": "accepted",
            "detail": "pending"
        }]);
        for i in 0..4 {
            seed_task_for(
                &db,
                &format!("compacted-agent-{i}"),
                &format!("already-compacted-{i}"),
                "done",
                "done",
                old_ms + 20 + i,
                open_only.clone(),
            );
        }
        // 2 tasks that STILL have a closed obligation to compact at higher rowids.
        let mixed = serde_json::json!([
            {"id": "ob-open", "kind": "timer", "status": "open", "dispatch_state": "accepted", "detail": "pending"},
            {"id": "ob-closed", "kind": "timer", "status": "fulfilled", "dispatch_state": "accepted", "detail": "done"}
        ]);
        for i in 0..2 {
            seed_task_for(
                &db,
                &format!("needs-compact-agent-{i}"),
                &format!("needs-compact-{i}"),
                "done",
                "done",
                old_ms + 30 + i,
                mixed.clone(),
            );
        }
        drop(db);

        let policy = StorageRetentionPolicy {
            batch_limit: 1,
            pass_limit: 2,
            ..StorageRetentionPolicy::default()
        };
        let first = store.maintain_storage(now_ms, policy).unwrap();
        assert_eq!(
            first.pruned_tasks, 2,
            "pruning must not starve behind unprunable low-rowid tasks"
        );
        assert_eq!(
            first.compacted_tasks, 2,
            "compaction must not starve behind already-compacted low-rowid tasks"
        );
        assert_eq!(first.pruned_obligations, 2);

        let second = store.maintain_storage(now_ms, policy).unwrap();
        assert_eq!(second.pruned_tasks, 1);
        assert_eq!(second.compacted_tasks, 0);
    }

    #[test]
    fn maintenance_tolerates_malformed_json_in_wakes_and_registrations() {
        let temp = TestTempDir::new("storage-maintenance-malformed-json");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;

        seed_task_for(
            &db,
            "agent-1",
            "task-bad-wake",
            "done",
            "done",
            old_ms,
            serde_json::json!([]),
        );
        // Drop agent_wakes expression indexes in this test DB so we can seed a legacy/corrupt
        // non-JSON wake payload and prove maintenance guards json_extract with json_valid.
        db.execute_batch(
            "DROP INDEX IF EXISTS agent_wakes_room_armed;
             DROP INDEX IF EXISTS agent_wakes_state;
             DROP INDEX IF EXISTS agent_wakes_live_task;",
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_wakes(id,task_id,room_id,agent_id,payload) VALUES('wake-bad','task-bad-wake','room-1','agent-1','{corrupt')",
            [],
        )
        .unwrap();

        let mixed = serde_json::json!([
            {"id": "ob-open", "kind": "timer", "status": "open", "dispatch_state": "accepted", "detail": "pending"},
            {"id": "ob-closed", "kind": "timer", "status": "fulfilled", "dispatch_state": "accepted", "detail": "done"}
        ]);
        seed_task_for(
            &db,
            "agent-2",
            "task-bad-reg",
            "done",
            "done",
            old_ms + 1,
            mixed.clone(),
        );
        db.execute(
            "INSERT INTO agent_registrations(id,task_id,payload) VALUES('reg-bad','task-bad-reg','{corrupt')",
            [],
        )
        .unwrap();

        seed_task_for(
            &db,
            "agent-3",
            "task-good-old",
            "done",
            "done",
            old_ms + 2,
            serde_json::json!([]),
        );
        seed_task_for(
            &db,
            "agent-3",
            "task-good-newest",
            "working",
            "working",
            old_ms + 2,
            serde_json::json!([]),
        );
        seed_task_for(
            &db,
            "agent-4",
            "task-good-compact",
            "done",
            "done",
            old_ms + 3,
            mixed,
        );
        drop(db);

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .expect("malformed JSON in wakes or registrations must not abort maintenance");
        assert_eq!(outcome.pruned_tasks, 1);
        assert_eq!(outcome.compacted_tasks, 1);
        assert_eq!(
            store
                .agent_tasks(Some("room-1"), Some("agent-1"))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store.agent_tasks(Some("room-1"), Some("agent-2")).unwrap()[0]
                .obligations
                .len(),
            2,
            "task with corrupt registration must not be compacted"
        );
        assert_eq!(
            store.agent_tasks(Some("room-1"), Some("agent-4")).unwrap()[0]
                .obligations
                .len(),
            1
        );
    }

    #[test]
    fn maintenance_keeps_delegated_words_beyond_the_task_count_limit() {
        let temp = TestTempDir::new("storage-maintenance-delegation");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let now = SETTLED_TASK_RETENTION_MS + 10_000;
        for index in 0..=RETAINED_SETTLED_TASKS_PER_AGENT {
            seed_task(
                &db,
                &format!("job-{index}"),
                "done",
                now,
                serde_json::json!([]),
            );
        }
        db.execute(
            "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(1,'room-1','agent-1','caller','occ-1',?1)",
            [serde_json::json!({"kind":"message","payload":{"message":"first words"}}).to_string()],
        ).unwrap();
        db.execute(
            "INSERT INTO agent_delegation_messages VALUES(1,'job-0','job-0')",
            [],
        )
        .unwrap();
        store
            .maintain_storage(now, StorageRetentionPolicy::default())
            .unwrap();
        let words: String = db
            .query_row(
                "SELECT json_extract(i.payload,'$.payload.message')
             FROM agent_delegation_messages m JOIN agent_inbox i USING(sequence)
             JOIN agent_tasks t ON t.task_id=m.task_id WHERE t.task_id='job-0'",
                [],
                |r| r.get(0),
            )
            .expect("read the first delegated message by its task");
        assert_eq!(words, "first words");
    }

    #[test]
    fn maintenance_keeps_an_agents_newest_settled_tasks_inside_the_window() {
        let temp = TestTempDir::new("storage-maintenance-keep-recent");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let now_ms = SETTLED_TASK_RETENTION_MS + 10_000;
        let recent_ms = now_ms - 1_000;
        let settled = RETAINED_SETTLED_TASKS_PER_AGENT + 6;
        for index in 0..settled {
            seed_task(
                &db,
                &format!("recent-{index:03}"),
                "done",
                recent_ms,
                serde_json::json!([]),
            );
        }
        drop(db);

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.pruned_tasks, 6, "only tasks past the newest 64 go");
        let kept = store.agent_tasks(Some("room-1"), Some("agent-1")).unwrap();
        assert_eq!(kept.len(), RETAINED_SETTLED_TASKS_PER_AGENT);
        assert_eq!(kept[0].task_id, "recent-006");
    }

    /// Row 700: one pass over a large backlog held the sole writer in one transaction, so
    /// every write a session or App path queued waited for the whole pass.
    #[test]
    fn maintenance_lets_queued_writes_commit_between_batches() {
        let temp = TestTempDir::new("storage-maintenance-yields-writer");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;
        for index in 0..400u64 {
            let task_id = format!("old-{index:03}");
            seed_task(&db, &task_id, "done", old_ms + index, serde_json::json!([]));
            for wake in 0..4 {
                db.execute(
                    "INSERT INTO agent_wakes(id,task_id,room_id,agent_id,payload) VALUES(?1,?2,'room-1','agent-1',?3)",
                    params![
                        format!("wake-{index}-{wake}"),
                        task_id,
                        serde_json::json!({"state": "finished", "detail": "x".repeat(1_000)})
                            .to_string()
                    ],
                )
                .unwrap();
            }
        }
        seed_task(
            &db,
            "newest-running",
            "working",
            old_ms + 1_000,
            serde_json::json!([]),
        );
        let count_tasks = |db: &Connection| -> u64 {
            let count: i64 = db
                .query_row("SELECT COUNT(*) FROM agent_tasks", [], |row| row.get(0))
                .unwrap();
            non_negative_u64(count)
        };
        let before = count_tasks(&db);
        drop(db);

        let pass_done = std::sync::atomic::AtomicBool::new(false);
        let start = std::sync::Barrier::new(2);
        let (outcome, seen) = std::thread::scope(|scope| {
            let neighbour = scope.spawn(|| {
                let db = Connection::open(store.path()).unwrap();
                let mut seen = Vec::new();
                start.wait();
                while !pass_done.load(std::sync::atomic::Ordering::Acquire) {
                    let started = std::time::Instant::now();
                    store
                        .append_event("test.maintenance_neighbour", None, serde_json::json!({}))
                        .unwrap();
                    seen.push((started.elapsed(), count_tasks(&db)));
                }
                seen
            });
            start.wait();
            let outcome = store
                .maintain_storage(now_ms, StorageRetentionPolicy::default())
                .unwrap();
            pass_done.store(true, std::sync::atomic::Ordering::Release);
            (outcome, neighbour.join().unwrap())
        });

        assert_eq!(outcome.pruned_tasks, DEFAULT_PASS_LIMIT as u64);
        let after = before - outcome.pruned_tasks;
        let slowest = seen.iter().map(|(waited, _)| *waited).max();
        assert!(
            seen.iter()
                .any(|(_, tasks)| *tasks < before && *tasks > after),
            "no neighbour write committed while the pass was part done ({} writes, slowest {slowest:?}, tasks seen {:?})",
            seen.len(),
            seen.iter().map(|(_, tasks)| *tasks).collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn maintenance_batches_find_every_row_through_an_index() {
        let temp = TestTempDir::new("storage-maintenance-indexed-batches");
        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        let db = Connection::open(store.path()).unwrap();
        let statements = [
            PRUNABLE_TASK.as_str(),
            COMPACTABLE_TASK.as_str(),
            DELETE_CLOSED_REGISTRATION.as_str(),
            DELETE_CLOSED_REGISTRATION_LABEL,
            DELETE_TASK_REGISTRATION_LABELS,
            DELETE_TASK_REGISTRATIONS,
            DELETE_TERMINAL_OCCURRENCE,
        ]
        .into_iter()
        .chain(TASK_ROW_DELETES.iter().map(|(_, sql)| *sql));
        for sql in statements {
            let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            // The plan does not depend on values, so the parameters stay unbound.
            let mut rows = statement.raw_query();
            let mut plan: Vec<String> = Vec::new();
            while let Some(row) = rows.next().unwrap() {
                plan.push(row.get(3).unwrap());
            }
            for step in &plan {
                let scans_table = step.starts_with("SCAN ")
                    && !step.contains("VIRTUAL TABLE")
                    && !step.starts_with("SCAN (subquery");
                assert!(
                    !scans_table && !step.ends_with("(room_id=?)"),
                    "a writer batch must reach each row through an index on it: {step}\n{plan:#?}\n{sql}"
                );
            }
        }
    }

    #[test]
    fn compacting_old_task_obligations_reindexes_managed_attachment_refs() {
        use crate::prompt_attachment_storage::{
            normalize_managed_attachment_path, ref_index, ManagedAttachmentRoots,
            INLINE_PROMPT_ATTACHMENT_DIR,
        };

        let temp = TestTempDir::new("storage-maintenance-task-attachment-refs");
        let state_inline_root = temp.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = temp
            .path()
            .join("legacy")
            .join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let room_dir = state_inline_root.join("room-1").join("agent-compact");
        std::fs::create_dir_all(&room_dir).unwrap();
        let kept_file = room_dir.join("1-0-kept.txt");
        let pruned_file = room_dir.join("2-0-pruned.txt");
        std::fs::write(&kept_file, "kept").unwrap();
        std::fs::write(&pruned_file, "pruned").unwrap();
        let canonical_kept =
            normalize_managed_attachment_path(kept_file.to_str().unwrap(), &roots).unwrap();
        let canonical_pruned =
            normalize_managed_attachment_path(pruned_file.to_str().unwrap(), &roots).unwrap();

        let store = DurableKernelStateStore::open(temp.path().join("state.sqlite")).unwrap();
        store.set_attachment_roots_for_tests(roots.clone());
        let old_ms = 1_000;
        let now_ms = old_ms + SETTLED_TASK_RETENTION_MS + 10_000;
        let db = Connection::open(store.path()).unwrap();
        let obligations = serde_json::json!([
            {
                "id": "ob-open",
                "kind": "timer",
                "status": "open",
                "dispatch_state": "accepted",
                "resource_id": serde_json::json!({"url": format!("file://{}", kept_file.display())}).to_string()
            },
            {
                "id": "ob-closed",
                "kind": "timer",
                "status": "fulfilled",
                "dispatch_state": "accepted",
                "resource_id": serde_json::json!({"url": format!("file://{}", pruned_file.display())}).to_string()
            }
        ]);
        seed_task_for(
            &db,
            "agent-compact",
            "task-compact",
            "done",
            "done",
            old_ms,
            obligations,
        );
        let payload: String = db
            .query_row(
                "SELECT payload FROM agent_tasks WHERE task_id = 'task-compact'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        ref_index::replace_refs_from_json(
            &db,
            ref_index::OWNER_AGENT_TASK,
            "task-compact",
            Some("room-1"),
            Some("agent-compact"),
            &payload,
            &roots,
        )
        .unwrap();
        drop(db);

        assert!(store
            .is_managed_attachment_referenced(&canonical_kept)
            .unwrap());
        assert!(store
            .is_managed_attachment_referenced(&canonical_pruned)
            .unwrap());

        let outcome = store
            .maintain_storage(now_ms, StorageRetentionPolicy::default())
            .unwrap();
        assert_eq!(outcome.compacted_tasks, 1);
        assert!(
            store
                .is_managed_attachment_referenced(&canonical_kept)
                .unwrap(),
            "open obligation attachment ref must remain indexed after task compaction"
        );
        assert!(
            !store
                .is_managed_attachment_referenced(&canonical_pruned)
                .unwrap(),
            "pruned obligation attachment ref must be removed after task compaction"
        );
    }
}
