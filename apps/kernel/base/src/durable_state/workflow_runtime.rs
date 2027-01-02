// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use rusqlite::{params, OptionalExtension, Transaction};

use crate::error::DaemonError;
use crate::session::{
    DurableWorkflowHotState, RuntimeSession, WorkflowConsole, WorkflowDefinition,
    WorkflowEndpointRuntimeInstance, WorkflowEventDeliveryReceipt, WorkflowPromptQueueDefinition,
    WorkflowPublicationDefinition, WorkflowPublicationSnapshot, WorkflowQueuedPrompt, WorkflowRun,
    WorkflowScheduleDefinition,
};

use super::{
    unix_epoch_ms, DurableDeliveryReceiptWrite, DurableKernelStateStore,
    DurableWorkflowHotEntityWrite, DurableWorkflowRunWrite, DurableWorkflowSessionWrite,
    DurableWriteOperation,
};

const WORKFLOW_RUNTIME_STORAGE_VERSION: &str = "2";
const WORKFLOW_RUNTIME_STORAGE_VERSION_KEY: &str = "workflow_runtime_storage_version";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableWorkflowRunPage {
    pub workflow_runs: Vec<WorkflowRun>,
    pub next_cursor: Option<(u64, String)>,
}

impl DurableKernelStateStore {
    pub fn with_projection_transition_lock<T>(
        &self,
        transition: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let _guard = self
            .workflow_runtime_transition_lock
            .lock()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.lock_projection_transition",
                message: error.to_string(),
            })?;
        transition()
    }

    pub fn with_workflow_runtime_transition_lock<T>(
        &self,
        transition: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        self.with_projection_transition_lock(transition)
    }

    pub fn persist_workflow_runtime_transition(
        &self,
        session: &RuntimeSession,
        reason: &str,
    ) -> Result<u64, DaemonError> {
        self.persist_workflow_runtime_transition_with_invocation(session, reason, None)
    }

    pub fn persist_workflow_runtime_transition_with_invocation(
        &self,
        session: &RuntimeSession,
        reason: &str,
        invocation_creator: Option<super::workflow_invocation_provenance::WorkflowUserInvocation>,
    ) -> Result<u64, DaemonError> {
        self.persist_workflow_runtime_transition_with_provenance(
            session,
            reason,
            invocation_creator,
            None,
        )
    }

    pub fn persist_workflow_runtime_transition_with_provenance(
        &self,
        session: &RuntimeSession,
        reason: &str,
        invocation_creator: Option<super::workflow_invocation_provenance::WorkflowUserInvocation>,
        peer_workflow_start: Option<(
            String,
            super::workflow_invocation_provenance::PeerWorkflowStartRecord,
        )>,
    ) -> Result<u64, DaemonError> {
        self.persist_workflow_runtime_event(
            session, "workflow.runtime.updated",
            serde_json::json!({"owner_id":session.host_daemon_id(),"session_id":session.id(),"reason":reason}),
            Vec::new(), invocation_creator, peer_workflow_start,
        )
    }

    /// Commit a workflow transition and its provider prompt ownership together.
    /// Both records use the existing replay formats and one SQLite transaction.
    pub fn persist_workflow_prompt_transition(
        &self,
        prompts: &crate::runtime::prompt_state::PromptStateOwner,
        session: &RuntimeSession,
        agent_id: &str,
        reason: &str,
    ) -> Result<u64, DaemonError> {
        self.persist_workflow_prompt_transitions(prompts, session, &[agent_id.to_string()], reason)
    }

    /// Commit a workflow transition and each affected agent's prompt ownership together.
    /// The prompt records retain the existing replay payload and event kind.
    pub fn persist_workflow_prompt_transitions(
        &self,
        prompts: &crate::runtime::prompt_state::PromptStateOwner,
        session: &RuntimeSession,
        agent_ids: &[String],
        reason: &str,
    ) -> Result<u64, DaemonError> {
        let prompt_state_jsons = agent_ids
            .iter()
            .map(|agent_id| {
                serde_json::to_string(
                    &crate::durable_prompt_state::DurablePromptStateEventPayload::capture(
                        session, agent_id, prompts,
                    ),
                )
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.encode_workflow_prompt_transition",
                    message: error.to_string(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.persist_workflow_runtime_event(
            session,
            "workflow.runtime.updated",
            serde_json::json!({
                "owner_id": session.host_daemon_id(),
                "session_id": session.id(),
                "reason": reason,
            }),
            prompt_state_jsons,
            None,
            None,
        )
    }

    // Agent configuration and normalized workflow state must advance in the
    // same transaction. A plain event would leave the hot-state snapshot stale.
    pub fn persist_publication_runtime_configuration(
        &self,
        session: &RuntimeSession,
    ) -> Result<u64, DaemonError> {
        self.persist_workflow_runtime_event(
            session,
            "workflow.publication.reconfigured",
            serde_json::json!({
                "session": session,
            }),
            Vec::new(),
            None,
            None,
        )
    }

    fn persist_workflow_runtime_event(
        &self,
        session: &RuntimeSession,
        event_kind: &'static str,
        payload: serde_json::Value,
        prompt_state_jsons: Vec<String>,
        invocation_creator: Option<super::workflow_invocation_provenance::WorkflowUserInvocation>,
        peer_workflow_start: Option<(
            String,
            super::workflow_invocation_provenance::PeerWorkflowStartRecord,
        )>,
    ) -> Result<u64, DaemonError> {
        let timestamp_ms = unix_epoch_ms();
        let event_id = format!("state_evt_{timestamp_ms}_{}", super::rand_suffix());
        let payload_json =
            serde_json::to_string(&payload).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.encode_workflow_runtime_transition",
                message: error.to_string(),
            })?;
        let encoded = encode_workflow_session(session)?;
        let set_aside = self.startup_set_aside();
        let preserved_hot = set_aside.preserved_workflow_hot_entities(session.id());
        let preserved_runs = set_aside.preserved_workflow_runs(session.id());
        let preserved_receipts = set_aside.preserved_delivery_receipts(session.id());
        let collides_hot = !preserved_hot.is_empty()
            && encoded.hot_entities.iter().any(|entity| {
                preserved_hot
                    .iter()
                    .any(|(kind, id)| kind == &entity.entity_kind && id == &entity.entity_id)
            });
        let collides_run = !preserved_runs.is_empty()
            && encoded
                .workflow_runs
                .iter()
                .any(|run| preserved_runs.iter().any(|id| id == &run.run_id));
        let collides_receipt = !preserved_receipts.is_empty()
            && encoded.delivery_receipts.iter().any(|receipt| {
                preserved_receipts
                    .iter()
                    .any(|id| id == &receipt.delivery_id)
            });
        if collides_hot || collides_run || collides_receipt {
            return Err(DaemonError::LocalTransport {
                operation: "durable_state.persist_workflow_runtime_transition",
                message: "a workflow record for this Room was set aside at startup and cannot be overwritten; repair durable state before retrying".to_string(),
            });
        }
        let sequence = self
            .writer
            .execute(DurableWriteOperation::WorkflowRuntimeTransition {
                event_id,
                event_kind,
                timestamp_ms,
                payload_json,
                owner_id: session.host_daemon_id().to_string(),
                source_owner_id: session.owner_user_id().to_string(),
                session_id: session.id().to_string(),
                hot_entities: encoded.hot_entities,
                workflow_runs: encoded.workflow_runs,
                delivery_receipts: encoded.delivery_receipts,
                prompt_state_jsons,
                invocation_creator,
                peer_workflow_start,
            })?;
        // Keep instructions available until the terminal state actually commits.
        if let Some(root) = &self.workflow_instruction_root {
            for run in session
                .workflow_runs()
                .iter()
                .filter(|run| run.status().is_terminal())
            {
                crate::workflow_node_instructions::remove_run(root, session.id(), run.id());
            }
        }
        Ok(sequence)
    }

    #[cfg(test)]
    pub fn writer_for_test_execute_workflow_transition(
        &self,
        owner_id: &str,
        source_owner_id: &str,
        session_id: &str,
        encoded: DurableWorkflowSessionWrite,
    ) -> Result<u64, DaemonError> {
        let timestamp_ms = unix_epoch_ms();
        self.writer
            .execute(DurableWriteOperation::WorkflowRuntimeTransition {
                event_id: format!("state_evt_{timestamp_ms}_{}", super::rand_suffix()),
                event_kind: "workflow.runtime.updated",
                timestamp_ms,
                payload_json: "{}".to_string(),
                owner_id: owner_id.to_string(),
                source_owner_id: source_owner_id.to_string(),
                session_id: session_id.to_string(),
                hot_entities: encoded.hot_entities,
                workflow_runs: encoded.workflow_runs,
                delivery_receipts: encoded.delivery_receipts,
                prompt_state_jsons: Vec::new(),
                invocation_creator: None,
                peer_workflow_start: None,
            })
    }

    pub fn migrate_legacy_workflow_runtime(
        &self,
        owner_id: &str,
        sessions: &[RuntimeSession],
    ) -> Result<(), DaemonError> {
        let hot_entities = sessions
            .iter()
            .map(encode_workflow_hot_entities)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect();
        let workflow_runs = sessions
            .iter()
            .flat_map(|session| {
                session
                    .workflow_runs()
                    .iter()
                    .filter(|run| !run.status().is_terminal())
                    .map(move |run| encode_workflow_run(session.id(), run))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let delivery_receipts = sessions
            .iter()
            .flat_map(|session| {
                session
                    .workflow_event_delivery_receipts()
                    .values()
                    .map(move |receipt| encode_delivery_receipt(session.id(), receipt))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.writer
            .execute(DurableWriteOperation::WorkflowRuntimeMigration {
                owner_id: owner_id.to_string(),
                hot_entities,
                workflow_runs,
                delivery_receipts,
            })?;
        Ok(())
    }

    pub fn migrate_legacy_workflow_history_chunk(
        &self,
        owner_id: &str,
        workflow_runs: &[(String, WorkflowRun)],
        completed: bool,
    ) -> Result<(), DaemonError> {
        let workflow_runs = workflow_runs
            .iter()
            .map(|(session_id, run)| encode_workflow_run(session_id, run))
            .collect::<Result<Vec<_>, _>>()?;
        self.writer
            .execute(DurableWriteOperation::WorkflowHistoryMigrationChunk {
                owner_id: owner_id.to_string(),
                workflow_runs,
                completed,
            })?;
        Ok(())
    }

    pub fn persist_session_deleted(
        &self,
        session: &RuntimeSession,
        reason: &str,
    ) -> Result<u64, DaemonError> {
        let assistant_id = session.assistant().map(|a| a.assistant_id.clone());
        let tombstone = session.durable_deletion_tombstone();
        let payload_value = if let Some(assistant_id) = assistant_id {
            serde_json::json!({
                "session": tombstone,
                "reason": reason,
                "assistant_id": assistant_id,
            })
        } else {
            serde_json::json!({
                "session": tombstone,
                "reason": reason,
            })
        };
        self.write_session_deleted(session, payload_value)
    }

    /// The Room goes without a person having deleted it, so everything written in it stays, here and
    /// in its own record. Only its inbox notices go, with their snoozes: nobody can open them any more.
    pub fn persist_session_deleted_keeping_words(
        &self,
        session: &RuntimeSession,
        reason: &str,
    ) -> Result<u64, DaemonError> {
        let payload = serde_json::json!({
            "session": session.durable_runtime_snapshot(),
            "reason": reason,
            "words_kept": true,
        });
        self.write_session_deleted(session, payload)
    }

    fn write_session_deleted(
        &self,
        session: &RuntimeSession,
        payload_value: serde_json::Value,
    ) -> Result<u64, DaemonError> {
        let timestamp_ms = unix_epoch_ms();
        let event_id = format!("state_evt_{timestamp_ms}_{}", super::rand_suffix());
        let payload_json =
            serde_json::to_string(&payload_value).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.encode_session_deleted",
                message: error.to_string(),
            })?;
        self.writer.execute(DurableWriteOperation::SessionDelete {
            event_id,
            timestamp_ms,
            payload_json,
            owner_id: session.host_daemon_id().to_string(),
            session_id: session.id().to_string(),
        })
    }

    pub fn load_active_workflow_runs(
        &self,
        owner_id: &str,
    ) -> Result<Vec<(String, WorkflowRun)>, DaemonError> {
        self.load_active_workflow_runs_with_mode(owner_id, false)
    }

    pub fn load_active_workflow_runs_resilient(
        &self,
        owner_id: &str,
    ) -> Result<Vec<(String, WorkflowRun)>, DaemonError> {
        self.load_active_workflow_runs_with_mode(owner_id, true)
    }

    fn load_active_workflow_runs_with_mode(
        &self,
        owner_id: &str,
        resilient: bool,
    ) -> Result<Vec<(String, WorkflowRun)>, DaemonError> {
        let connection = self.lock_connection("durable_state.load_active_workflow_runs")?;
        let mut statement = connection
            .prepare(
                "SELECT session_id, run_id, payload_json FROM (
                     SELECT session_id, payload_json, created_at_ms, run_id
                     FROM durable_workflow_runs INDEXED BY idx_durable_workflow_runs_active
                     WHERE owner_id = ?1
                       AND status NOT IN ('Completed', 'Failed', 'Stopped')
                     UNION ALL
                     SELECT session_id, payload_json, created_at_ms, run_id
                     FROM durable_workflow_runs
                     WHERE owner_id = ?1
                       AND status = 'Failed'
                       AND (NOT json_valid(payload_json) OR json_extract(payload_json, '$.attention') = 1)
                 )
                 ORDER BY session_id ASC, created_at_ms ASC, run_id ASC",
            )
            .map_err(|error| storage_error("prepare active workflow runs", error))?;
        let rows = statement
            .query_map(params![owner_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| storage_error("query active workflow runs", error))?;
        if resilient {
            let mut workflow_runs = Vec::new();
            for row in rows {
                let (session_id, run_id, payload_json) =
                    row.map_err(|error| storage_error("read active workflow runs", error))?;
                match decode_workflow_run(&payload_json) {
                    Ok(run) => workflow_runs.push((session_id, run)),
                    Err(_) => {
                        self.startup_set_aside()
                            .record_workflow_run(&session_id, &run_id);
                        self.startup_set_aside().record(
                            "durable_workflow_runs",
                            "workflow_run",
                            Some(&session_id),
                            false,
                            false,
                            false,
                        );
                    }
                }
            }
            Ok(workflow_runs)
        } else {
            let mut workflow_runs = Vec::new();
            for row in rows {
                let (session_id, _run_id, payload_json) =
                    row.map_err(|error| storage_error("read active workflow runs", error))?;
                workflow_runs.push((session_id, decode_workflow_run(&payload_json)?));
            }
            Ok(workflow_runs)
        }
    }

    pub fn load_workflow_hot_states(
        &self,
        owner_id: &str,
    ) -> Result<Vec<(String, DurableWorkflowHotState)>, DaemonError> {
        self.load_workflow_hot_states_with_mode(owner_id, false)
    }

    pub fn load_workflow_hot_states_resilient(
        &self,
        owner_id: &str,
    ) -> Result<Vec<(String, DurableWorkflowHotState)>, DaemonError> {
        self.load_workflow_hot_states_with_mode(owner_id, true)
    }

    fn load_workflow_hot_states_with_mode(
        &self,
        owner_id: &str,
        resilient: bool,
    ) -> Result<Vec<(String, DurableWorkflowHotState)>, DaemonError> {
        let connection = self.lock_connection("durable_state.load_workflow_hot_states")?;
        let mut statement = connection
            .prepare(
                "SELECT session_id, entity_kind, entity_id, payload_json
                 FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1
                 ORDER BY session_id ASC, entity_kind ASC, entity_id ASC",
            )
            .map_err(|error| storage_error("prepare workflow hot states", error))?;
        let rows = statement
            .query_map(params![owner_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(|error| storage_error("query workflow hot states", error))?;
        let mut states = std::collections::BTreeMap::<String, DurableWorkflowHotState>::new();
        for row in rows {
            let (session_id, entity_kind, entity_id, payload_json) =
                row.map_err(|error| storage_error("read workflow hot state", error))?;
            if resilient && !is_known_workflow_hot_entity_kind(&entity_kind) {
                self.startup_set_aside().record_workflow_hot_entity(
                    &session_id,
                    &entity_kind,
                    &entity_id,
                );
                self.startup_set_aside().record(
                    "durable_workflow_hot_entities",
                    &entity_kind,
                    Some(&session_id),
                    true,
                    false,
                    false,
                );
                continue;
            }
            let state = states.entry(session_id.clone()).or_default();
            if let Err(error) =
                decode_workflow_hot_entity(state, &entity_kind, &entity_id, &payload_json)
            {
                if resilient {
                    let missed_access =
                        matches!(entity_kind.as_str(), "publication" | "publication_snapshot");
                    self.startup_set_aside().record_workflow_hot_entity(
                        &session_id,
                        &entity_kind,
                        &entity_id,
                    );
                    self.startup_set_aside().record(
                        "durable_workflow_hot_entities",
                        &entity_kind,
                        Some(&session_id),
                        false,
                        false,
                        missed_access,
                    );
                } else {
                    return Err(error);
                }
            }
        }
        Ok(states.into_iter().collect())
    }

    pub fn load_active_delivery_receipts(
        &self,
        owner_id: &str,
        now_ms: u64,
    ) -> Result<Vec<(String, WorkflowEventDeliveryReceipt)>, DaemonError> {
        self.load_active_delivery_receipts_with_mode(owner_id, now_ms, false)
    }

    pub fn load_active_delivery_receipts_resilient(
        &self,
        owner_id: &str,
        now_ms: u64,
    ) -> Result<Vec<(String, WorkflowEventDeliveryReceipt)>, DaemonError> {
        self.load_active_delivery_receipts_with_mode(owner_id, now_ms, true)
    }

    fn load_active_delivery_receipts_with_mode(
        &self,
        owner_id: &str,
        now_ms: u64,
        resilient: bool,
    ) -> Result<Vec<(String, WorkflowEventDeliveryReceipt)>, DaemonError> {
        let connection = self.lock_connection("durable_state.load_active_delivery_receipts")?;
        let mut statement = connection
            .prepare(
                "SELECT session_id, delivery_id, payload_json
                 FROM durable_event_delivery_receipts
                 WHERE owner_id = ?1 AND expires_at_ms > ?2
                 ORDER BY session_id ASC, delivery_id ASC",
            )
            .map_err(|error| storage_error("prepare delivery receipts", error))?;
        let rows = statement
            .query_map(params![owner_id, now_ms as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| storage_error("query delivery receipts", error))?;
        let mut receipts = Vec::new();
        for row in rows {
            let (session_id, delivery_id, payload_json) =
                row.map_err(|error| storage_error("read delivery receipt", error))?;
            match serde_json::from_str(&payload_json) {
                Ok(receipt) => receipts.push((session_id, receipt)),
                Err(_) if resilient => {
                    self.startup_set_aside()
                        .record_delivery_receipt(&session_id, &delivery_id);
                    self.startup_set_aside().record(
                        "durable_event_delivery_receipts",
                        "delivery_receipt",
                        Some(&session_id),
                        false,
                        false,
                        false,
                    );
                }
                Err(error) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "durable_state.decode_delivery_receipt",
                        message: error.to_string(),
                    });
                }
            }
        }
        Ok(receipts)
    }

    pub fn list_workflow_runs_page(
        &self,
        owner_id: &str,
        session_id: &str,
        workflow_id: Option<&str>,
        before: Option<(u64, &str)>,
        limit: usize,
    ) -> Result<DurableWorkflowRunPage, DaemonError> {
        let limit = limit.clamp(1, 500);
        let connection = self.lock_connection("durable_state.list_workflow_runs_page")?;
        let (before_created_at_ms, before_run_id) = before
            .map(|(created_at_ms, run_id)| (created_at_ms as i64, run_id))
            .unwrap_or((i64::MAX, "\u{10ffff}"));
        let mut statement = connection
            .prepare(
                "SELECT created_at_ms, run_id, payload_json
                 FROM durable_workflow_runs
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND (?3 IS NULL OR workflow_id = ?3)
                   AND (created_at_ms < ?4 OR (created_at_ms = ?4 AND run_id < ?5))
                 ORDER BY created_at_ms DESC, run_id DESC
                 LIMIT ?6",
            )
            .map_err(|error| storage_error("prepare workflow run page", error))?;
        let rows = statement
            .query_map(
                params![
                    owner_id,
                    session_id,
                    workflow_id,
                    before_created_at_ms,
                    before_run_id,
                    (limit + 1) as i64
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u64,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(|error| storage_error("query workflow run page", error))?;
        let mut decoded = Vec::new();
        for row in rows {
            let (created_at_ms, run_id, payload_json) =
                row.map_err(|error| storage_error("read workflow run page", error))?;
            let workflow_run = decode_workflow_run(&payload_json)?;
            decoded.push((created_at_ms, run_id, workflow_run));
        }
        let next_cursor = (decoded.len() > limit)
            .then(|| decoded[limit - 1].clone())
            .map(|(created_at_ms, run_id, _)| (created_at_ms, run_id));
        decoded.truncate(limit);
        Ok(DurableWorkflowRunPage {
            workflow_runs: decoded.into_iter().map(|(_, _, run)| run).collect(),
            next_cursor,
        })
    }

    /// The run a queue item became, including one no longer among the Room's live runs.
    pub fn workflow_run_of_queue_item(
        &self,
        owner_id: &str,
        session_id: &str,
        queue_item_id: &str,
    ) -> Result<Option<WorkflowRun>, DaemonError> {
        let connection = self.lock_connection("durable_state.workflow_run_of_queue_item")?;
        connection
            .query_row(
                "SELECT payload_json FROM durable_workflow_runs
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND json_extract(payload_json, '$.queue_item_id') = ?3",
                params![owner_id, session_id, queue_item_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| storage_error("resolve workflow run of queue item", error))?
            .map(|payload_json| decode_workflow_run(&payload_json))
            .transpose()
    }

    pub fn resolve_workflow_run(
        &self,
        owner_id: &str,
        session_id: &str,
        workflow_run_ref: &str,
    ) -> Result<Option<WorkflowRun>, DaemonError> {
        let normalized_ref = workflow_run_ref.trim().to_ascii_lowercase();
        let connection = self.lock_connection("durable_state.resolve_workflow_run")?;
        if let Some(payload_json) = connection
            .query_row(
                "SELECT payload_json FROM durable_workflow_runs
                 WHERE owner_id = ?1 AND session_id = ?2 AND run_id = ?3",
                params![owner_id, session_id, normalized_ref],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| storage_error("resolve exact workflow run", error))?
        {
            return decode_workflow_run(&payload_json).map(Some);
        }
        let like = format!("{}%", normalized_ref.replace(['%', '_'], ""));
        let mut statement = connection
            .prepare(
                "SELECT payload_json FROM durable_workflow_runs
                 WHERE owner_id = ?1 AND session_id = ?2 AND run_id LIKE ?3
                 ORDER BY run_id ASC LIMIT 2",
            )
            .map_err(|error| storage_error("prepare workflow run prefix", error))?;
        let rows = statement
            .query_map(params![owner_id, session_id, like], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| storage_error("query workflow run prefix", error))?;
        let mut matches = Vec::new();
        for row in rows {
            matches.push(decode_workflow_run(&row.map_err(|error| {
                storage_error("read workflow run prefix", error)
            })?)?);
        }
        Ok((matches.len() == 1).then(|| matches.remove(0)))
    }
}

pub struct WorkflowRuntimeTransitionWrite<'a> {
    pub event_id: &'a str,
    pub event_kind: &'a str,
    pub timestamp_ms: u64,
    pub payload_json: &'a str,
    pub owner_id: &'a str,
    pub source_owner_id: &'a str,
    pub session_id: &'a str,
    pub hot_entities: &'a [DurableWorkflowHotEntityWrite],
    pub workflow_runs: &'a [DurableWorkflowRunWrite],
    pub delivery_receipts: &'a [DurableDeliveryReceiptWrite],
    pub prompt_state_jsons: &'a [String],
    pub invocation_creator:
        Option<&'a super::workflow_invocation_provenance::WorkflowUserInvocation>,
    pub peer_workflow_start: Option<&'a (
        String,
        super::workflow_invocation_provenance::PeerWorkflowStartRecord,
    )>,
}

pub fn write_workflow_runtime_transition(
    transaction: &Transaction<'_>,
    write: WorkflowRuntimeTransitionWrite<'_>,
) -> Result<u64, rusqlite::Error> {
    if let Some(invocation) = write.invocation_creator {
        super::workflow_invocation_provenance::write_in(
            transaction,
            write.owner_id,
            write.session_id,
            invocation,
            write.timestamp_ms,
        )?;
    }
    if let Some((key, record)) = write.peer_workflow_start {
        super::workflow_invocation_provenance::write_peer_start_in(
            transaction,
            write.owner_id,
            key,
            record,
            write.timestamp_ms,
        )?;
    }
    transaction.execute(
        "INSERT INTO durable_state_events (
            event_id, kind, subject_id, timestamp_ms, payload_json
         ) VALUES (?1, ?5, ?2, ?3, ?4)",
        params![
            write.event_id,
            write.session_id,
            write.timestamp_ms as i64,
            write.payload_json,
            write.event_kind
        ],
    )?;
    let sequence = transaction.last_insert_rowid().max(0) as u64;
    super::app_event_maintenance::record_queue_removals_in(
        transaction,
        write.owner_id,
        write.session_id,
        write.hot_entities,
        write.workflow_runs,
    )?;
    write_workflow_hot_entities(
        transaction,
        write.owner_id,
        write.session_id,
        write.timestamp_ms,
        write.hot_entities,
        true,
    )?;
    super::workflow_gate::cancel_stale_in(transaction, write.owner_id, write.session_id)?;
    super::workflow_notifications::capture_in(
        transaction,
        write.owner_id,
        write.source_owner_id,
        write.workflow_runs,
    )?;
    write_workflow_runs(
        transaction,
        write.owner_id,
        write.timestamp_ms,
        write.workflow_runs,
        true,
    )?;
    write_delivery_receipts(
        transaction,
        write.owner_id,
        write.timestamp_ms,
        write.delivery_receipts,
        true,
    )?;
    super::app_event_maintenance::record_workflow_transition_in(
        transaction,
        write.owner_id,
        write.session_id,
        write.hot_entities,
        write.workflow_runs,
    )?;
    delete_missing_active_workflow_runs(
        transaction,
        write.owner_id,
        write.session_id,
        write.workflow_runs,
    )?;
    // A save that was prepared before its Room ended must not open a run again.
    super::ended_room_runs::settle_in(transaction, write.owner_id, write.session_id)?;
    delete_missing_delivery_receipts(
        transaction,
        write.owner_id,
        write.session_id,
        write.delivery_receipts,
    )?;
    let prompt_state_count = write.prompt_state_jsons.len();
    let mut last_sequence = sequence;
    for (index, prompt_state_json) in write.prompt_state_jsons.iter().enumerate() {
        let prompt_event_id = if prompt_state_count == 1 {
            format!("{}:prompt", write.event_id)
        } else {
            format!("{}:prompt:{index}", write.event_id)
        };
        transaction.execute(
            "INSERT INTO durable_state_events (
                event_id, kind, subject_id, timestamp_ms, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                prompt_event_id,
                crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
                write.session_id,
                write.timestamp_ms as i64,
                prompt_state_json,
            ],
        )?;
        let prompt_state =
            crate::durable_prompt_state::DurablePromptStateEventPayload::decode(prompt_state_json)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
        super::agent_lifecycle::record_prompt_state_in(transaction, &prompt_state)?;
        super::workflow_notifications::agent_lineage::record_prompt_state_in(
            transaction,
            &prompt_state,
        )?;
        super::workflow_notifications::agent_steer::record_prompt_state_in(
            transaction,
            &prompt_state,
        )?;
        super::app_event_maintenance::agent::record_prompt_state_in(transaction, &prompt_state)?;
        last_sequence = transaction.last_insert_rowid().max(0) as u64;
    }
    Ok(last_sequence)
}

pub fn write_session_delete(
    transaction: &Transaction<'_>,
    event_id: &str,
    timestamp_ms: u64,
    payload_json: &str,
    owner_id: &str,
    session_id: &str,
) -> Result<u64, rusqlite::Error> {
    super::overwriting_deleted(transaction, || {
        // Delete snoozes strictly for THIS session's notices BEFORE inserting `session.deleted`
        // (whose trigger deletes `person_inbox_notices`), avoiding any whole-table scan.
        super::session_purge::delete_session_inbox_snoozes_in(transaction, session_id)?;
        transaction.execute(
            "INSERT INTO durable_state_events (
                event_id, kind, subject_id, timestamp_ms, payload_json
             ) VALUES (?1, 'session.deleted', ?2, ?3, ?4)",
            params![event_id, session_id, timestamp_ms as i64, payload_json],
        )?;
        let sequence = transaction.last_insert_rowid().max(0) as u64;
        super::retired_sessions::apply_event(transaction, "session.deleted", payload_json)?;
        let preserved_hot =
            super::startup_set_aside::current_writer_preserved_workflow_hot_entities(session_id);
        if preserved_hot.is_empty() {
            transaction.execute(
                "DELETE FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1 AND session_id = ?2",
                params![owner_id, session_id],
            )?;
        } else {
            transaction.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS durable_workflow_hot_preserved_keys (
                    entity_kind TEXT NOT NULL,
                    entity_id TEXT NOT NULL,
                    PRIMARY KEY(entity_kind, entity_id)
                 );
                 DELETE FROM durable_workflow_hot_preserved_keys;",
            )?;
            {
                let mut stmt = transaction.prepare(
                    "INSERT OR IGNORE INTO durable_workflow_hot_preserved_keys (entity_kind, entity_id)
                     VALUES (?1, ?2)",
                )?;
                for (entity_kind, entity_id) in &preserved_hot {
                    stmt.execute(params![entity_kind, entity_id])?;
                }
            }
            transaction.execute(
                "DELETE FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND NOT EXISTS (
                     SELECT 1 FROM durable_workflow_hot_preserved_keys keep
                     WHERE keep.entity_kind = durable_workflow_hot_entities.entity_kind
                       AND keep.entity_id = durable_workflow_hot_entities.entity_id
                   )",
                params![owner_id, session_id],
            )?;
        }
        let preserved_runs =
            super::startup_set_aside::current_writer_preserved_workflow_runs(session_id);
        if preserved_runs.is_empty() {
            transaction.execute(
                "DELETE FROM durable_workflow_runs
                 WHERE owner_id = ?1 AND session_id = ?2",
                params![owner_id, session_id],
            )?;
        } else {
            transaction.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS durable_workflow_preserved_run_ids (
                    run_id TEXT PRIMARY KEY
                 );
                 DELETE FROM durable_workflow_preserved_run_ids;",
            )?;
            {
                let mut stmt = transaction.prepare(
                    "INSERT OR IGNORE INTO durable_workflow_preserved_run_ids (run_id) VALUES (?1)",
                )?;
                for run_id in &preserved_runs {
                    stmt.execute([run_id])?;
                }
            }
            transaction.execute(
                "DELETE FROM durable_workflow_runs
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND NOT EXISTS (
                     SELECT 1 FROM durable_workflow_preserved_run_ids keep
                     WHERE keep.run_id = durable_workflow_runs.run_id
                   )",
                params![owner_id, session_id],
            )?;
        }
        let preserved_receipts =
            super::startup_set_aside::current_writer_preserved_delivery_receipts(session_id);
        if preserved_receipts.is_empty() {
            transaction.execute(
                "DELETE FROM durable_event_delivery_receipts
                 WHERE owner_id = ?1 AND session_id = ?2",
                params![owner_id, session_id],
            )?;
        } else {
            transaction.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS durable_workflow_preserved_delivery_ids (
                    delivery_id TEXT PRIMARY KEY
                 );
                 DELETE FROM durable_workflow_preserved_delivery_ids;",
            )?;
            {
                let mut stmt = transaction.prepare(
                    "INSERT OR IGNORE INTO durable_workflow_preserved_delivery_ids (delivery_id) VALUES (?1)",
                )?;
                for delivery_id in &preserved_receipts {
                    stmt.execute([delivery_id])?;
                }
            }
            transaction.execute(
                "DELETE FROM durable_event_delivery_receipts
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND NOT EXISTS (
                     SELECT 1 FROM durable_workflow_preserved_delivery_ids keep
                     WHERE keep.delivery_id = durable_event_delivery_receipts.delivery_id
                   )",
                params![owner_id, session_id],
            )?;
        }
        Ok(sequence)
    })
}

