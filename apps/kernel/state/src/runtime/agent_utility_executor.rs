use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngCore;
use tokio::time::{sleep, Duration, Instant as TokioInstant};

use crate::config::UserArchiveHistoryConfig;
use crate::error::DaemonError;
use crate::local::{
    AgentUtilityInput, AgentUtilityKind, AgentUtilityOutput, AgentUtilityResult,
    GenerateWorkspaceCommitMessageRequest, LocalDaemonRequest, LocalDaemonResponse,
    RunAgentUtilityRequest, SemanticRecallSearchUtilityInput, WorkspaceCommitMessageUtilityInput,
};
use crate::provider::{ProviderRunState, ProviderUtilityExecutionPolicy, RuntimeProviderRun};
use crate::runtime::history_requests::{
    knn_semantic_recall_search, semantic_recall_request_from_utility_input,
};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::semantic_recall_utility::{
    parse_semantic_recall_search_utility_output, semantic_recall_search_utility_prompt_assembly,
};
use crate::runtime::state::KernelRuntimeState;
use crate::runtime::workspace_commit_message_utility::workspace_commit_message_utility_prompt_assembly;

pub const AGENT_UTILITY_TIMEOUT: Duration = Duration::from_secs(120);
const AGENT_UTILITY_PROVIDER_READY_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn execute_run_agent_utility_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: RunAgentUtilityRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let result =
        run_agent_utility(runtime_state, archive_config(config_projection), request).await?;
    Ok(LocalDaemonResponse::AgentUtilityCompleted { result })
}

pub async fn execute_generate_workspace_commit_message_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: GenerateWorkspaceCommitMessageRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let result = run_agent_utility(
        runtime_state,
        archive_config(config_projection),
        RunAgentUtilityRequest {
            session_id: request.session_id,
            agent_id: request.agent_id,
            kind: AgentUtilityKind::WorkspaceCommitMessage,
            input: AgentUtilityInput::WorkspaceCommitMessage(WorkspaceCommitMessageUtilityInput {
                workspace_id: request.workspace_id,
                worktree_id: request.worktree_id,
                compare_ref: request.compare_ref,
            }),
        },
    )
    .await?;
    let AgentUtilityOutput::WorkspaceCommitMessage { message } = result.output else {
        return Err(DaemonError::LocalTransport {
            operation: "generate workspace commit message",
            message: "workspace commit message utility returned unexpected output".to_string(),
        });
    };
    Ok(LocalDaemonResponse::WorkspaceCommitMessageGenerated { message })
}

pub async fn execute_agent_utility_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    caller_user_id: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    // A utility runs a hidden turn on the agent's provider account, so only who acts for the
    // agent's owner runs one.
    if let LocalDaemonRequest::RunAgentUtility(RunAgentUtilityRequest { agent_id, .. })
    | LocalDaemonRequest::GenerateWorkspaceCommitMessage(
        GenerateWorkspaceCommitMessageRequest { agent_id, .. },
    ) = &request
    {
        runtime_state
            .ensure_agent_owner(agent_id, caller_user_id, "run agent utility")
            .await?;
    }
    match request {
        LocalDaemonRequest::RunAgentUtility(request) => {
            execute_run_agent_utility_request(runtime_state, config_projection, request).await
        }
        LocalDaemonRequest::GenerateWorkspaceCommitMessage(request) => {
            execute_generate_workspace_commit_message_request(
                runtime_state,
                config_projection,
                request,
            )
            .await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "agent utility request",
            message: "unsupported agent utility request".to_string(),
        }),
    }
}

fn archive_config(config_projection: &DaemonConfigProjectionStore) -> UserArchiveHistoryConfig {
    config_projection.snapshot().user_config.history.archive
}

pub async fn run_agent_utility(
    runtime_state: &KernelRuntimeState,
    archive_config: UserArchiveHistoryConfig,
    request: RunAgentUtilityRequest,
) -> Result<AgentUtilityResult, DaemonError> {
    let (_agent, provider_run) = assert_agent_utility_can_run(
        runtime_state,
        &request.session_id,
        &request.agent_id,
        &request.kind,
    )
    .await?;
    run_agent_utility_on_provider_run(runtime_state, archive_config, request, provider_run).await
}

pub async fn run_agent_utility_on_provider_run(
    runtime_state: &KernelRuntimeState,
    archive_config: UserArchiveHistoryConfig,
    request: RunAgentUtilityRequest,
    provider_run: RuntimeProviderRun,
) -> Result<AgentUtilityResult, DaemonError> {
    run_agent_utility_on_provider_run_with_policy(
        runtime_state,
        archive_config,
        request,
        provider_run,
    )
    .await
}

