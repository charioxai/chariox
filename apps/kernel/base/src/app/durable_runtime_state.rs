// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
mod replay;
pub use replay::check_durable_replay;
#[cfg(test)]
use replay::DurableRestoreDiagnostics;
use replay::ReplayState;

use crate::agent::AgentInstance;
use crate::app::DaemonApp;
use crate::durable_snapshot::DurableKernelSnapshotPayload;
use crate::durable_state::{DurableKernelStateStore, DurableStateEvent};
use crate::error::DaemonError;
use crate::session::RuntimeSession;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

const DURABLE_EVENT_REPLAY_BATCH_SIZE: usize = 128;

fn decode_durable_payload_field<T>(
    event: &DurableStateEvent,
    field: &'static str,
    operation: &'static str,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned,
{
    let value = event
        .payload
        .get(field)
        .cloned()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: format!(
                "durable state event {} ({}) missing payload field {field}",
                event.event_id, event.kind
            ),
        })?;
    serde_json::from_value(value).map_err(|error| DaemonError::LocalTransport {
        operation,
        message: format!(
            "durable state event {} ({}) has invalid payload field {field}: {error}",
            event.event_id, event.kind
        ),
    })
}

#[derive(Default)]
struct RestoredExternalProviderAttachmentState {
    live_session_ids: BTreeSet<String>,
    live_agents: BTreeMap<String, AgentInstance>,
}

impl RestoredExternalProviderAttachmentState {
    fn restore_snapshot(&mut self, snapshot: DurableKernelSnapshotPayload) {
        self.live_session_ids = snapshot
            .sessions
            .iter()
            .map(|session| session.id().to_string())
            .collect();
        self.live_agents = snapshot
            .agents
            .into_iter()
            .filter(|agent| self.live_session_ids.contains(agent.session_id()))
            .map(|agent| (agent.id().to_string(), agent))
            .collect();
    }

    fn apply_event(&mut self, event: &DurableStateEvent) {
        match event.kind.as_str() {
            "session.created" => {
                if let Ok(session) = decode_durable_payload_field::<RuntimeSession>(
                    event,
                    "session",
                    "durable_state.scan_external_provider_attachment_session",
                ) {
                    self.live_session_ids.insert(session.id().to_string());
                }
                if event
                    .payload
                    .get("default_agent")
                    .is_some_and(|value| !value.is_null())
                {
                    if let Ok(agent) = decode_durable_payload_field::<AgentInstance>(
                        event,
                        "default_agent",
                        "durable_state.scan_external_provider_attachment_default_agent",
                    ) {
                        self.restore_agent_if_session_live(agent);
                    }
                }
            }
            "session.updated" | "workflow.runtime.updated" => {
                if let Ok(session) = decode_durable_payload_field::<RuntimeSession>(
                    event,
                    "session",
                    "durable_state.scan_external_provider_attachment_session_update",
                ) {
                    self.live_session_ids.insert(session.id().to_string());
                }
            }
            "workflow.publication.materialized" | "workflow.publication.reconfigured" => {
                if let Ok(session) = decode_durable_payload_field::<RuntimeSession>(
                    event,
                    "session",
                    "durable_state.scan_publication_materialization",
                ) {
                    self.live_session_ids.insert(session.id().to_string());
                    for agent in session.agents() {
                        self.restore_agent_if_session_live(agent.clone());
                    }
                }
            }
            "sessions.updated" => {
                if let Ok(sessions) = decode_durable_payload_field::<Vec<RuntimeSession>>(
                    event,
                    "sessions",
                    "durable_state.scan_external_provider_attachment_session_batch",
                ) {
                    self.live_session_ids
                        .extend(sessions.into_iter().map(|session| session.id().to_string()));
                }
            }
            "agent.created"
            | "agent.mcp_granted"
            | "agent.mcp_revoked"
            | "agent.skill_granted"
            | "agent.skill_revoked"
            | "agent.extension_granted"
            | "agent.extension_revoked"
            | "agent.runtime_profile_updated"
            | "agent.updated" => {
                if let Ok(agent) = decode_durable_payload_field::<AgentInstance>(
                    event,
                    "agent",
                    "durable_state.scan_external_provider_attachment_agent",
                ) {
                    self.restore_agent_if_session_live(agent);
                }
            }
            "agents.created" => {
                if let Ok(agents) = decode_durable_payload_field::<Vec<AgentInstance>>(
                    event,
                    "agents",
                    "durable_state.scan_external_provider_attachment_agent_batch",
                ) {
                    for agent in agents {
                        self.restore_agent_if_session_live(agent);
                    }
                }
            }
            "agent.deleted" => {
                if let Ok(agent) = decode_durable_payload_field::<AgentInstance>(
                    event,
                    "agent",
                    "durable_state.scan_external_provider_attachment_agent_deleted",
                ) {
                    self.live_agents.remove(agent.id());
                }
            }
            "session.ended" | "session.deleted" => {
                if let Ok(session) = decode_durable_payload_field::<RuntimeSession>(
                    event,
                    "session",
                    "durable_state.scan_external_provider_attachment_session_removed",
                ) {
                    self.remove_session(session.id());
                }
            }
            _ => {}
        }
    }

    fn restore_agent_if_session_live(&mut self, agent: AgentInstance) {
        if self.live_session_ids.contains(agent.session_id()) {
            self.live_agents.insert(agent.id().to_string(), agent);
        }
    }

    fn remove_session(&mut self, session_id: &str) {
        self.live_session_ids.remove(session_id);
        self.live_agents
            .retain(|_, agent| agent.session_id() != session_id);
    }
}

impl DaemonApp {
    pub fn restore_durable_state(&mut self) -> Result<(), DaemonError> {
        let restore_started = Instant::now();
        let stats = ReplayState::for_startup(self)
            .replay(&self.durable_state)
            .map_err(|failure| *failure.error)?;
        let default_named_agents = self.agents.assign_missing_default_aliases();
        if default_named_agents > 0 {
            crate::logging::info_with_fields(
                "durable_state.restore",
                "gave restored agents without an alias a default name",
                serde_json::json!({ "agents": default_named_agents }),
            );
        }
        let reconciliation_started = Instant::now();
        self.reconcile_restored_usage_limit_stops()?;
        self.recover_pending_slice_backup_restores()?;
        self.reconcile_slice_backup_restore_acknowledgements()?;
        self.restore_normalized_workflow_runtime_state()?;
        // Admission receipts survive completed prompts, stale session events
        // and snapshots captured before the live projection caught up.
        for receipt in self.durable_state.admitted_trigger_resends()? {
            if self.sessions.get_session(&receipt.session_id).is_err() {
                continue;
            }
            let moved = self.sessions.write().move_trigger_delivery(
                &receipt.session_id,
                &receipt.original_prompt_id,
                crate::session::TriggerDeliveryState::NotConfirmed,
                crate::session::TriggerDeliveryState::Resent,
            )?;
            if moved.is_some() {
                self.update_session_projection(self.sessions.get_session(&receipt.session_id)?);
            }
        }
        self.reconcile_restored_default_project_workspaces()?;
        self.remove_restored_projects_without_visible_sessions()?;
        self.reconcile_restored_duplicate_project_names()?;
        self.restore_local_kernel_external_provider_attachments();
        self.reconcile_restored_slice_agent_attachments()?;
        self.reconcile_restored_runtime_state_after_restart()?;
        crate::workflow_node_instructions::remove_inactive_runs(
            &self.config.workflow_instruction_root(),
            &self.sessions.read().store().list(),
        );
        self.sessions.write().restore_room_environments()?;
        if default_named_agents > 0 {
            // Later renames are saved per agent, so the names given above must
            // be saved now or a restart would number the unnamed agents again.
            self.save_durable_state_snapshot()?;
        }
        crate::logging::info_with_fields(
            "durable_state.restore",
            "restored durable kernel state",
            serde_json::json!({
                "snapshot_sequence": stats.replay_after_sequence,
                "snapshot_restore_ms": stats.snapshot_restore_ms,
                "replayed_event_count": stats.replayed_event_count,
                "replay_ms": stats.replay_ms,
                "reconciliation_ms": reconciliation_started.elapsed().as_millis(),
                "total_ms": restore_started.elapsed().as_millis(),
            }),
        );
        Ok(())
    }

    fn reconcile_restored_usage_limit_stops(&mut self) -> Result<(), DaemonError> {
        let mut updated_rooms = BTreeSet::new();
        for agent in self.agents.list_agents() {
            let Some(stop) = agent.usage_limit_stop() else {
                continue;
            };
            if agent.matches_usage_limit_profile(&stop.provider, &stop.account_profile) {
                continue;
            }
            self.agents
                .change_usage_limit_stop_durably(&self.durable_state, agent.id(), |_| Some(None))?;
            updated_rooms.insert(agent.session_id().to_string());
        }
        for room in updated_rooms {
            ReplayState::for_startup(self).refresh_restored_agent_session_projection(&room)?;
        }
        Ok(())
    }

    fn recover_pending_slice_backup_restores(&self) -> Result<(), DaemonError> {
        let transactions = self.slices.list_pending_backup_restores();
        if transactions.is_empty() {
            return Ok(());
        }
        let options = crate::slice::LocalDockerSliceOptions::from_config(&self.config);
        for transaction in transactions {
            crate::slice::roll_back_pending_backup_restore(
                &self.slices,
                &self.durable_state,
                &options,
                &transaction,
            )?;
        }
        Ok(())
    }