pub fn write_workflow_runtime_migration(
    transaction: &Transaction<'_>,
    owner_id: &str,
    hot_entities: &[DurableWorkflowHotEntityWrite],
    workflow_runs: &[DurableWorkflowRunWrite],
    delivery_receipts: &[DurableDeliveryReceiptWrite],
) -> Result<u64, rusqlite::Error> {
    let timestamp_ms = unix_epoch_ms();
    write_workflow_hot_entities(transaction, owner_id, "", timestamp_ms, hot_entities, false)?;
    write_workflow_runs(transaction, owner_id, timestamp_ms, workflow_runs, false)?;
    write_delivery_receipts(
        transaction,
        owner_id,
        timestamp_ms,
        delivery_receipts,
        false,
    )?;
    transaction.execute(
        "INSERT INTO durable_state_metadata (
            owner_id, metadata_key, metadata_value, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(owner_id, metadata_key) DO UPDATE SET
            metadata_value = excluded.metadata_value,
            updated_at_ms = excluded.updated_at_ms",
        params![
            owner_id,
            WORKFLOW_RUNTIME_STORAGE_VERSION_KEY,
            WORKFLOW_RUNTIME_STORAGE_VERSION,
            timestamp_ms as i64
        ],
    )?;
    Ok(0)
}

