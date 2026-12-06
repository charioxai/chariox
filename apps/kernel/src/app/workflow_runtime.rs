use crate::app::{DaemonApp, PromptProviderRun};
use crate::error::DaemonError;
use crate::session::{
    PromptQueueItem, WorkflowDefinition, WorkflowEndpointDefinition, WorkflowFailureEvent,
    WorkflowFailureKind, WorkflowQueuedPrompt, WorkflowQueuedPromptSource, WorkflowRun,
};
use std::collections::BTreeSet;

struct WorkflowProgression;

impl WorkflowProgression {
    fn is_workflow_prompt_attachment(attachment_id: &str) -> bool {
        crate::scheduler::runtime::is_workflow_prompt_attachment(attachment_id)
    }

    fn ensure_provider_run(
        app: &mut DaemonApp,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, DaemonError> {
        crate::scheduler::runtime::ensure_workflow_provider_run_for_agent(app, session_id, agent_id)
    }

    fn preflight_local_provider_runs(
        app: &mut DaemonApp,
        session_id: &str,
        workflow: &WorkflowDefinition,
        entry_agent_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        if workflow.flush_agent_context_before_run() {
            let mut seen_agents = BTreeSet::new();
            for node in workflow.nodes() {
                if !seen_agents.insert(node.agent_id().to_string()) {
                    continue;
                }
                let agent = app.agents().get_agent(node.agent_id())?;
                if agent.remote_execution().is_some()
                    || app
                        .prompt_owner_active_prompt_for_agent(session_id, node.agent_id())?
                        .is_some()
                {
                    continue;
                }
                app.end_agent_provider_run(session_id, node.agent_id())?;
            }
            return Ok(());
        }
        let mut seen_agents = BTreeSet::new();
        let mut entry_provider_run_id = None;
        let mut first_provider_run_id = None;
        for node in workflow.nodes() {
            if !seen_agents.insert(node.agent_id().to_string()) {
                continue;
            }
            let agent = app.agents().get_agent(node.agent_id())?;
            if agent.remote_execution().is_some() {
                continue;
            }
            let run_id = Self::ensure_provider_run(app, session_id, node.agent_id())?;
            if first_provider_run_id.is_none() {
                first_provider_run_id = Some(run_id.clone());
            }
            if entry_agent_id == Some(node.agent_id()) {
                entry_provider_run_id = Some(run_id);
            }
        }
        if let Some(active_run_id) = entry_provider_run_id.or(first_provider_run_id) {
            app.sessions_mut()
                .set_active_provider_run(session_id, Some(active_run_id))?;
        }
        Ok(())
    }

    fn validate_agents(
        app: &DaemonApp,
        session_id: &str,
        workflow: &WorkflowDefinition,
    ) -> Result<(), DaemonError> {
        crate::scheduler::runtime::validate_workflow_agents(app, session_id, workflow)
    }

    fn schedule_entry_node(
        app: &mut DaemonApp,
        session_id: &str,
        workflow_run: &WorkflowRun,
    ) -> Result<(), DaemonError> {
        crate::scheduler::runtime::schedule_workflow_run_entry_node(app, session_id, workflow_run)
    }

    fn on_prompt_started(
        app: &mut DaemonApp,
        session_id: &str,
        prompt: &PromptQueueItem,
    ) -> Result<(), DaemonError> {
        crate::scheduler::runtime::on_workflow_prompt_started(app, session_id, prompt)
    }

    fn on_prompt_completed(
        app: &mut DaemonApp,
        session_id: &str,
        prompt: &PromptQueueItem,
        provider_run_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        crate::scheduler::runtime::on_workflow_prompt_completed(
            app,
            session_id,
            prompt,
            provider_run_id,
        )
    }

    fn on_prompt_cancelled(
        app: &mut DaemonApp,
        session_id: &str,
        prompt: &PromptQueueItem,
    ) -> Result<(), DaemonError> {
        crate::scheduler::runtime::on_workflow_prompt_cancelled(app, session_id, prompt)
    }

    fn retry_blocked_claims(app: &mut DaemonApp) -> BTreeSet<String> {
        crate::scheduler::runtime::retry_blocked_workflow_claims(app)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "Keep each bounded transactional launch result owned until the caller publishes it"
)]
pub enum WorkflowLaunchOutcome {
    Entry {
        entry: crate::durable_state::workflow_gate::Entry,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
    },
    Started {
        workflow_run: Box<WorkflowRun>,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
    },
    Enqueued {
        queued_prompt: Box<WorkflowQueuedPrompt>,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
    },
}

mod entry_ownership;
use entry_ownership::workflow_queue_scheduler_owner;
pub(crate) use entry_ownership::{workflow_entry_scheduler_owner, WorkflowSchedulerOwner};

impl DaemonApp {
    /// Retain a remote workflow dispatch until the lock-owning runtime caller
    /// has released the app mutex and can hand it to the ordered sender.
    pub(crate) fn defer_workflow_remote_prompt_dispatch(
        &mut self,
        dispatch: crate::app::KernelRemotePromptDispatch,
    ) {
        self.pending_workflow_remote_prompt_dispatches
            .push(dispatch);
    }

    pub(crate) fn take_deferred_workflow_remote_prompt_dispatches(
        &mut self,
    ) -> Vec<crate::app::KernelRemotePromptDispatch> {
        std::mem::take(&mut self.pending_workflow_remote_prompt_dispatches)
    }

