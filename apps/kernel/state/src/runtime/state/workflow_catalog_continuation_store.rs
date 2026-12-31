// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Durable state for tool-catalog reload continuations on active turns and
//! consecutive no-new-tool reload counts on workflow steps.

use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension};

use super::KernelRuntimeOwnedState;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS armed_catalog_continuations (
    agent_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    source_prompt_id TEXT NOT NULL,
    provider_run_id TEXT NOT NULL,
    brought_new_tools INTEGER NOT NULL,
    armed_provider_tool_keys_json TEXT NOT NULL,
    armed_provider_output_chars INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS workflow_catalog_no_new_tool_rounds (
    workflow_node_run_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    last_prompt_id TEXT NOT NULL,
    rounds INTEGER NOT NULL
);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableArmedCatalogContinuation {
    pub agent_id: String,
    pub session_id: String,
    pub source_prompt_id: String,
    pub provider_run_id: String,
    pub brought_new_tools: bool,
    pub armed_provider_tool_keys: BTreeSet<String>,
    pub armed_provider_output_chars: usize,
}

struct CatalogContinuationWriteOp<T, F> {
    work: F,
    response: std::sync::mpsc::Sender<rusqlite::Result<T>>,
}

impl<T, F> std::fmt::Debug for CatalogContinuationWriteOp<T, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CatalogContinuationWriteOp")
    }
}

impl<T, F> crate::durable_state::DurableWriterCustomOp for CatalogContinuationWriteOp<T, F>
where
    T: Send + 'static,
    F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
{
    fn execute(
        self: Box<Self>,
        connection: &mut Connection,
        _health: &crate::durable_state::DurableWriterHealth,
    ) -> bool {
        let _ = self.response.send((self.work)(connection));
        false
    }
}

fn ensure_schema(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA)
}

impl KernelRuntimeOwnedState {
    fn catalog_continuation_write<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, crate::error::DaemonError> {
        let (response, receiver) = std::sync::mpsc::channel();
        self.durable_state_store
            .enqueue_custom_write(Box::new(CatalogContinuationWriteOp { work, response }))
            .map_err(|_| crate::error::DaemonError::LocalTransport {
                operation: "catalog_continuation_store.write",
                message: "durable writer closed".to_string(),
            })?;
        crate::durable_state::await_writer_response(receiver)
            .map_err(|_| crate::error::DaemonError::LocalTransport {
                operation: "catalog_continuation_store.await",
                message: "durable writer closed".to_string(),
            })?
            .map_err(|error| crate::error::DaemonError::LocalTransport {
                operation: "catalog_continuation_store.sql",
                message: error.to_string(),
            })
    }

