use std::any::Any;
use std::sync::Arc;

/// Narrow port from `runtime::state` to the upper `CommandRouter` for job gateway access and
/// cross-kernel origin grants.
pub trait JobRouterPort: Send + Sync {
    fn kernel_gateway(&self) -> &Arc<crate::runtime::kernel_gateway::KernelGateway>;

    fn origin_grant(
        &self,
        origin: crate::runtime::kernel_gateway::Origin,
        kernel: &str,
    ) -> Arc<dyn crate::room_exec::gateway_placement::GrantedSend>;

    fn as_any(&self) -> &dyn Any;
}
