// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::RwLock;

use crate::app::DaemonApp;
use crate::history::OperationalHistoryStore;
use crate::history::SessionHistoryStore;
use crate::provider::ProviderRunOperationLanes;
use crate::runtime::agent_actor::AgentRuntime;
use crate::runtime::capability_executor::{CapabilityExecutorHealthStore, CapabilityRuntimeStore};
use crate::runtime::credential_enrollment_control::CredentialEnrollmentControl;
use crate::runtime::projection::{
    AgentRuntimeProjectionStore, DaemonConfigProjectionStore, ProviderCatalogProjectionStore,
    ProviderProcessProjectionStore, ProviderRunProjectionStore,
    RemoteRelayInventoryProjectionStore, SessionStateProjectionStore, TransportHealthStore,
};
use crate::runtime::provider_launch_executor::ProviderLaunchPendingTracker;
use crate::runtime::room_list_projection::RoomListSessionSummaryProjectionStore;
use crate::runtime::session_actor::{FocusedAgentProjection, SessionRuntime};
use crate::runtime::state::KernelRuntimeState;
use crate::runtime::terminal_output_executor::TerminalOutputExecutor;
use crate::runtime::workflow_actor::WorkflowRuntime;
use crate::runtime::workspace_coordinator::WorkspaceCoordinator;
use crate::terminal::TerminalStreamHealthStore;
use crate::transport::relay_client::RelayClientState;

mod account_kernels;
pub(crate) mod agent_turn_bridge;
mod caller_identity_bridge;
mod card_action;
mod cloud_account_tool;
mod cloud_relay_bridge;
mod composition;
mod dispatch;
pub(crate) mod event_connection_lifecycle;
mod kernel_access;
pub(crate) use kernel_access::is_human_frontend_request;
mod local_page_sign_in;
pub(crate) mod local_ui_state;
mod managed_context_bridge;
mod pane_feed;
mod person_contacts;
pub(crate) mod person_doc;
mod session_view;
pub(crate) use managed_context_bridge::{
    RelayManagedContextArmRequest, RelayManagedContextChunkRequest,
};
mod app_event_routes;
mod app_pre_lane;
mod created_peer_release;
mod inbox_tool;
mod meta_runtime_command;
mod peer_agent_spawn;
mod peer_workflow_start;
mod pre_lane_dispatch;
mod pre_lane_request;
pub(crate) mod priority_dispatch;
mod refresh_dispatch;
mod relay_collaborator_gate;
mod relay_peer_bridge;
mod room_exec_place;
mod runtime_tool_bridge;
mod service_parity;
mod skills_v2_dispatch;
mod slice_authorization;
mod slice_relay_token_bridge;
#[cfg(test)]
pub(in crate::runtime) use slice_relay_token_bridge::ManagedSliceRelayIdentity;
pub(crate) use slice_relay_token_bridge::ManagedSliceRelayTokenInstallRequest;
mod archived_rooms;
mod kernel_request_paging;
mod provider_discovery;
mod provider_updates;
mod status_projection_bridge;
mod transport_bridge;
mod voice_conversation;
mod voice_slices;

pub(crate) const INTERACTIVE_COMMAND_QUEUE_LIMIT: usize = 128;

