// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeSet;

use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::session::{SessionStatus, WorkflowNodeRunStatus, WorkflowRunStatus};

pub fn workflow_node_workspace_claim_id(
    session_id: &str,
    workflow_run_id: &str,
    workflow_node_run_id: &str,
) -> String {
    format!("workflow-node:{session_id}:{workflow_run_id}:{workflow_node_run_id}")
}

impl DaemonApp {
    pub fn acquire_workflow_node_workspace_claim(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let agent = self.agents.get_agent(agent_id)?;
        let workspace_id = session.workspace_id().to_string();
        let worktree_id = agent
            .worktree_id()
            .unwrap_or_else(|| session.worktree_id())
            .to_string();
        let claim = self.workspace_coordinator.acquire_worktree_write_claim(
            workspace_id,
            worktree_id,
            session_id,
            Some(format!("{workflow_run_id}:{workflow_node_run_id}")),
            "workflow_node_dispatch",
        )?;
        self.prompt_workspace_claims
            .insert(provider_run_id.to_string(), claim);
        Ok(())
    }

    pub fn release_prompt_workspace_claim(&mut self, provider_run_id: &str) -> bool {
        self.prompt_workspace_claims.remove(provider_run_id)
    }

    pub fn release_workflow_node_workspace_claim(
        &mut self,
        session_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> bool {
        let owner = format!("{workflow_run_id}:{workflow_node_run_id}");
        self.prompt_workspace_claims.remove_matching(|claim| {
            claim.session_id == session_id
                && claim.attachment_id.as_deref() == Some(owner.as_str())
                && claim.operation == "workflow_node_dispatch"
        }) > 0
    }

    /// Re-acquires process-local workspace write claims for workflow nodes that still have a
    /// live durable owner (an active prompt, a held ended turn awaiting settlement, or a pending
    /// remote prompt settlement) after restart reconciliation, before any waiting runs or
    /// blocked-claim retries can start beside them in the same worktree.
    pub fn restore_workflow_workspace_claims_after_restart(&self) -> usize {
        let mut sessions = self.sessions.read().store().list();
        sessions.sort_by(|left, right| left.id().cmp(right.id()));
        let mut holders = Vec::new();
        let mut seen = BTreeSet::new();

        let pending_remote_settlements = match self
            .durable_state
            .pending_remote_prompt_settlements()
        {
            Ok(settlements) => settlements,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "durable_state.restore",
                    "could not read pending remote prompt settlements while restoring workflow workspace claims",
                    serde_json::json!({ "error": error.to_string() }),
                );
                Vec::new()
            }
        };
        let held_ended_turns = self.prompt_state_owner.held_ended_turns();

        let mut push_holder =
            |session: &crate::session::RuntimeSession, prompt: &crate::session::PromptQueueItem| {
                let (Some(workflow_run_id), Some(workflow_node_run_id)) =
                    (prompt.workflow_run_id(), prompt.workflow_node_run_id())
                else {
                    return;
                };
                let Some(workflow_run) = session.workflow_run(workflow_run_id) else {
                    return;
                };
                if matches!(
                    workflow_run.status(),
                    WorkflowRunStatus::Completed
                        | WorkflowRunStatus::Failed
                        | WorkflowRunStatus::Stopped
                ) {
                    return;
                }
                let Some(node) = workflow_run
                    .node_runs()
                    .iter()
                    .find(|node| node.id() == workflow_node_run_id)
                else {
                    return;
                };
                if matches!(
                    node.status(),
                    WorkflowNodeRunStatus::Completed
                        | WorkflowNodeRunStatus::Failed
                        | WorkflowNodeRunStatus::Stopped
                        | WorkflowNodeRunStatus::BlockedOnWorkspaceClaim
                ) {
                    return;
                }
                let key = (
                    session.id().to_string(),
                    workflow_run_id.to_string(),
                    workflow_node_run_id.to_string(),
                );
                if seen.insert(key.clone()) {
                    holders.push((key.0, key.1, key.2, prompt.target_agent_id().to_string()));
                }
            };

        for session in &sessions {
            if session.status() == SessionStatus::Ended {
                continue;
            }
            let agent_ids: BTreeSet<String> = session
                .prompt_states()
                .keys()
                .cloned()
                .chain(
                    self.agents
                        .get_session_agents(session.id())
                        .into_iter()
                        .map(|agent| agent.id().to_string()),
                )
                .collect();
            for agent_id in agent_ids {
                if let Some(prompt) = self
                    .prompt_state_owner
                    .active_prompt_for_agent(session, &agent_id)
                {
                    push_holder(session, &prompt);
                }
            }
            for (held_session_id, _, ended_turn) in &held_ended_turns {
                if held_session_id == session.id() {
                    push_holder(session, &ended_turn.prompt);
                }
            }
            for settlement in &pending_remote_settlements {
                if settlement.session_id == session.id() {
                    push_holder(session, &settlement.prompt);
                }
            }
        }

        let mut restored = 0usize;
        for (session_id, workflow_run_id, workflow_node_run_id, agent_id) in holders {
            let owner = format!("{workflow_run_id}:{workflow_node_run_id}");
            let already_held = self.prompt_workspace_claims.any_matching(|claim| {
                claim.session_id == session_id
                    && claim.attachment_id.as_deref() == Some(owner.as_str())
                    && claim.operation == "workflow_node_dispatch"
            });
            if already_held {
                continue;
            }
            let claim_id = workflow_node_workspace_claim_id(
                &session_id,
                &workflow_run_id,
                &workflow_node_run_id,
            );
            match self.acquire_workflow_node_workspace_claim(
                &session_id,
                &claim_id,
                &agent_id,
                &workflow_run_id,
                &workflow_node_run_id,
            ) {
                Ok(()) => restored += 1,
                Err(error) => crate::logging::warn_with_fields(
                    "durable_state.restore",
                    "could not restore workflow workspace write claim after restart",
                    serde_json::json!({
                        "session_id": session_id,
                        "workflow_run_id": workflow_run_id,
                        "workflow_node_run_id": workflow_node_run_id,
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                ),
            }
        }

        if restored > 0 {
            crate::logging::info_with_fields(
                "durable_state.restore",
                "restored active workflow workspace write claims after restart",
                serde_json::json!({ "restored_claim_count": restored }),
            );
        }
        restored
    }
}
