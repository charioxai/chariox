// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Confined execution of workflow `command` proof checks (Row 3019, Part 2).
//!
//! Commands run with the step agent's own live rights at check time (never the check author's
//! rights), without a shell, inside the step agent's managed isolation and resource domain.
//! Timeouts and workflow stop/pause terminate the entire owned child process tree, and stored
//! failure output is always secret-redacted and truncated.

use super::agent_process_watch::run::IsolatedCommandExit;
use super::*;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel, ProviderWriteAccessMode};
use crate::session::{
    effective_agent_execution_config_with_parents, format_command_proof_output_with_scrubber,
    remote_proof_checks_unsupported_message, resolve_confined_workspace_dir, WorkflowNodeRunStatus,
    WorkflowProofCommandResult, WorkflowProofCommandRunner, WorkflowRunStatus,
};

/// Formats a timeout duration in plain English (e.g. `45000` -> `"45 seconds"`, `1000` -> `"1 second"`,
/// `500` -> `"0.5 seconds"`).
pub(crate) fn format_timeout_human(timeout_ms: u64) -> String {
    if timeout_ms % 1000 == 0 {
        let seconds = timeout_ms / 1000;
        if seconds == 1 {
            "1 second".to_string()
        } else {
            format!("{seconds} seconds")
        }
    } else {
        let whole = timeout_ms / 1000;
        let frac = format!("{:03}", timeout_ms % 1000);
        let trimmed = frac.trim_end_matches('0');
        format!("{whole}.{trimmed} seconds")
    }
}

/// RAII guard preventing concurrent proof-check settlements for the same `(session_id, prompt_id)`.
pub(crate) struct WorkflowProofInFlightGuard {
    set: Arc<std::sync::Mutex<std::collections::HashSet<(String, String)>>>,
    key: (String, String),
}