    /// Retries broker acknowledgements owed by restores the kernel already
    /// resolved, including before a crash. Failures stay durably pending.
    fn reconcile_slice_backup_restore_acknowledgements(&self) -> Result<(), DaemonError> {
        crate::slice::reconcile_local_docker_restore_acknowledgements(
            &self.slices,
            None,
            crate::slice::acknowledge_protected_home_restore,
            |acknowledgement| {
                self.durable_state.with_projection_transition_lock(|| {
                    self.slices.acknowledge_backup_restore_transactionally(
                        &acknowledgement.transaction_id,
                        |acknowledgement| {
                            self.durable_state
                                .append_event(
                                    "slice.backup.restore.acknowledged",
                                    Some(acknowledgement.transaction_id.clone()),
                                    serde_json::json!({
                                        "transaction_id": &acknowledgement.transaction_id,
                                        "slice_id": &acknowledgement.source_slice_id,
                                    }),
                                )
                                .map(|_| ())
                        },
                    )
                })
            },
            crate::slice::remove_local_docker_slice_backup_best_effort,
        )
        .map(|_| ())
    }

    fn restore_normalized_workflow_runtime_state(&mut self) -> Result<(), DaemonError> {
        let session_ids = self.sessions.read().all_session_ids();
        let mut archived_run_count = 0usize;
        let mut hot_sessions = Vec::with_capacity(session_ids.len());
        {
            let mut sessions = self.sessions.write();
            for session_id in &session_ids {
                let archived = sessions.archive_terminal_workflow_runs(session_id)?;
                archived_run_count += archived.len();
                self.legacy_workflow_history.insert_all(
                    archived
                        .into_iter()
                        .map(|workflow_run| (session_id.clone(), workflow_run))
                        .collect(),
                );
                hot_sessions.push(sessions.get_session(session_id)?);
            }
        }
        self.durable_state
            .migrate_legacy_workflow_runtime(&self.config.daemon_id, &hot_sessions)?;
        drop(hot_sessions);

        let mut hot_state_by_session = self
            .durable_state
            .load_workflow_hot_states(&self.config.daemon_id)?
            .into_iter()
            .collect::<BTreeMap<_, _>>();

        let mut active_runs_by_session = BTreeMap::<String, Vec<_>>::new();
        for (session_id, workflow_run) in self
            .durable_state
            .load_active_workflow_runs(&self.config.daemon_id)?
        {
            active_runs_by_session
                .entry(session_id)
                .or_default()
                .push(workflow_run);
        }
        let mut receipts_by_session = BTreeMap::<String, Vec<_>>::new();
        for (session_id, receipt) in self.durable_state.load_active_delivery_receipts(
            &self.config.daemon_id,
            crate::session::unix_epoch_ms(),
        )? {
            receipts_by_session
                .entry(session_id)
                .or_default()
                .push(receipt);
        }

        {
            let mut sessions = self.sessions.write();
            for session_id in &session_ids {
                if let Some(hot_state) = hot_state_by_session.remove(session_id) {
                    sessions.restore_workflow_hot_state(session_id, hot_state)?;
                }
                sessions.restore_active_workflow_runs(
                    session_id,
                    active_runs_by_session
                        .remove(session_id)
                        .unwrap_or_default(),
                )?;
                sessions.restore_workflow_event_delivery_receipts(
                    session_id,
                    receipts_by_session.remove(session_id).unwrap_or_default(),
                )?;
            }
        }
        for session_id in session_ids {
            if let Ok(session) = self.sessions.get_session(&session_id) {
                self.update_session_projection(session);
            }
        }
        self.durable_state.migrate_legacy_workflow_history_chunk(
            &self.config.daemon_id,
            &[],
            self.legacy_workflow_history.is_empty(),
        )?;
        crate::logging::info_with_fields(
            "durable_state.restore",
            "normalized workflow runtime state",
            serde_json::json!({
                "archived_workflow_run_count": archived_run_count,
            }),
        );
        Ok(())
    }

    fn reconcile_restored_default_project_workspaces(&self) -> Result<(), DaemonError> {
        let projects_before = self
            .sessions
            .durable_projects()
            .into_iter()
            .map(|project| (project.id().to_string(), project))
            .collect::<BTreeMap<_, _>>();
        let mut replacements_by_workspace = BTreeMap::<(String, String), BTreeSet<String>>::new();
        let mut migrations = Vec::<(RuntimeSession, String)>::new();
        let mut canonical_workspace_by_legacy_id = BTreeMap::<String, Option<String>>::new();
        for session in self.sessions.list_all_sessions() {
            if session.is_hidden() {
                continue;
            }
            let Some(project) = projects_before.get(session.project_id()) else {
                continue;
            };
            if project.kind() != crate::session::RuntimeProjectKind::Default {
                continue;
            }
            let workspace_id = canonical_workspace_by_legacy_id
                .entry(session.workspace_id().to_string())
                .or_insert_with(|| {
                    crate::runtime::workspace_git_common::canonical_workspace_path(
                        session.workspace_id(),
                        session.worktree_id(),
                    )
                })
                .clone();
            let Some(workspace_id) = workspace_id else {
                continue;
            };
            if workspace_id == session.workspace_id() {
                continue;
            }
            replacements_by_workspace
                .entry((session.owner_user_id().to_string(), workspace_id.clone()))
                .or_default()
                .insert(project.id().to_string());
            migrations.push((session, workspace_id));
        }

        let mut migrated_sessions = Vec::new();
        for (session, workspace_id) in migrations {
            let replaced_project_ids = replacements_by_workspace
                .get(&(session.owner_user_id().to_string(), workspace_id.clone()))
                .expect("planned workspace migration should have replacement projects");
            let project_name =
                crate::runtime::workspace_git_common::workspace_display_label(&workspace_id);
            if let Some(migrated) = self.sessions.migrate_default_project_workspace(
                session.id(),
                &workspace_id,
                project_name.as_deref(),
                replaced_project_ids,
            )? {
                migrated_sessions.push((session, migrated));
            }
        }

        let projects_after = self
            .sessions
            .durable_projects()
            .into_iter()
            .map(|project| (project.id().to_string(), project))
            .collect::<BTreeMap<_, _>>();
        for (project_id, project) in &projects_after {
            let kind = match projects_before.get(project_id) {
                None => "project.created",
                Some(previous) if previous != project => "project.updated",
                Some(_) => continue,
            };
            self.durable_state.append_event(
                kind,
                Some(project_id.clone()),
                serde_json::json!({ "project": project }),
            )?;
        }
        for (previous, session) in migrated_sessions {
            self.durable_state.append_event(
                "session.updated",
                Some(session.id().to_string()),
                serde_json::json!({
                    "session": &session,
                    "reason": "canonical_workspace_project_migration",
                }),
            )?;
            self.update_session_projection(session.clone());
            crate::logging::info_with_fields(
                "durable_state.restore",
                "migrated linked-worktree session into canonical workspace project",
                serde_json::json!({
                    "session_id": session.id(),
                    "previous_workspace_id": previous.workspace_id(),
                    "workspace_id": session.workspace_id(),
                    "previous_project_id": previous.project_id(),
                    "project_id": session.project_id(),
                    "worktree_id": session.worktree_id(),
                }),
            );
        }
        Ok(())
    }

    fn remove_restored_projects_without_visible_sessions(&self) -> Result<(), DaemonError> {
        for project in self.sessions.remove_projects_without_visible_sessions()? {
            self.durable_state.append_event(
                "project.deleted",
                Some(project.id().to_string()),
                serde_json::json!({ "project": &project }),
            )?;
            crate::logging::info_with_fields(
                "durable_state.restore",
                "removed project without visible sessions",
                serde_json::json!({
                    "project_id": project.id(),
                    "project_name": project.name(),
                }),
            );
        }
        Ok(())
    }

    fn reconcile_restored_duplicate_project_names(&self) -> Result<(), DaemonError> {
        for project in self.sessions.reconcile_duplicate_project_names() {
            self.durable_state.append_event(
                "project.updated",
                Some(project.id().to_string()),
                serde_json::json!({ "project": &project }),
            )?;
            crate::logging::info_with_fields(
                "durable_state.restore",
                "renamed duplicate project",
                serde_json::json!({
                    "project_id": project.id(),
                    "project_name": project.name(),
                }),
            );
        }
        Ok(())
    }

    fn reconcile_restored_slice_agent_attachments(&self) -> Result<(), DaemonError> {
        let slices = self.slices.list();
        let attachments = self
            .agents
            .list_agents()
            .into_iter()
            .filter_map(|agent| {
                let remote = agent.remote_execution()?;
                let slice = crate::slice::recorded_slice_for_worker(
                    self.config(),
                    &slices,
                    &remote.worker_kernel_id,
                    &remote.worker_machine_id,
                )?;
                let session_missing = !slice
                    .session_ids
                    .iter()
                    .any(|session_id| session_id == agent.session_id());
                let agent_missing = !slice
                    .agent_ids
                    .iter()
                    .any(|agent_id| agent_id == agent.id());
                (session_missing || agent_missing).then(|| crate::slice::SliceAgentAttachment {
                    slice_ref: slice.id.clone(),
                    session_id: agent.session_id().to_string(),
                    agent_id: agent.id().to_string(),
                })
            })
            .collect::<Vec<_>>();
        for slice in self
            .slices
            .attach_agents(attachments, crate::session::unix_epoch_ms())?
        {
            self.durable_state.append_event(
                "slice.updated",
                Some(slice.id.clone()),
                serde_json::json!({ "slice": &slice }),
            )?;
            crate::logging::info_with_fields(
                "durable_state.restore",
                "restored missing slice agent attachment",
                serde_json::json!({
                    "slice_id": slice.id,
                    "session_ids": slice.session_ids,
                    "agent_ids": slice.agent_ids,
                }),
            );
        }
        Ok(())
    }

