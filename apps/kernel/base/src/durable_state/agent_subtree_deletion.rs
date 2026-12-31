//! A4: the durable record of a sub-agent cascade. One event names the whole
//! subtree before any of it is torn down, and the deletion pass finishes it.
use super::DurableKernelStateStore;
use crate::error::DaemonError;
use rusqlite::{params, OptionalExtension};

pub const AGENT_SUBTREE_DELETING: &str = "agent.subtree_deleting";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedDeletingAgent {
    pub event_sequence: i64,
    pub agent_id: String,
    pub deleted_parent_room_id: Option<String>,
    pub deleted_room_agent_ids: Vec<String>,
}

const AGENT_DELETED_SINCE_QUERY: &str =
    "SELECT sequence, subject_id, json_extract(payload_json, '$.agent.id')
     FROM durable_state_events
     WHERE kind = 'agent.deleted' AND sequence > ?1";

const AGENT_SUBTREE_DELETING_SINCE_QUERY: &str = "SELECT event.sequence, agent.value
     FROM durable_state_events AS event, json_each(event.payload_json, '$.agent_ids') AS agent
     WHERE event.kind = ?1 AND event.sequence > ?2";

impl DurableKernelStateStore {
    /// Every agent a cascade marked as deleting, each subtree root first.
    pub fn agents_marked_deleting(&self) -> Result<Vec<String>, DaemonError> {
        Ok(self
            .marked_deleting_agents()?
            .into_iter()
            .map(|entry| entry.agent_id)
            .collect())
    }

    /// Every agent currently named in an `agent.subtree_deleting` mark together with its event
    /// sequence and (when marked by a Room deletion) the deleted parent Room context.
    pub fn marked_deleting_agents(&self) -> Result<Vec<MarkedDeletingAgent>, DaemonError> {
        let operation = "durable_state.marked_deleting_agents";
        let connection = self.lock_connection(operation)?;
        let mut statement = connection
            .prepare_cached(
                "SELECT event.sequence,
                        agent.value,
                        json_extract(event.payload_json, '$.deleted_parent_room_id'),
                        json_extract(event.payload_json, '$.deleted_room_agent_ids')
                 FROM durable_state_events AS event, json_each(event.payload_json, '$.agent_ids') AS agent
                 WHERE event.kind = ?1
                 ORDER BY event.sequence, agent.key",
            )
            .map_err(|error| storage_error(operation, error))?;
        let rows = statement
            .query_map(params![AGENT_SUBTREE_DELETING], |row| {
                let event_sequence: i64 = row.get(0)?;
                let agent_id: String = row.get(1)?;
                let deleted_parent_room_id: Option<String> = row.get(2)?;
                let deleted_room_agents_json: Option<String> = row.get(3)?;
                let deleted_room_agent_ids = deleted_room_agents_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                    .unwrap_or_default();
                Ok(MarkedDeletingAgent {
                    event_sequence,
                    agent_id,
                    deleted_parent_room_id,
                    deleted_room_agent_ids,
                })
            })
            .map_err(|error| storage_error(operation, error))?;
        rows.collect::<Result<Vec<MarkedDeletingAgent>, _>>()
            .map_err(|error| storage_error(operation, error))
    }

    /// Removes `agent_id` from the `agent.subtree_deleting` mark at `event_sequence` (deleting
    /// the event row when no agent IDs remain) and clears it from the cached deleted-agents set
    /// when it was spared by re-parenting.
    pub fn remove_agent_from_deleting_mark(
        &self,
        event_sequence: i64,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        self.writer
            .execute(super::DurableWriteOperation::RemoveAgentFromDeletingMark {
                event_sequence,
                agent_id: agent_id.to_owned(),
            })?;
        let mut deleted = self
            .deleted_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        deleted.agent_ids.remove(agent_id);
        Ok(())
    }

