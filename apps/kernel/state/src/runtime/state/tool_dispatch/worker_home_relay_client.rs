use std::time::Duration;

use chariox_relay::protocol::ClientTarget;

use super::*;

impl KernelRuntimeState {
    pub async fn send_worker_home_runtime_request(
        &self,
        config: &crate::config::DaemonConfig,
        home_kernel_id: &str,
        request: RelayPeerRequest,
        response_timeout: Duration,
    ) -> Result<RelayPeerResponse, DaemonError> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let response_timeout = if matches!(&request, RelayPeerRequest::InvokeHomeExtensionTool { tool, .. } if Self::is_remote_app_view_tool(tool))
        {
            None
        } else {
            Some(response_timeout)
        };
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        let response_timeout = Some(response_timeout);
        send_worker_home_request(
            config,
            self.owned.relay_peer_client.as_ref(),
            home_kernel_id,
            request,
            response_timeout,
        )
        .await
    }
}

pub async fn send_worker_home_request(
    config: &crate::config::DaemonConfig,
    relay_peer_client: &dyn crate::transport::relay_ports::RelayPeerClientPort,
    home_kernel_id: &str,
    request: RelayPeerRequest,
    response_timeout: Option<Duration>,
) -> Result<RelayPeerResponse, DaemonError> {
    let target = ClientTarget {
        daemon_id: Some(home_kernel_id.to_string()),
        daemon_alias: None,
    };
    let timeout = match response_timeout {
        Some(duration) => crate::transport::relay_ports::PeerRequestTimeout::Fixed(duration),
        None => crate::transport::relay_ports::PeerRequestTimeout::None,
    };
    // MP-08/MP-10/MP-11: Computer uses the existing authenticated peer
    // connection. Every call still requires the typed HOME reply; no Room
    // binding or temporary socket creates desktop authority.
    if matches!(
        &request,
        RelayPeerRequest::SetLeasedComputerGrant { .. }
            | RelayPeerRequest::CheckLeasedComputerGrant { .. }
    ) {
        return relay_peer_client
            .send_peer_request(
                crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                config,
                target,
                request,
                timeout,
                None,
            )
            .await;
    }
    if let Some(owner_public_key) = managed_slice_home_owner_public_key(config, home_kernel_id)? {
        return relay_peer_client
            .send_peer_request_to_known_kernel(
                crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                config,
                target,
                &owner_public_key,
                request,
                timeout,
            )
            .await;
    }
    relay_peer_client
        .send_peer_request(
            crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
            config,
            target,
            request,
            timeout,
            None,
        )
        .await
}

pub fn managed_slice_home_owner_public_key(
    config: &crate::config::DaemonConfig,
    home_kernel_id: &str,
) -> Result<Option<String>, DaemonError> {
    let identity =
        crate::runtime::state::slice_home_pin::managed_slice_relay_identity_from_environment(
            config,
        );
    managed_slice_home_owner_public_key_for_identity(config, home_kernel_id, identity.as_ref())
}

pub fn managed_slice_home_owner_public_key_for_identity(
    config: &crate::config::DaemonConfig,
    home_kernel_id: &str,
    identity: Option<&crate::runtime::state::slice_home_pin::ManagedSliceRelayIdentity>,
) -> Result<Option<String>, DaemonError> {
    if config.managed_slice_relay_owner_public_key.is_none() {
        return Ok(None);
    }
    // Standalone managed slices carry the same provisioner-owned identity and
    // owner pin as Room slices, without a Room session binding. When both exist
    // they must agree before any peer request enters transport.
    match crate::runtime::state::provisioned_slice_home(config, identity) {
        Some(home) if home.kernel_id == home_kernel_id => Ok(Some(home.public_key)),
        _ => Err(DaemonError::LocalTransport {
            operation: "forward managed slice runtime tool",
            message: "managed slice owner identity does not match its provisioned binding"
                .to_string(),
        }),
    }
}
