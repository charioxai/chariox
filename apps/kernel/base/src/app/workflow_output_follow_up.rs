//! MP-08 / MP-09 / MP-10 / MP-11: one output reminder per workflow node attempt.

use crate::agent::AgentServiceStore;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::runtime::prompt_state::PromptStateOwner;
use crate::session::{
    DurablePromptDeliveryPhase, PromptQueueItem, PromptStatus, SessionStateStore,
    WorkflowNodeRunStatus, WorkflowRunStatus,
};

pub use crate::session::WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX as FOLLOW_UP_PREFIX;
pub const EXHAUSTED_REASON: &str =
    "Workflow output is missing after one follow-up. Check the output instructions and start a new workflow run.";
const REMINDER: &str = "Your turn ended without the required structured output. If helpers or background tasks are still running, wait for them, then give the final output now, in the required schema.";
const PROOF_REMINDER_MARKER: &str = "\n\n[Workflow proof check]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofCheckFollowUpOutcome {
    /// No proof checks configured or all checks passed; step may complete normally.
    Passed,
    /// Proof failed and the step stays open with a reminder prompt dispatched to the same agent.
    HoldAndRemind {
        prompt: PromptQueueItem,
        summary: String,
    },
    /// Proof failed after reaching the maximum non-improving rounds; step must fail with `reason`.
    Exhausted { reason: String },
    /// Run/node was already paused, stopped, or prompt is no longer running;
    /// skip proof checks and reminders and settle only the agent prompt without mutating the run.
    Skip,
    /// The step's durable agent task is actively supervised (waiting/blocked on a wake or helper);
    /// defer proof evaluation until the supervised wait ends.
    DeferredToWait,
    /// Evaluation was interrupted by kernel shutdown; caller must leave durable state for restart.
    Shutdown,
}

fn remote_proof_unsupported_state(
    reason: String,
    prompt_id: &str,
) -> crate::session::WorkflowNodeProofCheckState {
    crate::session::WorkflowNodeProofCheckState {
        passed: false,
        outcomes: vec![crate::session::WorkflowProofCheckOutcome {
            label: "Proof checks".to_string(),
            passed: false,
            path: None,
            reason: Some(reason),
        }],
        best_failed_count: 1,
        stalled_rounds: crate::session::MAX_WORKFLOW_PROOF_STALLED_ROUNDS,
        reminder_count: 0,
        last_counted_prompt_id: Some(prompt_id.to_string()),
        evaluated_at_ms: crate::session::unix_epoch_ms(),
    }
}

fn strip_prior_proof_reminder(hidden_context: &str) -> &str {
    hidden_context
        .split_once(PROOF_REMINDER_MARKER)
        .map_or(hidden_context, |(base, _)| base)
}

/// Returns true when the workflow step for `(run_id, node_run_id)` has configured proof checks.
pub fn workflow_step_has_proof_checks(
    sessions: &SessionStateStore,
    session_id: &str,
    run_id: &str,
    node_run_id: &str,
) -> Result<bool, DaemonError> {
    let session = sessions.get_session(session_id)?;
    let Some(run) = session.workflow_run(run_id) else {
        return Ok(false);
    };
    let Some(node_run) = run.node_runs().iter().find(|node| node.id() == node_run_id) else {
        return Ok(false);
    };
    Ok(session
        .workflow(run.workflow_id())
        .and_then(|workflow| workflow.node(node_run.node_id()))
        .is_some_and(|node| !node.proof_checks().is_empty()))
}

/// Result of evaluating proof checks in read-only mode (when the provider already failed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofCheckReadOnlyOutcome {
    /// All proof checks passed (or none configured).
    Passed,
    /// Proof checks failed with the given human-readable summary.
    Failed(String),
    /// Workflow run/step was already paused or stopped; settle only the agent prompt without
    /// completing or failing the workflow step.
    Skip,
    /// Evaluation was interrupted by kernel shutdown; caller must leave durable state for restart.
    Shutdown,
}