    pub fn enqueue_workflow_prompt_and_maybe_start(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        prompt: Option<String>,
        queue_ref: Option<&str>,
        publication_invocation: Option<crate::session::WorkflowPublicationInvocationEnvelope>,
    ) -> Result<WorkflowLaunchOutcome, DaemonError> {
        let workflow = self
            .sessions()
            .resolve_workflow_ref(session_id, workflow_ref)?;
        let endpoint = self.sessions().resolve_workflow_endpoint_ref(
            session_id,
            workflow_ref,
            endpoint_ref,
        )?;
        WorkflowProgression::validate_agents(self, session_id, &workflow)?;
        let queued_prompt = self
            .sessions_mut()
            .enqueue_workflow_prompt_with_publication_invocation(
                session_id,
                workflow.id(),
                endpoint.id(),
                prompt,
                queue_ref,
                WorkflowQueuedPromptSource::Manual,
                None,
                publication_invocation,
            )?;
        if self
            .sessions()
            .get_session(session_id)?
            .has_active_metaagent_task()
        {
            return Ok(WorkflowLaunchOutcome::Enqueued {
                queued_prompt: Box::new(queued_prompt),
                workflow,
                endpoint,
            });
        }
        Ok(self
            .start_next_queued_workflow_prompt(session_id)?
            .unwrap_or_else(|| WorkflowLaunchOutcome::Enqueued {
                queued_prompt: Box::new(queued_prompt),
                workflow,
                endpoint,
            }))
    }

    pub fn invoke_workflow_endpoint_and_schedule(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        prompt: Option<String>,
    ) -> Result<(WorkflowRun, WorkflowDefinition, WorkflowEndpointDefinition), DaemonError> {
        match self.enqueue_workflow_prompt_and_maybe_start(
            session_id,
            workflow_ref,
            endpoint_ref,
            prompt,
            None,
            None,
        )? {
            WorkflowLaunchOutcome::Started {
                workflow_run,
                workflow,
                endpoint,
            } => Ok((*workflow_run, workflow, endpoint)),
            WorkflowLaunchOutcome::Entry {
                workflow, endpoint, ..
            }
            | WorkflowLaunchOutcome::Enqueued {
                workflow, endpoint, ..
            } => Err(DaemonError::WorkflowLaunchRejected {
                session_id: session_id.to_string(),
                workflow_id: workflow.id().to_string(),
                endpoint_id: endpoint.id().to_string(),
                message: "workflow launch was queued instead of started".to_string(),
            }),
        }
    }

    pub fn start_next_queued_workflow_prompt(
        &mut self,
        session_id: &str,
    ) -> Result<Option<WorkflowLaunchOutcome>, DaemonError> {
        let store = self.durable_state_store();
        if workflow_queue_scheduler_owner(&store, &self.sessions().get_session(session_id)?)?
            == WorkflowSchedulerOwner::Owned
        {
            return Ok(None);
        }
        loop {
            self.ensure_legacy_primary_workflow_runtime_instance(session_id)?;
            let next = {
                let mut sessions = self.sessions_mut();
                // Recheck under the same session guard as dequeue: the owned
                // App writer may have published a queue item since the fast check.
                if workflow_queue_scheduler_owner(&store, &sessions.get_session(session_id)?)?
                    == WorkflowSchedulerOwner::Owned
                {
                    return Ok(None);
                }
                sessions.dequeue_next_workflow_prompt_and_create_run(session_id)?
            };
            let Some((queued_prompt, workflow_run, workflow, endpoint)) = next else {
                return Ok(None);
            };
            let outcome = self.schedule_claimed_workflow_prompt(
                session_id,
                queued_prompt.clone(),
                workflow_run,
                workflow,
                endpoint,
            );
            match outcome {
                Ok(outcome) => return Ok(Some(outcome)),
                Err(error) => {
                    self.record_failed_queued_workflow_prompt(session_id, &queued_prompt, &error);
                }
            }
        }
    }

    fn ensure_legacy_primary_workflow_runtime_instance(
        &mut self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(instance) = self
            .sessions_mut()
            .ensure_primary_workflow_runtime_instance(session_id)?
        else {
            return Ok(());
        };
        let durable_state = self.durable_state_store();
        if let Err(error) = durable_state.with_workflow_runtime_transition_lock(|| {
            let session = self.sessions().get_session(session_id)?.clone();
            durable_state.persist_workflow_runtime_transition(
                &session,
                "legacy_workflow_instance_provisioned",
            )?;
            Ok(())
        }) {
            let _ = self
                .sessions_mut()
                .remove_workflow_runtime_instance(session_id, instance.id());
            return Err(error);
        }
        Ok(())
    }

    fn record_failed_queued_workflow_prompt(
        &mut self,
        session_id: &str,
        queued_prompt: &WorkflowQueuedPrompt,
        error: &DaemonError,
    ) {
        if let Some(watchdog_id) = queued_prompt.watchdog_id() {
            let _ = self.sessions_mut().mark_workflow_watchdog_failed(
                session_id,
                watchdog_id,
                error.to_string(),
            );
        }
        self.record_notice(
            session_id,
            None,
            self.attachments().list_session_attachment_ids(session_id),
            format!(
                "Queued workflow prompt `{}` failed: {}",
                queued_prompt.id(),
                error
            ),
        );
    }

    fn fail_claimed_workflow_run(
        &mut self,
        session_id: &str,
        workflow_run: &WorkflowRun,
        error: &DaemonError,
    ) {
        let failed_node_run_id = workflow_run
            .node_runs()
            .first()
            .map(|node_run| node_run.id().to_string());
        if let Some(node_run) = workflow_run.node_runs().first() {
            let _ = self.sessions_mut().record_workflow_failure_event(
                session_id,
                workflow_run.id(),
                WorkflowFailureEvent::new(
                    WorkflowFailureKind::TransportFailure,
                    node_run.id(),
                    Vec::new(),
                    error.to_string(),
                ),
            );
        }
        let _ = self
            .sessions_mut()
            .fail_workflow_run(session_id, workflow_run.id());
        if failed_node_run_id.is_some_and(|node_run_id| {
            self.release_workflow_node_workspace_claim(session_id, workflow_run.id(), &node_run_id)
        }) {
            retry_blocked_workflow_claims_from_runtime(self);
        }
    }