    pub fn save_armed_catalog_continuation(&self, record: DurableArmedCatalogContinuation) {
        let agent_id = record.agent_id.clone();
        if let Err(error) = self.catalog_continuation_write(move |connection| {
            ensure_schema(connection)?;
            let keys_json = serde_json::to_string(&record.armed_provider_tool_keys)
                .unwrap_or_else(|_| "[]".to_string());
            connection.execute(
                "INSERT INTO armed_catalog_continuations(
                    agent_id, session_id, source_prompt_id, provider_run_id,
                    brought_new_tools, armed_provider_tool_keys_json, armed_provider_output_chars
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(agent_id) DO UPDATE SET
                    session_id = excluded.session_id,
                    source_prompt_id = excluded.source_prompt_id,
                    provider_run_id = excluded.provider_run_id,
                    brought_new_tools = CASE
                        WHEN armed_catalog_continuations.session_id = excluded.session_id
                         AND armed_catalog_continuations.source_prompt_id = excluded.source_prompt_id
                         AND armed_catalog_continuations.provider_run_id = excluded.provider_run_id
                        THEN armed_catalog_continuations.brought_new_tools | excluded.brought_new_tools
                        ELSE excluded.brought_new_tools
                    END,
                    armed_provider_tool_keys_json = excluded.armed_provider_tool_keys_json,
                    armed_provider_output_chars = excluded.armed_provider_output_chars",
                params![
                    record.agent_id,
                    record.session_id,
                    record.source_prompt_id,
                    record.provider_run_id,
                    i64::from(record.brought_new_tools),
                    keys_json,
                    record.armed_provider_output_chars as i64,
                ],
            )?;
            Ok(())
        }) {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "failed to persist armed catalog continuation",
                serde_json::json!({
                    "agent_id": agent_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn load_armed_catalog_continuation(
        &self,
        agent_id: &str,
    ) -> Option<DurableArmedCatalogContinuation> {
        let connection = self
            .durable_state_store
            .lock_connection("armed catalog continuation read")
            .ok()?;
        let row = connection
            .query_row(
                "SELECT session_id, source_prompt_id, provider_run_id,
                        brought_new_tools, armed_provider_tool_keys_json,
                        armed_provider_output_chars
                 FROM armed_catalog_continuations
                 WHERE agent_id = ?1",
                params![agent_id],
                |row| {
                    let session_id: String = row.get(0)?;
                    let source_prompt_id: String = row.get(1)?;
                    let provider_run_id: String = row.get(2)?;
                    let brought_new_tools: i64 = row.get(3)?;
                    let keys_json: String = row.get(4)?;
                    let output_chars: i64 = row.get(5)?;
                    Ok((
                        session_id,
                        source_prompt_id,
                        provider_run_id,
                        brought_new_tools != 0,
                        keys_json,
                        output_chars.max(0) as usize,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()?;
        let armed_provider_tool_keys =
            serde_json::from_str::<BTreeSet<String>>(&row.4).unwrap_or_default();
        Some(DurableArmedCatalogContinuation {
            agent_id: agent_id.to_string(),
            session_id: row.0,
            source_prompt_id: row.1,
            provider_run_id: row.2,
            brought_new_tools: row.3,
            armed_provider_tool_keys,
            armed_provider_output_chars: row.5,
        })
    }

    pub fn clear_armed_catalog_continuation(&self, agent_id: &str) {
        let agent_id_owned = agent_id.to_string();
        if let Err(error) = self.catalog_continuation_write(move |connection| {
            ensure_schema(connection)?;
            connection.execute(
                "DELETE FROM armed_catalog_continuations WHERE agent_id = ?1",
                params![agent_id_owned],
            )?;
            Ok(())
        }) {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "failed to clear armed catalog continuation",
                serde_json::json!({
                    "agent_id": agent_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    /// Tracks consecutive tool-reload continuation rounds that brought no new tool
    /// for a single workflow step. A round that brought at least one new tool resets
    /// the counter to zero. Returns `true` when this round is within the limit and
    /// `false` when consecutive no-new-tool rounds exceed `max_no_new_tool_rounds`.
    pub fn record_workflow_catalog_round(
        &self,
        session_id: &str,
        workflow_node_run_id: &str,
        prompt_id: &str,
        brought_new_tools: bool,
        max_no_new_tool_rounds: usize,
    ) -> bool {
        let session = session_id.to_string();
        let node_id = workflow_node_run_id.to_string();
        let prompt = prompt_id.to_string();
        match self.catalog_continuation_write(move |connection| {
            ensure_schema(connection)?;
            if brought_new_tools {
                connection.execute(
                    "INSERT INTO workflow_catalog_no_new_tool_rounds(workflow_node_run_id, session_id, last_prompt_id, rounds)
                     VALUES(?1, ?2, ?3, 0)
                     ON CONFLICT(workflow_node_run_id) DO UPDATE SET
                        session_id = excluded.session_id,
                        last_prompt_id = excluded.last_prompt_id,
                        rounds = 0",
                    params![node_id, session, prompt],
                )?;
                return Ok(true);
            }
            let existing: Option<(String, i64)> = connection
                .query_row(
                    "SELECT last_prompt_id, rounds
                     FROM workflow_catalog_no_new_tool_rounds
                     WHERE workflow_node_run_id = ?1",
                    params![node_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((last_prompt, rounds)) = existing.as_ref() {
                if last_prompt == &prompt {
                    return Ok((*rounds).max(0) as usize <= max_no_new_tool_rounds);
                }
            }
            let prior = existing
                .map(|(_, rounds)| rounds.max(0) as usize)
                .unwrap_or(0);
            let next = prior + 1;
            if next > max_no_new_tool_rounds {
                return Ok(false);
            }
            connection.execute(
                "INSERT INTO workflow_catalog_no_new_tool_rounds(workflow_node_run_id, session_id, last_prompt_id, rounds)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(workflow_node_run_id) DO UPDATE SET
                    session_id = excluded.session_id,
                    last_prompt_id = excluded.last_prompt_id,
                    rounds = excluded.rounds",
                params![node_id, session, prompt, next as i64],
            )?;
            Ok(true)
        }) {
            Ok(allowed) => allowed,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.workflow",
                    "failed to persist workflow catalog continuation round count",
                    serde_json::json!({
                        "workflow_node_run_id": workflow_node_run_id,
                        "prompt_id": prompt_id,
                        "error": error.to_string(),
                    }),
                );
                true
            }
        }
    }

    pub fn load_workflow_catalog_no_new_tool_rounds(
        &self,
        workflow_node_run_id: &str,
    ) -> Option<usize> {
        let connection = self
            .durable_state_store
            .lock_connection("workflow catalog round count read")
            .ok()?;
        connection
            .query_row(
                "SELECT rounds
                 FROM workflow_catalog_no_new_tool_rounds
                 WHERE workflow_node_run_id = ?1",
                params![workflow_node_run_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .map(|rounds| rounds.max(0) as usize)
    }

    pub fn clear_workflow_catalog_no_new_tool_rounds(&self, workflow_node_run_ids: &[String]) {
        if workflow_node_run_ids.is_empty() {
            return;
        }
        let ids = workflow_node_run_ids.to_vec();
        if let Err(error) = self.catalog_continuation_write(move |connection| {
            ensure_schema(connection)?;
            for id in ids {
                connection.execute(
                    "DELETE FROM workflow_catalog_no_new_tool_rounds WHERE workflow_node_run_id = ?1",
                    params![id],
                )?;
            }
            Ok(())
        }) {
            crate::logging::warn_with_fields(
                "daemon.workflow",
                "failed to clear workflow catalog no-new-tool round counts",
                serde_json::json!({"error": error.to_string()}),
            );
        }
    }
}