    /// Whether an agent's deletion is durable: its own record, or a cascade
    /// that names it. Deletion events are never removed, so the answer comes
    /// from the agents named so far and each call reads only the deletion
    /// events appended since the last one, never the whole deletion history.
    pub fn agent_deletion_recorded(&self, agent_id: &str) -> Result<bool, DaemonError> {
        let operation = "durable_state.agent_deletion_recorded";
        let connection = self.lock_connection(operation)?;
        let mut deleted = self
            .deleted_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let through = deleted.through_sequence;
        // Ordinary deletion uses the agent subject; workflow cleanup uses the
        // session subject and names the agent in the payload.
        let mut newest = through;
        let mut named = Vec::new();
        #[cfg(any(test, feature = "test-support"))]
        let mut rows_read = 0usize;
        #[cfg(any(test, feature = "test-support"))]
        let mut vm_steps = 0i32;
        let mut statement = connection
            .prepare(AGENT_DELETED_SINCE_QUERY)
            .map_err(|error| storage_error(operation, error))?;
        #[cfg(any(test, feature = "test-support"))]
        statement.reset_status(rusqlite::StatementStatus::VmStep);
        let rows = statement
            .query_map(params![through], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(|error| storage_error(operation, error))?;
        for row in rows {
            let (sequence, subject, payload_agent) =
                row.map_err(|error| storage_error(operation, error))?;
            #[cfg(any(test, feature = "test-support"))]
            {
                rows_read += 1;
            }
            newest = newest.max(sequence);
            named.extend(subject.into_iter().chain(payload_agent));
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            vm_steps += statement.get_status(rusqlite::StatementStatus::VmStep);
        }
        let mut statement = connection
            .prepare(AGENT_SUBTREE_DELETING_SINCE_QUERY)
            .map_err(|error| storage_error(operation, error))?;
        #[cfg(any(test, feature = "test-support"))]
        statement.reset_status(rusqlite::StatementStatus::VmStep);
        let rows = statement
            .query_map(params![AGENT_SUBTREE_DELETING, through], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| storage_error(operation, error))?;
        for row in rows {
            let (sequence, agent) = row.map_err(|error| storage_error(operation, error))?;
            #[cfg(any(test, feature = "test-support"))]
            {
                rows_read += 1;
            }
            newest = newest.max(sequence);
            named.push(agent);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            vm_steps += statement.get_status(rusqlite::StatementStatus::VmStep);
            DELETION_HISTORY_ROWS_READ.with(|n| n.set(rows_read));
            DELETION_HISTORY_VM_STEPS.with(|n| n.set(vm_steps));
        }
        deleted.through_sequence = newest;
        deleted.agent_ids.extend(named);
        Ok(deleted.agent_ids.contains(agent_id))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn deletion_history_query_plans(&self) -> Result<(Vec<String>, Vec<String>), DaemonError> {
        let operation = "durable_state.deletion_history_query_plans";
        let connection = self.lock_connection(operation)?;
        let explain =
            |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<Vec<String>, DaemonError> {
                let mut stmt = connection
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .map_err(|error| storage_error(operation, error))?;
                let rows = stmt
                    .query_map(params, |row| row.get::<_, String>(3))
                    .map_err(|error| storage_error(operation, error))?;
                rows.collect::<Result<Vec<String>, _>>()
                    .map_err(|error| storage_error(operation, error))
            };
        let deleted_plan = explain(AGENT_DELETED_SINCE_QUERY, &[&0_i64])?;
        let cascade_plan = explain(
            AGENT_SUBTREE_DELETING_SINCE_QUERY,
            &[&AGENT_SUBTREE_DELETING, &0_i64],
        )?;
        Ok((deleted_plan, cascade_plan))
    }
}

pub(super) fn write_remove_agent_from_deleting_mark(
    transaction: &rusqlite::Transaction<'_>,
    event_sequence: i64,
    agent_id: &str,
) -> rusqlite::Result<u64> {
    let payload_json: Option<String> = transaction
        .query_row(
            "SELECT payload_json FROM durable_state_events WHERE sequence = ?1 AND kind = ?2",
            params![event_sequence, AGENT_SUBTREE_DELETING],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(raw) = payload_json {
        if let Ok(mut payload) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(ids) = payload.get_mut("agent_ids").and_then(|v| v.as_array_mut()) {
                ids.retain(|value| value.as_str() != Some(agent_id));
                if ids.is_empty() {
                    transaction.execute(
                        "DELETE FROM durable_state_events WHERE sequence = ?1 AND kind = ?2",
                        params![event_sequence, AGENT_SUBTREE_DELETING],
                    )?;
                } else if let Ok(updated) = serde_json::to_string(&payload) {
                    transaction.execute(
                        "UPDATE durable_state_events SET payload_json = ?1 WHERE sequence = ?2 AND kind = ?3",
                        params![updated, event_sequence, AGENT_SUBTREE_DELETING],
                    )?;
                }
            }
        }
    }
    Ok(0)
}

/// The agents whose deletion the durable events name, read up to
/// `through_sequence`.
#[derive(Debug, Default)]
pub struct DeletedAgents {
    through_sequence: i64,
    agent_ids: std::collections::HashSet<String>,
}

fn storage_error(operation: &'static str, error: rusqlite::Error) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: error.to_string(),
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static DELETION_HISTORY_ROWS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DELETION_HISTORY_VM_STEPS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch_store(name: &str) -> (std::path::PathBuf, DurableKernelStateStore) {
        let root = std::env::temp_dir().join(format!(
            "chariox-deletion-{name}-{}-{}",
            std::process::id(),
            super::super::rand_suffix()
        ));
        std::fs::create_dir(&root).unwrap();
        let store = DurableKernelStateStore::open_owned(root.join("kernel.sqlite")).unwrap();
        (root, store)
    }

    #[test]
    fn a_deletion_is_recorded_by_its_subject_its_payload_or_a_cascade_and_only_then() {
        let (root, store) = scratch_store("kinds");
        assert!(!store.agent_deletion_recorded("agent-own").unwrap());
        store
            .append_event("agent.deleted", Some("agent-own".into()), json!({}))
            .unwrap();
        store
            .append_event(
                "agent.deleted",
                Some("session-1".into()),
                json!({"agent": {"id": "agent-named"}}),
            )
            .unwrap();
        assert!(store.agent_deletion_recorded("agent-own").unwrap());
        assert!(store.agent_deletion_recorded("agent-named").unwrap());
        assert!(!store.agent_deletion_recorded("agent-cascade").unwrap());
        // An event appended after an answer is seen by the next call.
        store
            .append_event(
                AGENT_SUBTREE_DELETING,
                Some("agent-root".into()),
                json!({"agent_ids": ["agent-root", "agent-cascade"]}),
            )
            .unwrap();
        assert!(store.agent_deletion_recorded("agent-cascade").unwrap());
        assert!(!store.agent_deletion_recorded("agent-alive").unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    /// A kernel that has deleted thousands of agents asks about each blocked
    /// task on every maintenance pass: the answer must not re-read that history.
    #[test]
    fn asking_again_does_not_reread_the_deletion_history() {
        let (root, store) = scratch_store("history");
        let filler = "x".repeat(2_000);
        for index in 0..3_000 {
            store
                .append_event(
                    "agent.deleted",
                    Some(format!("session-{index}")),
                    json!({"agent": {"id": format!("agent-gone-{index}")}, "filler": filler}),
                )
                .unwrap();
        }
        let (deleted_plan, cascade_plan) = store.deletion_history_query_plans().unwrap();
        assert!(
            deleted_plan.iter().any(|line| {
                line.contains("USING INDEX idx_durable_state_events_kind_sequence")
                    && line.contains("kind=? AND sequence>?")
            }),
            "agent.deleted query must seek by (kind, sequence): {deleted_plan:?}"
        );
        assert!(
            cascade_plan.iter().any(|line| {
                line.contains("USING INDEX idx_durable_state_events_kind_sequence")
                    && line.contains("kind=? AND sequence>?")
            }),
            "agent.subtree_deleting query must seek by (kind, sequence): {cascade_plan:?}"
        );

        assert!(!store.agent_deletion_recorded("agent-alive").unwrap());
        let first_rows = DELETION_HISTORY_ROWS_READ.with(std::cell::Cell::get);
        let first_steps = DELETION_HISTORY_VM_STEPS.with(std::cell::Cell::get);
        assert_eq!(
            first_rows, 3_000,
            "first lookup must read every prior deletion once"
        );
        assert!(
            first_steps > 3_000,
            "first lookup must scan the seeded deletion rows (got {first_steps} VM steps)"
        );

        let mut total_steps = 0;
        for _ in 0..50 {
            assert!(!store.agent_deletion_recorded("agent-alive").unwrap());
            let repeat_rows = DELETION_HISTORY_ROWS_READ.with(std::cell::Cell::get);
            let repeat_steps = DELETION_HISTORY_VM_STEPS.with(std::cell::Cell::get);
            total_steps += repeat_steps;
            assert_eq!(
                repeat_rows, 0,
                "a repeated answer must not re-read deletion history rows"
            );
            assert!(
                repeat_steps > 0 && repeat_steps * 20 < first_steps,
                "a repeated answer took {repeat_steps} VM steps against {first_steps} for the first"
            );
        }

        assert!(
            total_steps * 10 < first_steps,
            "50 repeated indexed seeks must use far fewer SQLite VM steps than the initial scan: repeat={total_steps} first={first_steps}"
        );

        // Appending one new deletion event reads only that new row, never the prior 3,000.
        store
            .append_event(
                "agent.deleted",
                Some("session-3000".into()),
                json!({"agent": {"id": "agent-gone-3000"}, "filler": filler}),
            )
            .unwrap();
        assert!(store.agent_deletion_recorded("agent-gone-3000").unwrap());
        let incremental_rows = DELETION_HISTORY_ROWS_READ.with(std::cell::Cell::get);
        let incremental_steps = DELETION_HISTORY_VM_STEPS.with(std::cell::Cell::get);
        assert_eq!(
            incremental_rows, 1,
            "incremental lookup must read only the new deletion row"
        );
        assert!(
            incremental_steps * 20 < first_steps,
            "an incremental answer took {incremental_steps} VM steps against {first_steps} for the first"
        );

        assert!(store.agent_deletion_recorded("agent-gone-2999").unwrap());
        assert_eq!(DELETION_HISTORY_ROWS_READ.with(std::cell::Cell::get), 0);
        let _ = std::fs::remove_dir_all(root);
    }
}