    #[cfg(test)]
    fn invoke_queued_workflow_prompt(
        &mut self,
        session_id: &str,
        queued_prompt: WorkflowQueuedPrompt,
    ) -> Result<WorkflowLaunchOutcome, DaemonError> {
        let workflow = self
            .sessions()
            .resolve_workflow_ref(session_id, queued_prompt.workflow_id())?;
        let endpoint = self.sessions().resolve_workflow_endpoint_ref(
            session_id,
            queued_prompt.workflow_id(),
            queued_prompt.endpoint_id(),
        )?;
        let workflow_run = self
            .sessions_mut()
            .invoke_queued_workflow_endpoint(session_id, &queued_prompt)?;
        self.schedule_claimed_workflow_prompt(
            session_id,
            queued_prompt,
            workflow_run,
            workflow,
            endpoint,
        )
    }

    fn schedule_claimed_workflow_prompt(
        &mut self,
        session_id: &str,
        queued_prompt: WorkflowQueuedPrompt,
        workflow_run: WorkflowRun,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
    ) -> Result<WorkflowLaunchOutcome, DaemonError> {
        if let Err(error) = WorkflowProgression::validate_agents(self, session_id, &workflow)
            .and_then(|()| {
                WorkflowProgression::preflight_local_provider_runs(
                    self,
                    session_id,
                    &workflow,
                    workflow_run.node_runs().first().map(|node| node.agent_id()),
                )
            })
        {
            self.fail_claimed_workflow_run(session_id, &workflow_run, &error);
            return Err(error);
        }
        if let Err(error) =
            WorkflowProgression::schedule_entry_node(self, session_id, &workflow_run)
        {
            self.fail_claimed_workflow_run(session_id, &workflow_run, &error);
            return Err(error);
        }
        let workflow_run = self
            .sessions()
            .resolve_workflow_run_ref(session_id, workflow_run.id())?;
        if let Some(watchdog_id) = queued_prompt.watchdog_id() {
            let _ = self.sessions_mut().mark_workflow_watchdog_invoked(
                session_id,
                watchdog_id,
                workflow_run.id(),
            );
        }
        Ok(WorkflowLaunchOutcome::Started {
            workflow_run: Box::new(workflow_run),
            workflow,
            endpoint,
        })
    }
}

pub(crate) fn is_workflow_prompt_source(attachment_id: &str) -> bool {
    WorkflowProgression::is_workflow_prompt_attachment(attachment_id)
}

pub(crate) fn start_workflow_prompt_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<(), DaemonError> {
    WorkflowProgression::on_prompt_started(app, session_id, prompt)
}

pub(crate) fn complete_workflow_prompt_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: Option<&str>,
) -> Result<(), DaemonError> {
    WorkflowProgression::on_prompt_completed(app, session_id, prompt, provider_run_id)
}

pub(crate) fn workflow_prompt_run_is_archived_terminal(
    app: &DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<bool, DaemonError> {
    let (Some(run_id), Some(node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return Ok(false);
    };
    let session = app.sessions().get_session(session_id)?;
    if session.workflow_run(run_id).is_some() {
        return Ok(false);
    }
    // A runtime tool can finish and archive the run before the provider emits
    // its final completion. That late signal only settles the provider prompt.
    Ok(app
        .durable_state_store()
        .resolve_workflow_run(session.host_daemon_id(), session_id, run_id)?
        .is_some_and(|run| {
            run.id() == run_id
                && run.status().is_terminal()
                && run.node_runs().iter().any(|node| node.id() == node_run_id)
        }))
}

pub(crate) fn workflow_prompt_has_completion_output_from_runtime(
    app: &DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: Option<&str>,
) -> bool {
    if workflow_prompt_run_is_archived_terminal(app, session_id, prompt).unwrap_or(false) {
        return true;
    }
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return true;
    };
    let Ok(session) = app.sessions().get_session(session_id) else {
        return false;
    };
    if session
        .workflow_run(workflow_run_id)
        .and_then(|workflow_run| {
            workflow_run
                .node_runs()
                .iter()
                .find(|node_run| node_run.id() == workflow_node_run_id)
        })
        .is_some_and(|node_run| node_run.has_valid_pending_final_output())
    {
        return true;
    }
    let Ok(history) = crate::app::KernelSessionReadService::new(app).session_history(session_id)
    else {
        return false;
    };
    crate::scheduler::runtime::build_workflow_completion_snapshot_from_history(
        &session,
        history,
        session_id,
        workflow_run_id,
        workflow_node_run_id,
        provider_run_id.unwrap_or_default(),
    )
    .and_then(|snapshot| snapshot.output().cloned())
    .is_some()
}

pub(crate) fn cancel_workflow_prompt_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<(), DaemonError> {
    WorkflowProgression::on_prompt_cancelled(app, session_id, prompt)
}

pub(crate) fn ensure_workflow_provider_run_for_prompt_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    prompt: &PromptQueueItem,
) -> Result<String, DaemonError> {
    let (run, fresh_context) =
        start_workflow_provider_run_for_prompt_from_runtime(app, session_id, agent_id, prompt)?;
    let provider_run_id = app.initialize_prompt_provider_run(run)?;
    bind_workflow_prompt_provider_run(
        app,
        session_id,
        agent_id,
        prompt,
        fresh_context,
        provider_run_id,
    )
}

/// The run a workflow prompt goes to, without its provider handshake, and whether it starts
/// with fresh context: [`bind_workflow_prompt_provider_run`] follows once the run is live.
pub(crate) fn start_workflow_provider_run_for_prompt_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    prompt: &PromptQueueItem,
) -> Result<(PromptProviderRun, bool), DaemonError> {
    let fresh_context = workflow_prompt_requires_fresh_provider_context(
        app,
        session_id,
        agent_id,
        prompt.workflow_run_id(),
        prompt.workflow_node_run_id(),
    )?;
    // The prompt may still be queued: its turn is the one admission decides for.
    let turn = crate::provider::TurnSubstitute::turn_of(prompt);
    let run = app.with_admission_substitute(session_id, agent_id, Some(&turn), |app| {
        if fresh_context {
            crate::scheduler::runtime::start_fresh_workflow_provider_run_for_node(
                app,
                session_id,
                agent_id,
                prompt
                    .workflow_node_run_id()
                    .expect("workflow prompt must have a node run"),
            )
        } else {
            crate::scheduler::runtime::start_workflow_provider_run_for_agent(
                app, session_id, agent_id,
            )
        }
    })?;
    Ok((run, fresh_context))
}