pub fn write_workflow_history_migration_chunk(
    transaction: &Transaction<'_>,
    owner_id: &str,
    workflow_runs: &[DurableWorkflowRunWrite],
    completed: bool,
) -> Result<u64, rusqlite::Error> {
    let timestamp_ms = unix_epoch_ms();
    write_workflow_runs(transaction, owner_id, timestamp_ms, workflow_runs, false)?;
    transaction.execute(
        "INSERT INTO durable_state_metadata (
            owner_id, metadata_key, metadata_value, updated_at_ms
         ) VALUES (?1, 'workflow_history_migration_status', ?2, ?3)
         ON CONFLICT(owner_id, metadata_key) DO UPDATE SET
            metadata_value = excluded.metadata_value,
            updated_at_ms = excluded.updated_at_ms",
        params![
            owner_id,
            if completed { "verified" } else { "in_progress" },
            timestamp_ms as i64,
        ],
    )?;
    Ok(0)
}

fn write_workflow_hot_entities(
    transaction: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    timestamp_ms: u64,
    hot_entities: &[DurableWorkflowHotEntityWrite],
    replace_session: bool,
) -> Result<(), rusqlite::Error> {
    if replace_session {
        transaction.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS durable_workflow_hot_current_keys (
                entity_kind TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                PRIMARY KEY(entity_kind, entity_id)
             );
             DELETE FROM durable_workflow_hot_current_keys;",
        )?;
    }
    let preserved_keys = if replace_session {
        super::startup_set_aside::current_writer_preserved_workflow_hot_entities(session_id)
    } else {
        Vec::new()
    };
    let mut key_statement = if replace_session {
        Some(transaction.prepare(
            "INSERT OR IGNORE INTO durable_workflow_hot_current_keys (entity_kind, entity_id)
             VALUES (?1, ?2)",
        )?)
    } else {
        None
    };
    if let Some(statement) = key_statement.as_mut() {
        for (entity_kind, entity_id) in &preserved_keys {
            statement.execute(params![entity_kind, entity_id])?;
        }
    }
    let conflict_clause = if replace_session {
        "ON CONFLICT(owner_id, session_id, entity_kind, entity_id) DO UPDATE SET
            updated_at_ms = excluded.updated_at_ms,
            payload_json = excluded.payload_json
         WHERE durable_workflow_hot_entities.payload_json <> excluded.payload_json"
    } else {
        "ON CONFLICT(owner_id, session_id, entity_kind, entity_id) DO NOTHING"
    };
    let sql = format!(
        "INSERT INTO durable_workflow_hot_entities (
            owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         {conflict_clause}"
    );
    let mut entity_statement = transaction.prepare(&sql)?;
    for entity in hot_entities {
        if preserved_keys
            .iter()
            .any(|(kind, id)| kind == &entity.entity_kind && id == &entity.entity_id)
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        if let Some(statement) = key_statement.as_mut() {
            statement.execute(params![entity.entity_kind, entity.entity_id])?;
        }
        entity_statement.execute(params![
            owner_id,
            entity.session_id,
            entity.entity_kind,
            entity.entity_id,
            timestamp_ms as i64,
            entity.payload_json,
        ])?;
    }
    drop(entity_statement);
    drop(key_statement);
    if replace_session {
        transaction.execute(
            "DELETE FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND NOT EXISTS (
                 SELECT 1 FROM durable_workflow_hot_current_keys current
                 WHERE current.entity_kind = durable_workflow_hot_entities.entity_kind
                   AND current.entity_id = durable_workflow_hot_entities.entity_id
               )",
            params![owner_id, session_id],
        )?;
    }
    Ok(())
}