impl Drop for WorkflowProofInFlightGuard {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl KernelRuntimeOwnedState {
    pub(crate) fn acquire_workflow_proof_in_flight(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Option<WorkflowProofInFlightGuard> {
        let key = (session_id.to_string(), prompt_id.to_string());
        let mut guard = self
            .workflow_proof_in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !guard.insert(key.clone()) {
            return None;
        }
        Some(WorkflowProofInFlightGuard {
            set: Arc::clone(&self.workflow_proof_in_flight),
            key,
        })
    }
}

/// Evaluates `WorkflowProofCheckKind::Command` checks using the live rights of the workflow step's
/// agent at check time.
pub struct KernelWorkflowProofCommandRunner<'a> {
    owned: &'a KernelRuntimeOwnedState,
    session_id: String,
    workflow_run_id: String,
    workflow_node_run_id: String,
    agent_id: String,
    provider_run_id: Option<String>,
}

struct VerifiedStepAgentRights {
    pty_env: BTreeMap<String, String>,
    pty_env_remove: Vec<String>,
}

impl<'a> KernelWorkflowProofCommandRunner<'a> {
    pub fn for_prompt(
        owned: &'a KernelRuntimeOwnedState,
        session_id: impl Into<String>,
        prompt: &crate::session::PromptQueueItem,
        agent_id: impl Into<String>,
        provider_run_id: Option<String>,
    ) -> Option<Self> {
        let (Some(run_id), Some(node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return None;
        };
        Some(Self::new(
            owned,
            session_id,
            run_id,
            node_run_id,
            agent_id,
            provider_run_id,
        ))
    }

    pub fn new(
        owned: &'a KernelRuntimeOwnedState,
        session_id: impl Into<String>,
        workflow_run_id: impl Into<String>,
        workflow_node_run_id: impl Into<String>,
        agent_id: impl Into<String>,
        provider_run_id: Option<String>,
    ) -> Self {
        Self {
            owned,
            session_id: session_id.into(),
            workflow_run_id: workflow_run_id.into(),
            workflow_node_run_id: workflow_node_run_id.into(),
            agent_id: agent_id.into(),
            provider_run_id,
        }
    }

    /// Re-verifies the step agent's live rights and active workflow step status at the exact moment
    /// of execution (and periodically while running) WITHOUT cloning the Room.
    /// Never uses the workflow author's rights.
    fn verify_live_step_agent_rights(&self) -> Result<VerifiedStepAgentRights, String> {
        let agent = self
            .owned
            .agent_store
            .get_agent(&self.agent_id)
            .map_err(|_| {
                "Command proof check refused: step agent is no longer available at check time."
                    .to_string()
            })?;
        if agent.archived() {
            return Err(
                "Command proof check refused: step agent is archived at check time.".to_string(),
            );
        }

        let (step_label, effective) = {
            let sessions = self.owned.session_store.read();
            let Some(checked) = sessions.with_live_session(&self.session_id, |session| {
                let run = session.workflow_run(&self.workflow_run_id).ok_or_else(|| {
                    "Workflow run is no longer available for command proof check.".to_string()
                })?;
                if !matches!(
                    run.status(),
                    WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
                ) {
                    return Err(
                        "Command proof check stopped because the workflow run is no longer active."
                            .to_string(),
                    );
                }
                let node_run = run
                    .node_runs()
                    .iter()
                    .find(|node| node.id() == self.workflow_node_run_id)
                    .ok_or_else(|| "Workflow step run is no longer available.".to_string())?;
                if !matches!(
                    node_run.status(),
                    WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
                ) {
                    return Err(
                        "Command proof check stopped because the workflow step is no longer active."
                            .to_string(),
                    );
                }
                let step_label = session
                    .workflow(run.workflow_id())
                    .and_then(|workflow| workflow.node(node_run.node_id()))
                    .map(|node| node.public_label().to_string());
                let effective = effective_agent_execution_config_with_parents(
                    session,
                    &agent,
                    |id| self.owned.agent_store.get_agent(id).ok(),
                    |room_id| sessions.get_session(room_id).ok(),
                );
                Ok((step_label, effective))
            }) else {
                return Err(
                    "Room session is no longer available for command proof check.".to_string(),
                );
            };
            checked?
        };
        if agent.remote_execution().is_some() {
            return Err(remote_proof_checks_unsupported_message(
                step_label.as_deref(),
            ));
        }
        if effective.mode != AgentExecutionMode::Build {
            return Err(
                "Command proof check refused: the step agent is in Plan mode at check time. Switch the step agent to Build mode with autonomous permission or remove the command check."
                    .to_string(),
            );
        }
        if effective.permission_level != AgentPermissionLevel::Yolo {
            return Err(
                "Command proof check refused: the step agent requires approval for commands at check time (permission level is Required). Grant autonomous permission to the step agent or remove the command check."
                    .to_string(),
            );
        }

        let provider_run = match self.provider_run_id.as_deref() {
            Some(run_id) => self.owned.provider_store.get_run(run_id).ok(),
            None => self
                .owned
                .provider_store
                .get_run_for_agent(&self.session_id, &self.agent_id),
        }
        .ok_or_else(|| {
            "Command proof check refused: the step agent has no provider run context at check time."
                .to_string()
        })?;

        if provider_run.agent_instance_id() != Some(self.agent_id.as_str()) {
            return Err(
                "Command proof check refused: provider run does not belong to the step agent."
                    .to_string(),
            );
        }
        if provider_run.execution_mode() != AgentExecutionMode::Build {
            return Err(
                "Command proof check refused: the step agent's active run is in Plan mode at check time."
                    .to_string(),
            );
        }
        if provider_run.permission_level() != AgentPermissionLevel::Yolo {
            return Err(
                "Command proof check refused: the step agent's active run requires command approval at check time."
                    .to_string(),
            );
        }
        if provider_run.write_access_mode() != ProviderWriteAccessMode::Unrestricted {
            return Err(
                "Command proof check refused: the step agent's run does not have unrestricted Build workspace access at check time."
                    .to_string(),
            );
        }

        Ok(VerifiedStepAgentRights {
            pty_env: provider_run.pty_env().clone(),
            pty_env_remove: provider_run.pty_env_remove().to_vec(),
        })
    }
}

impl WorkflowProofCommandRunner for KernelWorkflowProofCommandRunner<'_> {
    fn run_command(
        &self,
        canonical_workspace_root: &Path,
        argv: &[String],
        cwd: Option<&str>,
        timeout_ms: u64,
    ) -> WorkflowProofCommandResult {
        let verified = match self.verify_live_step_agent_rights() {
            Ok(rights) => rights,
            Err(reason) => return WorkflowProofCommandResult::RightsRefused { reason },
        };

        let resolved_cwd = match resolve_confined_workspace_dir(canonical_workspace_root, cwd) {
            Ok(dir) => dir,
            Err(reason) => {
                if reason.contains("does not exist") || reason.contains("is not a directory") {
                    return WorkflowProofCommandResult::Failed { reason };
                }
                return WorkflowProofCommandResult::RightsRefused { reason };
            }
        };

        let recheck = || {
            self.verify_live_step_agent_rights()
                .map(|_| ())
                .map_err(|reason| DaemonError::LocalTransport {
                    operation: "workflow_proof_command_rights",
                    message: reason,
                })
        };

        let output = match self.owned.run_isolated_agent_command(
            "workflow-proof-cmd",
            &self.session_id,
            &self.agent_id,
            &verified.pty_env,
            &verified.pty_env_remove,
            argv,
            &resolved_cwd,
            Duration::from_millis(timeout_ms),
            &recheck,
        ) {
            Ok(output) => output,
            Err(DaemonError::LocalTransport {
                operation: "workflow_proof_command_rights",
                message,
            }) => return WorkflowProofCommandResult::RightsRefused { reason: message },
            Err(error) => {
                let redacted =
                    crate::secret_redaction::redact_secrets(&error.to_string()).into_owned();
                let scrubbed = self
                    .owned
                    .room_secret_observations
                    .scrub_text_or_withhold(&self.session_id, &redacted);
                return WorkflowProofCommandResult::Failed {
                    reason: format!("Command could not start: {scrubbed}"),
                };
            }
        };

        let scrub = |text: &str| {
            self.owned
                .room_secret_observations
                .scrub_text_or_withhold(&self.session_id, text)
        };
        match output.exit {
            IsolatedCommandExit::Exited(0) => WorkflowProofCommandResult::Passed,
            IsolatedCommandExit::Exited(code) => {
                let snippet = format_command_proof_output_with_scrubber(
                    &output.stdout,
                    &output.stderr,
                    output.truncated,
                    scrub,
                );
                let reason = if snippet.is_empty() {
                    format!("Command exited with status {code}.")
                } else {
                    format!("Command exited with status {code}:\n{snippet}")
                };
                WorkflowProofCommandResult::Failed { reason }
            }
            IsolatedCommandExit::TimedOut => {
                let timeout_human = format_timeout_human(timeout_ms);
                let snippet = format_command_proof_output_with_scrubber(
                    &output.stdout,
                    &output.stderr,
                    output.truncated,
                    scrub,
                );
                let reason = if snippet.is_empty() {
                    format!(
                        "Command timed out after {timeout_human} and its child processes were stopped."
                    )
                } else {
                    format!(
                        "Command timed out after {timeout_human} and its child processes were stopped:\n{snippet}"
                    )
                };
                WorkflowProofCommandResult::Failed { reason }
            }
            IsolatedCommandExit::Shutdown => WorkflowProofCommandResult::Shutdown,
            IsolatedCommandExit::Lost => WorkflowProofCommandResult::Failed {
                reason: "Command did not finish stopping cleanly.".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format_timeout_human;

    #[test]
    fn workflow_proof_command_formats_timeouts_in_plain_seconds() {
        assert_eq!(format_timeout_human(45_000), "45 seconds");
        assert_eq!(format_timeout_human(1_000), "1 second");
        assert_eq!(format_timeout_human(500), "0.5 seconds");
        assert_eq!(format_timeout_human(1_500), "1.5 seconds");
        assert_eq!(format_timeout_human(250), "0.25 seconds");
    }
}