/// A fresh-context run takes over the node's workspace claim.
pub(crate) fn bind_workflow_prompt_provider_run(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    prompt: &PromptQueueItem,
    fresh_context: bool,
    provider_run_id: String,
) -> Result<String, DaemonError> {
    if fresh_context {
        let workflow_run_id = prompt
            .workflow_run_id()
            .expect("workflow prompt must have a run");
        let workflow_node_run_id = prompt
            .workflow_node_run_id()
            .expect("workflow prompt must have a node run");
        app.release_workflow_node_workspace_claim(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        );
        app.acquire_workflow_node_workspace_claim(
            session_id,
            &provider_run_id,
            agent_id,
            workflow_run_id,
            workflow_node_run_id,
        )?;
        app.record_notice(
            session_id,
            Some(&provider_run_id),
            app.attachments().list_session_attachment_ids(session_id),
            format!(
                "Workflow run `{workflow_run_id}` started agent `{agent_id}` with fresh provider context."
            ),
        );
    }
    Ok(provider_run_id)
}

pub(crate) fn ensure_workflow_provider_run_for_node_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    workflow_run_id: &str,
    workflow_node_run_id: &str,
) -> Result<String, DaemonError> {
    let run = start_workflow_provider_run_for_node_from_runtime(
        app,
        session_id,
        agent_id,
        workflow_run_id,
        workflow_node_run_id,
    )?;
    app.initialize_prompt_provider_run(run)
}

/// The run a workflow node's turn goes to, without its provider handshake.
pub(crate) fn start_workflow_provider_run_for_node_from_runtime(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    workflow_run_id: &str,
    workflow_node_run_id: &str,
) -> Result<PromptProviderRun, DaemonError> {
    let agent_is_idle = app
        .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
        .is_none();
    let fresh_context = agent_is_idle
        && workflow_prompt_requires_fresh_provider_context(
            app,
            session_id,
            agent_id,
            Some(workflow_run_id),
            Some(workflow_node_run_id),
        )?;
    if fresh_context {
        crate::scheduler::runtime::start_fresh_workflow_provider_run_for_node(
            app,
            session_id,
            agent_id,
            workflow_node_run_id,
        )
    } else {
        crate::scheduler::runtime::start_workflow_provider_run_for_agent(app, session_id, agent_id)
    }
}

fn workflow_prompt_requires_fresh_provider_context(
    app: &DaemonApp,
    session_id: &str,
    agent_id: &str,
    workflow_run_id: Option<&str>,
    workflow_node_run_id: Option<&str>,
) -> Result<bool, DaemonError> {
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (workflow_run_id, workflow_node_run_id)
    else {
        return Ok(false);
    };
    let workflow_run = app
        .sessions()
        .resolve_workflow_run_ref(session_id, workflow_run_id)?;
    let workflow = app
        .sessions()
        .resolve_workflow_ref(session_id, workflow_run.workflow_id())?;
    if !workflow.flush_agent_context_before_run() {
        return Ok(false);
    }
    if !workflow_run
        .node_runs()
        .iter()
        .any(|node_run| node_run.id() == workflow_node_run_id && node_run.agent_id() == agent_id)
    {
        return Ok(false);
    }
    let agent_already_started_in_run = workflow_run.node_runs().iter().any(|node_run| {
        node_run.id() != workflow_node_run_id
            && node_run.agent_id() == agent_id
            && node_run.turn_envelope().is_some_and(|envelope| {
                envelope.state() != crate::session::WorkflowTurnRuntimeState::Prepared
            })
    });
    if agent_already_started_in_run {
        return Ok(false);
    }
    Ok(!app
        .providers()
        .get_run_for_agent(session_id, agent_id)
        .is_some_and(|run| {
            run.workflow_tools_enabled()
                && run.workflow_fresh_context_node_run_id() == Some(workflow_node_run_id)
        }))
}