    fn mark_agent_external_provider_sessions_attached(&self, agent: &AgentInstance) {
        if let Some(import) = agent.external_provider_import() {
            self.external_provider_sessions.mark_import_attached(
                import,
                agent.session_id(),
                agent.id(),
            );
        }
        self.external_provider_sessions.mark_resume_state_attached(
            agent.provider_resume_state(),
            agent.account_profile().unwrap_or("default"),
            agent.session_id(),
            agent.id(),
        );
    }

    fn restore_local_kernel_external_provider_attachments(&self) {
        let Some(root) = self.local_kernel_state_root() else {
            return;
        };
        let mut state_db_count = 0usize;
        let mut marker_count = 0usize;
        let mut error_count = 0usize;
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let state_path = entry.path().join("state.db");
            if !state_path.is_file() {
                continue;
            }
            state_db_count += 1;
            match self.restore_external_provider_attachments_from_state_db(&state_path) {
                Ok(count) => marker_count += count,
                Err(error) => {
                    error_count += 1;
                    crate::logging::warn_with_fields(
                        "durable_state.restore",
                        "failed to scan local kernel state for external provider attachments",
                        serde_json::json!({
                            "state_path": state_path.display().to_string(),
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
        crate::logging::info_with_fields(
            "durable_state.restore",
            "scanned local kernel state for external provider attachments",
            serde_json::json!({
                "state_root": root.display().to_string(),
                "state_db_count": state_db_count,
                "attachment_marker_count": marker_count,
                "error_count": error_count,
            }),
        );
    }

    fn local_kernel_state_root(&self) -> Option<PathBuf> {
        let state_path = self.config.durable_state_path();
        if state_path.file_name()?.to_str()? != "state.db" {
            return None;
        }
        let daemon_dir = state_path.parent()?;
        let kernels_dir = daemon_dir.parent()?;
        (kernels_dir.file_name()?.to_str()? == "kernels").then(|| kernels_dir.to_path_buf())
    }

    fn restore_external_provider_attachments_from_state_db(
        &self,
        state_path: &Path,
    ) -> Result<usize, DaemonError> {
        let store = DurableKernelStateStore::open(state_path.to_path_buf())?;
        let mut attachment_state = RestoredExternalProviderAttachmentState::default();
        let replay_after_sequence = match store.latest_snapshot()? {
            Some(snapshot) => {
                let payload: DurableKernelSnapshotPayload =
                    serde_json::from_value(snapshot.payload).map_err(|error| {
                        DaemonError::LocalTransport {
                            operation: "durable_state.scan_external_provider_attachment_snapshot",
                            message: error.to_string(),
                        }
                    })?;
                attachment_state.restore_snapshot(payload);
                snapshot.sequence
            }
            None => 0,
        };
        let mut replay_cursor = replay_after_sequence;
        loop {
            let events =
                store.load_events_after_batch(replay_cursor, DURABLE_EVENT_REPLAY_BATCH_SIZE)?;
            if events.is_empty() {
                break;
            }
            for mut event in events {
                replay_cursor = event.sequence;
                event.discard_queued_message_projections();
                attachment_state.apply_event(&event);
            }
        }
        let mut marker_count = 0usize;
        for agent in attachment_state.live_agents.values() {
            marker_count += self.mark_agent_external_provider_sessions_attached_counted(agent);
        }
        Ok(marker_count)
    }

    fn mark_agent_external_provider_sessions_attached_counted(
        &self,
        agent: &AgentInstance,
    ) -> usize {
        let mut count = 0usize;
        if let Some(import) = agent.external_provider_import() {
            self.external_provider_sessions.mark_import_attached(
                import,
                agent.session_id(),
                agent.id(),
            );
            count += 1;
        }
        count += self.external_provider_sessions.mark_resume_state_attached(
            agent.provider_resume_state(),
            agent.account_profile().unwrap_or("default"),
            agent.session_id(),
            agent.id(),
        );
        count
    }

    fn reconcile_restored_runtime_state_after_restart(&self) -> Result<(), DaemonError> {
        // A stored state keeps the record of the turn it ended until a later state is stored. A
        // turn whose outcome history already holds was finished before the exit: let it go, so
        // only an unfinished one keeps its agent's queue waiting for its retry.
        let history = self.operational_history_store();
        for (session_id, agent_id, ended_turn) in self.prompt_state_owner.held_ended_turns() {
            let prompt_id = ended_turn.prompt.id();
            if matches!(
                history.load_prompt_settlement_event(&session_id, &agent_id, prompt_id),
                Ok(Some(_))
            ) {
                self.prompt_state_owner
                    .release_ended_turn(&session_id, &agent_id, prompt_id);
            }
        }
        let session_ids = self
            .sessions
            .read()
            .store()
            .list()
            .into_iter()
            .map(|session| session.id().to_string())
            .collect::<Vec<_>>();
        let mut repaired_session_focus_count = 0usize;
        let mut reconciled_runtime_state = false;
        for session_id in session_ids {
            // Live Working status is projected from active turns; clear any stale
            // stored Working/processing flag restored from disk before focus repair.
            let focused_agent_id = self
                .sessions
                .get_session(&session_id)
                .ok()
                .and_then(|session| session.focused_agent_id().map(str::to_string));
            let mut cleared_working = false;
            for mut agent in self.agents.get_session_agents(&session_id) {
                if agent.state() == crate::agent::AgentState::Working || agent.is_processing() {
                    let next_state = if agent.state() == crate::agent::AgentState::Working {
                        crate::agent::AgentState::Idle
                            .with_focus(focused_agent_id.as_deref() == Some(agent.id()))
                    } else {
                        agent.state()
                    };
                    agent.apply_projected_activity(next_state, false);
                    self.agents.restore_agent(agent);
                    cleared_working = true;
                }
            }
            if cleared_working {
                if let Ok(mut session) = self.sessions.get_session(&session_id) {
                    session.set_agents(self.agents.get_session_agents(&session_id));
                    self.update_session_projection(session);
                }
                reconciled_runtime_state = true;
            }
            if self
                .agents
                .repair_stale_session_focus(&session_id, &mut self.sessions.write())?
            {
                repaired_session_focus_count += 1;
                crate::logging::info_with_fields(
                    "durable_state.restore",
                    "repaired stale focused agent after kernel restart",
                    serde_json::json!({ "session_id": session_id }),
                );
            }
        }

        let sessions = self.sessions.read().store().list();
        let settling_runs = self
            .durable_state
            .pending_remote_prompt_settlements()?
            .into_iter()
            .filter_map(|settlement| {
                Some((
                    settlement.session_id,
                    settlement.prompt.workflow_run_id()?.to_string(),
                ))
            })
            .collect::<BTreeSet<_>>();
        for mut session in sessions {
            // Queue admission persists a run and its entry intent before provider
            // preparation can persist the first prompt. The ordinary queue pump
            // owns these entries after startup; they are not lost provider turns.
            // Nor is a run whose leased turn ended before the stop: the recovery
            // finishes that ending from its record and ends the node with its reason.
            let mut admitted_entry_run_ids = settling_runs
                .iter()
                .filter(|(session_id, _)| session_id == session.id())
                .map(|(_, run_id)| run_id.clone())
                .collect::<BTreeSet<_>>();
            for run in session.workflow_runs() {
                if self
                    .durable_state
                    .workflow_dispatch_intent(&self.config.daemon_id, session.id(), run.id())?
                    .is_some_and(|intent| !intent.submitted)
                {
                    admitted_entry_run_ids.insert(run.id().to_string());
                }
            }
            // A held turn whose record ends its step still owns that step: its settlement's
            // retry ends it as the record says, so the run is no orphan to stop.
            for (session_id, _, ended_turn) in self.prompt_state_owner.held_ended_turns() {
                if session_id == session.id() && ended_turn.workflow_step.is_some() {
                    admitted_entry_run_ids
                        .extend(ended_turn.prompt.workflow_run_id().map(str::to_string));
                }
            }
            let reconciliation = session
                .reconcile_after_kernel_restart_with_admitted_entries(&admitted_entry_run_ids);
            if !reconciliation.changed() {
                continue;
            }
            // Normalized runs override the full snapshot at the next startup
            // and feed durable task/goal observers. Commit the recovery outcome
            // there too, so an orphan cannot return as Running after each restart.
            self.durable_state
                .persist_workflow_runtime_transition(&session, "kernel_restart_reconciled")?;
            reconciled_runtime_state = true;
            let agents = self.agents.get_session_agents(session.id());
            session.set_agents(agents);
            self.prompt_state_owner.restore_session_state(&session);
            let session = self.sessions.restore_session(session);
            self.update_session_projection(session.clone());
            crate::logging::info_with_fields(
                "durable_state.restore",
                "reconciled runtime state after kernel restart",
                serde_json::json!({
                    "session_id": session.id(),
                    "cleared_active_provider_run": reconciliation.cleared_active_provider_run,
                    "cleared_attachment_count": reconciliation.cleared_attachment_count,
                    "cleared_agent_interaction_count": reconciliation.cleared_agent_interaction_count,
                    "recoverable_prompt_count": reconciliation.recoverable_prompt_count,
                    "recoverable_workflow_run_count": reconciliation.recoverable_workflow_run_count,
                    "repaired_workflow_prompt_count": reconciliation.repaired_workflow_prompt_count,
                    "removed_orphaned_workflow_prompt_count": reconciliation.removed_orphaned_workflow_prompt_count,
                    "removed_terminal_workflow_prompt_count": reconciliation.removed_terminal_workflow_prompt_count,
                    "interrupted_prompt_count": reconciliation.interrupted_prompt_count,
                    "stopped_workflow_run_count": reconciliation.stopped_workflow_run_count,
                }),
            );
        }
        if reconciled_runtime_state || repaired_session_focus_count > 0 {
            self.save_durable_state_snapshot()?;
        }
        self.restore_failed_agent_states_from_history(&history)?;
        self.restore_workflow_workspace_claims_after_restart();
        self.reconcile_restored_slices_after_restart()
    }

    fn restore_failed_agent_states_from_history(
        &self,
        history: &crate::history::OperationalHistoryStore,
    ) -> Result<(), DaemonError> {
        let held_agents = self
            .prompt_state_owner
            .held_ended_turns()
            .into_iter()
            .map(|(session_id, agent_id, _)| (session_id, agent_id))
            .collect::<BTreeSet<_>>();
        let pending_remote_agents = self
            .durable_state
            .pending_remote_prompt_settlements()?
            .into_iter()
            .map(|settlement| (settlement.session_id, settlement.agent_id))
            .collect::<BTreeSet<_>>();
        let waiting_agents = self
            .durable_state
            .agent_tasks(None, None)?
            .into_iter()
            .filter(|task| {
                task.state == crate::durable_state::agent_lifecycle::ExecutionState::Waiting
            })
            .map(|task| (task.room_id, task.agent_id))
            .collect::<BTreeSet<_>>();
        let stopped_deadline_agents = self
            .durable_state
            .agent_deadlines()?
            .into_iter()
            .filter(|deadline| deadline.stopped_at_ms.is_some())
            .map(|deadline| (deadline.session_id, deadline.agent_id))
            .collect::<BTreeSet<_>>();
        let sessions = self.sessions.read().store().list();
        let mut owned_candidates = Vec::new();
        for session in &sessions {
            let session_id = session.id();
            for agent in self.agents.get_session_agents(session_id) {
                if agent.archived()
                    || agent.state() == crate::agent::AgentState::Error
                    || session.active_prompt_for_agent(agent.id()).is_some()
                {
                    continue;
                }
                let key = (session_id.to_string(), agent.id().to_string());
                if held_agents.contains(&key)
                    || pending_remote_agents.contains(&key)
                    || waiting_agents.contains(&key)
                    || stopped_deadline_agents.contains(&key)
                {
                    continue;
                }
                owned_candidates.push(key);
            }
        }
        if owned_candidates.is_empty() {
            return Ok(());
        }
        let candidate_refs = owned_candidates
            .iter()
            .map(|(session_id, agent_id)| (session_id.as_str(), agent_id.as_str()))
            .collect::<Vec<_>>();
        let failed_agents = history.latest_unfollowed_failed_agents(&candidate_refs)?;
        if failed_agents.is_empty() {
            return Ok(());
        }
        let mut updated_sessions = BTreeSet::new();
        for (session_id, agent_id) in failed_agents {
            let Ok(mut agent) = self.agents.get_agent(&agent_id) else {
                continue;
            };
            if agent.archived() || agent.state() == crate::agent::AgentState::Error {
                continue;
            }
            agent.apply_projected_activity(crate::agent::AgentState::Error, false);
            self.agents.restore_agent(agent);
            updated_sessions.insert(session_id);
        }
        for session_id in updated_sessions {
            if let Ok(mut session) = self.sessions.get_session(&session_id) {
                session.set_agents(self.agents.get_session_agents(&session_id));
                let session = self.sessions.restore_session(session);
                self.update_session_projection(session);
            }
        }
        Ok(())
    }

    fn reconcile_restored_slices_after_restart(&self) -> Result<(), DaemonError> {
        let slice_options = crate::slice::LocalDockerSliceOptions::from_config(&self.config);
        let now_ms = crate::session::unix_epoch_ms();
        let observed_slice_host_state = self
            .slices
            .list()
            .into_iter()
            .map(|slice| {
                let host_state = if let Err(error) =
                    crate::slice::recover_local_docker_snapshot_pause(&slice, &slice_options)
                {
                    crate::logging::warn_with_fields(
                        "durable_state.restore",
                        "snapshot resume remains pending",
                        serde_json::json!({"slice_id": slice.id, "error": error.to_string()}),
                    );
                    crate::slice::SliceHostRuntimeState::Unknown
                } else {
                    crate::slice::inspect_local_docker_slice_host_runtime(&slice)
                };
                (slice, host_state)
            })
            .collect::<Vec<_>>();
        for (slice, host_state) in &observed_slice_host_state {
            if slice.relay_endpoint.is_some()
                || *host_state != crate::slice::SliceHostRuntimeState::Running
            {
                continue;
            }
            let Some(endpoint) = crate::slice::inspect_local_docker_slice_relay_endpoint(slice)
            else {
                continue;
            };
            let repaired = self
                .slices
                .set_relay_endpoint(&slice.id, Some(endpoint), now_ms)?;
            self.durable_state.append_event(
                "slice.updated",
                Some(repaired.id.clone()),
                serde_json::json!({ "slice": &repaired }),
            )?;
            crate::logging::info_with_fields(
                "durable_state.restore",
                "recovered slice relay endpoint after kernel restart",
                serde_json::json!({ "slice_id": repaired.id, "slice_name": repaired.name }),
            );
        }
        let reconciled_slices =
            self.slices
                .reconcile_after_kernel_restart_with_host_state(now_ms, |slice| {
                    observed_slice_host_state
                        .iter()
                        .find(|(observed, _)| observed.id == slice.id)
                        .map(|(_, host_state)| *host_state)
                        .unwrap_or(crate::slice::SliceHostRuntimeState::Unknown)
                });
        for slice in reconciled_slices {
            self.durable_state.append_event(
                "slice.updated",
                Some(slice.id.clone()),
                serde_json::json!({ "slice": &slice }),
            )?;
            crate::logging::info_with_fields(
                "durable_state.restore",
                "reconciled slice runtime state after kernel restart",
                serde_json::json!({
                    "slice_id": slice.id,
                    "slice_name": slice.name,
                    "status": slice.status,
                }),
            );
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn save_durable_state_snapshot(&self) -> Result<(), DaemonError> {
        self.durable_state
            .with_workflow_runtime_transition_lock(|| {
                let sequence = self.durable_state.latest_event_sequence()?;
                let payload = DurableKernelSnapshotPayload::capture(
                    &self.sessions,
                    &self.agents,
                    &self.slices,
                    &self.metaagent_events,
                    &self.prompt_state_owner,
                );
                self.durable_state.save_snapshot(
                    sequence,
                    serde_json::to_value(payload).map_err(|error| DaemonError::LocalTransport {
                        operation: "durable_state.encode_snapshot_payload",
                        message: error.to_string(),
                    })?,
                )?;
                Ok(())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_prompt_state::{
        DurablePromptStateEventPayload, DURABLE_PROMPT_STATE_EVENT_KIND,
    };

    #[test]
    fn semantic_session_activity_replays_across_restart_and_stale_metadata() {
        // The state file's directory is the kernel's private state root, never a
        // shared directory such as TMPDIR itself.
        let root = crate::test_support::TestWorktree::new("session-activity");
        let path = root.path().join("state.db");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(path.display().to_string());
        let session_id;
        let timestamp;
        {
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let session = RuntimeSession::new(
                "activity-session",
                crate::session::ProjectId::test(),
                None,
                "workspace",
                "worktree",
                &app.config().host_machine_id,
                &app.config().daemon_id,
            );
            session_id = session.id().to_owned();
            timestamp = session.last_activity_at_ms() + 100;
            app.durable_state_store()
                .append_event(
                    "session.updated",
                    Some(session_id.clone()),
                    serde_json::json!({"session": session, "reason":"created"}),
                )
                .unwrap();
            app.durable_state_store()
                .append_event(
                    "session.activity.updated",
                    Some(session_id.clone()),
                    serde_json::json!({"last_activity_at_ms": timestamp}),
                )
                .unwrap();
            app.durable_state_store()
                .append_event(
                    "session.updated",
                    Some(session_id.clone()),
                    serde_json::json!({"session": session, "reason":"configuration"}),
                )
                .unwrap();
        }
        {
            let restored = DaemonApp::bootstrap(config).unwrap();
            assert_eq!(
                restored
                    .sessions()
                    .get_session(&session_id)
                    .unwrap()
                    .last_activity_at_ms(),
                timestamp
            );
        }
    }

    #[test]
    fn durable_restore_merges_linked_worktree_default_project_into_main_workspace() {
        let config = crate::config::DaemonConfig::for_tests();
        let repo = temp_git_repo("durable-default-project-workspace");
        let worktree = repo.with_file_name(format!(
            "{}-linked",
            repo.file_name().and_then(|name| name.to_str()).unwrap()
        ));
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feature/durable-default-project-workspace",
                worktree.to_str().unwrap(),
            ],
        );
        let repo_id = std::fs::canonicalize(&repo).unwrap().display().to_string();
        let worktree_id = std::fs::canonicalize(&worktree)
            .unwrap()
            .display()
            .to_string();
        let main_project = crate::session::RuntimeProject::new(
            "project-main",
            crate::session::DEFAULT_LOCAL_USER_ID,
            &repo_id,
            "owner/repo",
            crate::session::RuntimeProjectKind::Default,
        );
        let linked_project = crate::session::RuntimeProject::new(
            "project-linked",
            crate::session::DEFAULT_LOCAL_USER_ID,
            &worktree_id,
            "owner/repo",
            crate::session::RuntimeProjectKind::Default,
        );
        let main_session = crate::session::RuntimeSession::new(
            "session-main",
            crate::session::ProjectId::new(main_project.id()).unwrap(),
            Some("main-session".to_string()),
            &repo_id,
            &repo_id,
            config.host_machine_id.clone(),
            config.daemon_id.clone(),
        );
        let mut linked_session = crate::session::RuntimeSession::new(
            "session-linked",
            crate::session::ProjectId::new(linked_project.id()).unwrap(),
            Some("linked-session".to_string()),
            &worktree_id,
            &worktree_id,
            config.host_machine_id.clone(),
            config.daemon_id.clone(),
        );
        linked_session.set_active_provider_run(Some("legacy-provider-run".to_string()));
        let main_agent = default_agent_for_session(&main_session, "agent-main");
        let linked_agent = default_agent_for_session(&linked_session, "agent-linked");
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            for project in [&main_project, &linked_project] {
                app.durable_state_store()
                    .append_event(
                        "project.created",
                        Some(project.id().to_string()),
                        serde_json::json!({ "project": project }),
                    )
                    .expect("legacy project should persist");
            }
            for (session, agent, project) in [
                (&main_session, &main_agent, &main_project),
                (&linked_session, &linked_agent, &linked_project),
            ] {
                app.durable_state_store()
                    .append_event(
                        "session.created",
                        Some(session.id().to_string()),
                        serde_json::json!({
                            "session": session,
                            "default_agent": agent,
                            "project": project,
                        }),
                    )
                    .expect("legacy session should persist");
            }
        }

        let app = DaemonApp::bootstrap(config.clone()).expect("daemon should migrate");
        let migrated = app
            .sessions()
            .get_session(linked_session.id())
            .expect("linked session should restore");
        assert_eq!(migrated.workspace_id(), repo_id);
        assert_eq!(migrated.worktree_id(), worktree_id);
        assert_eq!(migrated.project_id(), main_project.id());
        assert!(app.sessions().get_project(linked_project.id()).is_err());
        assert_eq!(
            app.sessions()
                .list_projects(crate::session::DEFAULT_LOCAL_USER_ID, true)
                .len(),
            1
        );
        drop(app);

        let app = DaemonApp::bootstrap(config).expect("migration should survive restart");
        let migrated = app
            .sessions()
            .get_session(linked_session.id())
            .expect("linked session should survive restart");
        assert_eq!(migrated.workspace_id(), repo_id);
        assert_eq!(migrated.worktree_id(), worktree_id);
        assert_eq!(migrated.project_id(), main_project.id());
        assert!(app.sessions().get_project(linked_project.id()).is_err());
        drop(app);

        let _ = std::fs::remove_dir_all(&worktree);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn later_session_snapshot_preserves_newer_durable_prompt_queue() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-prompt-order",
                "worktree-prompt-order",
            ))
            .expect("session should create");
        let queued = crate::session::PromptQueueItem::new(
            "prompt-newer-than-snapshot",
            "attachment-prompt-order",
            agent.id(),
            "preserve me",
            crate::session::PromptStatus::Queued,
        );
        app.sessions_mut()
            .mirror_agent_prompt_state(
                session.id(),
                agent.id(),
                None,
                std::collections::VecDeque::from([queued]),
            )
            .expect("newer prompt state should mirror");

        let stale_session = session.clone();
        let event = DurableStateEvent {
            sequence: 2,
            event_id: "event-stale-session-update".to_string(),
            kind: "session.updated".to_string(),
            subject_id: Some(session.id().to_string()),
            timestamp_ms: crate::session::unix_epoch_ms(),
            payload: serde_json::json!({"session": stale_session}),
        };
        let mut diagnostics = DurableRestoreDiagnostics::default();
        ReplayState::for_startup(&app)
            .restore_durable_state_event(&event, &mut diagnostics)
            .expect("stale session snapshot should restore");

        let restored = app
            .sessions()
            .get_session(session.id())
            .expect("session should remain available");
        assert_eq!(
            restored
                .queued_prompts_for_agent(agent.id())
                .and_then(|prompts| prompts.front())
                .map(|prompt| prompt.id()),
            Some("prompt-newer-than-snapshot")
        );
    }

    fn append_session_event_with_message_projection(
        app: &mut DaemonApp,
        predecessor: bool,
    ) -> (String, DurableStateEvent) {
        let (session, agent) = crate::app::KernelSessionService::new(app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "tree",
            ))
            .unwrap();
        let mut payload = serde_json::to_value(&session).unwrap();
        let mut message = serde_json::json!({
            "id": "agent-message-1",
            "agent_id": agent.id(),
            "sender": "peer"
        });
        if predecessor {
            message["prompt"] = "old projection".into();
        } else {
            message["preview"] = "current projection".into();
            message["truncated"] = false.into();
        }
        payload["queued_agent_messages"] = serde_json::json!([message]);
        let event = app
            .durable_state_store()
            .append_event(
                "session.updated",
                Some(session.id().into()),
                serde_json::json!({"session": payload}),
            )
            .unwrap();
        (session.id().into(), event)
    }

    #[test]
    fn eventlogpreview_boots_with_predecessor_session_event() {
        let config = crate::config::DaemonConfig::for_tests();
        let room = {
            let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
            append_session_event_with_message_projection(&mut app, true).0
        };
        let app = DaemonApp::bootstrap(config).expect("predecessor session event should restore");
        let session = app.sessions().get_session(&room).unwrap();
        assert!(session.queued_agent_messages().is_empty());
    }

    #[test]
    fn eventlogpreview_restores_predecessor_session_event_without_restart() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (room, event) = append_session_event_with_message_projection(&mut app, true);
        ReplayState::for_startup(&app)
            .restore_durable_state_event(&event, &mut DurableRestoreDiagnostics::default())
            .unwrap();
        let session = app.sessions().get_session(&room).unwrap();
        assert!(session.queued_agent_messages().is_empty());
    }

    #[test]
    fn eventlogpreview_preserves_current_persisted_event_payload() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (room, event) = append_session_event_with_message_projection(&mut app, false);
        ReplayState::for_startup(&app)
            .restore_durable_state_event(&event, &mut DurableRestoreDiagnostics::default())
            .unwrap();
        assert_eq!(
            app.durable_state_store()
                .load_events_after(event.sequence - 1)
                .unwrap()[0]
                .payload,
            event.payload
        );
        let restored = app.sessions().get_session(&room).unwrap();
        assert_eq!(restored.id(), room);
        assert!(restored.queued_agent_messages().is_empty());
    }

    // MP-08/MP-10: a completed Copy creates its Named Project before the first
    // target session. Restart must not turn that successful copy into an orphan.
    #[test]
    fn durable_restore_preserves_copied_project_before_first_session() {
        let config = crate::config::DaemonConfig::for_tests();
        let mut project = crate::session::RuntimeProject::new(
            "copy-owner-context-before-first-session",
            crate::session::DEFAULT_LOCAL_USER_ID,
            "/owned-target/chariox-contexts/copy/primary",
            "Managed Project",
            crate::session::RuntimeProjectKind::Named,
        );
        project.replace_workspace_ids(vec![
            "/owned-target/chariox-contexts/copy/primary".to_string(),
            "/owned-target/chariox-contexts/copy/supporting".to_string(),
        ]);
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("target should boot");
            app.durable_state_store()
                .append_event(
                    "project.created",
                    Some(project.id().to_string()),
                    serde_json::json!({ "project": &project }),
                )
                .expect("completed Copy Project should persist");
        }
        for _ in 0..2 {
            let app = DaemonApp::bootstrap(config.clone()).expect("target should restore");
            assert_eq!(
                app.sessions()
                    .get_project(project.id())
                    .expect("copied Project must survive before its first session"),
                project
            );
            assert!(app.sessions().list_all_sessions().is_empty());
        }
    }

    #[test]
    fn durable_restore_removes_project_without_visible_sessions() {
        let config = crate::config::DaemonConfig::for_tests();
        let project = crate::session::RuntimeProject::new(
            "legacy-empty-project",
            crate::session::DEFAULT_LOCAL_USER_ID,
            "legacy-workspace",
            "Legacy empty project",
            crate::session::RuntimeProjectKind::Default,
        );
        let mut hidden_session = crate::session::RuntimeSession::new(
            "hidden-deployment-runtime",
            crate::session::ProjectId::new(project.id()).unwrap(),
            None,
            "legacy-workspace",
            "legacy-worktree",
            config.host_machine_id.clone(),
            config.daemon_id.clone(),
        );
        hidden_session.set_hidden(true);
        let default_agent = crate::agent::AgentInstance::new(
            "hidden-deployment-agent",
            "hidden-deployment-agent-ref",
            hidden_session.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            app.durable_state_store()
                .append_event(
                    "project.created",
                    Some(project.id().to_string()),
                    serde_json::json!({ "project": &project }),
                )
                .expect("legacy empty project should persist");
            app.durable_state_store()
                .append_event(
                    "session.created",
                    Some(hidden_session.id().to_string()),
                    serde_json::json!({
                        "session": &hidden_session,
                        "default_agent": &default_agent,
                        "project": &project,
                    }),
                )
                .expect("hidden deployment runtime should persist");
        }

        let app = DaemonApp::bootstrap(config.clone()).expect("daemon should restore");
        assert!(app.sessions().get_project(project.id()).is_err());
        assert_eq!(
            app.sessions()
                .get_session(hidden_session.id())
                .expect("hidden deployment runtime should remain")
                .project_id(),
            // A leased hidden session keeps the Project binding it was created with.
            project.id()
        );
        drop(app);

        let app = DaemonApp::bootstrap(config).expect("daemon should restore cleanup event");
        assert!(app.sessions().get_project(project.id()).is_err());
        assert_eq!(
            app.sessions()
                .get_session(hidden_session.id())
                .expect("hidden deployment runtime should survive cleanup restart")
                .project_id(),
            project.id()
        );
    }

    #[test]
    fn durable_restore_refuses_a_stored_room_without_a_project_id() {
        let config = crate::config::DaemonConfig::for_tests();
        let session = crate::session::RuntimeSession::new(
            "room-without-project",
            crate::session::ProjectId::test(),
            Some("no-project".to_string()),
            "workspace-1",
            "workspace-1",
            config.host_machine_id.clone(),
            config.daemon_id.clone(),
        );
        let agent = default_agent_for_session(&session, "agent-without-project");
        let mut stored = serde_json::to_value(&session).expect("session should encode");
        stored["project_id"] = serde_json::json!("");
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            app.durable_state_store()
                .append_event(
                    "session.created",
                    Some(session.id().to_string()),
                    serde_json::json!({ "session": stored, "default_agent": &agent }),
                )
                .expect("stored Room should persist");
        }

        let error = DaemonApp::bootstrap(config)
            .err()
            .expect("a stored Room without a Project must stop the restore");
        assert!(error.to_string().contains("project_id"), "{error}");
    }