pub fn write_workflow_runs(
    transaction: &Transaction<'_>,
    owner_id: &str,
    timestamp_ms: u64,
    workflow_runs: &[DurableWorkflowRunWrite],
    update_existing: bool,
) -> Result<(), rusqlite::Error> {
    let conflict_clause = if update_existing {
        "ON CONFLICT(owner_id, session_id, run_id) DO UPDATE SET
            workflow_id = excluded.workflow_id,
            status = excluded.status,
            created_at_ms = excluded.created_at_ms,
            completed_at_ms = excluded.completed_at_ms,
            updated_at_ms = excluded.updated_at_ms,
            payload_json = excluded.payload_json
         WHERE durable_workflow_runs.payload_json <> excluded.payload_json"
    } else {
        "ON CONFLICT(owner_id, session_id, run_id) DO NOTHING"
    };
    let sql = format!(
        "INSERT INTO durable_workflow_runs (
            owner_id, session_id, run_id, workflow_id, status, created_at_ms,
            completed_at_ms, updated_at_ms, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         {conflict_clause}"
    );
    let mut statement = transaction.prepare(&sql)?;
    for workflow_run in workflow_runs {
        if super::startup_set_aside::current_writer_preserved_workflow_runs(
            &workflow_run.session_id,
        )
        .iter()
        .any(|id| id == &workflow_run.run_id)
        {
            if update_existing {
                return Err(rusqlite::Error::InvalidQuery);
            }
            continue;
        }
        statement.execute(params![
            owner_id,
            workflow_run.session_id,
            workflow_run.run_id,
            workflow_run.workflow_id,
            workflow_run.status,
            workflow_run.created_at_ms as i64,
            workflow_run.completed_at_ms.map(|value| value as i64),
            timestamp_ms as i64,
            workflow_run.payload_json,
        ])?;
    }
    Ok(())
}

