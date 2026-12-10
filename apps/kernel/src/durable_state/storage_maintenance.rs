//! Bounded retention, compaction, and size/row-count gauges for durable agent
//! task history on the sole SQLite writer.
use super::{
    agent_lifecycle::{AgentObligation, AgentTaskExecution, HANDING_OVER_REASON},
    reclaim_unused_pages_on_connection, storage_full, DurableKernelStateStore,
    DurableWriterRequest, FINISHED_RETENTION_MS,
};
use crate::error::DaemonError;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::mpsc;

/// Default retention window for settled tasks and closed obligations (24 hours).
pub(crate) const SETTLED_TASK_RETENTION_MS: u64 = FINISHED_RETENTION_MS;
/// Maximum recent settled tasks kept per `(room_id, agent_id)` within the age window.
pub(crate) const RETAINED_SETTLED_TASKS_PER_AGENT: usize = 64;
/// Upper bound on rows pruned or compacted in a single writer transaction.
pub(crate) const DEFAULT_PRUNE_BATCH_LIMIT: usize = 256;
/// Upper bound on freelist pages reclaimed per maintenance pass.
pub(crate) const DEFAULT_RECLAIM_PAGES: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StorageRetentionPolicy {
    pub settled_task_retention_ms: u64,
    pub max_retained_settled_tasks_per_agent: usize,
    pub batch_limit: usize,
    pub reclaim_pages: u32,
}

impl Default for StorageRetentionPolicy {
    fn default() -> Self {
        Self {
            settled_task_retention_ms: SETTLED_TASK_RETENTION_MS,
            max_retained_settled_tasks_per_agent: RETAINED_SETTLED_TASKS_PER_AGENT,
            batch_limit: DEFAULT_PRUNE_BATCH_LIMIT,
            reclaim_pages: DEFAULT_RECLAIM_PAGES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DurableStorageGauges {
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
pub(crate) struct DurableStorageMaintenanceOutcome {
    pub pruned_tasks: u64,
    pub pruned_obligations: u64,
    pub pruned_registrations: u64,
    pub compacted_tasks: u64,
    pub incremental_vacuum_supported: bool,
    pub reclaimed_pages: u64,
    pub gauges: DurableStorageGauges,
}

pub(super) struct StorageMaintenanceRequest {
    now_ms: u64,
    policy: StorageRetentionPolicy,
    db_path: std::path::PathBuf,
    response: mpsc::Sender<Result<DurableStorageMaintenanceOutcome, DaemonError>>,
}

impl std::fmt::Debug for StorageMaintenanceRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageMaintenanceRequest")
            .field("now_ms", &self.now_ms)
            .field("policy", &self.policy)
            .finish()
    }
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

impl DurableKernelStateStore {
    /// Runs one bounded retention, compaction, incremental-vacuum, and gauge
    /// collection pass on the sole durable writer.
    pub(crate) fn maintain_storage(
        &self,
        now_ms: u64,
        policy: StorageRetentionPolicy,
    ) -> Result<DurableStorageMaintenanceOutcome, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::StorageMaintenance(Box::new(
                StorageMaintenanceRequest {
                    now_ms,
                    policy,
                    db_path: self.path.clone(),
                    response,
                },
            )))?;
        super::await_writer_response(receiver).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.maintenance.await",
            message: error.to_string(),
        })?
    }

    /// Reads current database size and agent-lifecycle row-count gauges.
    #[cfg(test)]
    pub(crate) fn durable_storage_gauges(&self) -> Result<DurableStorageGauges, DaemonError> {
        let connection = self.lock_connection("durable_state.storage_gauges")?;
        collect_gauges(&connection, &self.path)
    }
}

pub(super) fn execute(connection: &mut Connection, request: StorageMaintenanceRequest) {
    let result = run_maintenance(connection, request.now_ms, request.policy, &request.db_path);
    let _ = request.response.send(result);
}

