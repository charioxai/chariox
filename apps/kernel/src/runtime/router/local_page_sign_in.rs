// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1128: a device whose only screen is the kernel's own local page (a phone) signs in to Cloud
//! from that page. While no account is linked there is no owner who could approve, so the page may
//! start the device sign-in and ask for its result, and nothing else.

use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::LocalDaemonRequest;
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::self_host_terminal_grants;

impl CommandRouter {
    /// `true` when this is the local page's sign-in and no account is linked. `false` leaves the
    /// request to the Cloud owner rule. A sign-in the page may not do is refused here.
    pub(super) fn admits_local_page_sign_in(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<bool, DaemonError> {
        let api_url = match request {
            LocalDaemonRequest::StartCloudRelayLogin(start) => &start.api_url,
            LocalDaemonRequest::PollCloudRelayLogin(poll) => &poll.api_url,
            _ => return Ok(false),
        };
        if command.source != KernelCommandSource::RelayClient
            || !self.is_open_local_page(&command.caller)
        {
            return Ok(false);
        }
        let config = self.config_projection.snapshot();
        if self_host_terminal_grants::required(&config) {
            return Err(refused(
                "this kernel uses a private relay; remove it before you sign in".into(),
            ));
        }
        // A kernel that was removed in Cloud keeps its account, so only that owner links it again.
        let removed_in_cloud = config
            .cloud_relay
            .as_ref()
            .is_some_and(|profile| profile.kernel_unlinked);
        if !removed_in_cloud && !self.allows_local_owner_unlinked_cloud_request(request) {
            return Err(refused(
                "this kernel is already linked to an account; sign out first to use another one"
                    .into(),
            ));
        }
        let Some(origin) = config.cloud_sign_in_origin else {
            return Err(refused(
                "no Cloud address is set on this kernel; set CHARIOX_CLOUD_API_URL and restart it"
                    .into(),
            ));
        };
        if api_url.trim_end_matches('/') != origin {
            return Err(refused(format!("this kernel signs in only at {origin}")));
        }
        Ok(!removed_in_cloud)
    }

    /// The identity a local page gets with its key, while a page with that key is connected.
    fn is_open_local_page(&self, caller: &KernelCaller) -> bool {
        caller.caller_kind == KernelCallerKind::RemoteClient
            && caller.public_key_thumbprint.as_deref().is_some_and(|key| {
                caller.client_id.as_deref() == Some(format!("local-ui:{key}").as_str())
                    && self.local_ui_terminal_is_open(key)
            })
    }
}

fn refused(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "sign in from the local page",
        message,
    }
}
