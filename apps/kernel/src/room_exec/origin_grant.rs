//! Top-shell `OriginGrant` implementation of `GrantedSend` backed by `CommandRouter`.

use crate::local::LocalDaemonRequest;
use crate::room_exec::gateway_placement::{GrantedSend, SendFuture};
use crate::runtime::kernel_gateway::GatewayError;

/// The requester's own gateway grant on this kernel (the owning agent's reach, or the
/// owner's person grant): the same check and the same forwarding as an external agent's
/// request, with no grant of its own.
pub(crate) struct OriginGrant {
    router: crate::runtime::router::CommandRouter,
    origin: crate::runtime::kernel_gateway::Origin,
    kernel: String,
}

impl OriginGrant {
    pub(crate) fn new(
        router: crate::runtime::router::CommandRouter,
        origin: crate::runtime::kernel_gateway::Origin,
        kernel: &str,
    ) -> Self {
        Self {
            router,
            origin,
            kernel: kernel.to_owned(),
        }
    }
}

impl GrantedSend for OriginGrant {
    fn send<'a>(&'a self, command_id: String, request: &'a LocalDaemonRequest) -> SendFuture<'a> {
        Box::pin(async move {
            self.router
                .runtime_state()
                .authorize_gateway_request(&self.origin.grant_id, request)
                .map_err(|refusal| GatewayError::Remote {
                    name: self.kernel.clone(),
                    code: "not_allowed".into(),
                    message: refusal.to_string(),
                    retryable: false,
                })?;
            crate::runtime::kernel_gateway::forward_audited(
                &self.router,
                &self.origin,
                &self.origin,
                &command_id,
                &self.kernel,
                request,
            )
            .await
        })
    }
}