fn write_delivery_receipts(
    transaction: &Transaction<'_>,
    owner_id: &str,
    now_ms: u64,
    delivery_receipts: &[DurableDeliveryReceiptWrite],
    update_existing: bool,
) -> Result<(), rusqlite::Error> {
    if !super::startup_set_aside::current_writer_has_any() {
        transaction.execute(
            "DELETE FROM durable_event_delivery_receipts
             WHERE owner_id = ?1 AND expires_at_ms <= ?2",
            params![owner_id, now_ms as i64],
        )?;
    }
    let conflict_clause = if update_existing {
        "ON CONFLICT(owner_id, session_id, delivery_id) DO UPDATE SET
            binding_id = excluded.binding_id,
            expires_at_ms = excluded.expires_at_ms,
            payload_json = excluded.payload_json
         WHERE durable_event_delivery_receipts.payload_json <> excluded.payload_json"
    } else {
        "ON CONFLICT(owner_id, session_id, delivery_id) DO NOTHING"
    };
    let sql = format!(
        "INSERT INTO durable_event_delivery_receipts (
            owner_id, session_id, delivery_id, binding_id, expires_at_ms, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         {conflict_clause}"
    );
    let mut statement = transaction.prepare(&sql)?;
    for receipt in delivery_receipts {
        if super::startup_set_aside::current_writer_preserved_delivery_receipts(&receipt.session_id)
            .iter()
            .any(|id| id == &receipt.delivery_id)
        {
            if update_existing {
                return Err(rusqlite::Error::InvalidQuery);
            }
            continue;
        }
        statement.execute(params![
            owner_id,
            receipt.session_id,
            receipt.delivery_id,
            receipt.binding_id,
            receipt.expires_at_ms as i64,
            receipt.payload_json,
        ])?;
    }
    Ok(())
}

fn delete_missing_active_workflow_runs(
    transaction: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    workflow_runs: &[DurableWorkflowRunWrite],
) -> Result<(), rusqlite::Error> {
    transaction.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS durable_workflow_current_run_ids (
            run_id TEXT PRIMARY KEY
         );
         DELETE FROM durable_workflow_current_run_ids;",
    )?;
    let preserved_runs =
        super::startup_set_aside::current_writer_preserved_workflow_runs(session_id);
    {
        let mut statement = transaction.prepare(
            "INSERT OR IGNORE INTO durable_workflow_current_run_ids (run_id) VALUES (?1)",
        )?;
        for run in workflow_runs {
            statement.execute([&run.run_id])?;
        }
        for run_id in &preserved_runs {
            statement.execute([run_id])?;
        }
    }
    transaction.execute(
        "DELETE FROM durable_workflow_runs
         WHERE owner_id = ?1 AND session_id = ?2
           AND status NOT IN ('Completed', 'Failed', 'Stopped')
           AND NOT EXISTS (
               SELECT 1 FROM durable_workflow_current_run_ids current
               WHERE current.run_id = durable_workflow_runs.run_id
           )",
        params![owner_id, session_id],
    )?;
    Ok(())
}

fn delete_missing_delivery_receipts(
    transaction: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    delivery_receipts: &[DurableDeliveryReceiptWrite],
) -> Result<(), rusqlite::Error> {
    transaction.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS durable_workflow_current_delivery_ids (
            delivery_id TEXT PRIMARY KEY
         );
         DELETE FROM durable_workflow_current_delivery_ids;",
    )?;
    let preserved_receipts =
        super::startup_set_aside::current_writer_preserved_delivery_receipts(session_id);
    {
        let mut statement = transaction.prepare(
            "INSERT OR IGNORE INTO durable_workflow_current_delivery_ids (delivery_id) VALUES (?1)",
        )?;
        for receipt in delivery_receipts {
            statement.execute([&receipt.delivery_id])?;
        }
        for delivery_id in &preserved_receipts {
            statement.execute([delivery_id])?;
        }
    }
    transaction.execute(
        "DELETE FROM durable_event_delivery_receipts
         WHERE owner_id = ?1 AND session_id = ?2
           AND NOT EXISTS (
               SELECT 1 FROM durable_workflow_current_delivery_ids current
               WHERE current.delivery_id = durable_event_delivery_receipts.delivery_id
           )",
        params![owner_id, session_id],
    )?;
    Ok(())
}

pub fn encode_workflow_session(
    session: &RuntimeSession,
) -> Result<DurableWorkflowSessionWrite, DaemonError> {
    Ok(DurableWorkflowSessionWrite {
        session_id: session.id().to_string(),
        hot_entities: encode_workflow_hot_entities(session)?,
        workflow_runs: session
            .workflow_runs()
            .iter()
            .map(|workflow_run| encode_workflow_run(session.id(), workflow_run))
            .collect::<Result<Vec<_>, _>>()?,
        delivery_receipts: session
            .workflow_event_delivery_receipts()
            .values()
            .map(|receipt| encode_delivery_receipt(session.id(), receipt))
            .collect::<Result<Vec<_>, _>>()?,
    })
}

