//! Owned-state result envelopes shared across runtime-state domains.
//!
//! These structs keep mutation methods explicit about which owned objects were removed or
//! completed, without exposing broader `KernelRuntimeOwnedState` internals.

pub(in crate::runtime::state) struct OwnedProviderRunExit {
    pub(in crate::runtime::state) ended_run: crate::provider::RuntimeProviderRun,
    pub(in crate::runtime::state) already_ended: bool,
}

pub(in crate::runtime::state) struct OwnedAgentConfigUpdate {
    pub(in crate::runtime::state) agent: crate::agent::AgentInstance,
    pub(in crate::runtime::state) terminated_run_ids: Vec<String>,
    pub(in crate::runtime::state) remote_update: Option<OwnedRemoteAgentConfigUpdate>,
    /// Whether the update changed the working directory, the permission level or the execution
    /// mode the agent runs under.
    pub(in crate::runtime::state) scope_changed: bool,
}

pub(in crate::runtime::state) struct OwnedRemoteAgentConfigUpdate {
    pub(in crate::runtime::state) worker_kernel_id: String,
    pub(in crate::runtime::state) leased_agent_id: String,
    pub(in crate::runtime::state) relay_url: Option<String>,
    pub(in crate::runtime::state) relay_token: Option<String>,
    pub(in crate::runtime::state) execution_mode: crate::provider::AgentExecutionMode,
    pub(in crate::runtime::state) permission_level: crate::provider::AgentPermissionLevel,
}

pub(in crate::runtime::state) struct OwnedAgentProfileUpdate {
    pub(in crate::runtime::state) agent: crate::agent::AgentInstance,
    pub(in crate::runtime::state) terminated_run_ids: Vec<String>,
    pub(in crate::runtime::state) remote_update: Option<OwnedRemoteAgentProfileUpdate>,
}

pub(in crate::runtime::state) struct OwnedRemoteAgentProfileUpdate {
    pub(in crate::runtime::state) worker_kernel_id: String,
    pub(in crate::runtime::state) execution_lease_id: String,
    pub(in crate::runtime::state) leased_agent_id: String,
    pub(in crate::runtime::state) relay_url: Option<String>,
    pub(in crate::runtime::state) relay_token: Option<String>,
    pub(in crate::runtime::state) provider: String,
    pub(in crate::runtime::state) account_profile: String,
    pub(in crate::runtime::state) model: Option<String>,
    pub(in crate::runtime::state) effort: Option<String>,
    pub(in crate::runtime::state) service_tier: Option<String>,
}

pub(in crate::runtime::state) struct OwnedPromptCompletion {
    pub(in crate::runtime::state) completion: crate::session::PromptCompletion,
    pub(in crate::runtime::state) released_claim: bool,
    pub(in crate::runtime::state) dispatch: Option<NextPromptDispatch>,
}

/// What the runtime still does for the queued prompt a completion started.
pub(in crate::runtime::state) enum NextPromptDispatch {
    /// The dispatcher submits it to its provider run.
    Submit(crate::app::KernelPromptDispatch),
    /// Starting it on the run already failed (for example a selected skill was turned
    /// off after it was queued); it settles failed with this error as its reason.
    Failed(crate::app::KernelPromptDispatch, crate::error::DaemonError),
}

pub(in crate::runtime::state) struct OwnedPromptCancellation {
    pub(in crate::runtime::state) cancellation: crate::session::PromptCancellation,
    pub(in crate::runtime::state) released_claim: bool,
    pub(in crate::runtime::state) dispatch: Option<crate::app::KernelPromptDispatch>,
    /// The queue head needs a prepared provider run, so the ending left it queued for the
    /// shared promotion that prepares that run.
    pub(in crate::runtime::state) queue_head_deferred: bool,
}
