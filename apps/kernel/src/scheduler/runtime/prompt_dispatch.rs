use std::path::PathBuf;

use crate::app::{DaemonApp, PromptProviderRun};
use crate::error::DaemonError;
use crate::provider::LaunchProviderRequest;
use crate::session::{PromptQueueItem, PromptSubmissionOutcome};

#[cfg(test)]
mod credential_tests;

pub(super) fn submit_claimed_workflow_prompt(
    app: &mut DaemonApp,
    session_id: &str,
    workflow_run_id: &str,
    workflow_node_run_id: &str,
    target_agent_id: &str,
    prompt: &str,
) -> Result<PromptSubmissionOutcome, DaemonError> {
    let outcome = app.prompt_owner_submit_workflow_prompt(
        session_id,
        &super::workflow_prompt_source_attachment_id(workflow_run_id),
        target_agent_id,
        workflow_run_id,
        workflow_node_run_id,
        prompt.to_string(),
    )?;
    Ok(outcome)
}

pub(super) fn dispatch_workflow_prompt(
    app: &mut DaemonApp,
    session_id: &str,
    target_agent_id: &str,
    prompt: &PromptQueueItem,
) -> Result<Option<crate::app::KernelRemotePromptDispatch>, DaemonError> {
    let target_agent = app.agents().get_agent(target_agent_id)?;
    if let Some(remote_execution) = target_agent.remote_execution().cloned() {
        app.ensure_remote_agent_binding_protocol(&remote_execution)?;
        let session = app.sessions().get_session(session_id)?;
        let workspace_live_sync_mode =
            crate::provider::provider_workspace_live_sync_mode_for_session(
                target_agent.provider(),
                app.config(),
                Some(&session),
            );
        let workflow_context = crate::app::RemoteWorkflowTurnContextResolver::new(app)
            .remote_workflow_turn_context_for_prompt(session_id, target_agent_id, prompt)?;
        return Ok(Some(crate::app::KernelRemotePromptDispatch {
            session_id: session_id.to_string(),
            agent_id: target_agent_id.to_string(),
            prompt_id: prompt.id().to_string(),
            worker_kernel_id: remote_execution.worker_kernel_id,
            leased_agent_id: remote_execution.leased_agent_id,
            relay_url: remote_execution.relay_url,
            relay_token: remote_execution.relay_token,
            source_attachment_id: prompt.source_attachment_id().to_string(),
            prompt: prompt.prompt().to_string(),
            hidden_system_context: prompt.hidden_system_context().to_string(),
            attachments: prompt.attachments().to_vec(),
            workspace_live_sync_mode: Some(workspace_live_sync_mode),
            prompt_origin: prompt.prompt_origin(),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            workflow_context: Some(workflow_context),
        }));
    }

    let dispatch = |app: &mut DaemonApp, provider_run_id: &str| {
        crate::app::ProviderPromptDispatcher::new(app).dispatch_prompt_to_provider(
            session_id,
            provider_run_id,
            prompt.id(),
            prompt.source_attachment_id(),
            prompt.prompt(),
            prompt.hidden_system_context(),
            prompt.attachments(),
        )
    };
    let mut last_retryable_error = None;
    for attempt in 0..3 {
        let provider_run_id =
            crate::app::workflow_runtime::ensure_workflow_provider_run_for_prompt_from_runtime(
                app,
                session_id,
                target_agent_id,
                prompt,
            )?;
        match dispatch(app, &provider_run_id) {
            Ok(()) => {
                crate::transport::flow_control::note_prompt_started(app, &provider_run_id);
                return Ok(None);
            }
            Err(
                error @ (DaemonError::InvalidProviderRunState { .. }
                | DaemonError::NoActiveProviderRun { .. }
                | DaemonError::PtyWrite { .. }
                | DaemonError::PtyProcessNotFound { .. }),
            ) if attempt < 2 => {
                last_retryable_error = Some(error);
                continue;
            }
            Err(other) => return Err(other),
        }
    }
    Err(
        last_retryable_error.unwrap_or(DaemonError::NoActiveProviderRun {
            session_id: session_id.to_string(),
        }),
    )
}

pub(super) fn ensure_workflow_provider_run_for_agent(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    fresh_context: bool,
    workflow_node_run_id: Option<&str>,
) -> Result<String, DaemonError> {
    let run = start_workflow_provider_run_for_agent(
        app,
        session_id,
        agent_id,
        fresh_context,
        workflow_node_run_id,
    )?;
    app.initialize_prompt_provider_run(run)
}