fn run_maintenance(
    connection: &mut Connection,
    now_ms: u64,
    policy: StorageRetentionPolicy,
    db_path: &Path,
) -> Result<DurableStorageMaintenanceOutcome, DaemonError> {
    let cutoff_ms = now_ms.saturating_sub(policy.settled_task_retention_ms);
    let (pruned_tasks, pruned_obligations, pruned_registrations, compacted_tasks) = {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| sql_error("durable_state.maintenance.begin", error))?;
        let task_counts = prune_settled_tasks(&tx, cutoff_ms, policy)?;
        let (compacted_tasks, compacted_obligations) =
            compact_old_finished_task_obligations(&tx, cutoff_ms, policy.batch_limit)?;
        let dead_registrations = prune_closed_registrations(&tx, cutoff_ms, policy.batch_limit)?;
        tx.commit()
            .map_err(|error| sql_error("durable_state.maintenance.commit", error))?;
        (
            task_counts.pruned_tasks,
            task_counts
                .pruned_obligations
                .saturating_add(compacted_obligations),
            task_counts
                .pruned_registrations
                .saturating_add(dead_registrations),
            compacted_tasks,
        )
    };

    let reclaim = reclaim_unused_pages_on_connection(connection, policy.reclaim_pages)?;
    let reclaimed_pages = reclaim
        .free_pages_before
        .saturating_sub(reclaim.free_pages_after);
    if reclaimed_pages > 0 {
        // Non-blocking passive checkpoint lets the main database file reflect
        // reclaimed pages without stalling readers.
        let _ = connection.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    }

    let gauges = collect_gauges(connection, db_path)?;
    Ok(DurableStorageMaintenanceOutcome {
        pruned_tasks,
        pruned_obligations,
        pruned_registrations,
        compacted_tasks,
        incremental_vacuum_supported: reclaim.supported,
        reclaimed_pages,
        gauges,
    })
}

struct TaskPruneCounts {
    pruned_tasks: u64,
    pruned_obligations: u64,
    pruned_registrations: u64,
}

