pub(crate) mod authority_limit;
mod failed_requests;
mod max_context;
mod service;
mod service_store;
mod store;
pub(crate) mod tree_rev;
mod types;

pub use failed_requests::FailedRequest;
pub(crate) use failed_requests::{failed_request_notice, failed_request_reason};
pub use max_context::{
    ensure_max_context_supported, ensure_spawn_max_context, parse_max_context_tokens,
};
pub(crate) use service::new_agent_focus_target;
pub use service::AgentService;
pub(crate) use service::REMOTE_WORKER_RUN_CHANGED;
#[cfg(test)]
pub(crate) use service_store::agent_write_hook;
pub use service_store::AgentServiceStore;
pub(crate) use service_store::ProviderResumeClearOutcome;
pub use store::AgentStore;
pub(crate) use types::AccountFallback;
pub use types::{
    calculate_agent_layout, generate_agent_ref, recalculate_positions, AgentInstance,
    AgentOperatingMode, AgentRef, AgentRole, AgentState, AgentSubstituteProfile,
    CreateAgentRequest, GitWorktreePlacement, GridPosition, PendingAgentProfile,
    RemoteAgentBinding, UsageLimitStop, UsageLimitStopState,
};

mod outside_events;