#[derive(Clone)]
pub struct CommandRouter {
    /// Keeps the host App calls reach the kernel through alive as long as this router.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    _routing_host: Arc<crate::runtime::app_event_routing_broker::RoutingHost>,
    _native_interaction_bridge: Option<Arc<dyn crate::provider::ProviderNativeInteractionBridge>>,
    app: Arc<Mutex<DaemonApp>>,
    kernel_started_at_ms: u64,
    runtime_state: KernelRuntimeState,
    /// Tools each lean provider run has loaded through `chariox.tools.find`.
    lean_loads: crate::transport::mcp_server::LeanLoads,
    agent_runtime: AgentRuntime,
    session_runtime: SessionRuntime,
    workflow_runtime: WorkflowRuntime,
    aegs_management_http_client: crate::runtime::event_catalog_control::AegsManagementHttpClient,
    event_connection_lanes: event_connection_lifecycle::EventConnectionOperationLanes,
    ready_refresh_cursor: event_connection_lifecycle::ReadyRefreshCursor,
    provider_runtime_lanes: ProviderRunOperationLanes,
    focus_projection: FocusedAgentProjection,
    session_projection: SessionStateProjectionStore,
    room_list_session_summaries: RoomListSessionSummaryProjectionStore,
    agent_runtime_projection: AgentRuntimeProjectionStore,
    history_store: SessionHistoryStore,
    operational_history_store: OperationalHistoryStore,
    provider_catalog_projection: ProviderCatalogProjectionStore,
    kernel_resource_changes: crate::transport::kernel_resource_feed::KernelResourceChanges,
    provider_run_projection: ProviderRunProjectionStore,
    provider_process_projection: ProviderProcessProjectionStore,
    credential_enrollment_control: CredentialEnrollmentControl,
    account_approvals: crate::runtime::account_join::AccountApprovals,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    managed_context_transfers: crate::managed_context::transfer::ManagedContextTransferStore,
    managed_context_outbound:
        crate::managed_context::outbound_service::ManagedContextOutboundOperationStore,
    managed_kernel_registration:
        Option<crate::managed_bootstrap::ConfirmedManagedKernelRegistration>,
    #[allow(dead_code)]
    active_turns: crate::app::ActiveTurnStore,
    config_projection: DaemonConfigProjectionStore,
    remote_relay_inventory_projection: RemoteRelayInventoryProjectionStore,
    relay_state: Arc<RwLock<RelayClientState>>,
    capability_health: CapabilityExecutorHealthStore,
    capability_runtime: CapabilityRuntimeStore,
    transport_health: TransportHealthStore,
    terminal_health: TerminalStreamHealthStore,
    terminal_output_executor: TerminalOutputExecutor,
    workspace_coordinator: WorkspaceCoordinator,
    provider_launch_pending: ProviderLaunchPendingTracker,
    kernel_gateway: Arc<crate::runtime::kernel_gateway::KernelGateway>,
    request_metrics: crate::runtime::request_metrics::RequestMetrics,
    daemon_health_cache: crate::runtime::daemon_health_projection::DaemonHealthCache,
    provider_updates: Arc<crate::provider_updates::ProviderUpdates>,
    local_ui_terminals: Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
}

impl crate::runtime::state::JobRouterPort for CommandRouter {
    fn kernel_gateway(&self) -> &Arc<crate::runtime::kernel_gateway::KernelGateway> {
        CommandRouter::kernel_gateway(self)
    }

