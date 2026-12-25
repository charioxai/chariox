// Generated upper facade for split module `transport`.
pub use chariox_kernel_base::transport::*;

pub(crate) mod agent_turn_feed;
pub(crate) mod component_update_feed;
pub(crate) mod event_delivery_client;
pub(crate) mod home_audit_feed;
pub(crate) mod kernel_resource_feed;
pub(crate) mod mcp_server;
pub(crate) mod passkey_prompt_feed;
pub(crate) mod relay_client;

#[cfg(test)]
pub mod kernel_protocol {
    pub use chariox_kernel_base::transport::kernel_protocol::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
#[cfg(test)]
pub mod runtime_tools {
    pub use chariox_kernel_base::transport::runtime_tools::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