    #[test]
    fn cutover_boot_reads_newer_legacy_room_checkpoint_with_queued_message_projection() {
        let config = crate::config::DaemonConfig::for_tests();
        let room = RuntimeSession::new(
            "retired-room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "workspace",
            &config.host_machine_id,
            &config.daemon_id,
        );
        let mut stored_room = serde_json::to_value(&room).unwrap();
        stored_room["status"] = serde_json::json!(crate::session::SessionStatus::Ended);
        let store = DurableKernelStateStore::open(config.durable_state_path()).unwrap();
        store
            .save_entity_checkpoint(
                &config.daemon_id,
                1,
                vec![crate::durable_state::DurableCheckpointEntity {
                    kind: "sessions".into(),
                    id: room.id().into(),
                    payload_json: stored_room.to_string(),
                }],
            )
            .unwrap();
        stored_room["queued_agent_messages"] = serde_json::json!([{
            "id": "agent-message-1", "agent_id": "agent", "sender": "peer",
            "prompt": "fixture message",
        }]);
        store
            .save_snapshot(
                2,
                serde_json::json!({"sessions": [stored_room], "agents": [], "slices": []}),
            )
            .unwrap();
        drop(store);

        let app = DaemonApp::bootstrap(config).expect("legacy checkpoint must boot");
        let restored = app.sessions().get_session(room.id()).unwrap();
        assert_eq!(restored.status(), crate::session::SessionStatus::Ended);
        assert!(restored.queued_agent_messages().is_empty());
    }

