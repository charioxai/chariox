use std::collections::BTreeMap;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use crate::app::provider_output::{
    pump_active_prompt_outputs, ProviderOutputPump, ProviderOutputPumpRequest,
};
use crate::attachment::ClientCapabilityLevel;
use crate::local::test_support::LocalRouterTestHarness;
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest, ProviderClientInterface,
    ProviderPromptChunk, ProviderPromptSignalBatch, ProviderRunTokenUsage, RuntimeProviderRun,
};
use crate::session::{
    CreateSessionRequest, PromptSubmissionOutcome, SessionProjectSelection, WorkflowHandoffPayload,
    WorkflowHandoffValidationPolicy, WorkflowNodeRunStatus, WorkflowRunStatus,
    WorkflowTurnRuntimeState,
};
use crate::terminal::TerminalOutputKind;
use crate::{DaemonApp, DaemonConfig, DaemonError};
use chariox_relay::protocol::{
    RelayKernelPresence, RelayMachinePresence, RelayProviderAccountSummary,
};
use sha2::{Digest, Sha256};

use super::{
    AckWorkflowTurnRequest, AddWorkflowEdgeRequest, AddWorkflowNodeRequest, AgentSubstituteAction,
    AliasAgentRequest, AliasSessionRequest, AliasWorkflowEndpointRequest, AliasWorkflowRequest,
    AppendNativeProviderOutputBatchItem, AppendNativeProviderOutputBatchRequest,
    AppendNativeProviderOutputRequest, ApplyWorkflowDesignOpRequest, ArchiveProjectRequest,
    AttachToSessionRequest, AttachWorkspaceLinkRequest, CancelActivePromptRequest,
    CancelRoomEnvironmentActionRequest, CancelWorkflowRunRequest,
    CaptureScreenshotCapabilityRequest, CommandTarget, CommitWorkspaceChangesRequest,
    CompletePromptRequest, CreateSessionInviteRequest, CreateTerminalPairingLinkRequest,
    CreateWorkflowEndpointRequest, CreateWorkflowRequest, CreateWorkspaceLinkRequest,
    CreateWorkspaceWorktreeRequest, CycleAgentFocusRequest, DeleteProjectRequest,
    DeleteSessionRequest, DeleteWorkspaceWorktreeRequest, DestroyAgentRequest,
    DetachFromSessionRequest, DetachWorkspaceLinkRequest, EditFileCapabilityRequest,
    EndSessionRequest, ExportDebugBundleRequest, FocusAgentRequest, GetDaemonHealthRequest,
    GetRoomEnvironmentEventsRequest, GetRoomEnvironmentStateRequest, GetRoomListSnapshotRequest,
    GetSessionStateRequest, GetWorkflowRunRequest, GetWorkspaceFileContentRequest,
    GetWorkspaceGitOverviewRequest, GetWorkspaceLiveSyncStatusRequest, InspectGitCapabilityRequest,
    InvokeWorkflowEndpointRequest, JoinSessionInviteRequest, JoinTerminalPairingLinkRequest,
    KernelClientConnection, LaunchProviderRunRequest, LaunchProviderRunsRequest, ListAgentsRequest,
    ListProjectsRequest, ListQueuedWorkflowPromptsRequest, ListRemoteMachineKernelsRequest,
    ListRemoteMachinesRequest, ListRoomEnvironmentActionHistoryRequest, ListSessionMembersRequest,
    ListSessionsRequest, ListWorkflowRunsRequest, ListWorkflowsRequest, ListWorkspaceFilesRequest,
    ListWorkspaceLinksRequest, LocalDaemonRequest, LocalDaemonResponse,
    MaterializeWorkflowPublicationRequest, MoveAgentToLocalRequest,
    NativeProviderInteractionResolution, PauseWorkflowRunRequest, PollRuntimeNoticesRequest,
    QueryRecallRequest, ReadDirectoryTreeCapabilityRequest, ReadFileCapabilityRequest,
    ReadRoomEnvironmentClipboardRequest, ReleaseRoomEnvironmentInputRequest,
    RemoteMachineTrustStatus, RemoveWorkflowEdgeRequest, RemoveWorkflowNodeRequest,
    RenameProjectRequest, RequestNativeProviderTurnInteractionRequest,
    RequestRoomEnvironmentInputTakeoverRequest, ResolveKernelClientConnectionRequest,
    ResolveSessionRequest, ResolveWorkflowRequest, RespondToInteractionRequest,
    RestoreProjectRequest, ResumeWorkflowRunRequest, RetryRoomEnvironmentRequest,
    RevokeSessionInviteRequest, RoomEnvironmentBrowserHistoryAction,
    RoomEnvironmentBrowserTabAction, RoomEnvironmentClipboardText, RoomEnvironmentHumanAction,
    RoomEnvironmentHumanBrowserAction, RoomEnvironmentKeyboardInput, RoomEnvironmentPointerButton,
    RoomEnvironmentPointerPositionRequest, RoomEnvironmentViewportRequest, RunCommandOperation,
    RunCommandRequest, RunCommandResult, SemanticRecallMatch, SemanticSearchRecallRequest,
    SendTerminalInputRequest, SetUserConfigValueRequest, SetWorkflowNodeCanCompleteRunRequest,
    SetWorkflowNodeWaitForAllInputsRequest, SetWorkspaceLiveSyncModeRequest,
    ShowWorkspaceLinkRequest, SpawnAgentRequest, SpawnAgentsRequest, SpawnAgentsRequestItem,
    StartRoomEnvironmentRequest, StopRoomEnvironmentRequest, StoreTransferredFileCapabilityRequest,
    SubmitPromptRequest, SubmitPromptsRequest, SubmitPromptsRequestItem,
    SubmitRoomEnvironmentActionRequest, SubmitRoomEnvironmentBrowserActionRequest, TerminalType,
    UpdateAgentConfigRequest, UpdateAgentProfileRequest, UpdateAgentSubstitutesRequest,
    UpdateProjectWorkspacesRequest, UpdateProviderRunSelectionRequest,
    UpdateRoomEnvironmentPointerRequest, UpdateRoomEnvironmentViewportRequest,
    UpdateSessionConfigRequest, UpdateWorkflowCanvasLayoutRequest,
    UpdateWorkflowNodeInstructionsRequest, UpdateWorkflowPromptQueueRequest, WorkflowDesignNode,
    WorkflowDesignOp, WorkflowDesignPoint, WorkflowPublicationSnapshot,
    WorkflowPublicationSourceSessionSnapshot, WorkspaceFileContent, WorkspaceRepoFileEntry,
    WorkspaceRepoFileListing, LOCAL_DAEMON_PROTOCOL_VERSION,
};

mod account_join;
mod agent_deadline_dispatch;
mod cloud_kernel_ownership;
mod first_sign_in_keeps_data;
mod leased_backing_session;
mod machine_name;
mod plain_shell_session_provider_independence;
mod prompt_complete_task;
mod protocol_shapes;
mod provider_prompt_runtime;
mod remote_inventory;
mod room_environment;
mod room_list_projection;
mod session_control;
mod session_retirement_upgrade;
mod session_state_history;
mod session_view;
mod session_worktree_paths;
mod spawn_model_check;
mod terminal_output;
mod workflow_definition_control;
mod workflow_run_control;
mod workspace_capabilities;

mod provider_login_input;
mod resource_protection;
mod usage_snapshot;

mod agent_hide;