pub(crate) fn retry_blocked_workflow_claims_from_runtime(app: &mut DaemonApp) {
    for session_id in WorkflowProgression::retry_blocked_claims(app) {
        let _ = crate::app::KernelSessionReadService::new(app).session_snapshot(&session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn ensure_ordinary_workflow_provider_run(
        app: &mut DaemonApp,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, DaemonError> {
        WorkflowProgression::ensure_provider_run(app, session_id, agent_id)
    }

    #[test]
    fn failed_claimed_workflow_run_releases_its_workspace_claim() {
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-claim-release");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (failed_session, failed_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("failed session should be created");
        let failed_workflow = app
            .sessions_mut()
            .create_workflow(failed_session.id(), Some("failed-workflow".to_string()))
            .expect("failed workflow should be created");
        let failed_node = app
            .sessions_mut()
            .add_workflow_node(failed_session.id(), failed_workflow.id(), failed_agent.id())
            .expect("failed node should be created");
        let failed_endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                failed_session.id(),
                failed_workflow.id(),
                failed_node.id(),
                Some("entry".to_string()),
            )
            .expect("failed endpoint should be created");
        let failed_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                failed_session.id(),
                failed_workflow.id(),
                failed_endpoint.id(),
                Some("dispatch will fail".to_string()),
            )
            .expect("failed run should be created");
        let failed_node_run = failed_run
            .node_runs()
            .first()
            .expect("failed run should have an entry node");
        app.acquire_workflow_node_workspace_claim(
            failed_session.id(),
            "provider-run-failed",
            failed_agent.id(),
            failed_run.id(),
            failed_node_run.id(),
        )
        .expect("failed run should own the worktree claim");

        app.fail_claimed_workflow_run(
            failed_session.id(),
            &failed_run,
            &DaemonError::LocalTransport {
                operation: "test workflow dispatch",
                message: "dispatch failed".to_string(),
            },
        );

        let (next_session, next_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("next session should be created");
        let next_workflow = app
            .sessions_mut()
            .create_workflow(next_session.id(), Some("next-workflow".to_string()))
            .expect("next workflow should be created");
        let next_node = app
            .sessions_mut()
            .add_workflow_node(next_session.id(), next_workflow.id(), next_agent.id())
            .expect("next node should be created");
        let next_endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                next_session.id(),
                next_workflow.id(),
                next_node.id(),
                Some("entry".to_string()),
            )
            .expect("next endpoint should be created");
        let next_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                next_session.id(),
                next_workflow.id(),
                next_endpoint.id(),
                Some("next dispatch".to_string()),
            )
            .expect("next run should be created");
        let next_node_run = next_run
            .node_runs()
            .first()
            .expect("next run should have an entry node");
        app.acquire_workflow_node_workspace_claim(
            next_session.id(),
            "provider-run-next",
            next_agent.id(),
            next_run.id(),
            next_node_run.id(),
        )
        .expect("a terminal dispatch failure must release its worktree claim");
    }

    #[test]
    fn queued_workflow_prompt_preserves_agent_runtime_context() {
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-queued-context");
        let mut app = crate::test_support::bootstrap_authenticated_app(
            crate::config::DaemonConfig::for_tests(),
        )
        .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Workflow test",
            )
            .expect("test account profile should be registered");
        crate::test_support::authenticate_provider_account(
            &app.provider_account_profile_registry(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &profile.profile_id,
        )
        .expect("workflow fixture account should be authenticated");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "codex")
                    .with_account_profile(&profile.profile_id),
            )
            .expect("workflow-capable agent should be created");
        app.agents
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "codex",
                None,
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::from_codex_thread_id("thread-1"),
            )
            .expect("agent runtime profile should be set");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("queued".to_string()))
            .expect("workflow should be created");
        app.sessions_mut()
            .set_workflow_flush_agent_context_before_run(session.id(), workflow.id(), false)
            .expect("workflow should preserve provider context");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("endpoint should be created");
        let queued = app
            .sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("queued prompt".to_string()),
                None,
                WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("workflow prompt should be queued");

        let _ = app.invoke_queued_workflow_prompt(session.id(), queued);
        let updated = app
            .agents()
            .get_agent(agent.id())
            .expect("agent should exist");
        assert_eq!(
            updated.provider_resume_state().codex_thread_id(),
            Some("thread-1"),
            "queued workflow delivery must not flush provider runtime context"
        );
        let run_id = ensure_ordinary_workflow_provider_run(&mut app, session.id(), agent.id())
            .expect("workflow provider ensure should launch a provider run");
        let run = app
            .providers()
            .get_run(&run_id)
            .expect("workflow prompt should launch a provider run");
        assert_eq!(run.account_profile(), profile.profile_id);
    }

    #[test]
    fn workflow_context_flush_replaces_idle_provider_without_resuming_its_session() {
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-flush-idle");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("fresh-workflow-agent")
                    .with_model("test-model"),
            )
            .expect("workflow agent should be created");
        app.agents
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "dev-stub",
                Some("test-model".to_string()),
                None,
                Some("default".to_string()),
                crate::provider::ProviderResumeState::from_opencode_session_id(
                    "stale-workflow-session",
                ),
            )
            .expect("stale provider context should be recorded");
        let stale_run_id =
            ensure_ordinary_workflow_provider_run(&mut app, session.id(), agent.id())
                .expect("stale workflow provider run should launch");
        let stale_run = app
            .providers()
            .get_run(&stale_run_id)
            .expect("stale workflow provider run should resolve");
        assert!(stale_run.workflow_tools_enabled());
        assert_eq!(
            stale_run.resume_state().opencode_session_id(),
            Some("stale-workflow-session")
        );

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("fresh-context".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let queued = app
            .sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("review a new event".to_string()),
                None,
                WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("workflow prompt should queue");

        app.invoke_queued_workflow_prompt(session.id(), queued)
            .expect("workflow should launch with fresh context");

        let fresh_run = app
            .providers()
            .get_run_for_agent(session.id(), agent.id())
            .expect("fresh provider run should exist");
        assert_ne!(fresh_run.id(), stale_run.id());
        assert!(fresh_run.workflow_tools_enabled());
        assert!(fresh_run.resume_state().is_empty());
        assert_eq!(
            app.providers()
                .get_run(stale_run.id())
                .expect("stale run should remain auditable")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
    }

    #[test]
    fn workflow_context_flush_succeeds_while_idle_provider_is_still_retiring() {
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-flush-retiring");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("fresh-workflow-retiring-agent")
                    .with_model("test-model"),
            )
            .expect("workflow agent should be created");
        let stale_run_id =
            ensure_ordinary_workflow_provider_run(&mut app, session.id(), agent.id())
                .expect("stale workflow provider run should launch");
        let hold = app
            .pty_mut()
            .hold_retirement_for_test(&stale_run_id)
            .expect("stale workflow provider run should have a managed PTY");

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("fresh-context-retiring".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let queued = app
            .sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("review a new event".to_string()),
                None,
                WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("workflow prompt should queue");

        let outcome = app
            .invoke_queued_workflow_prompt(session.id(), queued)
            .expect("the first claimed workflow run must start even while the old process retires");
        let WorkflowLaunchOutcome::Started { workflow_run, .. } = outcome else {
            panic!("expected workflow run to start");
        };
        assert!(!workflow_run.status().is_terminal());
        assert!(
            hold.was_entered(),
            "the stale provider process must still be retiring during launch"
        );
        let fresh_run = app
            .providers()
            .get_run_for_agent(session.id(), agent.id())
            .expect("fresh provider run should exist");
        assert_ne!(fresh_run.id(), stale_run_id);
        assert!(fresh_run.workflow_tools_enabled());
        assert!(fresh_run.resume_state().is_empty());
        assert_eq!(
            app.providers()
                .get_run(&stale_run_id)
                .expect("stale run should remain auditable")
                .state(),
            crate::provider::ProviderRunState::Ended
        );

        hold.release();
        crate::test_support::finish_provider_retirements(&mut app);
        assert!(!app.pty().has_process(&stale_run_id));
        assert!(app.pty().has_process(fresh_run.id()));
    }

    #[test]
    fn workflow_context_flush_still_applies_after_current_turn_is_dispatched() {
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-flush-dispatched");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("dispatched-fresh-workflow-agent")
                    .with_model("test-model"),
            )
            .expect("workflow agent should be created");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("fresh-dispatched-context".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("review the event".to_string()),
            )
            .expect("workflow run should be created");
        let node_run_id = run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                run.id(),
                &node_run_id,
                format!("workflow-ack:{node_run_id}"),
                "review the event".to_string(),
                None,
                None,
            )
            .expect("workflow turn should prepare");
        app.sessions_mut()
            .start_workflow_node_run(session.id(), run.id(), &node_run_id)
            .expect("workflow node should start");
        app.sessions_mut()
            .mark_workflow_turn_dispatched(session.id(), run.id(), &node_run_id)
            .expect("workflow turn should dispatch");

        assert!(
            workflow_prompt_requires_fresh_provider_context(
                &app,
                session.id(),
                agent.id(),
                Some(run.id()),
                Some(&node_run_id),
            )
            .expect("fresh-context policy should resolve"),
            "the current dispatched node must not count as prior agent context"
        );
    }

    #[test]
    fn workflow_context_flush_is_keyed_to_the_dispatched_node_not_provider_start_time() {
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-flush-node");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("shared-cross-workflow-agent")
                    .with_model("test-model"),
            )
            .expect("workflow agent should be created");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("second-workflow".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("second workflow prompt".to_string()),
            )
            .expect("workflow run should be created");
        let node_run_id = run.node_runs()[0].id().to_string();

        let provider_run_id =
            crate::scheduler::runtime::ensure_fresh_workflow_provider_run_for_agent(
                &mut app,
                session.id(),
                agent.id(),
            )
            .expect("another workflow provider should launch after this run was created");
        app.providers()
            .mark_workflow_fresh_context(&provider_run_id, "other-workflow-node-run")
            .expect("other workflow context should be recorded");

        assert!(
            workflow_prompt_requires_fresh_provider_context(
                &app,
                session.id(),
                agent.id(),
                Some(run.id()),
                Some(&node_run_id),
            )
            .expect("fresh-context policy should resolve"),
            "a provider launched later for another workflow must not satisfy this node's flush"
        );

        app.providers()
            .mark_workflow_fresh_context(&provider_run_id, &node_run_id)
            .expect("current workflow context should be recorded");
        assert!(
            !workflow_prompt_requires_fresh_provider_context(
                &app,
                session.id(),
                agent.id(),
                Some(run.id()),
                Some(&node_run_id),
            )
            .expect("fresh-context policy should resolve"),
            "retries for the same node must reuse the provider that was already flushed"
        );
    }

    #[test]
    fn workflow_context_flush_waits_for_an_active_user_prompt_before_replacing_provider() {
        crate::test_support::isolated_env_test!();
        // Provider setup reads environment-backed account paths. Config tests
        // may replace and remove those roots while this test promotes the queue.
        let _environment = crate::env_lock::lock();
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-flush-queued");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "flush-queued-client",
                crate::attachment::ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("client should attach");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("queued-fresh-workflow-agent")
                    .with_model("test-model"),
            )
            .expect("workflow agent should be created");
        let stale_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "test-model",
                )
                .with_agent_id(agent.id()),
            )
            .expect("existing provider run should launch");
        let user_prompt = crate::session::PromptQueueItem::new(
            "user-before-workflow",
            attachment.id(),
            agent.id(),
            "finish the user request first",
            crate::session::PromptStatus::Queued,
        );
        let user_outcome = app
            .prompt_owner_submit_prepared_prompt(session.id(), user_prompt.clone(), false)
            .expect("user prompt should start");
        let user_active_id = match user_outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("first user prompt should start")
            }
        };

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("fresh-after-user".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let queued = app
            .sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("run after the user prompt".to_string()),
                None,
                WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("workflow prompt should queue");
        let launched = app
            .invoke_queued_workflow_prompt(session.id(), queued)
            .expect("workflow run should be admitted without cancelling the user prompt");
        let launched_run_id = match launched {
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
                panic!("ungated fixture unexpectedly produced a gate entry")
            }
            WorkflowLaunchOutcome::Started { workflow_run, .. } => workflow_run.id().to_string(),
            WorkflowLaunchOutcome::Enqueued { .. } => {
                panic!("direct queued invocation should create the workflow run")
            }
        };
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(session.id(), agent.id())
                .expect("active prompt should resolve")
                .expect("user prompt should remain active")
                .id(),
            user_active_id
        );
        assert_eq!(
            app.providers()
                .get_run(stale_run.id())
                .expect("existing provider should remain active")
                .state(),
            crate::provider::ProviderRunState::Running
        );

        app.prompt_owner_complete_active_prompt_only(session.id(), agent.id())
            .expect("user prompt should complete");
        let promoted = crate::app::KernelAgentService::new(&mut app)
            .advance_next_queued_prompt(session.id(), agent.id(), None)
            .expect("workflow prompt promotion should succeed")
            .expect("workflow prompt should promote");
        assert_eq!(promoted.workflow_run_id(), Some(launched_run_id.as_str()));
        let fresh_run = app
            .providers()
            .get_run_for_agent(session.id(), agent.id())
            .expect("fresh provider should replace the prior provider");
        assert_ne!(fresh_run.id(), stale_run.id());
        assert!(fresh_run.workflow_tools_enabled());
        assert_eq!(
            app.providers()
                .get_run(stale_run.id())
                .expect("prior provider should remain auditable")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
    }

    #[test]
    fn app_event_prompt_never_attaches_invocation_artifacts() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-event");
        let mut app = crate::test_support::bootstrap_authenticated_app(
            crate::config::DaemonConfig::for_tests(),
        )
        .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        // Existing fixed adapter fixture: this validates prompt admission,
        // not installed Codex discovery or a developer's provider credentials.
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_model("event-capabilities-fixture"),
            )
            .expect("agent should be created");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("event-capabilities".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("endpoint should be created");
        let publication = app
            .sessions_mut()
            .create_workflow_publication_idempotent(
                session.id(),
                workflow.id(),
                endpoint.id(),
                None,
                None,
                Some("default".to_string()),
                Some("event".to_string()),
                Some(crate::session::WORKFLOW_PUBLICATION_KIND_EVENT_BASED.to_string()),
                None,
                Vec::new(),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                vec![agent.clone()],
                "local".to_string(),
            )
            .expect("event publication should be created");
        let workflow_revision = app
            .sessions()
            .resolve_workflow_ref(session.id(), workflow.id())
            .expect("event workflow should resolve")
            .revision();
        app.sessions_mut()
            .register_workflow_runtime_instance(
                session.id(),
                crate::session::WorkflowEndpointRuntimeInstance::new(
                    "event-instance",
                    workflow.id(),
                    endpoint.id(),
                    workflow_revision,
                    1,
                    true,
                    BTreeMap::from([(node.id().to_string(), agent.id().to_string())]),
                    session.worktree_id(),
                ),
            )
            .expect("event workflow runtime instance should register");
        let app_invocation = crate::session::WorkflowPublicationInvocationEnvelope {
            http_method: None,
            publication_id: publication.id().to_string(),
            hook_id: Some("automation-1".into()),
            invocation_id: "app-receipt-1".into(),
            transport: "app_event".into(),
            endpoint_id: endpoint.id().to_string(),
            queue_ref: Some("default".into()),
            input: serde_json::json!({"prompt": "review"}),
            artifacts: vec![
                serde_json::json!({"name":"host","media_type":"text/plain","reference":"file:///private/does-not-exist-app-artifact"}),
                serde_json::json!({"name":"url","media_type":"text/plain","reference":"https://ambient-credentials.invalid/private"}),
                serde_json::json!({"name":"other","media_type":"text/plain","reference":"artifact:other-installation"}),
            ],
            mode: None,
            caller: serde_json::json!({ "type": "app_event" }),
        };
        let app_run = app
            .sessions_mut()
            .invoke_workflow_endpoint_with_publication_invocation(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("Review the App event".into()),
                Some(app_invocation),
            )
            .unwrap();
        let app_node = &app_run.node_runs()[0];
        let outcome = app
            .prompt_owner_submit_workflow_prompt(
                session.id(),
                &crate::scheduler::runtime::workflow_prompt_source_attachment_id(app_run.id()),
                agent.id(),
                app_run.id(),
                app_node.id(),
                "Review the App event",
            )
            .unwrap();
        let app_prompt = match outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt }
            | crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt,
        };
        assert!(app_prompt.attachments().is_empty());
        assert!(app
            .serialize_remote_prompt_attachments(app_prompt.attachments())
            .unwrap()
            .is_empty());
        assert!(!app_prompt.prompt().contains("does-not-exist-app-artifact"));
        assert_eq!(app_run.publication_invocation().unwrap().artifacts.len(), 3);
    }

    #[test]
    fn queued_workflow_scheduler_continues_after_invalid_candidate() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-scheduler");
        let mut app = crate::test_support::bootstrap_authenticated_app(
            crate::config::DaemonConfig::for_tests(),
        )
        .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_model("workflow-scheduler-fixture"),
            )
            .expect("workflow-capable agent should be created");
        let bad_workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("bad".to_string()))
            .expect("bad workflow should be created");
        let bad_node = app
            .sessions_mut()
            .add_workflow_node(session.id(), bad_workflow.id(), "missing-agent")
            .expect("bad workflow node should be created");
        let bad_endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                bad_workflow.id(),
                bad_node.id(),
                Some("entry".to_string()),
            )
            .expect("bad endpoint should be created");
        let good_workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("good".to_string()))
            .expect("good workflow should be created");
        let good_node = app
            .sessions_mut()
            .add_workflow_node(session.id(), good_workflow.id(), agent.id())
            .expect("good workflow node should be created");
        let good_endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                good_workflow.id(),
                good_node.id(),
                Some("entry".to_string()),
            )
            .expect("good endpoint should be created");
        let high = app
            .sessions_mut()
            .create_workflow_prompt_queue(session.id(), bad_workflow.id(), "high".to_string(), 10)
            .expect("high queue should be created");
        let low = app
            .sessions_mut()
            .create_workflow_prompt_queue(session.id(), good_workflow.id(), "low".to_string(), 1)
            .expect("low queue should be created");
        app.sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                bad_workflow.id(),
                bad_endpoint.id(),
                Some("bad".to_string()),
                Some(high.id()),
                WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("bad prompt should queue");
        app.sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                good_workflow.id(),
                good_endpoint.id(),
                Some("good".to_string()),
                Some(low.id()),
                WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("good prompt should queue");

        let outcome = app
            .start_next_queued_workflow_prompt(session.id())
            .expect("scheduler should continue past invalid queued prompt")
            .expect("good queued prompt should start");

        match outcome {
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. } => {
                panic!("ungated fixture unexpectedly produced a gate entry")
            }
            WorkflowLaunchOutcome::Started { workflow, .. } => {
                assert_eq!(workflow.id(), good_workflow.id());
            }
            WorkflowLaunchOutcome::Enqueued { .. } => panic!("expected queued prompt to start"),
        }
    }

    #[test]
    fn app_workflow_completion_archives_terminal_run_outside_hot_session() {
        let worktree = crate::test_support::TestWorktree::new("workflow-runtime-completion");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("durable-completion".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        app.sessions_mut()
            .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
            .expect("workflow node should be allowed to complete the run");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("finish durably".to_string()),
            )
            .expect("workflow run should be created");
        let node_run_id = workflow_run.node_runs()[0].id().to_string();
        let delivery_token = format!("workflow-ack:{node_run_id}");
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                workflow_run.id(),
                &node_run_id,
                delivery_token.clone(),
                "complete the workflow".to_string(),
                None,
                None,
            )
            .expect("workflow turn should be prepared");
        app.sessions_mut()
            .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_id)
            .expect("workflow node run should start");
        app.sessions_mut()
            .mark_workflow_turn_dispatched(session.id(), workflow_run.id(), &node_run_id)
            .expect("workflow turn should dispatch");
        app.sessions_mut()
            .ack_workflow_turn(
                session.id(),
                workflow_run.id(),
                &node_run_id,
                &delivery_token,
            )
            .expect("workflow turn should acknowledge");
        app.sessions_mut()
            .submit_workflow_run_final_output(
                session.id(),
                workflow_run.id(),
                &node_run_id,
                crate::session::WorkflowOutputPayload::new(r#"{"summary":"done"}"#, Vec::new()),
                true,
                None,
            )
            .expect("final output should submit");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-durable-workflow-completion",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
            agent.id(),
            "complete the workflow",
            crate::session::PromptStatus::Completed,
        )
        .with_workflow_context(workflow_run.id(), &node_run_id);

        complete_workflow_prompt_from_runtime(&mut app, session.id(), &prompt, None)
            .expect("workflow prompt should complete");

        let _durable_event = app
            .durable_state_store()
            .load_events_by_kind("workflow.runtime.updated")
            .expect("durable workflow events should load")
            .into_iter()
            .rev()
            .find(|event| {
                event.subject_id.as_deref() == Some(session.id())
                    && event
                        .payload
                        .get("reason")
                        .and_then(serde_json::Value::as_str)
                        == Some("workflow_prompt_completed")
            })
            .expect("workflow completion should persist its runtime transition");
        let active_runs = app
            .durable_state_store()
            .load_active_workflow_runs(session.host_daemon_id())
            .expect("active workflow runs should load");
        assert!(!active_runs.iter().any(|(session_id, active_run)| {
            session_id == session.id() && active_run.id() == workflow_run.id()
        }));
        let durable_run = app
            .durable_state_store()
            .resolve_workflow_run(session.host_daemon_id(), session.id(), workflow_run.id())
            .expect("durable workflow run should resolve")
            .expect("durable workflow run should exist");
        assert_eq!(
            durable_run.status(),
            crate::session::WorkflowRunStatus::Completed,
            "a kernel restart must not restore the completed workflow as running"
        );
        assert_eq!(
            durable_run.node_runs()[0].status(),
            crate::session::WorkflowNodeRunStatus::Completed
        );
        assert!(durable_run.active_node_run_id().is_none());
        assert!(app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .workflow_run(workflow_run.id())
            .is_none());
        let unknown_node_prompt = crate::session::PromptQueueItem::new(
            "prompt-unknown-workflow-node",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
            agent.id(),
            "complete the workflow",
            crate::session::PromptStatus::Completed,
        )
        .with_workflow_context(workflow_run.id(), "unknown-node");
        assert!(complete_workflow_prompt_from_runtime(
            &mut app,
            session.id(),
            &unknown_node_prompt,
            None,
        )
        .is_err());
        assert!(workflow_prompt_has_completion_output_from_runtime(
            &app,
            session.id(),
            &prompt,
            None,
        ));

        // Publication archival can precede provider settlement while its
        // dispatch claim still holds the shared worktree.
        let claim_id = format!(
            "workflow-node:{}:{}:{}",
            session.id(),
            workflow_run.id(),
            node_run_id
        );
        app.acquire_workflow_node_workspace_claim(
            session.id(),
            &claim_id,
            agent.id(),
            workflow_run.id(),
            &node_run_id,
        )
        .expect("archived workflow dispatch claim should remain held");
        let successor = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_model("default")
                    .with_worktree(worktree.path().to_string_lossy().into_owned()),
            )
            .expect("successor agent should share the worktree");
        let successor_workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("blocked-successor".to_string()))
            .expect("successor workflow should be created");
        app.sessions_mut()
            .set_workflow_flush_agent_context_before_run(
                session.id(),
                successor_workflow.id(),
                false,
            )
            .expect("successor should preserve its provider context");
        let successor_node = app
            .sessions_mut()
            .add_workflow_node(session.id(), successor_workflow.id(), successor.id())
            .expect("successor node should be created");
        let successor_endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                successor_workflow.id(),
                successor_node.id(),
                Some("entry".to_string()),
            )
            .expect("successor endpoint should be created");
        let (successor_run, _, _) = app
            .invoke_workflow_endpoint_and_schedule(
                session.id(),
                successor_workflow.id(),
                successor_endpoint.id(),
                Some("continue on the shared worktree".to_string()),
            )
            .expect("successor workflow should be scheduled");
        assert_eq!(
            app.sessions()
                .get_session(session.id())
                .unwrap()
                .workflow_run(successor_run.id())
                .unwrap()
                .node_runs()[0]
                .status(),
            crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim,
        );
        complete_workflow_prompt_from_runtime(&mut app, session.id(), &prompt, None)
            .expect("late provider completion must accept an already archived terminal run");
        assert!(
            !app.prompt_workspace_claims.contains(&claim_id),
            "archived provider completion must release its retained dispatch claim"
        );
        let successor_status = app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .workflow_run(successor_run.id())
            .unwrap()
            .node_runs()[0]
            .status();
        assert!(
            matches!(
                successor_status,
                crate::session::WorkflowNodeRunStatus::Ready
                    | crate::session::WorkflowNodeRunStatus::Running
            ),
            "settlement must retry the blocked successor, got {successor_status:?}"
        );
    }
}