fn prune_settled_tasks(
    tx: &Transaction<'_>,
    cutoff_ms: u64,
    policy: StorageRetentionPolicy,
) -> Result<TaskPruneCounts, DaemonError> {
    if policy.batch_limit == 0 {
        return Ok(TaskPruneCounts {
            pruned_tasks: 0,
            pruned_obligations: 0,
            pruned_registrations: 0,
        });
    }
    let mut counts = TaskPruneCounts {
        pruned_tasks: 0,
        pruned_obligations: 0,
        pruned_registrations: 0,
    };
    let mut after_rowid = 0i64;
    let batch_limit = policy.batch_limit as u64;
    while counts.pruned_tasks < batch_limit {
        let remaining = batch_limit.saturating_sub(counts.pruned_tasks);
        let candidates: Vec<(i64, String, String, String)> = {
            let mut statement = tx
                .prepare(
                    "WITH eligible AS (
                        SELECT
                            t.rowid AS rowid,
                            t.task_id AS task_id,
                            t.room_id AS room_id,
                            t.agent_id AS agent_id,
                            t.payload AS payload,
                            json_extract(t.payload, '$.reason') AS reason,
                            COALESCE(CAST(json_extract(t.payload, '$.last_progress_at_ms') AS INTEGER), 0) AS progress_ms,
                            ROW_NUMBER() OVER (PARTITION BY t.room_id, t.agent_id ORDER BY t.rowid DESC) AS agent_rank,
                            (SELECT MAX(latest.rowid) FROM agent_tasks latest
                             WHERE latest.room_id = t.room_id AND latest.agent_id = t.agent_id) AS latest_rowid
                        FROM agent_tasks t
                        WHERE t.state IN ('done', 'cancelled')
                          AND t.terminal_outcome_recorded = 1
                          AND t.owes_resolution = 0
                          AND t.pending_prompt_id IS NULL
                          AND json_valid(t.payload)
                          AND COALESCE(json_extract(t.payload, '$.reason'), '') != ?5
                          AND NOT EXISTS (
                              SELECT 1 FROM agent_registrations r
                              WHERE r.task_id = t.task_id
                                AND (NOT json_valid(r.payload) OR COALESCE(json_extract(r.payload, '$.live'), 0) != 0)
                          )
                          AND NOT EXISTS (
                              SELECT 1 FROM agent_registrations r
                              WHERE r.source_id = t.task_id
                                AND (NOT json_valid(r.payload) OR COALESCE(json_extract(r.payload, '$.live'), 0) != 0)
                          )
                          AND NOT EXISTS (
                              SELECT 1 FROM agent_wakes w
                              WHERE w.task_id = t.task_id
                                AND (NOT json_valid(w.payload)
                                     OR json_extract(w.payload, '$.state') IN ('scheduled', 'starting', 'running', 'cancelling'))
                          )
                          AND NOT EXISTS (SELECT 1 FROM agent_held_turn_ends h WHERE h.task_id = t.task_id)
                          AND NOT EXISTS (SELECT 1 FROM agent_interrupted_blocks b WHERE b.task_id = t.task_id)
                          AND NOT EXISTS (
                              SELECT 1 FROM agent_reply_turns rt
                              JOIN agent_inbox i ON i.sequence = rt.sequence
                              WHERE rt.task_id = t.task_id
                                AND NOT EXISTS (
                                    SELECT 1 FROM agent_source_occurrences o
                                    WHERE o.room_id = i.room_id
                                      AND o.source_id = 'agent-event-' || i.agent_id || '-' || i.sequence
                                )
                          )
                    )
                    SELECT rowid, task_id, room_id, payload
                    FROM eligible
                    WHERE rowid > ?1
                      AND (progress_ms <= ?2 OR agent_rank > ?3)
                      -- An agent's newest task is never pruned: whether it has a task at all,
                      -- and what its newest task is (ended, stopped by the owner), stay true.
                      AND rowid <> latest_rowid
                    ORDER BY rowid ASC
                    LIMIT ?4",
                )
                .map_err(|error| sql_error("durable_state.maintenance.select_tasks", error))?;
            let rows = statement
                .query_map(
                    params![
                        after_rowid,
                        sql_i64(cutoff_ms),
                        sql_i64(policy.max_retained_settled_tasks_per_agent as u64),
                        sql_i64(remaining),
                        HANDING_OVER_REASON,
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .map_err(|error| sql_error("durable_state.maintenance.query_tasks", error))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| sql_error("durable_state.maintenance.read_tasks", error))?
        };
        if candidates.is_empty() {
            break;
        }
        for (rowid, task_id, room_id, payload) in candidates {
            after_rowid = rowid;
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
            let regs = tx
                .execute(
                    "DELETE FROM agent_registrations WHERE task_id = ?1",
                    [&task_id],
                )
                .map_err(|error| sql_error("durable_state.maintenance.delete_task_regs", error))?;
            tx.execute(
                "DELETE FROM agent_progress_receipts WHERE task_id = ?1",
                [&task_id],
            )
            .map_err(|error| sql_error("durable_state.maintenance.delete_progress", error))?;
            tx.execute(
                "DELETE FROM agent_task_workflows WHERE task_id = ?1",
                [&task_id],
            )
            .map_err(|error| sql_error("durable_state.maintenance.delete_task_workflows", error))?;
            tx.execute(
                "DELETE FROM agent_delegation_messages WHERE task_id = ?1",
                [&task_id],
            )
            .map_err(|error| {
                sql_error("durable_state.maintenance.delete_delegation_msgs", error)
            })?;
            tx.execute(
                "DELETE FROM agent_reply_turn_outcomes
                 WHERE sequence IN (SELECT sequence FROM agent_reply_turns WHERE task_id = ?1)",
                [&task_id],
            )
            .map_err(|error| sql_error("durable_state.maintenance.delete_reply_outcomes", error))?;
            tx.execute(
                "DELETE FROM agent_reply_turns WHERE task_id = ?1",
                [&task_id],
            )
            .map_err(|error| sql_error("durable_state.maintenance.delete_reply_turns", error))?;
            tx.execute(
                "DELETE FROM agent_source_occurrences
                 WHERE room_id = ?1
                   AND source_id = ?2
                   AND occurrence_id = 'task-terminal-' || ?2
                   AND NOT EXISTS (
                       SELECT 1 FROM agent_inbox i
                       WHERE i.room_id = ?1
                         AND json_valid(i.payload)
                         AND json_extract(i.payload, '$.reply_requested') = 1
                         AND 'agent-event-' || i.agent_id || '-' || i.sequence = ?2
                   )",
                params![room_id, task_id],
            )
            .map_err(|error| {
                sql_error("durable_state.maintenance.delete_source_occurrence", error)
            })?;
            let deleted = tx
                .execute("DELETE FROM agent_tasks WHERE task_id = ?1", [&task_id])
                .map_err(|error| sql_error("durable_state.maintenance.delete_task", error))?;
            if deleted > 0 {
                counts.pruned_tasks += deleted as u64;
                counts.pruned_obligations += task.obligations.len() as u64;
                counts.pruned_registrations += regs as u64;
                if counts.pruned_tasks >= batch_limit {
                    break;
                }
            }
        }
    }
    Ok(counts)
}