fn encode_workflow_hot_entities(
    session: &RuntimeSession,
) -> Result<Vec<DurableWorkflowHotEntityWrite>, DaemonError> {
    let session_id = session.id();
    let state = session.durable_workflow_hot_state();
    let mut entities = vec![encode_workflow_hot_entity(
        session_id,
        "state_marker",
        "state",
        &serde_json::json!({}),
    )?];
    for workflow in state.workflows {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "workflow",
            workflow.id(),
            &workflow,
        )?);
    }
    for queue in state.workflow_prompt_queues {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "queue",
            queue.id(),
            &queue,
        )?);
    }
    for prompt in state.workflow_queued_prompts {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "queued_prompt",
            prompt.id(),
            &prompt,
        )?);
    }
    for instance in state.workflow_runtime_instances {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "runtime_instance",
            instance.id(),
            &instance,
        )?);
    }
    for schedule in state.workflow_schedules {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "schedule",
            schedule.id(),
            &schedule,
        )?);
    }
    for console in state.workflow_consoles {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "console",
            console.workflow_id(),
            &console,
        )?);
    }
    for publication in state.workflow_publications {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "publication",
            publication.id(),
            &publication,
        )?);
    }
    for (publication_id, snapshot) in state.workflow_publication_snapshots {
        entities.push(encode_workflow_hot_entity(
            session_id,
            "publication_snapshot",
            &publication_id,
            &snapshot,
        )?);
    }
    Ok(entities)
}

fn encode_workflow_hot_entity(
    session_id: &str,
    entity_kind: &str,
    entity_id: &str,
    payload: &impl serde::Serialize,
) -> Result<DurableWorkflowHotEntityWrite, DaemonError> {
    Ok(DurableWorkflowHotEntityWrite {
        session_id: session_id.to_string(),
        entity_kind: entity_kind.to_string(),
        entity_id: entity_id.to_string(),
        payload_json: serde_json::to_string(payload).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.encode_workflow_hot_entity",
                message: error.to_string(),
            }
        })?,
    })
}

fn is_known_workflow_hot_entity_kind(entity_kind: &str) -> bool {
    matches!(
        entity_kind,
        "state_marker"
            | "workflow"
            | "queue"
            | "queued_prompt"
            | "runtime_instance"
            | "schedule"
            | "console"
            | "publication"
            | "publication_snapshot"
            | "event_binding"
    )
}

fn decode_workflow_hot_entity(
    state: &mut DurableWorkflowHotState,
    entity_kind: &str,
    entity_id: &str,
    payload_json: &str,
) -> Result<(), DaemonError> {
    macro_rules! decode {
        ($type:ty) => {
            serde_json::from_str::<$type>(payload_json).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "durable_state.decode_workflow_hot_entity",
                    message: format!("invalid {entity_kind} `{entity_id}`: {error}"),
                }
            })?
        };
    }
    match entity_kind {
        "state_marker" => {}
        "workflow" => state.workflows.push(decode!(WorkflowDefinition)),
        "queue" => state
            .workflow_prompt_queues
            .push(decode!(WorkflowPromptQueueDefinition)),
        "queued_prompt" => state
            .workflow_queued_prompts
            .push_back(decode!(WorkflowQueuedPrompt)),
        "runtime_instance" => state
            .workflow_runtime_instances
            .push(decode!(WorkflowEndpointRuntimeInstance)),
        "schedule" => state
            .workflow_schedules
            .push(decode!(WorkflowScheduleDefinition)),
        "console" => state.workflow_consoles.push(decode!(WorkflowConsole)),
        "publication" => state
            .workflow_publications
            .push(decode!(WorkflowPublicationDefinition)),
        "publication_snapshot" => {
            state
                .workflow_publication_snapshots
                .insert(entity_id.to_string(), decode!(WorkflowPublicationSnapshot));
        }
        // Direct workflow event bindings were retired (protocol 365); a row
        // left from an older kernel is dropped with the session's next write.
        "event_binding" => {}
        unsupported => {
            return Err(DaemonError::LocalTransport {
                operation: "durable_state.decode_workflow_hot_entity",
                message: format!("unsupported workflow hot entity kind `{unsupported}`"),
            });
        }
    }
    Ok(())
}

pub fn encode_workflow_run(
    session_id: &str,
    workflow_run: &WorkflowRun,
) -> Result<DurableWorkflowRunWrite, DaemonError> {
    Ok(DurableWorkflowRunWrite {
        session_id: session_id.to_string(),
        run_id: workflow_run.id().to_string(),
        workflow_id: workflow_run.workflow_id().to_string(),
        status: format!("{:?}", workflow_run.status()),
        created_at_ms: workflow_run.created_at_ms(),
        completed_at_ms: workflow_run.completed_at_ms(),
        payload_json: serde_json::to_string(workflow_run).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.encode_workflow_run",
                message: error.to_string(),
            }
        })?,
    })
}

fn encode_delivery_receipt(
    session_id: &str,
    receipt: &WorkflowEventDeliveryReceipt,
) -> Result<DurableDeliveryReceiptWrite, DaemonError> {
    Ok(DurableDeliveryReceiptWrite {
        session_id: session_id.to_string(),
        delivery_id: receipt.delivery_id.clone(),
        binding_id: receipt.binding_id.clone(),
        expires_at_ms: receipt.expires_at_ms,
        payload_json: serde_json::to_string(receipt).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.encode_delivery_receipt",
                message: error.to_string(),
            }
        })?,
    })
}

fn decode_workflow_run(payload_json: &str) -> Result<WorkflowRun, DaemonError> {
    serde_json::from_str(payload_json).map_err(|error| DaemonError::LocalTransport {
        operation: "durable_state.decode_workflow_run",
        message: error.to_string(),
    })
}

fn storage_error(operation: &'static str, error: rusqlite::Error) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: error.to_string(),
    }
}

/// Compares a provisional workflow transition with the actual normalized hot
/// snapshot on the committing writer connection.
pub fn hot_state_matches(
    tx: &Transaction<'_>,
    owner: &str,
    expected: &DurableWorkflowSessionWrite,
) -> rusqlite::Result<bool> {
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM durable_workflow_hot_entities WHERE owner_id=?1 AND session_id=?2",
        params![owner, expected.session_id],
        |row| row.get(0),
    )?;
    if usize::try_from(count).ok() != Some(expected.hot_entities.len()) {
        return Ok(false);
    }
    for entity in &expected.hot_entities {
        let current:Option<String>=tx.query_row("SELECT payload_json FROM durable_workflow_hot_entities WHERE owner_id=?1 AND session_id=?2 AND entity_kind=?3 AND entity_id=?4",params![owner,expected.session_id,entity.entity_kind,entity.entity_id],|row|row.get(0)).optional()?;
        let matches = match (entity.entity_kind.as_str(), current.as_deref()) {
            // A publication's runtime state changes in memory between writes.
            ("publication", Some(current)) => {
                comparable_publication(current).is_some()
                    && comparable_publication(current)
                        == comparable_publication(&entity.payload_json)
            }
            (_, current) => current == Some(entity.payload_json.as_str()),
        };
        if !matches {
            return Ok(false);
        }
    }
    Ok(true)
}