async fn run_agent_utility_on_provider_run_with_policy(
    runtime_state: &KernelRuntimeState,
    archive_config: UserArchiveHistoryConfig,
    request: RunAgentUtilityRequest,
    provider_run: RuntimeProviderRun,
) -> Result<AgentUtilityResult, DaemonError> {
    if provider_run.session_id() != request.session_id.as_str()
        || provider_run.agent_instance_id() != Some(request.agent_id.as_str())
        || provider_run.state() != ProviderRunState::Running
    {
        return Err(DaemonError::LocalTransport {
            operation: agent_utility_operation(&request.kind),
            message: "pinned provider runtime does not match the utility target".to_string(),
        });
    }
    let output = match (&request.kind, request.input) {
        (
            AgentUtilityKind::WorkspaceCommitMessage,
            AgentUtilityInput::WorkspaceCommitMessage(input),
        ) => AgentUtilityOutput::WorkspaceCommitMessage {
            message: run_workspace_commit_message_utility(runtime_state, provider_run, input)
                .await?,
        },
        (
            AgentUtilityKind::SemanticRecallSearch,
            AgentUtilityInput::SemanticRecallSearch(input),
        ) => {
            run_semantic_recall_search_utility(runtime_state, archive_config, provider_run, input)
                .await?
        }
        (kind, _) => {
            return Err(DaemonError::LocalTransport {
                operation: agent_utility_operation(kind),
                message: "agent utility input kind did not match requested utility".to_string(),
            });
        }
    };
    Ok(AgentUtilityResult {
        utility_run_id: format!("utility-{}", random_hex_id()),
        session_id: request.session_id,
        agent_id: request.agent_id,
        kind: request.kind,
        output,
        generated_at_ms: current_unix_ms(),
    })
}

pub async fn assert_agent_utility_can_run(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    kind: &AgentUtilityKind,
) -> Result<(crate::agent::AgentInstance, RuntimeProviderRun), DaemonError> {
    let started_at = TokioInstant::now();
    loop {
        let (agent, provider_run) = runtime_state
            .agent_utility_provider_run(session_id, agent_id, agent_utility_operation(kind))
            .await?;
        if provider_run.state() == ProviderRunState::Running {
            return Ok((agent, provider_run));
        }
        let state = provider_run.state();
        if state != ProviderRunState::Starting
            || started_at.elapsed() >= AGENT_UTILITY_PROVIDER_READY_TIMEOUT
        {
            return Err(DaemonError::LocalTransport {
                operation: agent_utility_operation(kind),
                message: format!("agent `{agent_id}` provider runtime is not running ({state:?})",),
            });
        }
        sleep(Duration::from_millis(250)).await;
    }
}

async fn run_workspace_commit_message_utility(
    runtime_state: &KernelRuntimeState,
    provider_run: RuntimeProviderRun,
    input: WorkspaceCommitMessageUtilityInput,
) -> Result<String, DaemonError> {
    let prompt = workspace_commit_message_utility_prompt_assembly(&input)?;
    run_provider_utility_prompt(
        runtime_state,
        provider_run,
        prompt.into(),
        "run workspace commit message utility",
        ProviderUtilityExecutionPolicy::ExistingRun,
        AGENT_UTILITY_TIMEOUT,
    )
    .await
}

async fn run_semantic_recall_search_utility(
    runtime_state: &KernelRuntimeState,
    archive_config: UserArchiveHistoryConfig,
    provider_run: RuntimeProviderRun,
    input: SemanticRecallSearchUtilityInput,
) -> Result<AgentUtilityOutput, DaemonError> {
    let requested_limit = input.limit.unwrap_or(20).clamp(1, 50);
    let search_request = semantic_recall_request_from_utility_input(&input);
    let (candidates, _next_cursor, unavailable_reason) =
        knn_semantic_recall_search(archive_config, search_request, requested_limit).await?;
    if let Some(reason) = unavailable_reason {
        return Err(DaemonError::LocalTransport {
            operation: "run semantic recall search utility",
            message: reason,
        });
    }
    // MP-08/MP-11: archived candidates must be protected before entering utility model context.
    let candidates = runtime_state.protect_semantic_recall_candidates(candidates);
    let prompt = semantic_recall_search_utility_prompt_assembly(&input, &candidates)?;
    let output = run_provider_utility_prompt(
        runtime_state,
        provider_run,
        prompt.into(),
        "run semantic recall search utility",
        ProviderUtilityExecutionPolicy::ExistingRun,
        AGENT_UTILITY_TIMEOUT,
    )
    .await?;
    let parsed = parse_semantic_recall_search_utility_output(&output, &candidates)?;
    Ok(AgentUtilityOutput::SemanticRecallSearch {
        answer: parsed.answer,
        matches: parsed.matches,
    })
}

fn agent_utility_operation(kind: &AgentUtilityKind) -> &'static str {
    match kind {
        AgentUtilityKind::WorkspaceCommitMessage => "run workspace commit message utility",
        AgentUtilityKind::SemanticRecallSearch => "run semantic recall search utility",
    }
}

