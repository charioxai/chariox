//! Owned-state result envelopes shared across runtime-state domains.
//!
//! These structs keep mutation methods explicit about which owned objects were removed or
//! completed, without exposing broader `KernelRuntimeOwnedState` internals.

pub struct OwnedProviderRunExit {
    pub ended_run: crate::provider::RuntimeProviderRun,
    pub already_ended: bool,
}

pub struct OwnedAgentConfigUpdate {
    pub agent: crate::agent::AgentInstance,
    pub terminated_run_ids: Vec<String>,
    pub remote_update: Option<OwnedRemoteAgentConfigUpdate>,
    /// Whether the update changed the working directory, the permission level or the execution
    /// mode the agent runs under.
    pub scope_changed: bool,
}

pub struct OwnedRemoteAgentConfigUpdate {
    pub worker_kernel_id: String,
    pub leased_agent_id: String,
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
    pub execution_mode: crate::provider::AgentExecutionMode,
    pub permission_level: crate::provider::AgentPermissionLevel,
}

pub struct OwnedAgentProfileUpdate {
    pub agent: crate::agent::AgentInstance,
    pub remote_update: Option<OwnedRemoteAgentProfileUpdate>,
}

pub struct OwnedRemoteAgentProfileUpdate {
    pub worker_kernel_id: String,
    pub execution_lease_id: String,
    pub leased_agent_id: String,
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
    pub provider: String,
    pub account_profile: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
}

pub struct OwnedPromptCompletion {
    pub completion: crate::session::PromptCompletion,
    pub released_claim: bool,
    pub dispatch: Option<NextPromptDispatch>,
}

/// What the runtime still does for the queued prompt a completion started.
pub enum NextPromptDispatch {
    /// The dispatcher submits it to its provider run.
    Submit(crate::app::KernelPromptDispatch),
    /// Starting it on the run already failed (for example a selected skill was turned
    /// off after it was queued); it settles failed with this error as its reason.
    Failed(crate::app::KernelPromptDispatch, crate::error::DaemonError),
}

pub struct OwnedPromptCancellation {
    pub cancellation: crate::session::PromptCancellation,
    pub released_claim: bool,
    pub dispatch: Option<crate::app::KernelPromptDispatch>,
    /// The queue head needs a prepared provider run, so the ending left it queued for the
    /// shared promotion that prepares that run.
    pub queue_head_deferred: bool,
}