/// The workflow run a turn goes to, without its provider handshake (see
/// [`DaemonApp::start_prompt_provider_run_for_agent`]).
pub(super) fn start_workflow_provider_run_for_agent(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    fresh_context: bool,
    workflow_node_run_id: Option<&str>,
) -> Result<PromptProviderRun, DaemonError> {
    // A workflow node's process can start before its prompt is active: the
    // substitute serves the node's turn either way.
    let turn_prompt_id = app
        .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
        .map(|prompt| crate::provider::TurnSubstitute::turn_of(&prompt))
        .or_else(|| workflow_node_run_id.map(crate::provider::TurnSubstitute::workflow_node_turn));
    app.with_admission_substitute(session_id, agent_id, turn_prompt_id.as_deref(), |app| {
        launch_workflow_provider_run_for_agent(
            app,
            session_id,
            agent_id,
            fresh_context,
            workflow_node_run_id,
        )
    })
}

fn launch_workflow_provider_run_for_agent(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    fresh_context: bool,
    workflow_node_run_id: Option<&str>,
) -> Result<PromptProviderRun, DaemonError> {
    if fresh_context {
        app.end_agent_provider_run(session_id, agent_id)?;
    }
    app.retire_finished_turn_substitute_run(session_id, agent_id)?;
    if let Some(run) = app.providers().get_run_for_agent(session_id, agent_id) {
        // A run of another kernel's agent offers the workflow actions from its start. A second
        // run beside it would take the turn away from the one the home kernel follows.
        if run.workflow_tools_enabled()
            || app
                .provider_run_projection_store()
                .is_leased_provider_run(run.id())
        {
            let run = app.start_prompt_provider_run_for_agent(session_id, agent_id)?;
            // A started run becomes the session's active run once its handshake is applied.
            if let PromptProviderRun::Ready(provider_run_id) = &run {
                app.sessions_mut()
                    .set_active_provider_run(session_id, Some(provider_run_id.clone()))?;
            }
            return Ok(run);
        }
        // An ordinary provider may already have cached the reduced MCP tool
        // list. Replace it before the workflow prompt is dispatched so the
        // provider discovers the workflow-only actions at startup; flipping
        // a flag on a running process is too late (tools/list is not dynamic).
        if run.state() == crate::provider::ProviderRunState::Running
            && app.provider_run_has_active_prompt(session_id, &run)?
        {
            return Ok(PromptProviderRun::Ready(run.id().to_string()));
        }
    }
    // Cold workflow admission must launch the workflow-capable process directly.
    // Starting an ordinary process first and replacing it below leaves two live
    // provider processes for the same workflow agent.
    let request = workflow_provider_request(app, session_id, agent_id, fresh_context)?;
    app.begin_workflow_provider_launch_for_node(request, workflow_node_run_id)
        .map(PromptProviderRun::StartedWorkflow)
}

fn workflow_provider_request(
    app: &DaemonApp,
    session_id: &str,
    agent_id: &str,
    fresh_context: bool,
) -> Result<LaunchProviderRequest, DaemonError> {
    let (agent, turn_substitute) = app.agent_launch_profile(app.agents().get_agent(agent_id)?);
    let provider = crate::provider::provider_id_for_launch(agent.provider());
    let adapter_key = crate::provider::adapter_key_for_provider(provider);
    let session = app.sessions().get_session(session_id)?;
    let effective_config =
        app.agents()
            .effective_execution_config(&session, &agent, &app.session_state_store());
    let mut request = LaunchProviderRequest::new(
        session_id,
        adapter_key,
        provider,
        agent.provider_account_profile(),
        agent.model().unwrap_or("default"),
    )
    .with_agent_id(agent.id().to_string())
    .with_variant(agent.effort().map(str::to_string))
    .with_service_tier(agent.service_tier().map(str::to_string))
    .with_execution_mode(effective_config.mode)
    .with_permission_level(effective_config.permission_level);
    if fresh_context {
        // `Some(empty)` explicitly suppresses the agent profile's durable resume state
        // during launch preparation. It remains local to this workflow launch request.
        request.resume_state = Some(crate::provider::ProviderResumeState::default());
    }
    if let Some(working_directory) = app
        .providers()
        .get_run_for_agent(session_id, agent_id)
        .and_then(|run| run.working_directory().cloned())
        .or_else(|| agent.worktree_id().map(PathBuf::from))
    {
        request = request.with_working_directory(working_directory);
    }
    Ok(request.with_turn_substitute(turn_substitute))
}