pub async fn run_provider_utility_prompt(
    runtime_state: &KernelRuntimeState,
    provider_run: RuntimeProviderRun,
    prompt: AgentUtilityPromptParts,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
    timeout: Duration,
) -> Result<String, DaemonError> {
    run_provider_utility_prompt_with_admission(
        runtime_state,
        provider_run,
        prompt,
        operation,
        policy,
        timeout,
        None,
    )
    .await
}

pub async fn run_provider_utility_prompt_with_admission(
    runtime_state: &KernelRuntimeState,
    provider_run: RuntimeProviderRun,
    prompt: AgentUtilityPromptParts,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
    timeout: Duration,
    admission: Option<crate::provider::ProviderUtilityAdmission>,
) -> Result<String, DaemonError> {
    run_provider_utility_prompt_with_admission_and_stop(
        runtime_state,
        provider_run,
        prompt,
        operation,
        policy,
        timeout,
        admission,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_provider_utility_prompt_with_admission_and_stop(
    runtime_state: &KernelRuntimeState,
    provider_run: RuntimeProviderRun,
    prompt: AgentUtilityPromptParts,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
    timeout: Duration,
    admission: Option<crate::provider::ProviderUtilityAdmission>,
    stop: Option<crate::provider::UtilityStop>,
) -> Result<String, DaemonError> {
    run_utility(
        runtime_state,
        provider_run,
        prompt,
        operation,
        policy,
        timeout,
        admission,
        stop,
    )
    .await
}

/// Stop ends the request's own provider turn or child; the call returns only once that work ended,
/// so a caller that holds its operation until then never reports work that is still running as over.
pub async fn run_provider_utility_prompt_until_stopped(
    runtime_state: &KernelRuntimeState,
    provider_run: RuntimeProviderRun,
    prompt: AgentUtilityPromptParts,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
    timeout: Duration,
    stop: crate::provider::UtilityStop,
) -> Result<String, DaemonError> {
    run_utility(
        runtime_state,
        provider_run,
        prompt,
        operation,
        policy,
        timeout,
        None,
        Some(stop),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_utility(
    runtime_state: &KernelRuntimeState,
    provider_run: RuntimeProviderRun,
    prompt: AgentUtilityPromptParts,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
    timeout: Duration,
    admission: Option<crate::provider::ProviderUtilityAdmission>,
    stop: Option<crate::provider::UtilityStop>,
) -> Result<String, DaemonError> {
    let provider_run = if policy.is_read_only_discovery() {
        let mut read_only_run = provider_run;
        read_only_run.set_execution_config(
            crate::provider::AgentExecutionMode::Plan,
            crate::provider::AgentPermissionLevel::Required,
        );
        read_only_run.set_read_only_discovery(true);
        read_only_run
    } else {
        provider_run
    };
    if crate::provider::provider_run_uses_runtime_structured_utility_prompt(&provider_run) {
        return runtime_state
            .run_structured_provider_utility_prompt(
                provider_run,
                prompt.visible_user_prompt,
                prompt.hidden_system_context,
                timeout,
                policy,
                admission,
                stop,
            )
            .await;
    }
    if provider_run.adapter_key() == "claude"
        && policy == ProviderUtilityExecutionPolicy::RoomCommands
        && admission.is_none()
        && stop.is_none()
    {
        return runtime_state
            .run_room_commands_on_native_claude(
                provider_run,
                prompt.visible_user_prompt,
                prompt.hidden_system_context,
                timeout,
            )
            .await;
    }
    let native_interaction_bridge = policy
        .asks_the_person_for_approvals()
        .then(|| runtime_state.provider_native_interaction_bridge())
        .flatten();
    tokio::task::spawn_blocking(move || {
        crate::provider::run_blocking_provider_utility_prompt_with_admission(
            &provider_run,
            &prompt.visible_user_prompt,
            &prompt.hidden_system_context,
            timeout,
            operation,
            policy,
            admission,
            stop.as_ref(),
            native_interaction_bridge,
        )
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation,
        message: format!("agent utility prompt task failed: {error}"),
    })?
}

#[derive(Clone)]
pub struct AgentUtilityPromptParts {
    pub visible_user_prompt: String,
    pub hidden_system_context: String,
}

impl From<crate::runtime::workspace_commit_message_utility::WorkspaceCommitMessageUtilityPrompt>
    for AgentUtilityPromptParts
{
    fn from(
        value: crate::runtime::workspace_commit_message_utility::WorkspaceCommitMessageUtilityPrompt,
    ) -> Self {
        Self {
            visible_user_prompt: value.visible_user_prompt,
            hidden_system_context: value.hidden_system_context,
        }
    }
}

impl From<crate::runtime::semantic_recall_utility::SemanticRecallSearchUtilityPrompt>
    for AgentUtilityPromptParts
{
    fn from(
        value: crate::runtime::semantic_recall_utility::SemanticRecallSearchUtilityPrompt,
    ) -> Self {
        Self {
            visible_user_prompt: value.visible_user_prompt,
            hidden_system_context: value.hidden_system_context,
        }
    }
}

fn random_hex_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
