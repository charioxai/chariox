// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::session::{unix_epoch_ms, RuntimeSession};
use serde::{Deserialize, Serialize};

mod agent_liveness;
mod agent_runtime_projection;
mod config_projection;
mod daemon_health_model;
pub mod machine_list_renewal;
mod provider_projection;
mod queued_prompt_controls;
mod remote_relay_inventory_projection;
mod room_workflow_inventory;
mod session_active_run_projection;
mod session_snapshot_projection;
pub use room_workflow_inventory::*;
mod session_state_projection;
#[cfg(test)]
mod test_support;
mod transport_health;

#[cfg(any(test, feature = "test-support"))]
pub use agent_liveness::ChildAgent;
pub use agent_liveness::{
    agent_state_label, annotate_cards, annotate_waits, annotate_worker_waits,
    apply_runtime_activity_to_agent, apply_runtime_activity_to_agents, has_listed_child_wait,
    parents_with_running_child_waits, silent_agents, stop_ends, AwaitedWorker, SourceLabels,
    YieldedSources, STALLED_AFTER_MS,
};
pub use agent_liveness::{
    AgentLiveness, AgentStopTarget, AgentStopTargetKind, AgentWaitEvent, AgentWaitKind,
    AgentWaitingOn, SilentAgentHealth,
};
pub use agent_runtime_projection::{AgentRuntimeProjection, AgentRuntimeProjectionStore};
pub use config_projection::{
    is_the_kernel_owners_login, same_cloud_enrollment, DaemonConfigProjectionStore,
};
pub use daemon_health_model::{
    ActorQueueSnapshot, AgentRuntimeProjectionHealthSnapshot, DaemonHealthProjection,
    ProjectionInvariantHealthSnapshot, ProjectionInvariantMismatch, ProviderCatalogHealthSnapshot,
    ProviderRunActorHealthSnapshot, ProviderRunAgentBindingConflict, ProviderRunHealthSnapshot,
    ProviderRunIdentityIssue, ProviderRunSessionPointerIssue, ProviderRunTerminalDiagnosticIssue,
    RemoteExecutionHealthSnapshot, RemoteExtensionSyncHealthSnapshot,
    SessionProjectionHealthSnapshot, SliceLifecycleHealthSnapshot,
    WorkspaceCoordinationHealthSnapshot, WorkspaceLiveSyncHealthSnapshot,
    WorkspaceLiveSyncManagedModeHealthSnapshot, WorktreeClaimSnapshot,
};
pub use provider_projection::{
    FailureKept, ProviderCatalogProjectionStore, ProviderProcessProjectionStore,
    ProviderRunProjectionStore,
};
pub use queued_prompt_controls::queued_prompt_controls_projection;
pub use queued_prompt_controls::AgentQueuedPromptControlProjection;
#[cfg(any(test, feature = "test-support"))]
pub use queued_prompt_controls::QUEUED_PROMPT_STEER_EXTERNAL_REASON;
pub use remote_relay_inventory_projection::{
    confirms_kernel_unlink, LivePassVerdict, RemoteInventoryWatch,
    RemoteRelayInventoryProjectionStore,
};
pub use session_active_run_projection::projected_active_provider_run_id;
pub use session_snapshot_projection::{
    agent_activity_for_session_projection, annotate_deadline_ends,
    clear_focus_on_stopped_deadline_agents, floor_unattached_provider_waits,
    SESSION_SNAPSHOT_PROJECTION_VERSION,
};
pub use session_snapshot_projection::{
    AgentActiveTurnProjection, AgentPromptRuntimeStatus, AgentRuntimeActivity, AgentRuntimeStatus,
    AgentTurnRuntimePhase, SessionSnapshotProjection,
};
pub use session_state_projection::SessionStateProjectionStore;
pub use transport_health::{TransportHealthSnapshot, TransportHealthStore};

pub fn publish_session_runtime_projection(
    session_projection: &SessionStateProjectionStore,
    agent_runtime_projection: &AgentRuntimeProjectionStore,
    session: &RuntimeSession,
) -> bool {
    // The agent projection takes what the Room projection agreed to, not a late copy's turns.
    session_projection.update_then(session.clone(), |agreed| {
        agent_runtime_projection.update_session(agreed)
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionMetadata {
    pub projection_version: u64,
    pub last_event_id: u64,
    pub generated_at_ms: u64,
}

impl ProjectionMetadata {
    pub fn new(projection_version: u64, last_event_id: u64) -> Self {
        Self {
            projection_version,
            last_event_id,
            generated_at_ms: unix_epoch_ms(),
        }
    }
}