    fn origin_grant(
        &self,
        origin: crate::runtime::kernel_gateway::Origin,
        kernel: &str,
    ) -> Arc<dyn crate::room_exec::gateway_placement::GrantedSend> {
        Arc::new(crate::room_exec::origin_grant::OriginGrant::new(
            self.clone(),
            origin,
            kernel,
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
impl CommandRouter {
    pub(crate) async fn send_now_order_for_test(
        &self,
        agent_id: &str,
    ) -> tokio::sync::mpsc::UnboundedReceiver<String> {
        self.agent_runtime.send_now_order_for_test(agent_id).await
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    mod accepted_outside_agent;
    mod agent_deadline_owner;
    mod agent_parent_owner;
    mod agent_utility_owner;
    mod app_notification_access;
    mod attachment_detach_owner;
    mod history_trace_owner;
    mod local_ui_state;
    mod metaagent_task_owner;
    mod native_interaction_owner;
    mod native_provider_server;
    mod person_assets;
    mod person_contacts;
    mod person_doc;
    mod prompt_input_history_owner;
    mod prompt_settings_owner;
    mod provider_run_read_owner;
    mod provider_run_selection_owner;
    mod recall_owner;
    mod restart_kernel_owner;
    mod room_control_owner;
    mod room_environment_control_owner;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use tokio::sync::Mutex;
    use tokio::time::{timeout, Duration};

    use crate::agent::CreateAgentRequest;
    use crate::attachment::ClientCapabilityLevel;
    use crate::local::{
        AckMetaagentEventsRequest, AcknowledgeAgentOutputSeenRequest, AddWorkflowEdgeRequest,
        AddWorkflowNodeRequest, AliasSessionRequest, ApplyWorkflowDesignOpRequest,
        AttachToSessionRequest, AttachWorkspaceLinkRequest, CancelActivePromptRequest,
        CancelQueuedPromptRequest, CompletePromptRequest, CreateWorkflowEndpointRequest,
        CreateWorkflowRequest, CreateWorkspaceLinkRequest, CycleAgentFocusRequest,
        DeleteKernelRequest, DeleteSessionRequest, DestroyAgentRequest, DetachFromSessionRequest,
        EndSessionRequest, FocusAgentRequest, GetDaemonHealthRequest, GetMetaagentTurnBlobRequest,
        GetMetaagentTurnOverviewRequest, GetProviderAuthStatusRequest, GetProviderCatalogRequest,
        GetProviderCommandCatalogsRequest, GetProviderRunRequest, GetSessionStateRequest,
        GetWorkspaceLiveSyncStatusRequest, InvokeWorkflowEndpointRequest, LaunchProviderRunRequest,
        ListAgentsRequest, ListMetaagentEventsRequest, ListProviderProcessesRequest,
        ListSessionsRequest, ListWorkflowRunsRequest, ListWorkflowWatchdogsRequest,
        ListWorkflowsRequest, LocalDaemonRequest, LocalDaemonResponse, PollRuntimeNoticesRequest,
        PumpTerminalOutputRequest, ReadMetaagentEventRequest, RelayStatusRequest,
        RemoveWorkflowEdgeRequest, ResizeTerminalRequest, ResolveSessionRequest,
        ResolveWorkflowRequest, SearchMetaagentCommandsRequest, SpawnAgentRequest,
        SteerQueuedPromptRequest, SubmitPromptRequest, TeardownProviderProcessesRequest,
        UpdateSessionConfigRequest, WorkflowDesignEdge, WorkflowDesignEndpoint, WorkflowDesignNode,
        WorkflowDesignNodePatch, WorkflowDesignOp,
    };
    use crate::provider::{
        LaunchProviderRequest, OpenCodeProviderCatalog, OpenCodeProviderInfo,
        ProviderClientInterface, RuntimeProviderRun,
    };
    use crate::runtime::command::{
        KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource,
    };
    use crate::runtime::projection::SESSION_SNAPSHOT_PROJECTION_VERSION;
    use crate::runtime::router::CommandRouter;
    use crate::session::{
        CreateSessionRequest, PromptOrigin, PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
        RuntimeInteractionKind, RuntimeInteractionLevel, SessionStatus, DEFAULT_LOCAL_USER_ID,
    };
    use crate::{DaemonApp, DaemonConfig, DaemonError};

    fn spawn_test_agent(
        app: &mut DaemonApp,
        session_id: &str,
        alias: &str,
        provider: &str,
    ) -> crate::agent::AgentInstance {
        crate::app::KernelSessionService::new(app)
            .spawn_agent(CreateAgentRequest::new(session_id, provider).with_alias(alias))
            .expect("agent should spawn")
    }

    fn launch_test_provider(
        app: &mut DaemonApp,
        session_id: &str,
        agent_id: &str,
        adapter_key: &str,
        provider: &str,
        model: &str,
    ) -> RuntimeProviderRun {
        let provider_run = app
            .launch_provider(
                LaunchProviderRequest::new(session_id, adapter_key, provider, "default", model)
                    .with_agent_id(agent_id),
            )
            .expect("provider run should launch");
        app.update_provider_run_projection(provider_run.clone());
        if app.config().room_agent_tools {
            crate::test_support::admit_room_test_turn(app, session_id, agent_id);
            return app
                .providers()
                .get_run_for_agent(session_id, agent_id)
                .unwrap();
        }
        provider_run
    }

    fn remote_command_for_request(
        request: &LocalDaemonRequest,
        user_id: Option<&str>,
    ) -> KernelCommand {
        KernelCommand::from_local_request_with_caller(
            "remote-command",
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_id: "client-remote".to_string(),
                caller_kind: KernelCallerKind::RemoteClient,
                user_id: user_id.map(str::to_string),
                client_id: Some("client-remote".to_string()),
                machine_id: None,
                realm_id: Some("realm-1".to_string()),
                public_key_thumbprint: Some("thumbprint-remote".to_string()),
                metaagent_id: None,
                connection_class: None,
                background_work: None,
            },
            None,
            None,
            request,
        )
    }

    fn focus_test_agent(app: &mut DaemonApp, session_id: &str, agent_id: &str) {
        crate::app::KernelSessionService::new(app)
            .focus_agent(session_id, agent_id)
            .expect("focus should succeed");
    }

    mod agent_messaging;
    mod agent_trigger_schedule_options;
    mod agent_triggers;
    mod app_bindings;
    mod app_capability_grants;
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    mod app_open;
    #[cfg(unix)]
    mod app_sign_in;
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    mod app_tools;
    mod assistant_authority;
    mod assistants;
    mod browser_import;
    mod credential_enrollment;
    mod cross_room_lifecycle;
    mod delete_conversation_purge;
    mod interactive_command_admission;
    mod kernel_browser;
    #[cfg(unix)]
    mod large_user_app_views;
    mod lease_worker_authority;
    mod m16_runtime_extension_registration;
    mod m23_metaagent_runtime_tools;
    mod normal_stack;
    #[cfg(unix)]
    mod opencode_console_login;
    #[cfg(unix)]
    mod provider_account_links;
    #[cfg(unix)]
    mod provider_antigravity_login;
    #[cfg(unix)]
    mod provider_device_login;
    #[cfg(unix)]
    mod provider_login_copy;
    #[cfg(unix)]
    mod provider_login_vault_entry;
    mod provider_projection;
    #[cfg(unix)]
    mod provider_setup_token;
    mod provider_steer_receipts;
    mod relay_leased_prompt_steer;
    mod relay_subscription_attachment;
    mod remote_agent_message_origin;
    mod remote_authorization;
    mod remote_workspace_live_sync_authorization;
    mod stale_turn_ids;
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    mod user_app_views;
    // Kernel resource telemetry reads /proc; other platforms report it as unsupported.
    mod agent_workflow;
    mod app_sound;
    // Device services are Linux services; other platforms answer every area as absent.
    mod archived_rooms;
    mod call_agent;
    mod calls;
    #[cfg(target_os = "linux")]
    mod device;
    mod dictation;
    mod kernel_request_rooms_paging;
    mod messages;
    mod outside_events;
    #[cfg(unix)]
    mod owner_jobs;
    mod peer_rooms;
    #[cfg(target_os = "linux")]
    mod resource_telemetry;
    mod room_environment_placement;
    #[cfg(unix)]
    mod room_terminal;
    mod runtime_persistence;
    mod service_parity;
    mod session_actor_projection;
    mod session_lifecycle_projection;
    mod session_read_projection;
    mod slice_authorization;
    mod slice_hosted_placement;
    mod stack_budget;
    mod status_projection;
    mod terminal_output_projection;
    mod terminal_tools;
    mod vault_guest_consent;
    mod voice;
    mod voice_conversation;
    mod voice_slices;
    mod workflow_revision;

    fn attach_request(session_id: &str, client_id: &str) -> LocalDaemonRequest {
        LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: session_id.to_string(),
            client_id: client_id.to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        })
    }

    fn focus_request(session_id: &str, agent_id: &str) -> LocalDaemonRequest {
        LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
        })
    }

    /// Asserts that a read the test started while holding the app lock finishes anyway. A
    /// session state read builds its answer on a blocking worker (it reads the durable store and
    /// the process table), so it gets a bound, not a single scheduler turn.
    async fn assert_finishes_without_app_lock<T>(task: &tokio::task::JoinHandle<T>, why: &str) {
        let finished = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !task.is_finished() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(finished.is_ok(), "{why}");
    }

    fn assert_ownership_denied(error: DaemonError, user_id: &str, owner_user_id: &str) {
        assert!(
            matches!(
                error,
                DaemonError::OwnershipAccessDenied {
                    user_id: ref denied_user,
                    owner_user_id: ref denied_owner,
                    ..
                } if denied_user == user_id && denied_owner == owner_user_id
            ),
            "unexpected error: {error:?}"
        );
    }
}
