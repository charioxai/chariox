// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Single-place authorization gate for all slice requests.
//!
//! Every slice request must verify the caller before resolving `slice_ref`, reserving an
//! operation, or reading/mutating slice state so a non-owner caller learns nothing about
//! the owner's slices — not even whether a named slice exists.
use crate::error::DaemonError;
use crate::local::{KernelConnectionClass, LocalDaemonRequest};
use crate::runtime::command::{KernelCallerKind, KernelCommand, KernelCommandSource};

use super::CommandRouter;

/// Every kernel-level slice request handled by `execute_slice_request`.
pub(crate) fn is_slice_request(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::ListSlices(_)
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
            | LocalDaemonRequest::RestoreSliceBackup(_)
    )
}

fn slice_access_denied() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "slice.authorize",
        message: "Only the owner of this machine or their own agents can access slices."
            .to_string(),
    }
}

fn is_agent_caller(command: &KernelCommand) -> bool {
    command.caller.caller_kind == KernelCallerKind::Metaagent
        || command.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
        || command.caller.metaagent_id.is_some()
}

impl CommandRouter {
    /// Checks caller authority for all slice requests before any slice resolution or side effect.
    pub(crate) fn authorize_slice_request(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        match request {
            LocalDaemonRequest::GetRoomEnvironmentSlice(_)
            | LocalDaemonRequest::BindRoomEnvironmentSlice(_) => {
                if command.caller.connection_class == Some(KernelConnectionClass::Unauthenticated) {
                    return Err(slice_access_denied());
                }
                if is_agent_caller(command) {
                    return if self.is_owner_agent_for_slices(command) {
                        Ok(())
                    } else {
                        Err(slice_access_denied())
                    };
                }
                // Room-scoped non-agent callers are checked by `authorize_session_membership`
                // (invited Room collaborators may read `GetRoomEnvironmentSlice` for shared
                // Room display) and `room_environment_placement` (`BindRoomEnvironmentSlice`
                // returns `OwnershipAccessDenied` for non-owners before binding).
                match command.caller.caller_kind {
                    KernelCallerKind::LocalClient => Ok(()),
                    KernelCallerKind::RemoteClient => {
                        let config = self.config_projection.snapshot();
                        if let Some(profile) =
                            crate::runtime::cloud_relay_control::active_cloud_profile(&config)
                        {
                            if command.caller.realm_id.as_deref() != Some(profile.realm_id.as_str())
                            {
                                return Err(slice_access_denied());
                            }
                        }
                        Ok(())
                    }
                    KernelCallerKind::Metaagent => unreachable!("handled above"),
                    KernelCallerKind::RemoteKernel | KernelCallerKind::HostedService => {
                        Err(slice_access_denied())
                    }
                }
            }
            LocalDaemonRequest::GetSliceDisplayEndpoint(display)
                if display.session_id.is_some() =>
            {
                if matches!(
                    command.caller.connection_class,
                    Some(
                        KernelConnectionClass::Unauthenticated
                            | KernelConnectionClass::KernelAgent
                            | KernelConnectionClass::ExternalAgent
                    )
                ) || is_agent_caller(command)
                {
                    return Err(slice_access_denied());
                }
                // Room display opens (`session_id` present) are admitted by `admit_room_display`
                // (caller kind, key-bound relay identity, attachment ownership, and the Room's
                // own bound slice) before resolving any slice.
                Ok(())
            }
            _ if is_slice_request(request) => {
                if self.caller_may_access_slices(command) {
                    Ok(())
                } else {
                    Err(slice_access_denied())
                }
            }
            _ => Ok(()),
        }
    }

    fn caller_may_access_slices(&self, command: &KernelCommand) -> bool {
        if command.caller.connection_class == Some(KernelConnectionClass::Unauthenticated) {
            return false;
        }
        if is_agent_caller(command) {
            return self.is_owner_agent_for_slices(command);
        }
        match command.caller.caller_kind {
            KernelCallerKind::LocalClient => {
                if !matches!(
                    command.source,
                    KernelCommandSource::LocalCli
                        | KernelCommandSource::LocalIpc
                        | KernelCommandSource::DaemonBackground
                ) {
                    return false;
                }
                command
                    .caller
                    .user_id
                    .as_deref()
                    .is_none_or(|user| self.runtime_state.acts_for_kernel_owner(user))
            }
            KernelCallerKind::RemoteClient => self.relay_caller_acts_for_owner(&command.caller),
            KernelCallerKind::Metaagent => unreachable!("handled above"),
            KernelCallerKind::RemoteKernel | KernelCallerKind::HostedService => false,
        }
    }

    fn is_owner_agent_for_slices(&self, command: &KernelCommand) -> bool {
        if let Some(reach_id) = command.reach_caller_id() {
            let Some(reach) = self.runtime_state.reach_for_id(&reach_id) else {
                return false;
            };
            return self
                .runtime_state
                .acts_for_kernel_owner(&reach.owner_user_id)
                && match &command.caller.background_work {
                    Some(_) => !self
                        .runtime_state
                        .is_background_work_for_a_guest(&command.caller),
                    None => !self.runtime_state.agent_sends_for_a_guest(&reach.agent_id),
                };
        }
        if command.caller.caller_id.starts_with("sudo:") {
            let Ok(turn) = self
                .runtime_state
                .sudo_window_bound(&command.caller.caller_id)
            else {
                return false;
            };
            return self
                .runtime_state
                .acts_for_kernel_owner(&turn.owner_user_id)
                && !self.runtime_state.agent_sends_for_a_guest(&turn.agent_id);
        }
        if command.caller.caller_id.starts_with("job-cli:") {
            // Owner-scoped local jobs receive `reach:job:<exec_id>`; raw `job-cli:` callers are
            // placed or non-owner jobs confined to their own Room.
            return false;
        }
        if let Some(agent_id) = command.caller.metaagent_id.as_deref() {
            if let Some(user_id) = command.caller.user_id.as_deref() {
                if !self.runtime_state.acts_for_kernel_owner(user_id) {
                    return false;
                }
            }
            return self.runtime_state.is_live_owner_agent_for_slices(agent_id);
        }
        false
    }
}
