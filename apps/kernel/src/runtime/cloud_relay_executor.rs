use std::sync::Arc;

use tokio::sync::RwLock;

use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::cloud_relay_connection_executor::{
    execute_cloud_relay_status_request, execute_connect_cloud_relay_request,
    execute_issue_cloud_relay_client_token_request,
    execute_resolve_kernel_client_connection_request,
};
use crate::runtime::cloud_relay_login_executor::{
    execute_logout_cloud_relay_request, execute_poll_cloud_relay_login_request,
    execute_start_cloud_relay_login_request,
};
use crate::runtime::projection::{
    DaemonConfigProjectionStore, ProviderCatalogProjectionStore,
    RemoteRelayInventoryProjectionStore,
};
use crate::runtime::state::KernelRuntimeState;
use crate::transport::relay_client::RelayClientState;

pub(crate) async fn execute_cloud_relay_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    relay_state: Arc<RwLock<RelayClientState>>,
    command: &crate::runtime::command::KernelCommand,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::CloudRelayStatus(_) => {
            execute_cloud_relay_status_request(config_projection).await
        }
        LocalDaemonRequest::StartCloudRelayLogin(request) => {
            execute_start_cloud_relay_login_request(config_projection, request).await
        }
        LocalDaemonRequest::PollCloudRelayLogin(request) => {
            execute_poll_cloud_relay_login_request(runtime_state, config_projection, request).await
        }
        LocalDaemonRequest::ApproveCloudRelayLogin(request) => {
            let owner = crate::runtime::command::command_caller_user_id(command);
            let approved_by = runtime_state.assistant_approval_origin(command);
            runtime_state
                .approve_cloud_relay_login(&owner, &request.user_code, approved_by)
                .await
        }
        LocalDaemonRequest::ListCloudRelayLoginApprovals(_) => {
            let owner = crate::runtime::command::command_caller_user_id(command);
            runtime_state.list_cloud_relay_login_approvals(&owner)
        }
        LocalDaemonRequest::LogoutCloudRelay(request) => {
            execute_logout_cloud_relay_request(runtime_state, config_projection, request).await
        }
        LocalDaemonRequest::ConnectCloudRelay(request) => {
            execute_connect_cloud_relay_request(
                runtime_state,
                config_projection,
                provider_catalog_projection,
                relay_state,
                request,
            )
            .await
        }
        LocalDaemonRequest::IssueCloudRelayClientToken(request) => {
            execute_issue_cloud_relay_client_token_request(
                runtime_state,
                config_projection,
                request,
            )
            .await
        }
        LocalDaemonRequest::ResolveKernelClientConnection(request) => {
            execute_resolve_kernel_client_connection_request(
                runtime_state,
                config_projection,
                remote_relay_inventory_projection,
                request,
            )
            .await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "unsupported cloud relay request".to_string(),
        }),
    }
}
