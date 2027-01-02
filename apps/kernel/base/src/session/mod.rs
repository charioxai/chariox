// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
mod agent_config;
mod assistant;
pub use assistant::SessionAssistant;
mod agent_trigger_http_options;
mod agent_triggers;
mod internal_prompts;
pub use internal_prompts::{
    is_agent_inbox_prompt_id, is_internal_prompt_echo_id, is_internal_prompt_turn,
    is_output_follow_up_prompt_id, is_usage_resume_prompt_id,
    workflow_follow_up_previous_prompt_id, workflow_follow_up_root_prompt_id,
    workflow_proof_follow_up_prompt_id, WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX,
    WORKFLOW_PROOF_FOLLOW_UP_PREFIX,
};
mod metaagent_task;
mod owner;
mod prompt_queue;
pub use prompt_queue::{is_not_a_persons_client, PromptWriter, KERNEL_PROMPT_CLIENT_PREFIX};
mod prompt_runtime;
mod queued_agent_message;
pub use queued_agent_message::QueuedAgentMessage;
mod queued_metaagent_task;
mod room_environment;
mod room_setup;
mod room_setup_store;
mod runtime_card_types;
mod runtime_interactions;
pub use runtime_card_types::runtime_card_class;
pub use runtime_card_types::{runtime_card_copy, runtime_card_type};
pub use runtime_interactions::{
    bounded_display_text, is_blocked_task_decision, native_permission_card_type,
    question_cancel_label, rename_stored_blocked_task_notice, task_question_card_type,
    BLOCKED_TASK_DECISION_PREFIX, PRE_RENAME_BLOCKED_TASK_DECISION_PREFIX,
    VAULT_PAYMENT_DECISION_PREFIX,
};
pub use runtime_interactions::{
    is_valid_file_request_accept_entry, NativeInteractionOrigin, RuntimeInteractionFileRequest,
    RuntimeInteractionRoomBrowser,
};
pub use runtime_interactions::{
    HANDOFF_CHANGE_LINE_MAX_CHARS, HANDOFF_CHANGE_MAX_LINES, HANDOFF_EXPLANATION_MAX_CHARS,
    HANDOFF_LABEL_MAX_CHARS, HANDOFF_MAX_TIMEOUT_SEC, HANDOFF_MIN_TIMEOUT_SEC,
};
mod project_id;
mod runtime_project;
mod runtime_session;
mod runtime_worktrees;
mod service;
mod session_config;
mod session_identity;
mod session_lifecycle;
mod store;
mod types;
mod workflow_canvas;
mod workflow_definition;
mod workflow_diagnostics;
mod workflow_graph;
mod workflow_instances;
mod workflow_outputs;
mod workflow_proof_checks;
mod workflow_publication;
mod workflow_responsible;
mod workflow_run_records;
mod workflow_runs;
mod workflow_scheduling;
mod workflow_turns;
mod workspace_links;

