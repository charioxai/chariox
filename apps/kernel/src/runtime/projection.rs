// SPDX-License-Identifier: AGPL-3.0-only
use crate::session::{unix_epoch_ms, RuntimeSession};
use serde::{Deserialize, Serialize};

mod agent_liveness;
mod agent_runtime_projection;
mod config_projection;
mod daemon_health_model;
pub(crate) mod machine_list_renewal;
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

#[cfg(test)]
pub(crate) use agent_liveness::ChildAgent;
pub(crate) use agent_liveness::{
    agent_state_label, annotate_cards, annotate_waits, annotate_worker_waits,
    apply_runtime_activity_to_agent, apply_runtime_activity_to_agents, silent_agents, stop_ends,
    AwaitedWorker, SourceLabels, YieldedSources, STALLED_AFTER_MS,
};
pub use agent_liveness::{
    AgentLiveness, AgentStopTarget, AgentStopTargetKind, AgentWaitEvent, AgentWaitKind,
    AgentWaitingOn, SilentAgentHealth,
};
pub(crate) use agent_runtime_projection::{AgentRuntimeProjection, AgentRuntimeProjectionStore};
pub(crate) use config_projection::{same_cloud_enrollment, DaemonConfigProjectionStore};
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
pub(crate) use provider_projection::{
    FailureKept, ProviderCatalogProjectionStore, ProviderProcessProjectionStore,
    ProviderRunProjectionStore,
};
pub(crate) use queued_prompt_controls::queued_prompt_controls_projection;
pub use queued_prompt_controls::AgentQueuedPromptControlProjection;
#[cfg(test)]
pub(crate) use queued_prompt_controls::QUEUED_PROMPT_STEER_EXTERNAL_REASON;
pub(crate) use remote_relay_inventory_projection::{
    LivePassVerdict, RemoteInventoryWatch, RemoteRelayInventoryProjectionStore,
};
pub(crate) use session_active_run_projection::projected_active_provider_run_id;
pub(crate) use session_snapshot_projection::{
    agent_activity_for_session_projection, annotate_deadline_ends,
    clear_focus_on_stopped_deadline_agents, floor_unattached_provider_waits,
    SESSION_SNAPSHOT_PROJECTION_VERSION,
};
pub use session_snapshot_projection::{
    AgentActiveTurnProjection, AgentPromptRuntimeStatus, AgentRuntimeActivity, AgentRuntimeStatus,
    AgentTurnRuntimePhase, SessionSnapshotProjection,
};
pub(crate) use session_state_projection::SessionStateProjectionStore;
pub(crate) use transport_health::{TransportHealthSnapshot, TransportHealthStore};

pub(crate) fn publish_session_runtime_projection(
    session_projection: &SessionStateProjectionStore,
    agent_runtime_projection: &AgentRuntimeProjectionStore,
    session: &RuntimeSession,
) -> bool {
    agent_runtime_projection.update_session(session);
    session_projection.update(session.clone())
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