/// Removes closed obligations from retained old finished tasks (for example,
/// a finished task pinned by one long-lived open obligation such as a timer).
fn compact_old_finished_task_obligations(
    tx: &Transaction<'_>,
    cutoff_ms: u64,
    batch_limit: usize,
) -> Result<(u64, u64), DaemonError> {
    if batch_limit == 0 {
        return Ok((0, 0));
    }
    let mut compacted_tasks = 0u64;
    let mut pruned_obligations = 0u64;
    let mut after_rowid = 0i64;
    let batch_limit = batch_limit as u64;
    while compacted_tasks < batch_limit {
        let remaining = batch_limit.saturating_sub(compacted_tasks);
        let rows: Vec<(i64, String, String)> = {
            let mut statement = tx
                .prepare(
                    "SELECT t.rowid, t.task_id, t.payload
                     FROM agent_tasks t
                     WHERE t.rowid > ?1
                       AND t.state IN ('done', 'cancelled')
                       AND t.obligated = 1
                       AND json_valid(t.payload)
                       AND json_type(t.payload, '$.obligations') = 'array'
                       AND COALESCE(CAST(json_extract(t.payload, '$.last_progress_at_ms') AS INTEGER), 0) <= ?2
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
                     ORDER BY t.rowid ASC
                     LIMIT ?3",
                )
                .map_err(|error| sql_error("durable_state.maintenance.select_obligations", error))?;
            let mapped = statement
                .query_map(
                    params![after_rowid, sql_i64(cutoff_ms), sql_i64(remaining)],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(|error| sql_error("durable_state.maintenance.query_obligations", error))?;
            mapped
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| sql_error("durable_state.maintenance.read_obligations", error))?
        };
        if rows.is_empty() {
            break;
        }
        for (rowid, task_id, payload) in rows {
            after_rowid = rowid;
            let Ok(mut task) = serde_json::from_str::<AgentTaskExecution>(&payload) else {
                continue;
            };
            let live_obligation_ids: BTreeSet<String> = {
                let mut statement = tx
                    .prepare(
                        "SELECT json_extract(payload, '$.obligation_id')
                         FROM agent_registrations
                         WHERE task_id = ?1
                           AND json_valid(payload)
                           AND COALESCE(json_extract(payload, '$.live'), 0) != 0
                           AND json_extract(payload, '$.obligation_id') IS NOT NULL",
                    )
                    .map_err(|error| {
                        sql_error("durable_state.maintenance.live_obligations", error)
                    })?;
                let ids = statement
                    .query_map([&task_id], |row| row.get::<_, String>(0))
                    .map_err(|error| {
                        sql_error("durable_state.maintenance.query_live_obs", error)
                    })?;
                ids.collect::<Result<BTreeSet<_>, _>>()
                    .map_err(|error| sql_error("durable_state.maintenance.read_live_obs", error))?
            };
            let before = task.obligations.len();
            task.obligations.retain(|obligation| {
                obligation.requires_resolution() || live_obligation_ids.contains(&obligation.id)
            });
            let removed = before.saturating_sub(task.obligations.len());
            if removed == 0 {
                continue;
            }
            let encoded =
                serde_json::to_string(&task).map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.maintenance.encode_compacted_task",
                    message: error.to_string(),
                })?;
            tx.execute(
                "UPDATE agent_tasks SET payload = ?1 WHERE task_id = ?2",
                params![encoded, task_id],
            )
            .map_err(|error| sql_error("durable_state.maintenance.update_compacted_task", error))?;
            compacted_tasks += 1;
            pruned_obligations += removed as u64;
            if compacted_tasks >= batch_limit {
                break;
            }
        }
    }
    Ok((compacted_tasks, pruned_obligations))
}

fn prune_closed_registrations(
    tx: &Transaction<'_>,
    cutoff_ms: u64,
    batch_limit: usize,
) -> Result<u64, DaemonError> {
    if batch_limit == 0 {
        return Ok(0);
    }
    let deleted = tx
        .execute(
            "DELETE FROM agent_registrations
             WHERE rowid IN (
                 SELECT r.rowid
                 FROM agent_registrations r
                 LEFT JOIN agent_tasks t ON t.task_id = r.task_id
                 WHERE json_valid(r.payload)
                   AND COALESCE(json_extract(r.payload, '$.live'), 0) = 0
                   AND COALESCE(json_extract(r.payload, '$.peer'), 0) = 0
                   AND (
                       t.task_id IS NULL
                       OR (
                           t.state IN ('done', 'cancelled')
                           AND json_valid(t.payload)
                           AND COALESCE(CAST(json_extract(t.payload, '$.last_progress_at_ms') AS INTEGER), 0) <= ?1
                       )
                   )
                 ORDER BY r.rowid ASC
                 LIMIT ?2
             )",
            params![sql_i64(cutoff_ms), sql_i64(batch_limit as u64)],
        )
        .map_err(|error| sql_error("durable_state.maintenance.delete_closed_regs", error))?;
    Ok(deleted as u64)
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
        assert_eq!(
            outcome.pruned_tasks, 2,
            "both settled reply tasks must prune"
        );

        let remaining = store.agent_tasks(Some("room-1"), Some("agent-1")).unwrap();
        let ids: Vec<&str> = remaining.iter().map(|t| t.task_id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["task-unsettled-seen", "newest-running"],
            "unsettled reply turn with seen=1 must stay until settled in agent_source_occurrences"
        );
        let db = Connection::open(store.path()).unwrap();
        let outcome_seqs: Vec<i64> = db
            .prepare("SELECT sequence FROM agent_reply_turn_outcomes ORDER BY sequence")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            outcome_seqs,
            vec![11],
            "pruning a settled reply turn must clean up its agent_reply_turn_outcomes row without touching unsettled rows"
        );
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
            batch_limit: 2,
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
}