pub use agent_config::effective_agent_execution_config_with_parents;
pub use agent_config::{
    effective_agent_execution_config, effective_agent_execution_config_in_tree,
    effective_agent_execution_mode, effective_agent_extension_registration_authority,
    effective_agent_permission_level, effective_agent_user_authority,
    EffectiveAgentExecutionConfig, EffectiveAgentUserAuthority, SESSION_AGENT_MODE_CONFIG_KEY,
    SESSION_AGENT_PERMISSION_CONFIG_KEY,
};
pub use owner::{SessionStateOwner, SessionStateReader, SessionStateStore};
pub use project_id::{EmptyProjectId, ProjectId};
pub use room_environment::{
    agent_environment_actor_id, human_environment_actor_id, human_environment_actor_label,
    ActionAdmission, ActionCancellationOutcome, AppPanelLayout, AppPanelPlacement,
    CanonicalViewport, EnvironmentAction, EnvironmentActionArguments,
    EnvironmentActionCancellationReason, EnvironmentActionFailureCode,
    EnvironmentActionHistoryPage, EnvironmentActionOutcome, EnvironmentActionRequest,
    EnvironmentActionState, EnvironmentActionTerminal, EnvironmentActor, EnvironmentActorColor,
    EnvironmentActorKind, EnvironmentActorPresence, EnvironmentAppPanel, EnvironmentComponent,
    EnvironmentComponentHealth, EnvironmentComponentHealthState, EnvironmentError,
    EnvironmentEvent, EnvironmentEventKind, EnvironmentLifecycle, EnvironmentMode,
    EnvironmentPointer, EnvironmentPointerButton, EnvironmentPointerPosition, EnvironmentReplay,
    EnvironmentTab, EnvironmentTabApp, InputOwnership, InputTarget, PendingInputTakeover,
    RoomEnvironment, RoomEnvironmentSnapshot, TakeoverOutcome,
};
pub use room_environment::{
    EnvironmentActionLedger, EnvironmentElementTarget, EnvironmentTabObservation,
    EnvironmentTabRuntimeBinding, RoomEnvironmentRegistry, TabRegistry,
};
pub use room_setup::{
    RoomSetupRequest, RoomSetupState, RoomSetupStep, RoomSetupStepId, RoomSetupStepState,
};
pub use room_setup_store::RoomSetupStore;
pub use runtime_project::{
    ProjectCopyOrigin, RuntimeProject, RuntimeProjectKind, RuntimeProjectStatus,
    SessionProjectSelection,
};
pub(crate) use runtime_session::next_read_order;
pub use runtime_session::{
    DurableWorkflowHotState, MachineApprovalReceipt, MachineApprovalReceiptState,
};
pub use service::{
    classify_workflow_failure_kind, WorkflowCompletionUpdate, WorkflowDispatch,
    WorkflowHandoffValidationFailure, WorkflowHandoffValidationWarning,
    WorkflowMissingOutputFailure, WorkflowRunOutputValidationFailure, WorkflowWatchdogTickPlan,
};
pub use service::{project_name_key, unique_project_name_from_keys};
pub use service::{PromptIdAllocator, SessionService};
pub use store::SessionStore;
#[cfg(any(test, feature = "test-support"))]
pub use types::test_clock;
pub use types::WorkflowHandoffValidationPolicy;
pub use types::{
    unix_epoch_ms, AgentPromptState, AgentSubscriptionError, CollaborationLevel,
    CreateSessionRequest, HandoffChangeLine, HandoffChangeOp, HandoffKind, HandoffReason,
    HandoffTarget, MetaagentTask, MetaagentTaskStatus, PromptAttachment, PromptCancellation,
    PromptCompletion, PromptOrigin, PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
    QueuedMetaagentTask, ResponsibleForWorkflow, ResponsibleNotice, ResponsibleNoticeKind,
    RuntimeHandoff, RuntimeInteraction, RuntimeInteractionBrowserRect,
    RuntimeInteractionBrowserRegion, RuntimeInteractionBrowserVerification,
    RuntimeInteractionBrowserVerificationOutcome, RuntimeInteractionBrowserVerificationResult,
    RuntimeInteractionChoice, RuntimeInteractionChoiceStyle, RuntimeInteractionCustomChoice,
    RuntimeInteractionInputKind, RuntimeInteractionKind, RuntimeInteractionLevel,
    RuntimeInteractionSecretRequest, RuntimeInteractionSignInAction, RuntimeInteractionSubject,
    RuntimeInteractionUsernameField, RuntimeInteractionView, RuntimeProviderLogin, RuntimeSession,
    RuntimeWorktreeAssignment, SchedulerState, SessionAgentDefaults,
    SessionCollaborationAgentCounts, SessionConfigState, SessionExecutionMode, SessionInvite,
    SessionMember, SessionStatus, SkillIntent, WorkflowArtifactRef, WorkflowCanvasLayout,
    WorkflowCanvasLayoutPatch, WorkflowCanvasPoint, WorkflowCodeSourceBinding,
    WorkflowCodeSourceOrigin, WorkflowCompletionSnapshot, WorkflowConsole, WorkflowConsoleEntry,
    WorkflowDefinition, WorkflowEdgeDefinition, WorkflowEdgeEndpointSide,
    WorkflowEndpointDefinition, WorkflowFailureCause, WorkflowFailureEvent, WorkflowFailureKind,
    WorkflowFailurePolicy, WorkflowFailurePolicyMode, WorkflowHandoffPayload,
    WorkflowIntermediateOutput, WorkflowMessage, WorkflowNodeDefinition, WorkflowNodeRun,
    WorkflowNodeRunProvider, WorkflowNodeRunStatus, WorkflowNodeThinkingTrace, WorkflowNodeWait,
    WorkflowNodeWaitingReason, WorkflowOrigin, WorkflowOriginReason, WorkflowOriginSurface,
    WorkflowOutputPayload, WorkflowPromptQueueDefinition, WorkflowPublicationDefinition,
    WorkflowPublicationInvocationEnvelope, WorkflowQueuedPrompt, WorkflowQueuedPromptSource,
    WorkflowQueuedPromptStatus, WorkflowRegistrySource, WorkflowResponsible, WorkflowRun,
    WorkflowRunOutcome, WorkflowRunOutputSubmission, WorkflowRunStatus,
    WorkflowRuntimeToolCallEvent, WorkflowScheduleDefinition, WorkflowScheduleOverlapPolicy,
    WorkflowScheduleTrigger, WorkflowSchemaDefinition, WorkflowTurnEnvelope,
    WorkflowTurnOutputSubmissions, WorkflowTurnRuntimeState, WorkflowTurnSubmissionKind,
    WorkflowWaitingOn, WorkflowWatchdogDefinition, WorkflowWatchdogPolicy, WorkspaceLinkAttachment,
    WorkspaceLinkDefinition, WorktreeIsolationMode, DEFAULT_LOCAL_USER_ID,
    DEFAULT_WORKFLOW_CODE_MAX_AGENTS, DEFAULT_WORKFLOW_CODE_MAX_CONCURRENT,
    DEFAULT_WORKFLOW_CODE_MAX_EDGES, DEFAULT_WORKFLOW_CODE_MAX_ENDPOINTS,
    DEFAULT_WORKFLOW_CODE_MAX_GENERATED_PROMPT_BYTES, DEFAULT_WORKFLOW_CODE_MAX_NODES,
    DEFAULT_WORKFLOW_CODE_MAX_QUEUES, DEFAULT_WORKFLOW_CODE_MAX_SCHEMA_BYTES,
    DEFAULT_WORKFLOW_CODE_MAX_WATCHDOGS, DEFAULT_WORKFLOW_CODE_SCRIPT_MEMORY_BYTES,
    DEFAULT_WORKFLOW_CODE_SCRIPT_TIMEOUT_MS, DEFAULT_WORKFLOW_RUN_MAX_TURNS_SAFETY_LIMIT,
    DEFAULT_WORKFLOW_SCHEDULE_MAX_RUNS, DEFAULT_WORKFLOW_WATCHDOG_MAX_WAKEUPS,
    OUTCOME_DETAIL_CHARS,
};
pub use types::{
    DurablePromptDeliveryPhase, DurablePromptPrivateState, PendingGoal, QueuedNotification,
};
pub use workflow_definition::{WorkflowCodeSourceDescriptor, WorkflowCodeStructureReplacement};
pub use workflow_graph::{
    DEFAULT_WORKFLOW_ENDPOINT_MAX_INSTANCES, MAX_WORKFLOW_ENDPOINT_INSTANCES,
};
pub use workflow_instances::{
    WorkflowEndpointRuntimeInstance, WorkflowEndpointRuntimeInstanceStatus,
};
pub use workflow_proof_checks::{
    evaluate_node_proof_checks, evaluate_node_proof_checks_with_commands,
    format_command_proof_output, format_command_proof_output_with_scrubber,
    remote_proof_checks_unsupported_message, resolve_confined_workspace_dir,
    validate_workflow_proof_checks, WorkflowNodeProofCheckState, WorkflowProofCheck,
    WorkflowProofCheckKind, WorkflowProofCheckOutcome, WorkflowProofCommandResult,
    WorkflowProofCommandRunner, WorkflowProofEvaluation, WorkflowProofFieldSelector,
    WorkflowProofNumberComparison, WorkflowProofRunContext, WorkflowProofRunValue,
    DEFAULT_WORKFLOW_PROOF_COMMAND_TIMEOUT_MS, MAX_WORKFLOW_PROOF_CHECKS_PER_NODE,
    MAX_WORKFLOW_PROOF_COMMAND_ARGS, MAX_WORKFLOW_PROOF_COMMAND_ARG_BYTES,
    MAX_WORKFLOW_PROOF_COMMAND_OUTPUT_BYTES, MAX_WORKFLOW_PROOF_COMMAND_TIMEOUT_MS,
    MAX_WORKFLOW_PROOF_COMMAND_TOTAL_BYTES, MAX_WORKFLOW_PROOF_FILE_BYTES,
    MAX_WORKFLOW_PROOF_PATH_BYTES, MAX_WORKFLOW_PROOF_REFERENCED_FILES,
    MAX_WORKFLOW_PROOF_STALLED_ROUNDS, MIN_WORKFLOW_PROOF_COMMAND_TIMEOUT_MS,
};
pub use workflow_publication::{
    WorkflowEventDeliveryReceipt, WorkflowPublicationRuntimeMaterialization,
    WorkflowPublicationSnapshot, WorkflowPublicationSourceSessionSnapshot,
    WORKFLOW_PUBLICATION_KIND_EVENT_BASED, WORKFLOW_PUBLICATION_KIND_INGRESS,
    WORKFLOW_PUBLICATION_KIND_SCHEDULE_ONLY, WORKFLOW_PUBLICATION_WORKSPACE_ROOT,
};
pub use workflow_scheduling::{WorkflowQueuedPromptInput, WorkflowScheduleReconfiguration};
pub use workspace_links::normalize_workspace_link_repo_root;

pub fn is_false(value: &bool) -> bool {
    !*value
}

pub fn is_zero(value: &usize) -> bool {
    *value == 0
}
pub use agent_trigger_http_options::{
    AgentHttpMethod, AgentHttpOptions, AgentHttpOptionsRequest, AgentHttpParser, AgentHttpResponse,
    AgentHttpResponseMode,
};
#[cfg(any(test, feature = "test-support"))]
pub use agent_triggers::ADDRESS_IS_NEW;
pub use agent_triggers::{
    AgentSchedule, AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerDispatch,
    AgentTriggerNotificationSource, AgentTriggerOutcome, AgentTriggerRepeat, AgentTriggerSource,
    ReplacedListener, TriggerDelivery, TriggerDeliveryState, TriggerInputKind, VisitorAccess,
};

pub use service::{PreparedWorkflowQueueRun, WorkflowQueueRun};