    #[test]
    fn a_room_created_through_create_session_keeps_its_project_across_restart() {
        let config = crate::config::DaemonConfig::for_tests();
        let (session_id, project_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(crate::session::CreateSessionRequest::new(
                    "workspace-1",
                    "workspace-1",
                ))
                .expect("Room should be created");
            assert!(!session.project_id().is_empty());
            (session.id().to_string(), session.project_id().to_string())
        };

        let app = DaemonApp::bootstrap(config).expect("daemon should restore");
        let restored = app
            .sessions()
            .get_session(&session_id)
            .expect("Room restores");
        assert_eq!(restored.project_id(), project_id);
        assert!(app.sessions().get_project(&project_id).is_ok());
    }

    #[test]
    fn durable_restore_ignores_late_prompt_state_for_a_retired_room() {
        let config = crate::config::DaemonConfig::for_tests();
        let (session_id, agent_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(crate::session::CreateSessionRequest::new(
                    "workspace-1",
                    "workspace-1",
                ))
                .expect("Room should be created");
            crate::app::KernelSessionService::new(&mut app)
                .end_session(session.id())
                .expect("Room should end");

            let mut late = DurablePromptStateEventPayload::capture(
                &session,
                agent.id(),
                &crate::runtime::prompt_state::PromptStateOwner::default(),
            );
            late.active_prompt = Some(crate::session::PromptQueueItem::new(
                "late-prompt",
                "attachment-1",
                agent.id(),
                "late prompt",
                crate::session::PromptStatus::Running,
            ));
            app.durable_state_store()
                .append_event(
                    DURABLE_PROMPT_STATE_EVENT_KIND,
                    Some(session.id().to_string()),
                    serde_json::to_value(late).expect("prompt state should encode"),
                )
                .expect("late prompt state should persist");
            (session.id().to_string(), agent.id().to_string())
        };

        let app = DaemonApp::bootstrap(config).expect("late prompt must not prevent boot");
        let retired = app
            .sessions()
            .get_session(&session_id)
            .expect("retired Room should remain readable");
        assert_eq!(retired.status(), crate::session::SessionStatus::Ended);
        assert!(retired.active_prompt_for_agent(&agent_id).is_none());
        assert!(!app.sessions().has_session(&session_id));
        assert!(matches!(
            app.agents.get_agent(&agent_id),
            Err(DaemonError::AgentNotFound { .. })
        ));
    }

