// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Which agents may sign this kernel in to Cloud or out of it, or let another machine or account
//! join the owner's. `authorize_kernel_cloud_request` has checked the account before.
use super::*;
use crate::local::{AccountJoinRequest, LocalDaemonRequest};
use crate::runtime::command::KernelCommand;

pub fn changes_cloud_sign_in(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::StartCloudRelayLogin(_)
            | LocalDaemonRequest::PollCloudRelayLogin(_)
            | LocalDaemonRequest::ApproveCloudRelayLogin(_)
            | LocalDaemonRequest::ConnectCloudRelay(_)
            | LocalDaemonRequest::LogoutCloudRelay(_)
            // Its answer is the command that adds a machine to the owner's account.
            | LocalDaemonRequest::IssueOwnMachineEnrollment(_)
            | LocalDaemonRequest::AccountJoin(
                AccountJoinRequest::Approve { .. } | AccountJoinRequest::Join { .. }
            )
    )
}

impl KernelRuntimeState {
    pub fn ensure_cloud_sign_in_change_allowed(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !changes_cloud_sign_in(request) || !command.is_from_an_agent() {
            return Ok(());
        }
        self.require_owners_consent(command)
            .map_err(cloud_sign_in_refusal)
    }
}

pub fn cloud_sign_in_refusal(message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: "cloud_account_owner_only".into(),
        message,
    }
}
