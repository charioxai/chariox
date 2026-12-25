// SPDX-License-Identifier: AGPL-3.0-only

//! Remote prompt dispatch coordinator wiring.

use super::remote_prompt_claim_runtime::RemotePromptAgentClaim;
use super::*;

impl KernelRuntimeState {
    pub fn relay_peer_client(
        &self,
    ) -> &Arc<dyn crate::transport::relay_ports::RelayPeerClientPort> {
        &self.owned.relay_peer_client
    }

    /// The one route of every home-to-worker request for a leased agent; see
    /// [`crate::transport::relay_ports::RelayPeerClientPort::enqueue_peer_request`].
    pub async fn enqueue_leased_worker_request(
        &self,
        config: &crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: crate::transport::relay_peer::RelayPeerRequest,
        response_timeout: std::time::Duration,
    ) -> Result<crate::transport::relay_ports::RelayPeerResponseWaiter, DaemonError> {
        self.enqueue_leased_worker_request_authorized(
            config,
            target,
            request,
            response_timeout,
            || Ok(()),
        )
        .await
    }

    pub async fn enqueue_leased_worker_request_authorized(
        &self,
        config: &crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: crate::transport::relay_peer::RelayPeerRequest,
        response_timeout: std::time::Duration,
        authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
    ) -> Result<crate::transport::relay_ports::RelayPeerResponseWaiter, DaemonError> {
        self.owned
            .relay_peer_client
            .enqueue_peer_request(
                crate::transport::relay_ports::PeerRelayRoute::ConnectedForPeerOrTemporary,
                config,
                target,
                request,
                crate::transport::relay_ports::PeerRequestTimeout::Fixed(response_timeout),
                Some(&authorize),
            )
            .await
    }

    pub async fn send_leased_worker_operation(
        &self,
        binding: &crate::agent::RemoteAgentBinding,
        request: crate::transport::relay_peer::RelayPeerRequest,
        wait_ms: u64,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        use std::time::Duration;
        let mut config = self.owned.config_projection.snapshot();
        if let (Some(url), Some(token)) = (&binding.relay_url, &binding.relay_token) {
            config.apply_remote_relay_override(url.clone(), token.clone());
        }
        let wait = Duration::from_millis(wait_ms).min(crate::room_terminal::MAX_WAIT);
        let timeout = Duration::from_millis(config.relay_request_timeout_ms)
            .max(wait + Duration::from_secs(20));
        self.enqueue_leased_worker_request_authorized(
            &config,
            chariox_relay::protocol::ClientTarget {
                daemon_id: Some(binding.worker_kernel_id.clone()),
                daemon_alias: None,
            },
            request,
            timeout,
            || self.authorize_current_external_command(),
        )
        .await?
        .wait()
        .await
    }

    pub fn spawn_remote_prompt_dispatch(&self, dispatch: crate::app::KernelRemotePromptDispatch) {
        // A stale projection drain can discover a dead lease while the initial
        // dispatch is already refreshing that same binding. Both paths submit
        // the active prompt, so serialize them per agent to prevent one browser
        // prompt from starting on two freshly-created worker agents.
        let Some(claim) = RemotePromptAgentClaim::try_acquire_or_defer_dispatch(
            Arc::clone(&self.owned.remote_prompt_recoveries),
            &dispatch,
        ) else {
            return;
        };
        let state = self.clone();
        tokio::spawn(async move {
            state
                .run_remote_prompt_dispatch_with_claim(claim, Some(dispatch))
                .await;
        });
    }
}
