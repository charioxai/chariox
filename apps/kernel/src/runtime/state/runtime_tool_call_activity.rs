//! Tracks provider MCP requests until their HTTP handlers finish. Provider turn
//! notifications can precede the completion of those handlers, so prompt
//! settlement must not mistake a still-running tool for an idle agent.

pub(crate) use chariox_kernel_base::boundary_stores::{
    RuntimeToolCallActivity, RuntimeToolCallGuard,
};