    #[test]
    fn restart_reconciliation_restores_missing_slice_agent_ids_from_worker_placement() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should create");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "restored-slice".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: None,
                    development: None,
                    worker_kernel_ref: Some("worker-kernel".to_string()),
                    display_url: None,
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 1,
                },
            )
            .expect("slice should create");
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel".to_string(),
                    worker_machine_id: format!("slice:{}", slice.id),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to slice worker");

        app.reconcile_restored_slice_agent_attachments()
            .expect("restart reconciliation should succeed");

        let restored = app
            .slices()
            .resolve(&slice.id)
            .expect("slice should remain available");
        assert_eq!(restored.session_ids, vec![session.id().to_string()]);
        assert_eq!(restored.agent_ids, vec![agent.id().to_string()]);
    }

    #[test]
    fn durable_replay_preserves_historical_headed_novnc_endpoint() {
        let config = crate::config::DaemonConfig::for_tests();
        let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let event = DurableStateEvent {
            sequence: 1,
            event_id: "event-legacy-headed-novnc".to_string(),
            kind: "slice.created".to_string(),
            subject_id: Some("slice-7".to_string()),
            timestamp_ms: 7,
            payload: serde_json::json!({
                "slice": {
                    "id": "slice-7",
                    "name": "legacy-headed-novnc",
                    "owner_kernel_id": config.daemon_id.clone(),
                    "owner_machine_id": config.host_machine_id.clone(),
                    "backend": "local_docker",
                    "os": "linux",
                    "display_mode": "headed",
                    "status": "stopped",
                    "workspace_mount": "/repo",
                    "worker_kernel_ref": "slice:legacy-headed-novnc",
                    "display_endpoint": {
                        "slice_id": "slice-7",
                        "kind": "novnc",
                        "url": "http://127.0.0.1:6080/vnc.html?autoconnect=true",
                        "access": "local",
                        "capabilities": ["view", "keyboard", "mouse"]
                    },
                    "created_at_ms": 1,
                    "updated_at_ms": 1
                }
            }),
        };
        let mut diagnostics = DurableRestoreDiagnostics::default();

        ReplayState::for_startup(&app)
            .restore_durable_state_event(&event, &mut diagnostics)
            .expect("historical noVNC slice event should replay");

        let restored = app
            .slices()
            .resolve("slice-7")
            .expect("historical slice should restore");
        assert_eq!(
            restored.display_mode,
            crate::slice::SliceDisplayMode::Headed
        );
        assert_eq!(
            restored
                .display_endpoint
                .as_ref()
                .map(|endpoint| &endpoint.kind),
            Some(&crate::slice::SliceDisplayEndpointKind::Novnc)
        );
        assert_eq!(
            restored.display_backend(),
            crate::slice::SliceDisplayBackend::Novnc
        );
    }

    #[test]
    fn durable_restore_replays_slice_and_saved_state_as_one_committed_event() {
        let config = crate::config::DaemonConfig::for_tests();
        let state_id = "transactional-slice-state";
        let slice_id;
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            let mut slice = app
                .slices()
                .create(
                    &config.daemon_id,
                    &config.host_machine_id,
                    crate::slice::CreateSliceInput {
                        source_slice_ref: None,
                        name: "transactional-slice".to_string(),
                        backend: crate::slice::SliceBackendKind::LocalDocker,
                        os: "linux".to_string(),
                        display_mode: crate::slice::SliceDisplayMode::Headed,
                        display_backend: Default::default(),
                        workspace_id: None,
                        worktree_id: None,
                        workspace_mount: None,
                        development: None,
                        worker_kernel_ref: None,
                        display_url: None,
                        provider_auth: Vec::new(),
                        from_saved_state: None,
                        now_ms: 1,
                    },
                )
                .expect("slice should create");
            slice_id = slice.id.clone();
            slice.saved_state_ref = Some(state_id.to_string());
            slice.saved_state_status = Some(crate::slice::SliceSavedStateStatus::Saved);
            slice.saved_state_updated_at_ms = Some(2);
            let state = crate::slice::SliceSavedStateRecord {
                id: state_id.to_string(),
                slice_name: slice.name.clone(),
                source_slice_id: slice.id.clone(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                image_ref: "chariox-slice-state:transactional-slice".to_string(),
                home_archive_path: "/tmp/transactional-slice-home.tar.zst".to_string(),
                manifest_path: "/tmp/transactional-slice-manifest.json".to_string(),
                created_at_ms: 1,
                updated_at_ms: 2,
                size_bytes: Some(1024),
                last_operation: Some("state.save".to_string()),
                last_operation_status: Some(crate::slice::SliceOperationStatus::Completed),
                last_error: None,
            };
            app.durable_state_store()
                .append_event(
                    "slice.state.saved",
                    Some(state.id.clone()),
                    serde_json::json!({ "slice": slice, "state": state }),
                )
                .expect("transactional state event should persist");
        }

        let app = DaemonApp::bootstrap(config).expect("daemon should restore");
        let restored = app
            .slices()
            .resolve(&slice_id)
            .expect("slice should restore from the state event");
        assert_eq!(restored.saved_state_ref.as_deref(), Some(state_id));
        assert_eq!(
            app.slices()
                .active_saved_state_for_slice(&slice_id)
                .expect("saved state lookup should work")
                .expect("saved state should restore")
                .id,
            state_id
        );
    }

    #[test]
    fn durable_restore_replays_pending_backup_restore_until_resolution_commits() {
        let config = crate::config::DaemonConfig::for_tests();
        let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &config.daemon_id,
                &config.host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "pending-restore".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: None,
                    development: None,
                    worker_kernel_ref: None,
                    display_url: None,
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 1,
                },
            )
            .expect("slice should create");
        let backup = |id: &str| crate::slice::SliceBackupRecord {
            id: id.to_string(),
            name: id.to_string(),
            source_slice_id: slice.id.clone(),
            source_state_id: "pending-restore".to_string(),
            image_ref: format!("chariox-slice-backup:{id}"),
            home_archive_path: format!("/tmp/{id}.tar.zst"),
            manifest_path: format!("/tmp/{id}.json"),
            created_at_ms: 2,
            size_bytes: Some(10),
            home_archive_sha256: Some("a".repeat(64)),
            image_id: Some(format!("sha256:{}", "b".repeat(64))),
        };
        let transaction = crate::slice::SliceBackupRestoreTransactionRecord {
            id: "restore-pending-1".to_string(),
            source_slice_id: slice.id.clone(),
            target_backup: backup("target"),
            rollback_backup: backup("rollback"),
            previous_saved_state: None,
            started_at_ms: 3,
        };
        let mut diagnostics = DurableRestoreDiagnostics::default();
        ReplayState::for_startup(&app)
            .restore_durable_state_event(
                &DurableStateEvent {
                    sequence: 1,
                    event_id: "event-restore-started".to_string(),
                    kind: "slice.backup.restore.started".to_string(),
                    subject_id: Some(transaction.id.clone()),
                    timestamp_ms: 3,
                    payload: serde_json::json!({
                        "slice": &slice,
                        "transaction": &transaction,
                    }),
                },
                &mut diagnostics,
            )
            .expect("pending restore should replay");
        assert_eq!(
            app.slices().list_pending_backup_restores(),
            vec![transaction.clone()]
        );

        let mut resolved_slice = slice.clone();
        resolved_slice.saved_state_ref = Some("pending-restore".to_string());
        resolved_slice.saved_state_status = Some(crate::slice::SliceSavedStateStatus::Saved);
        let state = crate::slice::SliceSavedStateRecord {
            id: "pending-restore".to_string(),
            slice_name: slice.name.clone(),
            source_slice_id: slice.id.clone(),
            backend: crate::slice::SliceBackendKind::LocalDocker,
            os: "linux".to_string(),
            image_ref: "chariox-slice-state:pending-restore".to_string(),
            home_archive_path: "/tmp/pending-restore.tar.zst".to_string(),
            manifest_path: "/tmp/pending-restore.json".to_string(),
            created_at_ms: 4,
            updated_at_ms: 4,
            size_bytes: Some(10),
            last_operation: Some("state.save".to_string()),
            last_operation_status: Some(crate::slice::SliceOperationStatus::Completed),
            last_error: None,
        };
        ReplayState::for_startup(&app)
            .restore_durable_state_event(
                &DurableStateEvent {
                    sequence: 2,
                    event_id: "event-restore-resolved".to_string(),
                    kind: "slice.backup.restore.rolled_back".to_string(),
                    subject_id: Some(transaction.id.clone()),
                    timestamp_ms: 4,
                    payload: serde_json::json!({
                        "transaction_id": &transaction.id,
                        "slice": &resolved_slice,
                        "state": &state,
                    }),
                },
                &mut diagnostics,
            )
            .expect("restore resolution should replay");
        assert!(app.slices().list_pending_backup_restores().is_empty());
        assert_eq!(
            app.slices()
                .active_saved_state_for_slice(&slice.id)
                .expect("state lookup should work"),
            Some(state)
        );
    }

    #[test]
    fn restores_agent_error_state_from_latest_failed_settlement_across_restart() {
        let config = crate::config::DaemonConfig::for_tests();
        let workspace = config.test_state_dir().join("ws");
        std::fs::create_dir_all(&workspace).expect("workspace dir should exist");
        let workspace_id = workspace.display().to_string();
        let project = crate::session::RuntimeProject::new(
            "project-restart-error",
            crate::session::DEFAULT_LOCAL_USER_ID,
            &workspace_id,
            "restart-error",
            crate::session::RuntimeProjectKind::Default,
        );
        let mut session = RuntimeSession::new(
            "session-restart-error",
            crate::session::ProjectId::new(project.id()).expect("project id should be valid"),
            Some("restart-error".to_string()),
            &workspace_id,
            &workspace_id,
            config.host_machine_id.clone(),
            config.daemon_id.clone(),
        );
        let named_agent = |id: &str| {
            crate::agent::AgentInstance::new(
                id,
                id,
                session.id(),
                Some(id.to_string()),
                "dev-stub",
                None,
                None,
                None,
                crate::agent::GridPosition::new(0, 0, 1, 1),
            )
        };
        let agent_failed = named_agent("agent-failed");
        let agent_recovered = named_agent("agent-recovered");
        let agent_cancelled = named_agent("agent-cancelled");
        let agent_started_again = named_agent("agent-started-again");
        let mut agent_archived_failed = named_agent("agent-archived-failed");
        agent_archived_failed.set_archived(true);
        let agent_waiting_after_fail = named_agent("agent-waiting-after-fail");
        let agent_deadline_ended_after_fail = named_agent("agent-deadline-ended-after-fail");
        let agent_idle = named_agent("agent-idle");
        session.set_focused_agent(Some(agent_failed.id().to_string()));
        let session_id = session.id().to_string();

        let event_seq_before;
        let snapshot_seq_before;
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("initial daemon should boot");
            app.durable_state_store()
                .append_event(
                    "project.created",
                    Some(project.id().to_string()),
                    serde_json::json!({ "project": project }),
                )
                .expect("project should persist");
            app.durable_state_store()
                .append_event(
                    "session.created",
                    Some(session_id.clone()),
                    serde_json::json!({
                        "session": session,
                        "default_agent": agent_failed,
                        "project": project,
                    }),
                )
                .expect("session should persist");
            for agent in [
                &agent_recovered,
                &agent_cancelled,
                &agent_started_again,
                &agent_archived_failed,
                &agent_waiting_after_fail,
                &agent_deadline_ended_after_fail,
                &agent_idle,
            ] {
                app.durable_state_store()
                    .append_event(
                        "agent.created",
                        Some(agent.id().to_string()),
                        serde_json::json!({ "agent": agent }),
                    )
                    .expect("agent should persist");
            }
            let history = app.operational_history_store();
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-failed",
                "prompt-failed-1",
                Some("run-1"),
                1_000,
                "failed",
                None,
            );
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-recovered",
                "prompt-rec-1",
                Some("run-2"),
                1_000,
                "failed",
                None,
            );
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-recovered",
                "prompt-rec-2",
                Some("run-2"),
                2_000,
                "completed",
                None,
            );
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-cancelled",
                "prompt-can-1",
                Some("run-3"),
                1_000,
                "failed",
                None,
            );
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-cancelled",
                "prompt-can-2",
                Some("run-3"),
                2_000,
                "cancelled",
                None,
            );
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-started-again",
                "prompt-again-1",
                Some("run-4"),
                1_000,
                "failed",
                None,
            );
            history
                .append_operational_event(
                    crate::history::HistoryEventKind::UserPrompt,
                    Some(crate::history::HistoryEventRole::User),
                    Some("try again".to_string()),
                    BTreeMap::new(),
                    crate::history::HistoryEventTurnContext {
                        session_id: Some(session_id.clone()),
                        agent_id: Some("agent-started-again".to_string()),
                        turn_id: Some("prompt-again-2".to_string()),
                        prompt_id: Some("prompt-again-2".to_string()),
                        ..crate::history::HistoryEventTurnContext::default()
                    },
                )
                .expect("newer user prompt should persist");
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-archived-failed",
                "prompt-arch-1",
                Some("run-5"),
                1_000,
                "failed",
                None,
            );
            // Yielded turn whose provider run ended in failure while its task stays Waiting.
            app.durable_state_store()
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                    room: session_id.clone(),
                    agent: "agent-waiting-after-fail".to_string(),
                    prompt: "prompt-wait-1".to_string(),
                    run: Some("run-6".to_string()),
                    now: 100,
                })
                .expect("waiting task should begin");
            app.durable_state_store()
                .agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::Subscribe {
                        task: "prompt-wait-1".to_string(),
                        prompt: "prompt-wait-1".to_string(),
                        registration: crate::durable_state::agent_lifecycle::Registration {
                            id: "reg-wait-1".to_string(),
                            task_id: "prompt-wait-1".to_string(),
                            source_id: "timer-wait-1".to_string(),
                            obligation_id: None,
                            source_cursor: 0,
                            live: true,
                            peer: false,
                        },
                    },
                )
                .expect("waiting registration should subscribe");
            app.durable_state_store()
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Yield {
                    task: "prompt-wait-1".to_string(),
                    prompt: "prompt-wait-1".to_string(),
                    registrations: vec!["reg-wait-1".to_string()],
                    cursor: 0,
                    deadline: Some(9_999_999_999_999),
                    reason: "waiting on timer".to_string(),
                    now: 200,
                })
                .expect("waiting task should yield");
            let crate::durable_state::agent_lifecycle::Outcome::Settled {
                task: settled_wait, ..
            } = app
                .durable_state_store()
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
                    room: session_id.clone(),
                    agent: "agent-waiting-after-fail".to_string(),
                    prompt: "prompt-wait-1".to_string(),
                    run: "run-6".to_string(),
                    has_answer: false,
                    cancelled: false,
                    now: 300,
                })
                .expect("yielded task should settle into Waiting")
            else {
                panic!("expected Outcome::Settled for yielded task");
            };
            assert_eq!(
                settled_wait.state,
                crate::durable_state::agent_lifecycle::ExecutionState::Waiting
            );
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-waiting-after-fail",
                "prompt-wait-1",
                Some("run-6"),
                1_000,
                "failed",
                None,
            );
            // Failed turn whose agent was subsequently stopped by its deadline.
            history.record_prompt_settlement(
                false,
                &session_id,
                "agent-deadline-ended-after-fail",
                "prompt-dl-1",
                Some("run-7"),
                1_000,
                "failed",
                None,
            );
            app.durable_state_store()
                .agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::SetDeadline {
                        room: session_id.clone(),
                        agent: "agent-deadline-ended-after-fail".to_string(),
                        deadline: Some(500),
                    },
                )
                .expect("deadline should arm");
            app.durable_state_store()
                .agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::ReachDeadline {
                        room: session_id.clone(),
                        agent: "agent-deadline-ended-after-fail".to_string(),
                        now: 1_500,
                        stopped: true,
                    },
                )
                .expect("deadline should mark stopped");
            event_seq_before = app
                .durable_state_store()
                .latest_event_sequence()
                .expect("event sequence should read");
            snapshot_seq_before = app
                .durable_state_store()
                .latest_snapshot_sequence()
                .expect("snapshot sequence should read");
        }

        let mut restored = DaemonApp::bootstrap(config).expect("restarted daemon should boot");
        assert_eq!(
            restored
                .agents()
                .get_agent("agent-failed")
                .expect("failed agent should restore")
                .state(),
            crate::agent::AgentState::Error,
            "an agent whose last settled turn failed must restore to Error after restart"
        );
        assert_eq!(
            restored
                .sessions()
                .get_session(&session_id)
                .expect("session should restore")
                .focused_agent_id(),
            Some("agent-failed"),
            "restoring Error must preserve the Room's focused agent"
        );
        let projection = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
            &mut restored,
            &session_id,
            3_000,
        )
        .expect("snapshot projection should build");
        assert_eq!(
            projection
                .agent_activity
                .get("agent-failed")
                .expect("failed agent activity should project")
                .status,
            crate::runtime::projection::AgentRuntimeStatus::Error
        );
        for non_error_id in [
            "agent-recovered",
            "agent-cancelled",
            "agent-started-again",
            "agent-archived-failed",
            "agent-waiting-after-fail",
            "agent-deadline-ended-after-fail",
            "agent-idle",
        ] {
            assert_ne!(
                restored
                    .agents()
                    .get_agent(non_error_id)
                    .expect("agent should restore")
                    .state(),
                crate::agent::AgentState::Error,
                "{non_error_id} must not restore as Error"
            );
        }
        for visible_non_error in [
            "agent-recovered",
            "agent-cancelled",
            "agent-started-again",
            "agent-waiting-after-fail",
            "agent-deadline-ended-after-fail",
            "agent-idle",
        ] {
            assert_ne!(
                projection
                    .agent_activity
                    .get(visible_non_error)
                    .expect("visible agent activity should project")
                    .status,
                crate::runtime::projection::AgentRuntimeStatus::Error,
                "{visible_non_error} must not project Error"
            );
        }
        assert_eq!(
            restored
                .durable_state_store()
                .latest_event_sequence()
                .expect("event sequence should read"),
            event_seq_before,
            "restoring Error from stored history must not write new durable events"
        );
        assert_eq!(
            restored
                .durable_state_store()
                .latest_snapshot_sequence()
                .expect("snapshot sequence should read"),
            snapshot_seq_before,
            "restoring Error from stored history must not write a new durable snapshot"
        );
    }

    #[test]
    fn clearing_restored_error_and_completing_next_turn_stays_idle_across_next_restart() {
        let config = crate::config::DaemonConfig::for_tests();
        let workspace = config.test_state_dir().join("ws-clear");
        std::fs::create_dir_all(&workspace).expect("workspace dir should exist");
        let workspace_id = workspace.display().to_string();
        let project = crate::session::RuntimeProject::new(
            "project-restart-clear",
            crate::session::DEFAULT_LOCAL_USER_ID,
            &workspace_id,
            "restart-clear",
            crate::session::RuntimeProjectKind::Default,
        );
        let mut session = RuntimeSession::new(
            "session-restart-clear",
            crate::session::ProjectId::new(project.id()).expect("project id should be valid"),
            Some("restart-clear".to_string()),
            &workspace_id,
            &workspace_id,
            config.host_machine_id.clone(),
            config.daemon_id.clone(),
        );
        let agent = crate::agent::AgentInstance::new(
            "agent-retry",
            "agent-retry",
            session.id(),
            Some("agent-retry".to_string()),
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        session.set_focused_agent(Some(agent.id().to_string()));
        let session_id = session.id().to_string();

        {
            let app = DaemonApp::bootstrap(config.clone()).expect("initial daemon should boot");
            app.durable_state_store()
                .append_event(
                    "project.created",
                    Some(project.id().to_string()),
                    serde_json::json!({ "project": project }),
                )
                .expect("project should persist");
            app.durable_state_store()
                .append_event(
                    "session.created",
                    Some(session_id.clone()),
                    serde_json::json!({
                        "session": session,
                        "default_agent": agent,
                        "project": project,
                    }),
                )
                .expect("session should persist");
            app.operational_history_store().record_prompt_settlement(
                false,
                &session_id,
                "agent-retry",
                "prompt-1",
                Some("run-1"),
                1_000,
                "failed",
                None,
            );
        }

        {
            let restored = DaemonApp::bootstrap(config.clone()).expect("first restart should boot");
            assert_eq!(
                restored
                    .agents()
                    .get_agent("agent-retry")
                    .expect("agent should restore")
                    .state(),
                crate::agent::AgentState::Error
            );
            assert!(restored
                .agents()
                .clear_local_prompt_error("agent-retry")
                .expect("clearing restored error should succeed"));
            assert_eq!(
                restored
                    .agents()
                    .get_agent("agent-retry")
                    .expect("agent should exist")
                    .state(),
                crate::agent::AgentState::Idle
            );
            restored
                .operational_history_store()
                .record_prompt_settlement(
                    false,
                    &session_id,
                    "agent-retry",
                    "prompt-2",
                    Some("run-2"),
                    2_000,
                    "completed",
                    None,
                );
        }

        let second_restart = DaemonApp::bootstrap(config).expect("second restart should boot");
        assert_ne!(
            second_restart
                .agents()
                .get_agent("agent-retry")
                .expect("agent should restore")
                .state(),
            crate::agent::AgentState::Error,
            "after a later turn completes, a subsequent restart must not restore Error"
        );
    }

    fn default_agent_for_session(
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> crate::agent::AgentInstance {
        crate::agent::AgentInstance::new(
            agent_id,
            agent_id,
            session.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )
    }

    fn temp_git_repo(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "chariox-{label}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("temp repo should be created");
        run_git(&root, &["init"]);
        run_git(&root, &["config", "user.email", "tests@example.invalid"]);
        run_git(&root, &["config", "user.name", "Chariox Tests"]);
        std::fs::write(root.join("README.md"), "durable workspace migration\n")
            .expect("fixture should be written");
        run_git(&root, &["add", "README.md"]);
        run_git(&root, &["commit", "-m", "initial"]);
        root
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let output = crate::process_spawn::command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git command should run");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(test)]
#[path = "durable_runtime_state/hosted_worker_tests.rs"]
mod hosted_worker_tests;
