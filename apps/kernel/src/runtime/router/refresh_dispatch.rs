use std::{future::Future, pin::Pin, sync::Arc};

use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::cloud_relay_executor::execute_cloud_relay_request;
use crate::runtime::command::{command_caller_user_id, KernelCommand, KernelCommandPriority};
use crate::runtime::history_executor::{
    authorize_history_request, execute_history_request, execute_prompt_input_request,
};
use crate::runtime::kernel_lifecycle_executor::execute_kernel_lifecycle_request;
use crate::runtime::pairing_invite_executor::execute_pairing_request;
use crate::runtime::prompt_settings_executor::execute_prompt_settings_request;
use crate::runtime::provider_process_control::execute_provider_process_request;
use crate::runtime::relay_config_control::execute_relay_config_request;
use crate::runtime::remote_machine_registry::execute_remote_machine_registry_request;
use crate::runtime::session_collaboration_executor::execute_session_collaboration_request;
use crate::runtime::slice_command_executor::execute_slice_request;
use crate::runtime::user_config_executor::execute_user_config_request;

use super::{priority_dispatch::boxed_handler, CommandRouter};

impl CommandRouter {
    pub(super) fn dispatch_refresh_tracked(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
    ) -> Pin<Box<dyn Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + '_>> {
        // Select before polling: an async match retains every handler's stack
        // temporaries while polling its selected child. The normal dispatcher
        // can then overflow an ordinary thread even when its future is boxed.
        match request {
            request @ (LocalDaemonRequest::ConfigureRelay(_)
            | LocalDaemonRequest::SetMachineName(_)) => boxed_handler(|| async move {
                execute_relay_config_request(
                    &self.runtime_state,
                    Arc::clone(&self.relay_state),
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::CloudRelayStatus(_)
            | LocalDaemonRequest::StartCloudRelayLogin(_)
            | LocalDaemonRequest::PollCloudRelayLogin(_)
            | LocalDaemonRequest::ApproveCloudRelayLogin(_)
            | LocalDaemonRequest::ListCloudRelayLoginApprovals(_)
            | LocalDaemonRequest::LogoutCloudRelay(_)
            | LocalDaemonRequest::ConnectCloudRelay(_)
            | LocalDaemonRequest::IssueCloudRelayClientToken(_)
            | LocalDaemonRequest::ResolveKernelClientConnection(_)) => {
                boxed_handler(|| async move {
                    execute_cloud_relay_request(
                        &self.runtime_state,
                        &self.config_projection,
                        &self.provider_catalog_projection,
                        &self.remote_relay_inventory_projection,
                        Arc::clone(&self.relay_state),
                        &command,
                        request,
                    )
                    .await
                })
            }
            request @ (LocalDaemonRequest::GetUserConfig(_)
            | LocalDaemonRequest::GetUserConfigSchema(_)
            | LocalDaemonRequest::SetUserConfigValue(_)
            | LocalDaemonRequest::SetWorkspaceLiveSyncMode(_)
            | LocalDaemonRequest::UnsetUserConfigValue(_)
            | LocalDaemonRequest::OwnerVault(_)
            | LocalDaemonRequest::SetProjectEnvironmentSecret(_)
            | LocalDaemonRequest::SetCredentialSecret(_)
            | LocalDaemonRequest::DeleteCredentialSecret(_)
            | LocalDaemonRequest::SetProviderAccountCredential(_)
            | LocalDaemonRequest::GetCredentialVaultStatus(_)
            | LocalDaemonRequest::LockCredentialVault(_)
            | LocalDaemonRequest::UnlockCredentialVault(_)
            | LocalDaemonRequest::CreateCredentialVault(_)
            | LocalDaemonRequest::SealCredentialVaultKey(_)
            | LocalDaemonRequest::SetCredentialVaultUnlockAtStart(_)
            | LocalDaemonRequest::ManageCredentialVault(_)) => boxed_handler(|| async move {
                execute_user_config_request(
                    &self.config_projection,
                    &self.runtime_state,
                    &command,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ListPromptSettings(_)
            | LocalDaemonRequest::GetPromptSetting(_)
            | LocalDaemonRequest::UpdatePromptSetting(_)
            | LocalDaemonRequest::PreviewPromptSetting(_)
            | LocalDaemonRequest::ResetPromptSetting(_)
            | LocalDaemonRequest::ResetAllPromptSettings(_)) => {
                boxed_handler(
                    || async move { execute_prompt_settings_request(&command, request).await },
                )
            }
            request @ (LocalDaemonRequest::ListSlices(_)
            | LocalDaemonRequest::CreateSlice(_)
            | LocalDaemonRequest::GetSlice(_)
            | LocalDaemonRequest::StartSlice(_)
            | LocalDaemonRequest::StopSlice(_)
            | LocalDaemonRequest::DeleteSlice(_)
            | LocalDaemonRequest::ImportSliceProviderAuth(_)
            | LocalDaemonRequest::RemoveSliceProviderAuth(_)
            | LocalDaemonRequest::StartSliceProviderLogin(_)
            | LocalDaemonRequest::GetSliceDisplayEndpoint(_)
            | LocalDaemonRequest::GetSliceLogs(_)
            | LocalDaemonRequest::ListSliceAudit(_)
            | LocalDaemonRequest::SaveSliceState(_)
            | LocalDaemonRequest::GetSliceStateStatus(_)
            | LocalDaemonRequest::ResetSliceState(_)
            | LocalDaemonRequest::CreateSliceBackup(_)
            | LocalDaemonRequest::RestoreSliceBackup(_)) => boxed_handler(|| async move {
                execute_slice_request(
                    &self.runtime_state,
                    &self.config_projection,
                    Some(Arc::clone(&self.relay_state)),
                    &command.caller,
                    self.managed_kernel_registration.as_ref(),
                    request,
                )
                .await
            }),
            request @ LocalDaemonRequest::DeleteKernel(_) => boxed_handler(|| async move {
                execute_kernel_lifecycle_request(
                    &self.config_projection,
                    &self.runtime_state,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ApproveRemoteMachine(_)
            | LocalDaemonRequest::ForgetRemoteMachine(_)) => boxed_handler(|| async move {
                execute_remote_machine_registry_request(
                    &self.runtime_state,
                    &self.app,
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    &self.remote_relay_inventory_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ListSessionMembers(_)
            | LocalDaemonRequest::CreateSessionInvite(_)
            | LocalDaemonRequest::JoinSessionInvite(_)
            | LocalDaemonRequest::RevokeSessionInvite(_)
            | LocalDaemonRequest::CreateWorkspaceLink(_)
            | LocalDaemonRequest::ListWorkspaceLinks(_)
            | LocalDaemonRequest::ShowWorkspaceLink(_)
            | LocalDaemonRequest::AttachWorkspaceLink(_)
            | LocalDaemonRequest::DetachWorkspaceLink(_)
            | LocalDaemonRequest::GetWorkspaceLiveSyncStatus(_)) => boxed_handler(|| async move {
                execute_session_collaboration_request(
                    &self.runtime_state,
                    &self.config_projection,
                    &command,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::RelayIssuerStatus(_)
            | LocalDaemonRequest::ConfigureRelayIssuer(_)
            | LocalDaemonRequest::IssueRelayClientToken(_)) => boxed_handler(|| async move {
                crate::runtime::relay_issuer::execute_relay_issuer_request(
                    &self.config_projection.snapshot(),
                    &command.caller,
                    request,
                )
            }),
            request @ (LocalDaemonRequest::CreatePairingInvite(_)
            | LocalDaemonRequest::JoinPairingInvite(_)
            | LocalDaemonRequest::CreateTerminalPairingLink(_)
            | LocalDaemonRequest::JoinTerminalPairingLink(_)
            | LocalDaemonRequest::ListTerminals(_)
            | LocalDaemonRequest::ListPairedClients(_)
            | LocalDaemonRequest::RecordPairedClient(_)
            | LocalDaemonRequest::RevokePairedClient(_)) => boxed_handler(|| async move {
                let approved_by = self.runtime_state.assistant_approval_origin(&command);
                execute_pairing_request(
                    &self.runtime_state,
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    approved_by,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::GetSessionUsage(_)
            | LocalDaemonRequest::GetSessionHistoryOutline(_)
            | LocalDaemonRequest::GetSessionHistoryBlobContent(_)
            | LocalDaemonRequest::GetSessionHistoryBlobContents(_)
            | LocalDaemonRequest::PeekAgentTranscript(_)
            | LocalDaemonRequest::ReadAgentTranscriptEntry(_)
            | LocalDaemonRequest::QueryRecall(_)
            | LocalDaemonRequest::SearchRecall(_)
            | LocalDaemonRequest::SemanticSearchRecall(_)) => boxed_handler(|| async move {
                let request = authorize_history_request(
                    &self.runtime_state,
                    &command_caller_user_id(&command),
                    request,
                )
                .await?;
                execute_history_request(
                    self.history_store.clone(),
                    self.operational_history_store.clone(),
                    &self.runtime_state,
                    &self.config_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::GetPromptInputHistory(_)
            | LocalDaemonRequest::RecordPromptInputHistory(_)) => boxed_handler(|| async move {
                execute_prompt_input_request(
                    self.operational_history_store.clone(),
                    &self.runtime_state,
                    &command_caller_user_id(&command),
                    request,
                )
                .await
            }),
            LocalDaemonRequest::PumpTerminalOutput(request) => {
                boxed_handler(
                    || async move { self.terminal_output_executor.execute(request).await },
                )
            }
            request @ LocalDaemonRequest::TeardownProviderProcesses(_) => {
                boxed_handler(|| async move {
                    let caller_user_id = crate::runtime::command::command_caller_user_id(&command);
                    execute_provider_process_request(
                        &self.runtime_state,
                        &self.session_projection,
                        &self.agent_runtime_projection,
                        &self.provider_process_projection,
                        &self.provider_run_projection,
                        &caller_user_id,
                        request,
                    )
                    .await
                })
            }
            request => match command.priority {
                KernelCommandPriority::Interactive => {
                    Box::pin(self.dispatch_interactive(command, request))
                }
                KernelCommandPriority::Normal | KernelCommandPriority::Background => {
                    self.dispatch_normal_or_background(command, request)
                }
            },
        }
    }
}