fn comparable_publication(payload: &str) -> Option<crate::session::WorkflowPublicationDefinition> {
    serde_json::from_str::<crate::session::WorkflowPublicationDefinition>(payload)
        .ok()
        .map(|publication| publication.without_runtime_state())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WorkflowRunStatus;
    use std::collections::BTreeMap;
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::Instant;

    fn temp_store(
        label: &str,
    ) -> (
        crate::test_support::TestTempDir,
        DurableKernelStateStore,
        std::path::PathBuf,
    ) {
        let dir = crate::test_support::TestTempDir::new(label);
        let path = dir.join("state.db");
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        (dir, store, path)
    }

    fn session_with_runs() -> RuntimeSession {
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "/workspace",
            "/workspace",
            "machine-1",
            "kernel-1",
        );
        let active = WorkflowRun::new(
            "run-active",
            "workflow-1",
            "endpoint-1",
            "node-1",
            Some("active".to_string()),
            None,
            Vec::new(),
            Vec::new(),
        );
        let mut completed = WorkflowRun::new(
            "run-completed",
            "workflow-1",
            "endpoint-1",
            "node-1",
            Some("completed".to_string()),
            None,
            Vec::new(),
            Vec::new(),
        );
        completed.set_status(WorkflowRunStatus::Completed);
        session.create_workflow_run(active);
        session.create_workflow_run(completed);
        session.record_workflow_event_delivery_receipt(WorkflowEventDeliveryReceipt {
            delivery_id: "delivery-1".to_string(),
            binding_id: "binding-1".to_string(),
            occurrence_id: "occurrence-1".to_string(),
            queued_prompt_id: "queued-1".to_string(),
            accepted_at_ms: unix_epoch_ms(),
            expires_at_ms: unix_epoch_ms().saturating_add(60_000),
        });
        session.add_workflow_runtime_instance(WorkflowEndpointRuntimeInstance::new(
            "instance-1",
            "workflow-1",
            "endpoint-1",
            1,
            1,
            true,
            BTreeMap::from([("node-1".to_string(), "agent-1".to_string())]),
            "/workspace",
        ));
        session
    }

    #[test]
    fn retired_event_binding_rows_are_ignored_on_load() {
        let (_dir, store, path) = temp_store("workflow-runtime-retired-binding");
        store
            .persist_workflow_runtime_transition(&session_with_runs(), "test")
            .expect("workflow transition should persist");
        drop(store);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO durable_workflow_hot_entities
                 (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
                 VALUES ('kernel-1', 'session-1', 'event_binding', 'event-binding-1', 1, '{\"id\":\"event-binding-1\"}')",
                [],
            )
            .unwrap();
        let store = DurableKernelStateStore::open(path).expect("store should reopen");
        let hot_states = store
            .load_workflow_hot_states("kernel-1")
            .expect("a retired event binding row must not fail the load");
        assert_eq!(hot_states.len(), 1);
        assert_eq!(hot_states[0].1.workflow_runtime_instances.len(), 1);

        // A session written before protocol 365 still loads; its bindings are dropped.
        let mut legacy = serde_json::to_value(session_with_runs()).unwrap();
        legacy["workflow_event_bindings"] =
            serde_json::json!([{"id": "event-binding-1", "status": "active"}]);
        let session: RuntimeSession =
            serde_json::from_value(legacy).expect("a pre-365 session must load");
        assert!(serde_json::to_value(&session)
            .unwrap()
            .get("workflow_event_bindings")
            .is_none());
    }

    #[test]
    fn workflow_runtime_transition_separates_hot_state_from_run_history_and_receipts() {
        let (_dir, store, path) = temp_store("workflow-runtime-separation");
        let session = session_with_runs();

        store
            .persist_workflow_runtime_transition(&session, "test")
            .expect("workflow transition should persist");
        drop(store);
        let store = DurableKernelStateStore::open(path.clone())
            .expect("workflow runtime store should reopen after restart");

        let hot_states = store
            .load_workflow_hot_states("kernel-1")
            .expect("workflow hot state should load");
        assert_eq!(hot_states.len(), 1);
        assert_eq!(hot_states[0].1.workflow_runtime_instances.len(), 1);
        assert_eq!(
            hot_states[0].1.workflow_runtime_instances[0].id(),
            "instance-1"
        );

        let active = store
            .load_active_workflow_runs("kernel-1")
            .expect("active runs should load");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].1.id(), "run-active");

        let page = store
            .list_workflow_runs_page("kernel-1", "session-1", None, None, 10)
            .expect("run page should load");
        assert_eq!(page.workflow_runs.len(), 2);
        assert!(page.next_cursor.is_none());

        let receipts = store
            .load_active_delivery_receipts("kernel-1", unix_epoch_ms())
            .expect("receipts should load");
        assert_eq!(receipts.len(), 1);

        let mut settled = session.clone();
        settled
            .workflow_run_mut("run-active")
            .expect("active run should exist")
            .set_status(WorkflowRunStatus::Completed);
        store
            .persist_workflow_runtime_transition(&settled, "run-completed")
            .expect("terminal run should persist before archival");
        settled.archive_terminal_workflow_runs();
        settled.prune_expired_workflow_event_delivery_receipts(u64::MAX);
        store
            .persist_workflow_runtime_transition(&settled, "hot-state-pruned")
            .expect("pruned hot state should persist");
        assert!(store
            .load_active_workflow_runs("kernel-1")
            .expect("pruned active runs should load")
            .is_empty());
        assert!(store
            .load_active_delivery_receipts("kernel-1", unix_epoch_ms())
            .expect("pruned receipts should load")
            .is_empty());
        assert_eq!(
            store
                .list_workflow_runs_page("kernel-1", "session-1", None, None, 10)
                .expect("terminal history should remain")
                .workflow_runs
                .len(),
            2,
            "pruning hot active state must retain terminal run history",
        );

        let event = store
            .load_events_by_kind("workflow.runtime.updated")
            .expect("workflow event should load")
            .pop()
            .expect("workflow event should exist");
        assert_eq!(event.payload["session_id"], "session-1");
        assert!(event.payload.get("session").is_none());
        assert!(serde_json::to_vec(&event.payload).unwrap().len() < 128);
        assert_eq!(
            store
                .load_workflow_hot_states("kernel-1")
                .expect("workflow hot state should load")
                .len(),
            1
        );

        drop(store);
    }

    #[test]
    fn workflow_runtime_transition_lock_serializes_snapshot_capture_and_commit() {
        let (_dir, store, _) = temp_store("workflow-runtime-transition-order");
        let session = Arc::new(Mutex::new(session_with_runs()));
        let delayed_store = store.clone();
        let delayed_session = Arc::clone(&session);
        let (start_delayed_tx, start_delayed_rx) = mpsc::channel();
        let (delayed_attempt_tx, delayed_attempt_rx) = mpsc::channel();

        session
            .lock()
            .expect("session should lock")
            .workflow_run_mut("run-active")
            .expect("active run should exist")
            .set_status(WorkflowRunStatus::Completed);

        let delayed = thread::spawn(move || {
            start_delayed_rx
                .recv()
                .expect("newer transition should release delayed transition");
            delayed_attempt_tx
                .send(())
                .expect("delayed transition should report its attempt");
            delayed_store
                .with_workflow_runtime_transition_lock(|| {
                    let snapshot = delayed_session.lock().expect("session should lock").clone();
                    delayed_store
                        .persist_workflow_runtime_transition(&snapshot, "delayed_transition")
                })
                .expect("delayed transition should persist");
        });

        store
            .with_workflow_runtime_transition_lock(|| {
                start_delayed_tx
                    .send(())
                    .expect("delayed transition should start");
                delayed_attempt_rx
                    .recv()
                    .expect("delayed transition should wait on the shared lock");
                let snapshot = session.lock().expect("session should lock").clone();
                store.persist_workflow_runtime_transition(&snapshot, "newer_transition")?;
                session
                    .lock()
                    .expect("session should lock")
                    .archive_terminal_workflow_runs();
                Ok(())
            })
            .expect("newer transition should persist");
        delayed.join().expect("delayed transition should join");

        assert!(store
            .load_active_workflow_runs("kernel-1")
            .expect("active runs should load")
            .is_empty());
        assert_eq!(
            store
                .resolve_workflow_run("kernel-1", "session-1", "run-active")
                .expect("run should resolve")
                .expect("run history should remain")
                .status(),
            WorkflowRunStatus::Completed,
            "a delayed transition must snapshot current state after the newer commit",
        );

        drop(store);
    }

    #[test]
    fn normalized_active_runs_replace_stale_legacy_nonterminal_runs() {
        let (_dir, store, _) = temp_store("workflow-runtime-active-replacement");
        let mut stale_session = session_with_runs();
        let mut settled_session = stale_session.clone();
        settled_session
            .workflow_run_mut("run-active")
            .expect("active run should exist")
            .set_status(WorkflowRunStatus::Completed);
        store
            .persist_workflow_runtime_transition(&settled_session, "settled")
            .expect("settled state should persist");

        let normalized_active_runs = store
            .load_active_workflow_runs("kernel-1")
            .expect("active runs should load")
            .into_iter()
            .map(|(_, workflow_run)| workflow_run)
            .collect();
        stale_session.restore_active_workflow_runs(normalized_active_runs);

        assert!(stale_session.workflow_run("run-active").is_none());
        assert_eq!(
            stale_session
                .workflow_run("run-completed")
                .expect("terminal run awaiting archival should remain")
                .status(),
            WorkflowRunStatus::Completed,
        );

        drop(store);
    }

    #[test]
    fn workflow_runtime_transition_deletes_removed_runtime_instances() {
        let (_dir, store, _) = temp_store("workflow-runtime-instance-deletion");
        let mut session = session_with_runs();
        store
            .persist_workflow_runtime_transition(&session, "instance_created")
            .expect("runtime instance should persist");
        assert_eq!(
            store
                .load_workflow_hot_states("kernel-1")
                .expect("workflow hot state should load")[0]
                .1
                .workflow_runtime_instances
                .len(),
            1,
        );

        session
            .remove_workflow_runtime_instance("instance-1")
            .expect("runtime instance should exist");
        store
            .persist_workflow_runtime_transition(&session, "instance_removed")
            .expect("runtime instance removal should persist");
        assert!(store
            .load_workflow_hot_states("kernel-1")
            .expect("workflow hot state should load")[0]
            .1
            .workflow_runtime_instances
            .is_empty());

        drop(store);
    }

    #[test]
    fn legacy_workflow_runtime_migration_is_idempotent_and_paginated() {
        let (_dir, store, _) = temp_store("workflow-runtime-migration");
        let session = session_with_runs();

        store
            .migrate_legacy_workflow_runtime("kernel-1", std::slice::from_ref(&session))
            .expect("first migration should succeed");
        let mut newer = session.clone();
        newer
            .workflow_run_mut("run-active")
            .expect("active run should exist")
            .set_status(WorkflowRunStatus::Running);
        store
            .persist_workflow_runtime_transition(&newer, "newer-state")
            .expect("newer workflow state should persist");
        store
            .migrate_legacy_workflow_runtime("kernel-1", std::slice::from_ref(&session))
            .expect("second migration should succeed");

        assert_eq!(
            store
                .resolve_workflow_run("kernel-1", "session-1", "run-active")
                .expect("active run should resolve")
                .expect("active run should exist")
                .status(),
            WorkflowRunStatus::Running,
            "legacy migration must not overwrite normalized runtime state",
        );

        let first = store
            .list_workflow_runs_page("kernel-1", "session-1", None, None, 1)
            .expect("first page should load");
        assert_eq!(first.workflow_runs.len(), 1);
        let cursor = first.next_cursor.expect("first page should have cursor");
        let second = store
            .list_workflow_runs_page(
                "kernel-1",
                "session-1",
                None,
                Some((cursor.0, cursor.1.as_str())),
                1,
            )
            .expect("second page should load");
        assert_eq!(second.workflow_runs.len(), 1);
        assert_ne!(first.workflow_runs[0].id(), second.workflow_runs[0].id());

        let connection = store
            .lock_connection("test workflow runtime migration")
            .expect("connection should lock");
        let count = connection
            .query_row(
                "SELECT COUNT(*) FROM durable_workflow_runs WHERE owner_id = 'kernel-1'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("run count should load");
        assert_eq!(count, 2);
        drop(connection);

        drop(store);
    }

    #[test]
    fn legacy_history_migration_resumes_idempotently_and_marks_verified() {
        let (_dir, store, path) = temp_store("workflow-history-migration-resume");
        let session = session_with_runs();
        let archived = session
            .workflow_run("run-completed")
            .expect("completed run should exist")
            .clone();

        store
            .migrate_legacy_workflow_runtime("kernel-1", std::slice::from_ref(&session))
            .expect("hot migration should succeed");
        assert_eq!(
            store
                .list_workflow_runs_page("kernel-1", "session-1", None, None, 10)
                .expect("hot run page should load")
                .workflow_runs
                .len(),
            1,
            "synchronous migration must leave terminal history for the background worker",
        );

        store
            .migrate_legacy_workflow_history_chunk(
                "kernel-1",
                &[("session-1".to_string(), archived.clone())],
                false,
            )
            .expect("first history chunk should persist");
        drop(store);

        let resumed = DurableKernelStateStore::open(path.clone()).expect("store should reopen");
        resumed
            .migrate_legacy_workflow_history_chunk(
                "kernel-1",
                &[("session-1".to_string(), archived)],
                true,
            )
            .expect("replayed history chunk should complete");
        assert_eq!(
            resumed
                .list_workflow_runs_page("kernel-1", "session-1", None, None, 10)
                .expect("migrated run page should load")
                .workflow_runs
                .len(),
            2,
            "replaying a chunk after interruption must not duplicate history",
        );
        let connection = resumed
            .lock_connection("test history migration status")
            .expect("connection should lock");
        let status = connection
            .query_row(
                "SELECT metadata_value FROM durable_state_metadata
                 WHERE owner_id = 'kernel-1'
                   AND metadata_key = 'workflow_history_migration_status'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("migration status should load");
        assert_eq!(status, "verified");
        drop(connection);
        drop(resumed);
    }

    #[test]
    fn session_delete_atomically_removes_normalized_workflow_state() {
        let (_dir, store, _) = temp_store("workflow-runtime-session-delete");
        let session = session_with_runs();

        let workflow_sequence = store
            .persist_workflow_runtime_transition(&session, "test")
            .expect("workflow transition should persist");
        let delete_sequence = store
            .persist_session_deleted(&session, "test_delete")
            .expect("session deletion should persist");
        assert!(delete_sequence > workflow_sequence);

        assert!(store
            .list_workflow_runs_page("kernel-1", "session-1", None, None, 10)
            .expect("run page should load")
            .workflow_runs
            .is_empty());
        assert!(store
            .load_active_delivery_receipts("kernel-1", unix_epoch_ms())
            .expect("receipts should load")
            .is_empty());
        let deleted = store
            .load_events_by_kind("session.deleted")
            .expect("delete event should load");
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].sequence, delete_sequence);

        drop(store);
    }

    #[test]
    fn large_completed_history_keeps_hot_restore_and_transition_tail_bounded() {
        const COMPLETED_RUNS: usize = 10_000;
        const HOT_TRANSITIONS: usize = 50;
        let (_dir, store, path) = temp_store("workflow-runtime-large-history");
        let mut hot_session = RuntimeSession::new(
            "session-scale",
            crate::session::ProjectId::test(),
            None,
            "/workspace",
            "/workspace",
            "machine-1",
            "kernel-1",
        );
        hot_session.create_workflow_run(WorkflowRun::new(
            "run-active",
            "workflow-1",
            "endpoint-1",
            "node-1",
            Some("active".to_string()),
            None,
            Vec::new(),
            Vec::new(),
        ));
        let completed = (0..COMPLETED_RUNS)
            .map(|index| {
                let mut run = WorkflowRun::new(
                    format!("run-completed-{index:05}"),
                    "workflow-1",
                    "endpoint-1",
                    "node-1",
                    Some(format!("completed prompt {index}")),
                    None,
                    Vec::new(),
                    Vec::new(),
                );
                run.set_status(WorkflowRunStatus::Completed);
                ("session-scale".to_string(), run)
            })
            .collect::<Vec<_>>();
        let mut legacy_session = hot_session.clone();
        for (_, run) in &completed {
            legacy_session.create_workflow_run(run.clone());
        }
        let legacy_payload = serde_json::to_vec(&legacy_session)
            .expect("legacy aggregate should encode for the baseline");
        let legacy_decode_started = Instant::now();
        let decoded_legacy: RuntimeSession = serde_json::from_slice(&legacy_payload)
            .expect("legacy aggregate should decode for the baseline");
        let legacy_decode_ms = legacy_decode_started.elapsed().as_millis();
        assert_eq!(decoded_legacy.workflow_runs().len(), COMPLETED_RUNS + 1);
        drop(decoded_legacy);
        drop(legacy_session);
        for (index, chunk) in completed.chunks(256).enumerate() {
            store
                .migrate_legacy_workflow_history_chunk(
                    "kernel-1",
                    chunk,
                    (index + 1) * 256 >= completed.len(),
                )
                .expect("history chunk should migrate");
        }
        for index in 0..HOT_TRANSITIONS {
            store
                .persist_workflow_runtime_transition(&hot_session, &format!("scale-{index}"))
                .expect("bounded hot transition should persist");
        }

        let hot_restore_started = Instant::now();
        let hot_states = store
            .load_workflow_hot_states("kernel-1")
            .expect("hot states should load");
        let active = store
            .load_active_workflow_runs("kernel-1")
            .expect("active runs should load");
        let hot_restore_ms = hot_restore_started.elapsed().as_millis();
        assert_eq!(hot_states.len(), 1);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].1.id(), "run-active");
        assert!(
            hot_restore_ms < 2_000,
            "bounded hot restore exceeded the local two-second readiness budget"
        );
        let history_page_started = Instant::now();
        let first_page = store
            .list_workflow_runs_page("kernel-1", "session-scale", None, None, 50)
            .expect("history page should load");
        let history_page_ms = history_page_started.elapsed().as_millis();
        assert_eq!(first_page.workflow_runs.len(), 50);
        assert!(first_page.next_cursor.is_some());
        let tail = store
            .event_tail_statistics(0)
            .expect("event tail should measure");
        assert_eq!(tail.event_count, HOT_TRANSITIONS as u64);
        assert!(
            tail.encoded_bytes < 32 * 1024,
            "hot transition journal grew to {} bytes with {COMPLETED_RUNS} historical runs",
            tail.encoded_bytes,
        );
        let connection = store
            .lock_connection("test large workflow history")
            .expect("connection should lock");
        let history_count = connection
            .query_row(
                "SELECT COUNT(*) FROM durable_workflow_runs
                 WHERE owner_id = 'kernel-1' AND session_id = 'session-scale'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("history count should load");
        assert_eq!(history_count, COMPLETED_RUNS as i64 + 1);
        let max_transition_bytes = connection
            .query_row(
                "SELECT COALESCE(MAX(length(CAST(payload_json AS BLOB))), 0)
                 FROM durable_state_events
                 WHERE kind = 'workflow.runtime.updated'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("maximum transition size should load");
        assert!(max_transition_bytes < 512);
        let active_query_plan = connection
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT session_id, payload_json
                 FROM durable_workflow_runs INDEXED BY idx_durable_workflow_runs_active
                 WHERE owner_id = 'kernel-1'
                   AND status NOT IN ('Completed', 'Failed', 'Stopped')
                 ORDER BY session_id ASC, created_at_ms ASC, run_id ASC",
                [],
                |row| row.get::<_, String>(3),
            )
            .expect("active run query plan should load");
        assert!(
            active_query_plan.contains("idx_durable_workflow_runs_active"),
            "active restore must use the terminal-history-independent partial index: {active_query_plan}"
        );
        drop(connection);

        let database_bytes = std::fs::metadata(&path)
            .expect("scale database metadata should load")
            .len();
        eprintln!(
            "{}",
            serde_json::json!({
                "completed_runs": COMPLETED_RUNS,
                "active_runs": active.len(),
                "legacy_aggregate_bytes": legacy_payload.len(),
                "legacy_aggregate_decode_ms": legacy_decode_ms,
                "normalized_hot_restore_ms": hot_restore_ms,
                "history_page_ms": history_page_ms,
                "transition_count": tail.event_count,
                "transition_tail_bytes": tail.encoded_bytes,
                "maximum_transition_payload_bytes": max_transition_bytes,
                "active_query_plan": active_query_plan,
                "database_bytes": database_bytes,
            })
        );

        drop(store);
    }
}
