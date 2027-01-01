// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-10 / MP-11: a Room collaborator reaches this kernel through the relay to work in
//! that Room. A request without a session scope acts on the kernel itself (its Vault, files,
//! machines, pairings, relay and config, its owner's browser), so a relay client that does not
//! act for this kernel's owner may send only what a Room client needs to open and use the Room.
use crate::error::DaemonError;
use crate::local::LocalDaemonRequest;
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::session_membership::scope::{request_session_scope, room_client_request};

use super::CommandRouter;

impl CommandRouter {
    pub(crate) fn authorize_relay_collaborator_request(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if command.source != KernelCommandSource::RelayClient
            || command.caller.caller_kind != KernelCallerKind::RemoteClient
            || request_session_scope(request).is_some()
            || room_client_request(request)
        {
            return Ok(());
        }
        if self.relay_caller_acts_for_owner(&command.caller) {
            return Ok(());
        }
        let owner_user_id = crate::runtime::self_host_terminal_grants::owner_user_id(
            &self.config_projection.snapshot(),
        );
        // A client tries every kernel it is linked to and stops at this answer.
        if matches!(
            request,
            LocalDaemonRequest::PersonContacts(_)
                | LocalDaemonRequest::SyncPersonDoc(_)
                | LocalDaemonRequest::ReadPersonAsset(_)
                | LocalDaemonRequest::WritePersonAsset(_)
                | LocalDaemonRequest::ReadLocalUiState(_)
                | LocalDaemonRequest::SaveLocalUiState(_)
        ) {
            return Err(super::person_doc::not_owner());
        }
        Err(DaemonError::OwnershipAccessDenied {
            user_id: command.caller.user_id.clone().unwrap_or_default(),
            owner_user_id,
            resource: "this kernel".into(),
            operation: "use this kernel outside a room",
        })
    }

    /// Whether a relay client acts for this kernel's owner rather than as a Room collaborator.
    pub(crate) fn relay_caller_acts_for_owner(&self, caller: &KernelCaller) -> bool {
        let config = self.config_projection.snapshot();
        crate::runtime::cloud_relay_authorization::relay_caller_acts_for_owner(&config, caller)
    }

    /// Record the newest valid IANA time zone when sent by the owner's own terminal
    /// (never a guest/collaborator, never an agent or external grant).
    pub(crate) fn maybe_record_owner_time_zone(
        &self,
        command: &KernelCommand,
        raw_time_zone: Option<&str>,
    ) {
        let Some(raw) = raw_time_zone else {
            return;
        };
        if command.external_grant_id().is_some()
            || command.is_from_an_agent()
            || !command.is_terminal_caller()
        {
            return;
        }
        let is_owner_terminal = match command.caller.caller_kind {
            KernelCallerKind::LocalClient => {
                matches!(
                    command.source,
                    KernelCommandSource::LocalCli | KernelCommandSource::LocalIpc
                ) && command
                    .caller
                    .user_id
                    .as_deref()
                    .is_none_or(|user| self.runtime_state.acts_for_kernel_owner(user))
            }
            KernelCallerKind::RemoteClient => {
                command.source == KernelCommandSource::RelayClient
                    && self.relay_caller_acts_for_owner(&command.caller)
            }
            KernelCallerKind::Metaagent
            | KernelCallerKind::RemoteKernel
            | KernelCallerKind::HostedService => false,
        };
        if is_owner_terminal {
            self.runtime_state.owned.record_owner_time_zone(raw);
        }
    }
}