/// Evaluates proof checks for a workflow prompt outside any `sessions` or `prompt_state_owner`
/// lock, returning `None` if no checks are configured, the run/step is no longer active, or all
/// pass, or `Some(reason)` if any fail.
pub fn evaluate_proof_checks_read_only(
    sessions: &SessionStateStore,
    agents: &AgentServiceStore,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<Option<String>, DaemonError> {
    match evaluate_proof_checks_read_only_with_commands(sessions, agents, session_id, prompt, None)?
    {
        ProofCheckReadOnlyOutcome::Passed
        | ProofCheckReadOnlyOutcome::Skip
        | ProofCheckReadOnlyOutcome::Shutdown => Ok(None),
        ProofCheckReadOnlyOutcome::Failed(reason) => Ok(Some(reason)),
    }
}

/// Evaluates proof checks (including `command` checks through `command_runner`) outside any
/// `sessions` or `prompt_state_owner` lock.
pub fn evaluate_proof_checks_read_only_with_commands(
    sessions: &SessionStateStore,
    agents: &AgentServiceStore,
    session_id: &str,
    prompt: &PromptQueueItem,
    command_runner: Option<&dyn crate::session::WorkflowProofCommandRunner>,
) -> Result<ProofCheckReadOnlyOutcome, DaemonError> {
    let (Some(run_id), Some(node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return Ok(ProofCheckReadOnlyOutcome::Passed);
    };
    let snapshot = {
        let session = sessions.get_session(session_id)?;
        let Some(run) = session.workflow_run(run_id) else {
            return Ok(ProofCheckReadOnlyOutcome::Passed);
        };
        let Some(node_run) = run.node_runs().iter().find(|node| node.id() == node_run_id) else {
            return Ok(ProofCheckReadOnlyOutcome::Passed);
        };
        let node = session
            .workflow(run.workflow_id())
            .and_then(|workflow| workflow.node(node_run.node_id()));
        let checks = node
            .map(|node| node.proof_checks().to_vec())
            .unwrap_or_default();
        if checks.is_empty() {
            return Ok(ProofCheckReadOnlyOutcome::Passed);
        }
        if !matches!(
            run.status(),
            WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
        ) || !matches!(
            node_run.status(),
            WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
        ) {
            return Ok(ProofCheckReadOnlyOutcome::Skip);
        }
        if node_run.proof_check_state().is_some_and(|state| {
            state.passed && state.last_counted_prompt_id.as_deref() == Some(prompt.id())
        }) {
            return Ok(ProofCheckReadOnlyOutcome::Passed);
        }
        let step_label = node.map(|node| node.public_label().to_string());
        if agents
            .get_agent(prompt.target_agent_id())
            .ok()
            .is_some_and(|agent| agent.remote_execution().is_some())
        {
            let reason =
                crate::session::remote_proof_checks_unsupported_message(step_label.as_deref());
            let state = remote_proof_unsupported_state(reason.clone(), prompt.id());
            let _ = sessions.write().set_workflow_node_run_proof_check_state(
                session_id,
                run_id,
                node_run_id,
                Some(state),
            );
            return Ok(ProofCheckReadOnlyOutcome::Failed(reason));
        }
        let run_context = crate::session::WorkflowProofRunContext {
            run_id: run.id().to_string(),
            workflow_id: run.workflow_id().to_string(),
            created_at_ms: run.created_at_ms(),
            invocation_prompt: run.invocation_prompt().map(str::to_string),
            publication_input: run.publication_invocation().map(|inv| inv.input.clone()),
        };
        (
            std::path::PathBuf::from(session.worktree_id()),
            run_context,
            checks,
        )
    };
    let (workspace_root, run_context, checks) = snapshot;
    let evaluation = crate::session::evaluate_node_proof_checks_with_commands(
        &workspace_root,
        &run_context,
        &checks,
        command_runner,
    );
    if evaluation.interrupted_by_shutdown {
        return Ok(ProofCheckReadOnlyOutcome::Shutdown);
    }
    if evaluation.passed {
        let mut sessions_write = sessions.write();
        let Ok(session) = sessions_write.get_session(session_id) else {
            return Ok(ProofCheckReadOnlyOutcome::Skip);
        };
        let Some(run) = session.workflow_run(run_id).filter(|run| {
            matches!(
                run.status(),
                WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
            )
        }) else {
            return Ok(ProofCheckReadOnlyOutcome::Skip);
        };
        let Some(node_run) = run.node_runs().iter().find(|node| {
            node.id() == node_run_id
                && matches!(
                    node.status(),
                    WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
                )
        }) else {
            return Ok(ProofCheckReadOnlyOutcome::Skip);
        };
        let prev_state = node_run.proof_check_state().cloned();
        let next_state = crate::session::WorkflowNodeProofCheckState {
            passed: true,
            outcomes: evaluation.outcomes,
            best_failed_count: 0,
            stalled_rounds: prev_state.as_ref().map_or(0, |s| s.stalled_rounds),
            reminder_count: prev_state.as_ref().map_or(0, |s| s.reminder_count),
            last_counted_prompt_id: Some(prompt.id().to_string()),
            evaluated_at_ms: evaluation.evaluated_at_ms,
        };
        let _ = sessions_write.set_workflow_node_run_proof_check_state(
            session_id,
            run_id,
            node_run_id,
            Some(next_state),
        );
        return Ok(ProofCheckReadOnlyOutcome::Passed);
    }
    let still_active = sessions
        .with_live_session(session_id, |session| {
            session.workflow_run(run_id).is_some_and(|run| {
                matches!(
                    run.status(),
                    WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
                ) && run.node_runs().iter().any(|node| {
                    node.id() == node_run_id
                        && matches!(
                            node.status(),
                            WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
                        )
                })
            })
        })
        .unwrap_or(false);
    if !still_active {
        return Ok(ProofCheckReadOnlyOutcome::Skip);
    }
    Ok(ProofCheckReadOnlyOutcome::Failed(
        evaluation.failure_summary(),
    ))
}

/// Evaluates proof checks outside any `sessions` or `prompt_state_owner` lock, then applies the
/// durable hold/remind or exhaustion decision through the same follow-up prompt path.
pub fn prepare_proof_follow_up(
    sessions: &SessionStateStore,
    agents: &AgentServiceStore,
    prompts: &PromptStateOwner,
    durable: &DurableKernelStateStore,
    session_id: &str,
    previous: &PromptQueueItem,
) -> Result<ProofCheckFollowUpOutcome, DaemonError> {
    prepare_proof_follow_up_with_commands(
        sessions, agents, prompts, durable, session_id, previous, None,
    )
}

/// Evaluates proof checks (including `command` checks through `command_runner`) outside any
/// `sessions` or `prompt_state_owner` lock, then applies the durable hold/remind or exhaustion
/// decision through the same follow-up prompt path.
pub fn prepare_proof_follow_up_with_commands(
    sessions: &SessionStateStore,
    agents: &AgentServiceStore,
    prompts: &PromptStateOwner,
    durable: &DurableKernelStateStore,
    session_id: &str,
    previous: &PromptQueueItem,
    command_runner: Option<&dyn crate::session::WorkflowProofCommandRunner>,
) -> Result<ProofCheckFollowUpOutcome, DaemonError> {
    let (Some(run_id), Some(node_run_id)) =
        (previous.workflow_run_id(), previous.workflow_node_run_id())
    else {
        return Ok(ProofCheckFollowUpOutcome::Passed);
    };

    // Step 1: Take a brief read snapshot and drop it before any disk I/O.
    // Check whether the step has proof checks first so steps without checks never diverge
    // from ordinary settlement, even when the run is stopped or the prompt is cancelling.
    let snapshot = {
        let session = sessions.get_session(session_id)?;
        let Some(run) = session.workflow_run(run_id) else {
            return Ok(ProofCheckFollowUpOutcome::Passed);
        };
        let Some(node_run) = run.node_runs().iter().find(|node| node.id() == node_run_id) else {
            return Ok(ProofCheckFollowUpOutcome::Passed);
        };
        let node = session
            .workflow(run.workflow_id())
            .and_then(|workflow| workflow.node(node_run.node_id()));
        let checks = node
            .map(|node| node.proof_checks().to_vec())
            .unwrap_or_default();
        if checks.is_empty() {
            return Ok(ProofCheckFollowUpOutcome::Passed);
        }
        if previous.status() != PromptStatus::Running
            || !matches!(
                run.status(),
                WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
            )
            || !matches!(
                node_run.status(),
                WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
            )
        {
            return Ok(ProofCheckFollowUpOutcome::Skip);
        }
        if node_run.proof_check_state().is_some_and(|state| {
            state.passed && state.last_counted_prompt_id.as_deref() == Some(previous.id())
        }) {
            return Ok(ProofCheckFollowUpOutcome::Passed);
        }
        let step_label = node.map(|node| node.public_label().to_string());
        if agents
            .get_agent(previous.target_agent_id())
            .ok()
            .is_some_and(|agent| agent.remote_execution().is_some())
        {
            let reason =
                crate::session::remote_proof_checks_unsupported_message(step_label.as_deref());
            let state = remote_proof_unsupported_state(reason.clone(), previous.id());
            let _ = sessions.write().set_workflow_node_run_proof_check_state(
                session_id,
                run_id,
                node_run_id,
                Some(state),
            );
            return Ok(ProofCheckFollowUpOutcome::Exhausted { reason });
        }
        let run_context = crate::session::WorkflowProofRunContext {
            run_id: run.id().to_string(),
            workflow_id: run.workflow_id().to_string(),
            created_at_ms: run.created_at_ms(),
            invocation_prompt: run.invocation_prompt().map(str::to_string),
            publication_input: run.publication_invocation().map(|inv| inv.input.clone()),
        };
        (
            std::path::PathBuf::from(session.worktree_id()),
            run_context,
            checks,
        )
    };

    // Step 2: Evaluate all proof checks on disk (and confined commands) with NO sessions or prompt_state_owner lock held.
    let (workspace_root, run_context, checks) = snapshot;
    let evaluation = crate::session::evaluate_node_proof_checks_with_commands(
        &workspace_root,
        &run_context,
        &checks,
        command_runner,
    );

    if evaluation.interrupted_by_shutdown {
        return Ok(ProofCheckFollowUpOutcome::Shutdown);
    }

    // Step 3: Commit the durable state transition under the workflow runtime lock.
    durable.with_workflow_runtime_transition_lock(|| {
        let mut sessions = sessions.write();
        let session = sessions.get_session(session_id)?;
        let Some(run) = session.workflow_run(run_id).filter(|run| {
            matches!(
                run.status(),
                WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
            )
        }) else {
            return Ok(ProofCheckFollowUpOutcome::Skip);
        };
        let Some(node_run) = run.node_runs().iter().find(|node| {
            node.id() == node_run_id
                && matches!(
                    node.status(),
                    WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
                )
        }) else {
            return Ok(ProofCheckFollowUpOutcome::Skip);
        };
        if durable
            .agent_tasks(Some(session_id), Some(previous.target_agent_id()))?
            .iter()
            .any(|task| {
                task.prompt_id == previous.id()
                    && !matches!(
                        task.state,
                        crate::durable_state::agent_lifecycle::ExecutionState::Done
                            | crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                    )
                    && (task.wait.is_some()
                        || task.pending_prompt_id.is_some()
                        || matches!(
                            task.state,
                            crate::durable_state::agent_lifecycle::ExecutionState::Waiting
                                | crate::durable_state::agent_lifecycle::ExecutionState::Blocked
                        ))
            })
        {
            return Ok(ProofCheckFollowUpOutcome::DeferredToWait);
        }

        let agent_id = previous.target_agent_id();
        let active_matches = prompts
            .state_parts(&session, agent_id)
            .0
            .is_some_and(|active| active.id() == previous.id() && active.status() == PromptStatus::Running);
        if !active_matches {
            return Ok(ProofCheckFollowUpOutcome::Skip);
        }

        let prev_state = node_run.proof_check_state().cloned();
        if evaluation.passed {
            let next_state = crate::session::WorkflowNodeProofCheckState {
                passed: true,
                outcomes: evaluation.outcomes,
                best_failed_count: 0,
                stalled_rounds: prev_state.as_ref().map_or(0, |s| s.stalled_rounds),
                reminder_count: prev_state.as_ref().map_or(0, |s| s.reminder_count),
                last_counted_prompt_id: Some(previous.id().to_string()),
                evaluated_at_ms: evaluation.evaluated_at_ms,
            };
            sessions.set_workflow_node_run_proof_check_state(
                session_id,
                run_id,
                node_run_id,
                Some(next_state),
            )?;
            return Ok(ProofCheckFollowUpOutcome::Passed);
        }

        let failed_count = evaluation.failed_count() as u32;
        let (best_failed_count, stalled_rounds, reminder_count) = match prev_state.as_ref() {
            Some(prev) if prev.last_counted_prompt_id.as_deref() == Some(previous.id()) => {
                // Already counted for this exact prompt across a replay/restart.
                (
                    prev.best_failed_count,
                    prev.stalled_rounds,
                    prev.reminder_count,
                )
            }
            None => (failed_count, 0, 1),
            Some(prev) if failed_count < prev.best_failed_count => {
                (failed_count, 0, prev.reminder_count.saturating_add(1))
            }
            Some(prev) => (
                prev.best_failed_count,
                prev.stalled_rounds.saturating_add(1),
                prev.reminder_count.saturating_add(1),
            ),
        };

        let next_state = crate::session::WorkflowNodeProofCheckState {
            passed: false,
            outcomes: evaluation.outcomes.clone(),
            best_failed_count,
            stalled_rounds: if evaluation.non_retryable {
                crate::session::MAX_WORKFLOW_PROOF_STALLED_ROUNDS
            } else {
                stalled_rounds
            },
            reminder_count: if evaluation.non_retryable {
                prev_state.as_ref().map_or(0, |s| s.reminder_count)
            } else {
                reminder_count
            },
            last_counted_prompt_id: Some(previous.id().to_string()),
            evaluated_at_ms: evaluation.evaluated_at_ms,
        };

        if evaluation.non_retryable || stalled_rounds >= crate::session::MAX_WORKFLOW_PROOF_STALLED_ROUNDS {
            sessions.set_workflow_node_run_proof_check_state(
                session_id,
                run_id,
                node_run_id,
                Some(next_state),
            )?;
            return Ok(ProofCheckFollowUpOutcome::Exhausted {
                reason: evaluation.failure_summary(),
            });
        }

        let id = crate::session::workflow_proof_follow_up_prompt_id(previous.id());
        let summary = evaluation.failure_summary();
        let base_hidden = strip_prior_proof_reminder(previous.hidden_system_context());
        let reminder_text = format!(
            "{base_hidden}{PROOF_REMINDER_MARKER}\nThe step cannot advance yet because deterministic proof checks failed:\n{summary}\nFix the missing or incorrect proof inside the Room folder and complete the step without asking the user."
        );
        let mut next = PromptQueueItem::new(
            &id,
            previous.source_attachment_id(),
            agent_id,
            "Continue the workflow turn and finish the missing proof.",
            PromptStatus::Running,
        )
        .with_workflow_context(run_id, node_run_id)
        .with_hidden_system_context(reminder_text)
        .with_durable_operation(&id, id.clone());
        next.set_durable_delivery(DurablePromptDeliveryPhase::Accepted, None, None);

        if !prompts.replace_active_prompt_if_matches(&session, agent_id, previous, next.clone()) {
            return Ok(ProofCheckFollowUpOutcome::Skip);
        }
        sessions.set_workflow_node_run_proof_check_state(
            session_id,
            run_id,
            node_run_id,
            Some(next_state),
        )?;
        let (active, queued) = prompts.state_parts(&session, agent_id);
        let persisted = sessions
            .mirror_agent_prompt_state(session_id, agent_id, active, queued.clone())
            .and_then(|session| {
                durable.persist_workflow_prompt_transition(
                    prompts,
                    &session,
                    agent_id,
                    "workflow_proof_follow_up",
                )
            });
        if let Err(error) = persisted {
            prompts.replace_active_prompt_if_matches(&session, agent_id, &next, previous.clone());
            let _ = sessions.set_workflow_node_run_proof_check_state(
                session_id,
                run_id,
                node_run_id,
                prev_state,
            );
            sessions.mirror_agent_prompt_state(
                session_id,
                agent_id,
                Some(previous.clone()),
                queued,
            )?;
            return Err(error);
        }
        Ok(ProofCheckFollowUpOutcome::HoldAndRemind {
            prompt: next,
            summary,
        })
    })
}

/// The prompt identity is the durable retry budget. Retain the node envelope and
/// provider session so background helpers and their pending output remain usable.
pub fn prepare_follow_up(
    sessions: &SessionStateStore,
    prompts: &PromptStateOwner,
    durable: &DurableKernelStateStore,
    session_id: &str,
    previous: &PromptQueueItem,
) -> Result<Option<PromptQueueItem>, DaemonError> {
    let (Some(run_id), Some(node_id)) =
        (previous.workflow_run_id(), previous.workflow_node_run_id())
    else {
        return Ok(None);
    };
    if previous.status() != PromptStatus::Running
        || crate::session::is_output_follow_up_prompt_id(previous.id())
    {
        return Ok(None);
    }
    durable.with_workflow_runtime_transition_lock(|| {
        let mut sessions = sessions.write();
        let session = sessions.get_session(session_id)?;
        let Some(run) = session.workflow_run(run_id).filter(|run| {
            matches!(
                run.status(),
                WorkflowRunStatus::Running | WorkflowRunStatus::Waiting
            )
        }) else {
            return Ok(None);
        };
        if !run.node_runs().iter().any(|node| {
            node.id() == node_id
                && matches!(
                    node.status(),
                    WorkflowNodeRunStatus::Running | WorkflowNodeRunStatus::Waiting
                )
                && !node.has_valid_pending_final_output()
        }) {
            return Ok(None);
        }
        // An explicit kernel-owned wait/block is already supervised; ending the
        // provider turn does not authorize a reminder to resume that task.
        if durable
            .agent_tasks(Some(session_id), Some(previous.target_agent_id()))?
            .iter()
            .any(|task| {
                task.prompt_id == previous.id()
                    && (task.state
                        != crate::durable_state::agent_lifecycle::ExecutionState::Working
                        || task.wait.is_some()
                        || task.pending_prompt_id.is_some())
            })
        {
            return Ok(None);
        }
        let id = format!("{FOLLOW_UP_PREFIX}{}", previous.id());
        let mut next = PromptQueueItem::new(
            &id,
            previous.source_attachment_id(),
            previous.target_agent_id(),
            "Continue the workflow turn.",
            PromptStatus::Running,
        )
        .with_workflow_context(run_id, node_id)
        .with_hidden_system_context(format!(
            "{}\n\n{REMINDER}",
            previous.hidden_system_context()
        ))
        .with_durable_operation(&id, id.clone());
        next.set_durable_delivery(DurablePromptDeliveryPhase::Accepted, None, None);
        let agent_id = previous.target_agent_id();
        if !prompts.replace_active_prompt_if_matches(&session, agent_id, previous, next.clone()) {
            return Ok(None);
        }
        let (active, queued) = prompts.state_parts(&session, agent_id);
        let persisted = sessions
            .mirror_agent_prompt_state(session_id, agent_id, active, queued.clone())
            .and_then(|session| {
                durable.persist_workflow_prompt_transition(
                    prompts,
                    &session,
                    agent_id,
                    "workflow_output_follow_up",
                )
            });
        if let Err(error) = persisted {
            prompts.replace_active_prompt_if_matches(&session, agent_id, &next, previous.clone());
            sessions.mirror_agent_prompt_state(
                session_id,
                agent_id,
                Some(previous.clone()),
                queued,
            )?;
            return Err(error);
        }
        Ok(Some(next))
    })
}

/// Yield is admitted while the native turn is still Working. Its wait, or
/// already prepared wake, owns continuation until the task ledger settles it.
pub fn supervised_task(
    durable: &DurableKernelStateStore,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<Option<crate::durable_state::agent_lifecycle::AgentTaskExecution>, DaemonError> {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    Ok(durable
        .agent_tasks(Some(session_id), Some(prompt.target_agent_id()))?
        .into_iter()
        .find(|task| {
            task.prompt_id == prompt.id()
                && !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
                && (task.wait.is_some()
                    || task.pending_prompt_id.is_some()
                    || matches!(
                        task.state,
                        ExecutionState::Waiting | ExecutionState::Blocked
                    ))
        }))
}

/// The one rule for a workflow turn that ended without output, shared by the
/// local, app and home-lease settlement paths: the node fails unless the
/// provider is healthy and a recorded wait/Yield still supervises the task.
pub fn missing_output_is_final(
    durable: &DurableKernelStateStore,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_failed: bool,
) -> Result<bool, DaemonError> {
    Ok(provider_failed || supervised_task(durable, session_id, prompt)?.is_none())
}

/// The reminder turn is the last chance: it ending without output and
/// without a wait ends the node. Ending a task that still has an obligation
/// leaves it Blocked with `EXHAUSTED_REASON`; a settlement retried after a
/// failed durable write must keep reading that as exhausted, not as supervision.
pub fn output_follow_up_exhausted(
    durable: &DurableKernelStateStore,
    session_id: &str,
    prompt: &PromptQueueItem,
    has_output: bool,
    provider_failed: bool,
) -> Result<bool, DaemonError> {
    if has_output || !crate::session::is_output_follow_up_prompt_id(prompt.id()) {
        return Ok(false);
    }
    if durable
        .agent_tasks(Some(session_id), Some(prompt.target_agent_id()))?
        .iter()
        .any(|task| {
            task.prompt_id == prompt.id()
                && task.state == crate::durable_state::agent_lifecycle::ExecutionState::Blocked
                && task.reason == EXHAUSTED_REASON
        })
    {
        return Ok(true);
    }
    missing_output_is_final(durable, session_id, prompt, provider_failed)
}

pub fn local_dispatch(
    session_id: &str,
    provider_run_id: &str,
    prompt: &PromptQueueItem,
) -> crate::app::KernelPromptDispatch {
    crate::app::KernelPromptDispatch {
        session_id: session_id.into(),
        provider_run_id: provider_run_id.into(),
        agent_id: prompt.target_agent_id().into(),
        prompt_id: prompt.id().into(),
        target_active_prompt_id: None,
        source_attachment_id: prompt.source_attachment_id().into(),
        prompt: prompt.prompt().into(),
        hidden_system_context: prompt.hidden_system_context().into(),
        attachments: Vec::new(),
        prompt_origin: prompt.prompt_origin(),
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    }
}

impl crate::app::DaemonApp {
    pub fn follow_up_missing_workflow_output(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        previous: &PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        if self
            .provider_run_projection
            .get(provider_run_id)
            .is_some_and(|run| {
                run.state() == crate::provider::ProviderRunState::Ended
                    || run.terminal_diagnostic().is_some()
            })
        {
            return Ok(false);
        }
        let Some(prompt) = prepare_follow_up(
            &self.sessions,
            &self.prompt_state_owner,
            &self.durable_state_store(),
            session_id,
            previous,
        )?
        else {
            return Ok(false);
        };
        crate::transport::flow_control::clear_prompt_activity(self, provider_run_id);
        let agent = self.agents.get_agent(prompt.target_agent_id())?;
        if let Some(remote) = agent.remote_execution() {
            let workflow_context = crate::app::RemoteWorkflowTurnContextResolver::new(self)
                .remote_workflow_turn_context_for_prompt(session_id, agent.id(), &prompt)?;
            let session = self.sessions.get_session(session_id)?;
            let dispatch = crate::app::KernelRemotePromptDispatch {
                session_id: session_id.into(),
                agent_id: agent.id().into(),
                prompt_id: prompt.id().into(),
                worker_kernel_id: remote.worker_kernel_id.clone(),
                leased_agent_id: remote.leased_agent_id.clone(),
                relay_url: remote.relay_url.clone(),
                relay_token: remote.relay_token.clone(),
                source_attachment_id: prompt.source_attachment_id().into(),
                prompt: prompt.prompt().into(),
                hidden_system_context: prompt.hidden_system_context().into(),
                attachments: Vec::new(),
                workspace_live_sync_mode: Some(
                    crate::provider::provider_workspace_live_sync_mode_for_session(
                        agent.provider(),
                        self.config(),
                        Some(&session),
                    ),
                ),
                prompt_origin: prompt.prompt_origin(),
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                workflow_context: Some(workflow_context),
            };
            self.defer_remote_prompt_dispatch_after_app_side_effect(dispatch);
        } else {
            crate::app::KernelAgentService::new(self).finish_compat_prompt_dispatch(Some(
                local_dispatch(session_id, provider_run_id, &prompt),
            ))?;
        }
        let _ = crate::app::KernelSessionReadService::new(self).session_snapshot(session_id)?;
        Ok(true)
    }

    pub fn dispatch_workflow_follow_up_prompt(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        prompt: &PromptQueueItem,
    ) -> Result<(), DaemonError> {
        crate::transport::flow_control::clear_prompt_activity(self, provider_run_id);
        let agent = self.agents.get_agent(prompt.target_agent_id())?;
        if let Some(remote) = agent.remote_execution() {
            let workflow_context = crate::app::RemoteWorkflowTurnContextResolver::new(self)
                .remote_workflow_turn_context_for_prompt(session_id, agent.id(), prompt)?;
            let session = self.sessions.get_session(session_id)?;
            let dispatch = crate::app::KernelRemotePromptDispatch {
                session_id: session_id.into(),
                agent_id: agent.id().into(),
                prompt_id: prompt.id().into(),
                worker_kernel_id: remote.worker_kernel_id.clone(),
                leased_agent_id: remote.leased_agent_id.clone(),
                relay_url: remote.relay_url.clone(),
                relay_token: remote.relay_token.clone(),
                source_attachment_id: prompt.source_attachment_id().into(),
                prompt: prompt.prompt().into(),
                hidden_system_context: prompt.hidden_system_context().into(),
                attachments: Vec::new(),
                workspace_live_sync_mode: Some(
                    crate::provider::provider_workspace_live_sync_mode_for_session(
                        agent.provider(),
                        self.config(),
                        Some(&session),
                    ),
                ),
                prompt_origin: prompt.prompt_origin(),
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                workflow_context: Some(workflow_context),
            };
            self.defer_remote_prompt_dispatch_after_app_side_effect(dispatch);
        } else {
            crate::app::KernelAgentService::new(self).finish_compat_prompt_dispatch(Some(
                local_dispatch(session_id, provider_run_id, prompt),
            ))?;
        }
        let _ = crate::app::KernelSessionReadService::new(self).session_snapshot(session_id)?;
        Ok(())
    }

    pub fn evaluate_workflow_proof_checks_before_completion(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        previous: &PromptQueueItem,
    ) -> Result<ProofCheckFollowUpOutcome, DaemonError> {
        let run_projection = self.provider_run_projection.get(provider_run_id);
        let has_terminal_diagnostic = run_projection
            .as_ref()
            .is_some_and(|run| run.terminal_diagnostic().is_some());
        if has_terminal_diagnostic {
            return Ok(
                match evaluate_proof_checks_read_only(
                    &self.sessions,
                    &self.agents,
                    session_id,
                    previous,
                )? {
                    Some(reason) => ProofCheckFollowUpOutcome::Exhausted { reason },
                    None => ProofCheckFollowUpOutcome::Passed,
                },
            );
        }
        let provider_ended_cleanly = run_projection
            .as_ref()
            .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Ended);
        let outcome = prepare_proof_follow_up(
            &self.sessions,
            &self.agents,
            &self.prompt_state_owner,
            &self.durable_state_store(),
            session_id,
            previous,
        )?;
        if let ProofCheckFollowUpOutcome::HoldAndRemind {
            ref prompt,
            ref summary,
        } = outcome
        {
            let target_run_id = if provider_ended_cleanly {
                match crate::scheduler::runtime::ensure_workflow_provider_run_for_agent(
                    self,
                    session_id,
                    prompt.target_agent_id(),
                ) {
                    Ok(new_run_id) => new_run_id,
                    Err(error) => {
                        return Ok(ProofCheckFollowUpOutcome::Exhausted {
                            reason: format!(
                                "{summary}\nCould not restart the step agent for a reminder: {error}"
                            ),
                        });
                    }
                }
            } else {
                provider_run_id.to_string()
            };
            self.dispatch_workflow_follow_up_prompt(session_id, &target_run_id, prompt)?;
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (
        crate::app::DaemonApp,
        String,
        PromptQueueItem,
        crate::test_support::TestWorktree,
    ) {
        let worktree = crate::test_support::TestWorktree::new("workflow-output-follow-up");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), None)
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .unwrap();
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(session.id(), workflow.id(), node.id(), None)
            .unwrap();
        let run = app
            .sessions_mut()
            .invoke_workflow_endpoint(session.id(), workflow.id(), endpoint.id(), None)
            .unwrap();
        let node_id = run.node_runs()[0].id();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                run.id(),
                node_id,
                "delivery".into(),
                "original workflow prompt".into(),
                None,
                None,
            )
            .unwrap();
        app.sessions_mut()
            .start_workflow_node_run(session.id(), run.id(), node_id)
            .unwrap();
        let prompt = PromptQueueItem::new(
            "first",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(run.id()),
            agent.id(),
            "original workflow prompt",
            PromptStatus::Running,
        )
        .with_workflow_context(run.id(), node_id);
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap()
        else {
            panic!()
        };
        (app, session.id().into(), prompt, worktree)
    }

    fn prepare(
        app: &crate::app::DaemonApp,
        session: &str,
        prompt: &PromptQueueItem,
    ) -> Option<PromptQueueItem> {
        prepare_follow_up(
            &app.sessions,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            session,
            prompt,
        )
        .unwrap()
    }

    fn register_helper(
        app: &crate::app::DaemonApp,
        session: &str,
        prompt: &PromptQueueItem,
        run: &str,
    ) {
        use crate::durable_state::agent_lifecycle::Operation;
        app.durable_state_store()
            .agent_lifecycle(Operation::RegisterObligation {
                owner: "local".into(),
                room: session.into(),
                agent: prompt.target_agent_id().into(),
                prompt: prompt.id().into(),
                run: Some(run.into()),
                id: "helper".into(),
                kind: "delegate".into(),
                resource: Some("helper-agent".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }

    /// Subscribe and Yield on the helper from `prompt`'s turn. `task_id` is the id
    /// of the task the turn belongs to: the first prompt's id, also for the reminder.
    fn yield_to_helper(
        app: &crate::app::DaemonApp,
        session: &str,
        task_id: &str,
        prompt: &PromptQueueItem,
    ) {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Registration};
        let store = app.durable_state_store();
        let now = crate::session::unix_epoch_ms();
        store
            .agent_lifecycle(Operation::Subscribe {
                task: task_id.into(),
                prompt: prompt.id().into(),
                registration: Registration {
                    id: "helper-wait".into(),
                    task_id: task_id.into(),
                    source_id: "helper-agent".into(),
                    obligation_id: Some("helper".into()),
                    source_cursor: 0,
                    live: true,
                    peer: false,
                },
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Yield {
                task: task_id.into(),
                prompt: prompt.id().into(),
                registrations: vec!["helper-wait".into()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "Wait for helper".into(),
                now,
            })
            .unwrap();
        let task = store
            .agent_tasks(Some(session), Some(prompt.target_agent_id()))
            .unwrap()
            .remove(0);
        assert_eq!(task.state, ExecutionState::Working);
        assert!(task.wait.is_some());
    }

    fn yield_first_turn(
        app: &crate::app::DaemonApp,
        session: &str,
        prompt: &PromptQueueItem,
        run: &str,
    ) {
        register_helper(app, session, prompt, run);
        yield_to_helper(app, session, prompt.id(), prompt);
    }

    #[test]
    fn workflow_output_follow_up_skips_yield_before_native_settlement() {
        let (app, session, prompt, _worktree) = fixture();
        yield_first_turn(&app, &session, &prompt, "run");
        assert!(
            prepare(&app, &session, &prompt).is_none(),
            "Yield must retain the supervised turn"
        );
    }

    fn launch_delivered_run(
        app: &mut crate::app::DaemonApp,
        session: &str,
        prompt: &PromptQueueItem,
    ) -> String {
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session,
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(prompt.target_agent_id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        app.mark_active_prompt_delivery(
            session,
            prompt.target_agent_id(),
            prompt.id(),
            DurablePromptDeliveryPhase::Delivered,
            Some(run.id().into()),
            None,
        )
        .unwrap();
        crate::transport::flow_control::note_prompt_started(app, run.id());
        run.id().into()
    }

    fn settle_app_completion(app: &mut crate::app::DaemonApp, session: &str, run: &str) {
        let providers = app.providers.clone();
        let turns = app.active_turns.clone();
        let activity = app.prompt_activity.clone();
        let projection = app.agent_runtime_projection_store();
        let mut settlement =
            crate::app::provider_output_prompt_settlement::ProviderOutputPromptSettlement::new(
                app, providers, turns, activity, projection,
            );
        settlement
            .settle_structured_completion(session, run, true, false)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(
            crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
        ));
        settlement
            .settle_structured_completion(session, run, false, false)
            .unwrap();
    }

    /// The reminder turn runs under the first turn's task; dispatch moves the
    /// task onto the reminder's prompt id.
    fn begin_reminder_turn(
        app: &crate::app::DaemonApp,
        session: &str,
        reminder: &PromptQueueItem,
        run: &str,
    ) {
        assert!(reminder.id().starts_with(FOLLOW_UP_PREFIX));
        app.durable_state_store()
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: "local".into(),
                room: session.into(),
                agent: reminder.target_agent_id().into(),
                prompt: reminder.id().into(),
                run: Some(run.into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }

    #[test]
    fn workflow_yield_wait_survives_app_settlement() {
        let (mut app, session, prompt, _worktree) = fixture();
        let run = launch_delivered_run(&mut app, &session, &prompt);
        let (workflow_run, node_run) = (
            prompt.workflow_run_id().unwrap(),
            prompt.workflow_node_run_id().unwrap(),
        );
        // Queue promotion keys the started node's worktree claim by node, not by provider run.
        app.acquire_workflow_node_workspace_claim(
            &session,
            &format!("workflow-node:{session}:{workflow_run}:{node_run}"),
            prompt.target_agent_id(),
            workflow_run,
            node_run,
        )
        .expect("the started node should own its worktree claim");
        yield_first_turn(&app, &session, &prompt, &run);
        settle_app_completion(&mut app, &session, &run);
        assert_supervised_wait(&app, &session, &prompt, 0);
        assert!(
            !app.prompt_workspace_claims
                .any_matching(|claim| claim.operation == "workflow_node_dispatch"),
            "WFCLAIM-02: the ended turn releases the node's worktree claim while its task waits"
        );
    }

    #[test]
    fn workflow_yield_during_reminder_survives_app_settlement() {
        let (mut app, session, prompt, _worktree) = fixture();
        let run = launch_delivered_run(&mut app, &session, &prompt);
        register_helper(&app, &session, &prompt, &run);
        settle_app_completion(&mut app, &session, &run);
        let reminder = app
            .prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
            .unwrap()
            .expect("the first miss admits the reminder");
        begin_reminder_turn(&app, &session, &reminder, &run);
        yield_to_helper(&app, &session, prompt.id(), &reminder);
        settle_app_completion(&mut app, &session, &run);
        assert_supervised_wait(&app, &session, &reminder, 1);
    }

    #[test]
    fn workflow_reminder_without_wait_fails_once_on_app_path() {
        let (mut app, session, prompt, _worktree) = fixture();
        let run = launch_delivered_run(&mut app, &session, &prompt);
        register_helper(&app, &session, &prompt, &run);
        settle_app_completion(&mut app, &session, &run);
        let reminder = app
            .prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
            .unwrap()
            .expect("the first miss admits the reminder");
        begin_reminder_turn(&app, &session, &reminder, &run);
        settle_app_completion(&mut app, &session, &run);
        assert_failed_once(&app, &session, &prompt);
    }

    fn bind_leased_agent(app: &mut crate::app::DaemonApp, prompt: &PromptQueueItem) {
        app.agents
            .bind_remote_execution(
                prompt.target_agent_id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker".into(),
                    worker_machine_id: "machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    active_worker_provider_run_id: Some("run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
    }

    fn project_lease_completion(
        app: &mut crate::app::DaemonApp,
        session: &str,
        agent: &str,
        home_prompt_id: &str,
    ) -> usize {
        crate::app::RemoteLeaseRuntime::new(app)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker"),
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: session.into(),
                    home_agent_id: agent.into(),
                    provider_run_id: "run".into(),
                    provider_run: None,
                    prompts: Vec::new(),
                    output_chunks: Vec::new(),
                    notices: Vec::new(),
                    completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        message_id: format!("completion-{home_prompt_id}"),
                        completed_at_ms: crate::session::unix_epoch_ms(),
                        home_prompt_id: Some(home_prompt_id.into()),
                        provider_termination: None,
                        failure: None,
                    }],
                },
            )
            .unwrap()
            .completions
            .len()
    }

    #[test]
    fn workflow_yield_wait_survives_home_lease_projection() {
        let (mut app, session, prompt, _worktree) = fixture();
        bind_leased_agent(&mut app, &prompt);
        let projected = crate::provider::projected_leased_provider_run_id("leased", "run");
        yield_first_turn(&app, &session, &prompt, &projected);
        let completions =
            project_lease_completion(&mut app, &session, prompt.target_agent_id(), prompt.id());
        assert_eq!(completions, 1);
        assert!(app
            .take_deferred_workflow_remote_prompt_dispatches()
            .is_empty());
        assert_supervised_wait(&app, &session, &prompt, 0);
    }

    #[test]
    fn workflow_yield_during_reminder_survives_home_lease_projection() {
        let (mut app, session, prompt, _worktree) = fixture();
        bind_leased_agent(&mut app, &prompt);
        let projected = crate::provider::projected_leased_provider_run_id("leased", "run");
        register_helper(&app, &session, &prompt, &projected);
        project_lease_completion(&mut app, &session, prompt.target_agent_id(), prompt.id());
        let reminder = app
            .prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
            .unwrap()
            .expect("the first miss admits the reminder");
        assert_eq!(
            app.take_deferred_workflow_remote_prompt_dispatches().len(),
            1
        );
        begin_reminder_turn(&app, &session, &reminder, &projected);
        yield_to_helper(&app, &session, prompt.id(), &reminder);
        project_lease_completion(&mut app, &session, prompt.target_agent_id(), reminder.id());
        assert!(app
            .take_deferred_workflow_remote_prompt_dispatches()
            .is_empty());
        assert_supervised_wait(&app, &session, &reminder, 1);
    }

    #[test]
    fn workflow_reminder_without_wait_fails_once_on_home_lease_path() {
        let (mut app, session, prompt, _worktree) = fixture();
        bind_leased_agent(&mut app, &prompt);
        let projected = crate::provider::projected_leased_provider_run_id("leased", "run");
        register_helper(&app, &session, &prompt, &projected);
        project_lease_completion(&mut app, &session, prompt.target_agent_id(), prompt.id());
        let reminder = app
            .prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
            .unwrap()
            .expect("the first miss admits the reminder");
        begin_reminder_turn(&app, &session, &reminder, &projected);
        project_lease_completion(&mut app, &session, prompt.target_agent_id(), reminder.id());
        assert_failed_once(&app, &session, &prompt);
    }

    fn assert_supervised_wait(
        app: &crate::app::DaemonApp,
        session: &str,
        prompt: &PromptQueueItem,
        follow_ups: usize,
    ) {
        let state = app.sessions.get_session(session).unwrap();
        assert!(
            app.prompt_owner_active_prompt_for_agent_snapshot(session, prompt.target_agent_id())
                .unwrap()
                .is_none(),
            "a yielded workflow turn must settle without a reminder"
        );
        let run = state
            .workflow_run(prompt.workflow_run_id().unwrap())
            .unwrap();
        assert!(!run.status().is_terminal());
        assert!(run.failure_events().is_empty());
        let store = app.durable_state_store();
        let task = store
            .agent_tasks(Some(session), Some(prompt.target_agent_id()))
            .unwrap()
            .remove(0);
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Waiting
        );
        assert!(task.wait.is_some());
        let events = store
            .load_events_by_kind("workflow.runtime.updated")
            .unwrap();
        assert!(events
            .iter()
            .any(|event| event.payload["reason"] == "workflow_task_waiting"));
        assert_eq!(
            events
                .iter()
                .filter(|event| event.payload["reason"] == "workflow_output_follow_up")
                .count(),
            follow_ups
        );
    }

    fn assert_failed_once(app: &crate::app::DaemonApp, session: &str, prompt: &PromptQueueItem) {
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(session, prompt.target_agent_id())
            .unwrap()
            .is_none());
        let state = app.sessions.get_session(session).unwrap();
        let run = state
            .workflow_run(prompt.workflow_run_id().unwrap())
            .cloned()
            .or_else(|| {
                app.durable_state_store()
                    .resolve_workflow_run(
                        state.host_daemon_id(),
                        session,
                        prompt.workflow_run_id().unwrap(),
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!(run.status(), WorkflowRunStatus::Failed);
        assert_eq!(
            run.failure_events().last().unwrap().kind(),
            crate::session::WorkflowFailureKind::MissingStructuredOutput
        );
        assert_eq!(
            app.durable_state_store()
                .load_events_by_kind("workflow.runtime.updated")
                .unwrap()
                .iter()
                .filter(|event| event.payload["reason"] == "workflow_output_follow_up")
                .count(),
            1
        );
    }

    #[test]
    fn workflow_output_follow_up_is_durable_and_bounded() {
        let (app, session, prompt, _worktree) = fixture();
        let next = prepare(&app, &session, &prompt).unwrap();
        assert!(!next.prompt().trim().is_empty());
        assert!(crate::session::is_internal_prompt_echo_id(next.id()));
        assert!(!next.prompt().contains(REMINDER));
        assert!(next.hidden_system_context().contains(REMINDER));
        assert_eq!(next.workflow_node_run_id(), prompt.workflow_node_run_id());
        assert!(prepare(&app, &session, &next).is_none());
        assert!(
            prepare(&app, &session, &prompt).is_none(),
            "stale completion cannot send twice"
        );
        assert_eq!(
            app.durable_state_store()
                .load_events_by_kind("workflow.runtime.updated")
                .unwrap()
                .iter()
                .filter(|event| event.payload["reason"] == "workflow_output_follow_up")
                .count(),
            1
        );
    }

    #[test]
    fn workflow_output_follow_up_skips_cancellation() {
        let (app, session, prompt, _worktree) = fixture();
        let state = app.sessions.get_session(&session).unwrap();
        let cancelled = app
            .prompt_state_owner
            .begin_cancelling_active_prompt(&state, prompt.target_agent_id())
            .unwrap();
        assert!(prepare(&app, &session, &cancelled).is_none());
        assert!(prepare(&app, &session, &prompt).is_none());
    }

    #[test]
    fn workflow_output_follow_up_skips_stopped_run() {
        let (app, session, prompt, _worktree) = fixture();
        app.sessions_mut()
            .stop_workflow_run_with_final_output(
                &session,
                prompt.workflow_run_id().unwrap(),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(prepare(&app, &session, &prompt).is_none());
    }

    #[test]
    fn workflow_output_follow_up_remote_projection_is_bounded_and_ignores_replay() {
        let (mut app, session, prompt, _worktree) = fixture();
        app.agents
            .bind_remote_execution(
                prompt.target_agent_id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker".into(),
                    worker_machine_id: "machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    active_worker_provider_run_id: Some("run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let project = |app: &mut crate::app::DaemonApp, id: &str| {
            crate::app::RemoteLeaseRuntime::new(app)
                .project_remote_runtime_projection(
                    crate::runtime::relay_peer_authority::test_projection_authority("worker"),
                    crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                        home_session_id: session.clone(),
                        home_agent_id: prompt.target_agent_id().into(),
                        provider_run_id: "run".into(),
                        provider_run: None,
                        prompts: Vec::new(),
                        output_chunks: Vec::new(),
                        notices: Vec::new(),
                        completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                            model_usage: Vec::new(),
                            background_notifications: Vec::new(),
                            message_id: format!("completion-{id}"),
                            completed_at_ms: crate::session::unix_epoch_ms(),
                            home_prompt_id: Some(id.into()),
                            provider_termination: None,
                            failure: None,
                        }],
                    },
                )
                .unwrap()
        };
        project(&mut app, prompt.id());
        let next = app
            .prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
            .unwrap()
            .unwrap();
        assert!(next.id().starts_with(FOLLOW_UP_PREFIX));
        assert_eq!(
            app.take_deferred_workflow_remote_prompt_dispatches().len(),
            1
        );
        project(&mut app, prompt.id());
        assert!(app
            .take_deferred_workflow_remote_prompt_dispatches()
            .is_empty());
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
                .unwrap()
                .unwrap()
                .id(),
            next.id()
        );
        project(&mut app, next.id());
        assert!(app
            .take_deferred_workflow_remote_prompt_dispatches()
            .is_empty());
        assert!(app
            .prompt_owner_active_prompt_for_agent(&session, prompt.target_agent_id())
            .unwrap()
            .is_none());
        let run = app
            .sessions
            .get_session(&session)
            .unwrap()
            .workflow_run(prompt.workflow_run_id().unwrap())
            .cloned()
            .or_else(|| {
                app.durable_state_store()
                    .resolve_workflow_run(
                        app.sessions.get_session(&session).unwrap().host_daemon_id(),
                        &session,
                        prompt.workflow_run_id().unwrap(),
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!(run.status(), WorkflowRunStatus::Failed);
        assert_eq!(
            run.failure_events().last().unwrap().kind(),
            crate::session::WorkflowFailureKind::MissingStructuredOutput
        );
    }

    fn fixture_with_proof_checks(
        checks: Vec<crate::session::WorkflowProofCheck>,
    ) -> (
        crate::app::DaemonApp,
        String,
        PromptQueueItem,
        crate::test_support::TestWorktree,
    ) {
        let (app, session, prompt, worktree) = fixture();
        let (workflow_id, node_def_id) = {
            let s = app.sessions.get_session(&session).unwrap();
            let run = s.workflow_run(prompt.workflow_run_id().unwrap()).unwrap();
            let node_run = run
                .node_runs()
                .iter()
                .find(|nr| nr.id() == prompt.workflow_node_run_id().unwrap())
                .unwrap();
            (
                run.workflow_id().to_string(),
                node_run.node_id().to_string(),
            )
        };
        app.sessions
            .write()
            .apply_workflow_design_op(
                &session,
                crate::local::WorkflowDesignOp::NodeUpdate {
                    workflow_id,
                    node_id: node_def_id,
                    patch: crate::local::WorkflowDesignNodePatch {
                        label: None,
                        instructions: None,
                        can_complete_workflow_run: None,
                        can_emit_intermediate_run_output: None,
                        wait_for_all_inputs: None,
                        intermediate_output_schema_ref: None,
                        max_turns: None,
                        proof_checks: Some(checks),
                    },
                },
                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            )
            .unwrap();
        (app, session, prompt, worktree)
    }

    #[test]
    fn red_proof_check_repaired_in_round_2() {
        let checks = vec![crate::session::WorkflowProofCheck {
            label: Some("QA report".to_string()),
            check: crate::session::WorkflowProofCheckKind::FileContains {
                path: "report.md".to_string(),
                contains: vec!["Task 1".to_string(), "Task 2".to_string()],
                require_fresh: false,
            },
        }];
        let (app, session, prompt, worktree) = fixture_with_proof_checks(checks);

        // Round 1: report.md missing -> holds on step and returns reminder prompt.
        let outcome1 = prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap();
        let reminder = match outcome1 {
            ProofCheckFollowUpOutcome::HoldAndRemind { prompt, .. } => prompt,
            other => panic!("expected HoldAndRemind on missing proof, got {other:?}"),
        };
        assert!(crate::session::is_internal_prompt_echo_id(reminder.id()));
        assert!(reminder.hidden_system_context().contains("report.md"));

        // Round 2: agent repairs report.md -> passes deterministically.
        std::fs::write(
            worktree.path().join("report.md"),
            "Task 1: GREEN\nTask 2: GREEN\n",
        )
        .unwrap();
        let outcome2 = prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &reminder,
        )
        .unwrap();
        assert_eq!(outcome2, ProofCheckFollowUpOutcome::Passed);
    }

    #[test]
    fn red_proof_check_never_repaired_exhausts_after_three_stalled_rounds() {
        let checks = vec![crate::session::WorkflowProofCheck {
            label: Some("Proof log".to_string()),
            check: crate::session::WorkflowProofCheckKind::FileExists {
                path: "missing.log".to_string(),
                require_fresh: false,
                referenced_extensions: Vec::new(),
            },
        }];
        let (app, session, mut current, _worktree) = fixture_with_proof_checks(checks);

        // Initial turn fails -> reminder 1; then 2 more non-improving reminders -> 3rd non-improving round exhausts.
        for round in 1..=3 {
            match prepare_proof_follow_up(
                &app.sessions,
                &app.agents,
                &app.prompt_state_owner,
                &app.durable_state_store(),
                &session,
                &current,
            )
            .unwrap()
            {
                ProofCheckFollowUpOutcome::HoldAndRemind { prompt, .. } => {
                    assert!(prompt.hidden_system_context().contains("missing.log"));
                    current = prompt;
                }
                other => panic!("expected HoldAndRemind at round {round}, got {other:?}"),
            }
        }
        match prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &current,
        )
        .unwrap()
        {
            ProofCheckFollowUpOutcome::Exhausted { reason } => {
                assert!(reason.contains("missing.log"));
            }
            other => panic!("expected Exhausted after 3 non-improving rounds, got {other:?}"),
        }
    }

    #[test]
    fn red_proof_check_restart_while_holding_counts_round_once() {
        let checks = vec![crate::session::WorkflowProofCheck {
            label: Some("Proof log".to_string()),
            check: crate::session::WorkflowProofCheckKind::FileExists {
                path: "still-missing.log".to_string(),
                require_fresh: false,
                referenced_extensions: Vec::new(),
            },
        }];
        let (app, session, prompt, _worktree) = fixture_with_proof_checks(checks);

        let reminder = match prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap()
        {
            ProofCheckFollowUpOutcome::HoldAndRemind { prompt, .. } => prompt,
            other => panic!("expected HoldAndRemind, got {other:?}"),
        };

        // Re-evaluating the same prompt (e.g., replay/restart recovery) must not count twice.
        let replay = prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap();
        assert_eq!(replay, ProofCheckFollowUpOutcome::Skip);

        let state = app
            .sessions
            .get_session(&session)
            .unwrap()
            .workflow_run(prompt.workflow_run_id().unwrap())
            .unwrap()
            .node_runs()[0]
            .proof_check_state()
            .cloned()
            .expect("proof check state must be recorded");
        assert_eq!(state.stalled_rounds, 0);
        assert_eq!(state.reminder_count, 1);
        assert_eq!(state.last_counted_prompt_id.as_deref(), Some(prompt.id()));

        // Next turn (reminder) ends with no improvement -> stalled_rounds becomes 1 (not 2).
        let _reminder2 = match prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &reminder,
        )
        .unwrap()
        {
            ProofCheckFollowUpOutcome::HoldAndRemind { prompt, .. } => prompt,
            other => panic!("expected HoldAndRemind on reminder 2, got {other:?}"),
        };
        let state2 = app
            .sessions
            .get_session(&session)
            .unwrap()
            .workflow_run(prompt.workflow_run_id().unwrap())
            .unwrap()
            .node_runs()[0]
            .proof_check_state()
            .cloned()
            .unwrap();
        assert_eq!(state2.stalled_rounds, 1);
        assert_eq!(state2.reminder_count, 2);
    }

    #[test]
    fn red_proof_check_pause_and_stop_work_while_holding() {
        let checks = vec![crate::session::WorkflowProofCheck {
            label: Some("Proof log".to_string()),
            check: crate::session::WorkflowProofCheckKind::FileExists {
                path: "missing.log".to_string(),
                require_fresh: false,
                referenced_extensions: Vec::new(),
            },
        }];

        // Pause while holding.
        let (app, session, prompt, _worktree) = fixture_with_proof_checks(checks.clone());
        let reminder = match prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap()
        {
            ProofCheckFollowUpOutcome::HoldAndRemind { prompt, .. } => prompt,
            other => panic!("expected HoldAndRemind, got {other:?}"),
        };
        app.sessions_mut()
            .pause_workflow_run(&session, prompt.workflow_run_id().unwrap())
            .unwrap();
        let after_pause = prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &reminder,
        )
        .unwrap();
        assert_eq!(after_pause, ProofCheckFollowUpOutcome::Skip);

        // Stop while holding.
        let (app2, session2, prompt2, _worktree2) = fixture_with_proof_checks(checks);
        let reminder2 = match prepare_proof_follow_up(
            &app2.sessions,
            &app2.agents,
            &app2.prompt_state_owner,
            &app2.durable_state_store(),
            &session2,
            &prompt2,
        )
        .unwrap()
        {
            ProofCheckFollowUpOutcome::HoldAndRemind { prompt, .. } => prompt,
            other => panic!("expected HoldAndRemind, got {other:?}"),
        };
        app2.sessions_mut()
            .stop_workflow_run_with_final_output(
                &session2,
                prompt2.workflow_run_id().unwrap(),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let after_stop = prepare_proof_follow_up(
            &app2.sessions,
            &app2.agents,
            &app2.prompt_state_owner,
            &app2.durable_state_store(),
            &session2,
            &reminder2,
        )
        .unwrap();
        assert_eq!(after_stop, ProofCheckFollowUpOutcome::Skip);
    }

    #[test]
    fn workflow_without_proof_checks_behaves_unchanged() {
        let (app, session, prompt, _worktree) = fixture();
        let outcome = prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap();
        assert_eq!(outcome, ProofCheckFollowUpOutcome::Passed);

        // Even after the run is stopped, a step without checks still takes the Passed path.
        app.sessions_mut()
            .stop_workflow_run_with_final_output(
                &session,
                prompt.workflow_run_id().unwrap(),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let stopped_outcome = prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap();
        assert_eq!(stopped_outcome, ProofCheckFollowUpOutcome::Passed);
    }

    #[test]
    fn workflow_proof_read_only_skips_stopped_run() {
        let checks = vec![crate::session::WorkflowProofCheck {
            label: Some("Missing file".to_string()),
            check: crate::session::WorkflowProofCheckKind::FileExists {
                path: "missing.txt".to_string(),
                require_fresh: false,
                referenced_extensions: Vec::new(),
            },
        }];
        let (app, session, prompt, _worktree) = fixture_with_proof_checks(checks);
        app.sessions_mut()
            .stop_workflow_run_with_final_output(
                &session,
                prompt.workflow_run_id().unwrap(),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let ro_reason =
            evaluate_proof_checks_read_only(&app.sessions, &app.agents, &session, &prompt).unwrap();
        assert_eq!(ro_reason, None);
    }

    #[test]
    fn workflow_proof_checks_reject_remote_agent_and_never_read_local_files() {
        let checks = vec![crate::session::WorkflowProofCheck {
            label: Some("Proof artifact".to_string()),
            check: crate::session::WorkflowProofCheckKind::FileExists {
                path: "proof.txt".to_string(),
                require_fresh: false,
                referenced_extensions: Vec::new(),
            },
        }];
        let (mut app, session, prompt, worktree) = fixture_with_proof_checks(checks);
        // Put a matching file on THIS machine: a remote agent check must NOT falsely pass from it.
        std::fs::write(worktree.path().join("proof.txt"), "stale local file\n").unwrap();
        bind_leased_agent(&mut app, &prompt);

        let workflow = app
            .sessions
            .get_session(&session)
            .unwrap()
            .workflows()
            .first()
            .cloned()
            .unwrap();
        let launch_err =
            crate::scheduler::runtime::validate_workflow_agents(&app, &session, &workflow)
                .expect_err("launching a workflow with proof checks on a remote agent must fail");
        assert!(
            launch_err.to_string().contains("another machine"),
            "expected plain remote-machine error, got {launch_err}"
        );

        match prepare_proof_follow_up(
            &app.sessions,
            &app.agents,
            &app.prompt_state_owner,
            &app.durable_state_store(),
            &session,
            &prompt,
        )
        .unwrap()
        {
            ProofCheckFollowUpOutcome::Exhausted { reason } => {
                assert!(
                    reason.contains("another machine"),
                    "expected immediate plain remote-machine failure, got {reason}"
                );
            }
            other => panic!(
                "expected immediate Exhausted (no local file read, no wasted reminders), got {other:?}"
            ),
        }

        let ro_reason =
            evaluate_proof_checks_read_only(&app.sessions, &app.agents, &session, &prompt)
                .unwrap()
                .expect("read-only proof check must also refuse local disk for remote agent");
        assert!(ro_reason.contains("another machine"));
    }
}
