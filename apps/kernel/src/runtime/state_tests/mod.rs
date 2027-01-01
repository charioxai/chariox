// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
#[allow(unused_imports)]
pub(crate) use self::app_state_ext::DaemonAppStateExt as _;
#[allow(unused_imports)]
pub(crate) use crate::agent::AgentServiceStore;
#[allow(unused_imports)]
pub(crate) use crate::app::{
    ActiveTurnStore, AttachedProviderTranscriptCursorStore, DaemonApp,
    ExternalProviderSessionIndexStore, PromptActivityStore, PromptWorkspaceClaimStore,
    ProviderLaunchFailureRetryStore, ProviderProcessTrackingStore, WorkflowDesignEventStore,
};
#[allow(unused_imports)]
pub(crate) use crate::attachment::AttachmentServiceStore;
#[allow(unused_imports)]
pub(crate) use crate::durable_state::DurableKernelStateStore;
#[allow(unused_imports)]
pub(crate) use crate::error::DaemonError;
#[allow(unused_imports)]
pub(crate) use crate::history::{OperationalHistoryStore, SessionHistoryEntry};
#[allow(unused_imports)]
pub(crate) use crate::local::SettingsApplies;
#[allow(unused_imports)]
pub(crate) use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
#[allow(unused_imports)]
pub(crate) use crate::provider::{ProviderProcessServiceStore, ProviderRunOperationLanes};
#[allow(unused_imports)]
pub(crate) use crate::runtime::metaagent_event::MetaagentEventStore;
#[allow(unused_imports)]
pub(crate) use crate::session::{SessionStateOwner, SessionStateStore};
#[allow(unused_imports)]
pub(crate) use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
#[allow(unused_imports)]
pub(crate) use base64::Engine;
pub use chariox_kernel_state::runtime::state::*;
#[allow(unused_imports)]
pub(crate) use chariox_relay::protocol::ClientTarget;
#[allow(unused_imports)]
pub(crate) use context_handoff::PendingAgentContextHandoff;
#[allow(unused_imports)]
pub(crate) use decision_holder::DecisionHolder;
#[allow(unused_imports)]
pub(crate) use external_command_authority::ExternalCommandAuthority;
#[allow(unused_imports)]
pub(crate) use outside_events::InteractionPhase;
#[allow(unused_imports)]
pub(crate) use pending_runtime_state::*;
#[allow(unused_imports)]
pub(crate) use room_cards::AgentInteractionAnswer;
#[allow(unused_imports)]
pub(crate) use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[allow(unused_imports)]
pub(crate) use std::path::{Path, PathBuf};
#[allow(unused_imports)]
pub(crate) use std::sync::atomic::{AtomicU64, Ordering};
#[allow(unused_imports)]
pub(crate) use std::sync::Arc;
#[allow(unused_imports)]
pub(crate) use std::time::{Duration, Instant};
#[allow(unused_imports)]
pub(crate) use tokio::sync::{Mutex, Notify};
#[allow(unused_imports)]
pub(crate) use workflow_prompt_dispatches::*;
#[allow(unused_imports)]
pub(crate) use workspace_live_sync::*;
#[allow(unused_imports)]
pub(crate) use workspace_live_sync_workspace_context::*;
pub(crate) trait KernelRuntimeOwnedStateUpperTestExt {
    fn relay_state(
        &self,
    ) -> &std::sync::Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>;
    fn slice_private_relay_connectors(
        &self,
    ) -> &crate::transport::relay_client::SlicePrivateRelayConnectors;
}
impl KernelRuntimeOwnedStateUpperTestExt for KernelRuntimeOwnedState {
    fn relay_state(
        &self,
    ) -> &std::sync::Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>
    {
        &self
            .relay_peer_client
            .as_any()
            .downcast_ref::<crate::transport::relay_client::ConnectedRelays>()
            .expect("test relay_peer_client must be ConnectedRelays")
            .primary
    }
    fn slice_private_relay_connectors(
        &self,
    ) -> &crate::transport::relay_client::SlicePrivateRelayConnectors {
        &self
            .relay_peer_client
            .as_any()
            .downcast_ref::<crate::transport::relay_client::ConnectedRelays>()
            .expect("test relay_peer_client must be ConnectedRelays")
            .slice_private
    }
}
pub mod active_prompt_steering {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod agent_config_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::agent_config_runtime_state::app_bindings;
    pub use chariox_kernel_state::runtime::state::agent_config_runtime_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod agent_leased_process_home {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::{
        self as ledger, AgentWake, LeasedProcessBinding, Operation, Outcome,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::transport::relay_peer::{
        LeasedWatchedProcessAction as Action, RelayPeerRequest, RelayPeerResponse,
    };
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "route_tests.rs"]
    pub(crate) mod route_tests;
}
pub mod agent_lifecycle_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod agent_owner_cancellation;
pub mod agent_parent_runtime;
pub mod agent_process_watch {
    #[allow(unused_imports)]
    pub(crate) use super::agent_process_group::{signal_session, Leader};
    #[allow(unused_imports)]
    pub(crate) use super::agent_process_output::{room_protector, Output, OutputSnapshot, Signal};
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::{AgentWake, Operation};
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::bounded_process::BoundedChildExt as _;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::agent_process_watch::disposable;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::agent_process_watch::run;
    pub use chariox_kernel_state::runtime::state::agent_process_watch::*;
    #[allow(unused_imports)]
    pub(crate) use handover::Origin;
    #[allow(unused_imports)]
    pub(crate) use std::collections::HashMap;
    #[allow(unused_imports)]
    pub(crate) use std::os::fd::OwnedFd;
    #[allow(unused_imports)]
    pub(crate) use std::os::unix::process::ExitStatusExt;
    #[allow(unused_imports)]
    pub(crate) use std::process::{Child, Command, Stdio};
    pub mod handover {
        #[allow(unused_imports)]
        pub(crate) use super::*;
        #[allow(unused_imports)]
        pub(crate) use crate::durable_state::agent_lifecycle::Outcome;
        pub use chariox_kernel_state::runtime::state::agent_process_watch::handover::*;
        #[allow(unused_imports)]
        pub(crate) use serde::{Deserialize, Serialize};
        #[allow(unused_imports)]
        pub(crate) use std::os::fd::{AsRawFd, FromRawFd as _};
        #[cfg(feature = "test-group-state")]
        #[cfg(all(test, target_os = "linux"))]
        pub(crate) mod tests;
    }
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) mod security_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod agent_task_cancellation {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::{
        AgentTaskExecution, ExecutionState, Operation, Outcome,
    };
    pub use chariox_kernel_state::runtime::state::agent_task_cancellation::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod growth_tests;
}
pub mod agent_trigger_http {
    #[allow(unused_imports)]
    pub(crate) use super::agent_trigger_runtime_state::AgentTriggerFiring;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{AgentTriggerInvocation, LocalDaemonResponse};
    #[allow(unused_imports)]
    #[cfg(test)]
    pub(crate) use crate::session::{AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerOutcome};
    pub use chariox_kernel_state::runtime::state::agent_trigger_http::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod agent_trigger_notification;
pub mod agent_trigger_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::prompt_dispatch::TriggerSteerDelivery;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerDispatch, AgentTriggerOutcome,
        AgentTriggerRepeat,
    };
    pub use chariox_kernel_state::runtime::state::agent_trigger_runtime_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod agent_trigger_visitor_agents;
pub mod agent_trigger_visitors;
pub mod agent_wake_scheduler {
    #[allow(unused_imports)]
    pub(crate) use super::wake_driver::{Liveness, Recovery};
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::{
        AgentWake, Operation, Outcome, WakeEnd, SWEEP_MS,
    };
    pub use chariox_kernel_state::runtime::state::agent_wake_scheduler::*;
    #[allow(unused_imports)]
    pub(crate) use std::sync::atomic::AtomicBool;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod idle_pacing_tests;
}
pub mod app_inbox_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::app_wake_pump_runtime::{
        after_delivery, page_wants_rerun, Settle, DELIVERY_TIMEOUT, PAGE, START_WAIT_MS,
    };
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_active_release::ActiveReleaseError;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        AppInboxRouteSummary, AppRequestErrorCode, CreateAppInboxRouteRequest, LocalDaemonRequest,
        LocalDaemonResponse,
    };
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::app_inbox::{
        Accepted, InboxCounts, InboxError, InboxItem, InboxRoute, InboxSource, IncomingCatalog,
    };
    pub use chariox_kernel_state::runtime::state::app_inbox_runtime::*;
    #[allow(unused_imports)]
    pub(crate) use serde_json::Value;
    #[allow(unused_imports)]
    pub(crate) use std::collections::BTreeMap;
    #[allow(unused_imports)]
    #[cfg(test)]
    pub(crate) use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    #[allow(unused_imports)]
    pub(crate) use std::sync::Mutex;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod app_oauth_presentation {
    #[allow(unused_imports)]
    pub(crate) use super::runtime_vault_unlock_state::CloseInteractionOnDrop;
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        AppAccountAuthKind, AppAccountEndpoint, AppOAuthBindingStatus, GrantAppAccountRequest,
        LocalDaemonRequest, LocalDaemonResponse, UiActionAgent,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::app_oauth::{
        OAuthError, OAuthErrorCode, OAuthFlowSnapshot, OAuthFlowState, OAuthVaultFlowStore,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::ui_surface::{UiAudience, UiClient, UiTarget};
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        RuntimeInteraction, RuntimeInteractionBrowserRegion, RuntimeInteractionChoice,
        RuntimeInteractionChoiceStyle, RuntimeInteractionView,
    };
    pub use chariox_kernel_state::runtime::state::app_oauth_presentation::*;
    #[allow(unused_imports)]
    pub(crate) use std::sync::Arc;
    #[allow(unused_imports)]
    pub(crate) use std::time::Duration;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod app_set_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        AppRequestErrorCode, AppSetInstallation, AppWorkerRequest, LocalDaemonRequest,
        LocalDaemonResponse,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::KernelCommand;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod app_view_runtime;
pub mod app_wake_pump_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_wakes::{AppWakeOperation, AppWakeOutcome};
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_worker_lifecycle::StartGate;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::app_lifecycle::LifecycleError;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::app_worker::DeliveryError;
    #[allow(unused_imports)]
    pub(crate) use cadence::WakeCadence;
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::managed_state::DueWake;
    pub use chariox_kernel_state::runtime::state::app_wake_pump_runtime::*;
    #[allow(unused_imports)]
    pub(crate) use std::{
        collections::{BTreeMap, BTreeSet},
        time::Duration,
    };
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod browser_import_consent {
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::attachment::ClientCapabilityLevel;
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        BrowserImportConsentStatus, BrowserImportSelection, LocalDaemonRequest, LocalDaemonResponse,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::browser_import_admission::{ImportBinding, ImportRequestId};
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::{
        KernelCallerKind, KernelCommand, KernelCommandSource,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::{EnvironmentLifecycle, DEFAULT_LOCAL_USER_ID};
    #[allow(unused_imports)]
    pub(crate) use sha2::{Digest, Sha256};
    #[allow(unused_imports)]
    pub(crate) use std::time::Instant;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod human_consent_tests;
}
pub mod browser_region_card {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{RuntimeInteractionBrowserRegion, RuntimeInteractionView};
    #[allow(unused_imports)]
    pub(crate) use crate::transport::runtime_tools::RequestPopupBrowserRegionArgs;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::browser_region_card::room_browser;
    pub use chariox_kernel_state::runtime::state::browser_region_card::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod capability_grant_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod contact_sync;
pub mod dictation_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{DictationCommand, DictationResult};
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod disk_pressure {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::messages::forget::LeftWords;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::storage_maintenance::StorageFingerprint;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::process_resources;
    pub use chariox_kernel_state::runtime::state::disk_pressure::*;
    #[allow(unused_imports)]
    pub(crate) use std::collections::BTreeMap;
    #[allow(unused_imports)]
    pub(crate) use std::time::Instant;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod event_delivery_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::event_delivery_runtime_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod owner_mapping_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod file_watch_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::machine_files::FileWatch;
    #[allow(unused_imports)]
    pub(crate) use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
    #[allow(unused_imports)]
    pub(crate) use tokio::sync::watch;
    #[allow(unused_imports)]
    pub(crate) use tokio::time::Instant;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod jobs {
    #[allow(unused_imports)]
    pub(crate) use super::wake_driver::{Cancel, Liveness, Recovery, WakeDriver, WakeOccurrence};
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::{
        self as ledger, AgentTaskExecution, AgentWake, WakeEnd,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        JobMachineTarget, JobOutcome, JobPlacement, JobRanOn, JobResult, RunJobRequest,
    };
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::control;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::driver;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::enrolled;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::execute;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::handover;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::held;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::local;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::never_fit;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::owner;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::pending_return;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::placed;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::placed_worker;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::projection;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::query;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::record;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::refusal;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::remote;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::requests;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::stage;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::summary;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::jobs::transcript_row;
    pub use chariox_kernel_state::runtime::state::jobs::*;
    #[allow(unused_imports)]
    #[cfg(test)]
    pub(crate) use driver::completion_payload;
    #[allow(unused_imports)]
    pub(crate) use projection::effective_needs;
    #[allow(unused_imports)]
    pub(crate) use record::{public_record, save_record, CancelCause, Record};
    #[allow(unused_imports)]
    pub(crate) use requests::validate;
    #[allow(unused_imports)]
    pub(crate) use stage::{RemoteStage, StageEvent};
    #[allow(unused_imports)]
    pub(crate) use tokio::sync::watch;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod admission_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod approval_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod boot_wait_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod cleanup_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod held_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod marker_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod never_fit_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod owner_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod placement_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod refused_submission_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod return_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod stage_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod storage_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod summary_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod transcript_row_tests;
}
pub mod kernel_access {
    #[allow(unused_imports)]
    pub(crate) use super::runtime_interaction_owned_state::{
        InteractionRequest, KernelAccessAgentOrigin,
    };
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::KernelAccessTerm;
    #[allow(unused_imports)]
    pub(crate) use crate::local::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_access::{
        error,
        process::{self, ProcessIdentity},
        AccessState, DurableIdentityRecord, Grant, GrantClock, OwedEnd, PendingGrant, Refusal,
        DURABLE_IDENTITY_PREFIX, OWNER_SHELL_GRANT_PREFIX,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::RuntimeInteraction;
    #[allow(unused_imports)]
    #[cfg(test)]
    pub(crate) use crate::session::RuntimeInteractionChoice;
    pub use chariox_kernel_state::runtime::state::kernel_access::*;
    #[allow(unused_imports)]
    pub(crate) use std::time::{Duration, Instant};
    #[cfg(test)]
    pub(crate) mod test_support;
}
pub mod kernel_browser_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::local::KernelBrowserCommand;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_browser_features as features;
    #[allow(unused_imports)]
    pub(crate) use crate::transport::room_shared_display::RoomDisplayCommand;
    #[allow(unused_imports)]
    pub(crate) use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};
    pub use chariox_kernel_state::runtime::state::kernel_browser_runtime::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod document_tests;
}
pub mod kernel_enrollment {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    };
    #[allow(unused_imports)]
    pub(crate) use sha2::Digest;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod kernel_presence_notifications {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::workflow_notifications::NotificationOperation;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_presence::{KernelPresenceSeen, MAX_PENDING};
    pub use chariox_kernel_state::runtime::state::kernel_presence_notifications::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod lifecycle_sweep_flight {
    #[allow(unused_imports)]
    pub(crate) use std::sync::{Arc, Mutex};
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod local_prompt_dispatch_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::restart_recovery_runtime::is_internal_recovery_prompt_attachment;
    #[allow(unused_imports)]
    pub(crate) use super::structured_prompt_dispatch::SteerReceipt;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::local_prompt_dispatch_runtime::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod machine_acquisition {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::acquire_choices::AcquireOption;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        ControlPlaneRequest, MachineAcquisitionChoice, MachineAcquisitionEstimate,
        MachineAcquisitionRequest, MachineAcquisitionResult, MachineAllocationCapability,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::KernelCommand;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        MachineApprovalReceipt, MachineApprovalReceiptState, RuntimeInteraction,
    };
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::build_toolchain;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::choice;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::limits;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::logins;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::pending;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::request_status;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::machine_acquisition::without_asking;
    pub use chariox_kernel_state::runtime::state::machine_acquisition::*;
    #[allow(unused_imports)]
    pub(crate) use sha2::Digest;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod acquire_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod limits_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tool_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod without_asking_tests;
}
pub mod managed_activity_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::managed_activity_persistence::ManagedActivityCounts;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::managed_activity_runtime_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod working_agents_tests;
}
pub mod managed_file_activity {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod metaagent_task_runtime_state;
pub mod notes_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::kernel_browser_runtime::host_error;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{NoteAnchor, NoteCommand, NoteResult, NoteSelection, NoteWindow};
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_browser_host::KernelBrowserAdmission;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::notes::observation::BrowserNoteObservation;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod owner_alias_tests;
}
pub mod outside_events {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::outside::Mutation;
    #[allow(unused_imports)]
    pub(crate) use crate::local::*;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::outside_events::activity;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::outside_events::open_decisions;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::outside_events::question;
    pub use chariox_kernel_state::runtime::state::outside_events::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod activity_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod process_wait_tests;
}
pub mod owner_handoff_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::kernel_browser_runtime::host_error;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        HandoffOutcome, HandoffResponseAction, HandoffStatus, RespondToHandoffRequest,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::browser_controller_action::BrowserLocatorAction;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::browser_controller_snapshot::BrowserControllerStructuredSnapshot;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_browser_host::{
        KernelBrowserAdmission, KernelBrowserHost,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        bounded_display_text, HandoffChangeLine, HandoffKind, HandoffReason, HandoffTarget,
        RuntimeHandoff, RuntimeInteraction, RuntimeInteractionChoice,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::owner_handoff_runtime::browser;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::owner_handoff_runtime::claim;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::owner_handoff_runtime::contract;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::owner_handoff_runtime::lifecycle;
    #[allow(unused_imports)]
    pub(crate) use contract::*;
    #[allow(unused_imports)]
    pub(crate) use serde_json::json;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod prompt;
pub mod prompt_reload_hold;
pub mod prompt_transcript_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::provider_output_policy::output_bounds::{
        bounded_terminal_output_bytes, should_log_provider_output_truncation,
        terminal_output_delta_bytes,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::provider_output_policy::tool_history::{
        bounded_history_entry, is_unread_output_history_entry,
    };
    pub use chariox_kernel_state::runtime::state::prompt_transcript_owned_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod provider_launch_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::provider_launch_owned_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod provider_stall {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::process_resources::StillCommand;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::projection::{
        AgentPromptRuntimeStatus, AgentWaitKind, STALLED_AFTER_MS,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::{RuntimeInteraction, RuntimeSession};
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::provider_stall::actions;
    pub use chariox_kernel_state::runtime::state::provider_stall::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod provider_turn_admission {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::cpu_attribution::{CpuScope, CpuSubsystem};
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::process_resources::LaunchAdmission;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{PromptQueueItem, RuntimeSession};
    pub use chariox_kernel_state::runtime::state::provider_turn_admission::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod public_history {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::history::public_history::PublicHistoryDocument;
    #[allow(unused_imports)]
    pub(crate) use crate::history::{HistoryEvent, HistoryEventKind};
    #[allow(unused_imports)]
    pub(crate) use crate::session::SessionStatus;
    #[allow(unused_imports)]
    pub(crate) use crate::transport::runtime_tools::{HistorySearchArgs, RuntimeToolResult};
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod admission_tests;
}
pub mod relay_peer_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::app::RemoteLeaseRuntime;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
    #[allow(unused_imports)]
    pub(crate) use crate::execution_lease::{
        ExecutionLease, LeasedAgent, RemoteWorkflowTurnContext,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    #[allow(unused_imports)]
    pub(crate) use crate::skill::CharioxSkillPackage;
    #[allow(unused_imports)]
    pub(crate) use crate::transport::relay_peer::{
        LeasedPromptRejection, RelayPeerEvent, RelayPromptAttachment, RemoteGitObservation,
        RemoteGitTurnContext, RemoteMcpAvailability, RemoteMcpCheckContext,
        RemoteSkillMaterialization, RemoteSkillSyncContext, RequiredRemoteMcp,
    };
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "stopping_worker_tests.rs"]
    pub(crate) mod stopping_worker_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "unheeded_stop_tests.rs"]
    pub(crate) mod unheeded_stop_tests;
}
pub mod remote_prompt_dispatch_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::remote_prompt_claim_runtime::RemotePromptAgentClaim;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "tests.rs"]
    pub(crate) mod tests;
}
pub mod remote_prompt_lifecycle_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_refresh_binding;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::app::TURN_REPEAT_PREFIX;
    pub use chariox_kernel_state::runtime::state::remote_prompt_lifecycle_runtime::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "cancellation_tests.rs"]
    pub(crate) mod cancellation_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod remote_prompt_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::prompt_state::RemotePromptDelivery;
    pub use chariox_kernel_state::runtime::state::remote_prompt_owned_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "composer_review_tests.rs"]
    pub(crate) mod composer_review_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "home_wait_tests.rs"]
    pub(crate) mod home_wait_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "queued_skill_failure_tests.rs"]
    pub(crate) mod queued_skill_failure_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "skill_delivery_tests.rs"]
    pub(crate) mod skill_delivery_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "skill_repository_tool_tests.rs"]
    pub(crate) mod skill_repository_tool_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "typed_claude_tests.rs"]
    pub(crate) mod typed_claude_tests;
}
pub mod remote_prompt_worker_submission_runtime;
pub mod restart_recovery_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::prompt_cancellation_owned_state::PromptEnding;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::agent_lifecycle::{
        AgentTaskExecution, ExecutionState, Outcome,
    };
    pub use chariox_kernel_state::runtime::state::restart_recovery_runtime::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod room_agent_admission;
pub mod room_browser_health {
    #[allow(unused_imports)]
    pub(crate) use super::{
        browser_controller_runtime_state::ControllerGenerationObservation, KernelRuntimeState,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        EnvironmentComponent, EnvironmentComponentHealthState, EnvironmentLifecycle,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::transport::room_browser_controller::RoomBrowserControllerResult as Response;
    #[allow(unused_imports)]
    pub(crate) use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{atomic::Ordering, Arc, Mutex},
        time::Duration,
    };
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod room_shared_display {
    #[allow(unused_imports)]
    pub(crate) use super::room_display::RoomDisplayAdmission;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::KernelCaller;
    #[allow(unused_imports)]
    pub(crate) use crate::slice::{
        RoomDisplayBinding, RoomDisplayOffer, SliceDisplayEndpoint, SliceDisplayEndpointAccess,
        SliceDisplayEndpointKind,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::transport::room_shared_display::{
        RoomDisplayAudience, RoomDisplayCommand, RoomDisplayResult, RoomDisplayTarget,
        SealedRoomDisplayFrame,
    };
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::room_shared_display::timing;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::room_shared_display::worker;
    pub use chariox_kernel_state::runtime::state::room_shared_display::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod admission_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod runtime_interaction_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::runtime_interaction_owned_state::agent_lifetime;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::runtime_interaction_owned_state::card_registry;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::runtime_interaction_owned_state::kernel_wide;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::runtime_interaction_owned_state::maintenance;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::runtime_interaction_owned_state::registration;
    pub use chariox_kernel_state::runtime::state::runtime_interaction_owned_state::*;
    pub mod user_domain {
        #[allow(unused_imports)]
        pub(crate) use super::*;
        #[allow(unused_imports)]
        pub(crate) use crate::session::{RuntimeInteraction, RuntimeInteractionKind};
        #[cfg(feature = "test-group-state")]
        #[cfg(test)]
        pub(crate) mod tests;
    }
}
pub mod runtime_vault_unlock_state;
pub mod session {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::session::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod session_lifecycle_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::session_lifecycle_runtime_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod skills_catalog_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::skills_turn_authority::SkillToolOrigin;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::skill::{
        resolver::{admit_load, discovery_page},
        service::SkillCatalogService,
        storage::SkillCatalogStorage,
        v2::*,
    };
    #[allow(unused_imports)]
    pub(crate) use base64::Engine;
    #[allow(unused_imports)]
    #[cfg(test)]
    pub(crate) use chariox_kernel_base::boundary_types::capabilities_for_readiness;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod owner_gate_tests;
}
pub mod skills_installed_inventory;
pub mod slice_home_pin {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::slice_home_pin::*;
    #[allow(unused_imports)]
    pub(crate) use chariox_relay::protocol::RelayCallerIdentity;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod slice_project_source {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::managed_context::{
        development::*, package::ManagedContextDevelopmentSelection,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::project_environment::environment_error as environment_failure;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod slice_runtime_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::slice_runtime_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "attachment_identity_tests.rs"]
    pub(crate) mod attachment_identity_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "relaunch_interface_tests.rs"]
    pub(crate) mod relaunch_interface_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod sudo {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::local::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_access::error;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        PromptQueueItem, PromptStatus, PromptSubmissionOutcome, RuntimeInteraction,
        RuntimeInteractionChoice, SessionStatus,
    };
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::end_wake;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::entry;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::external;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::goal;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::lifecycle;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::limit_grant;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::login_recovery;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::operation;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::policy;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::process;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::receipts;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::scope;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::sudo::window;
    pub mod approval_attachments {
        #[allow(unused_imports)]
        pub(crate) use crate::session::PromptAttachment;
        #[cfg(feature = "test-group-state")]
        #[cfg(test)]
        pub(crate) mod tests;
    }
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod account_kernel_actor_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod agent_auth_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) mod bluetooth_pairing_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod card_action_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod card_parity_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod catalog_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod cloud_account_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) mod connectivity_guard_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod environment_secret_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod exec_place_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod forgotten_machine_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod goal_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod inbox_batch_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod kernel_restart_tests;
    pub mod leased;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod leased_owner_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod leased_route_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod limit_authority_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) mod location_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) mod open_work_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod operation_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod owner_consent_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) mod owner_rights_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod parked_task_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod privileged_run_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(crate) mod process_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod queued_agent_command_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod queued_command_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod recall_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod relaunch_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod remote_command_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod resource_register_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, unix))]
    pub(crate) mod slice_refusal_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod task_scope_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod vault_command_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod vault_generate_binding_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod vault_owner_kind_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod vault_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) mod watched_process_grant_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) mod watched_process_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) mod wifi_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod window_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod worker_cleanup_tests;
}
pub mod tool_dispatch {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_events;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_inbox_read;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_messaging;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_peek;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_process_permission;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_subscription_listing;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_wake_listing;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::capability_registry;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::computer_secret;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::connector;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::credential;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::extension_list_tool;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::extension_registration_tool;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::extension_request_tool;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::home_connector_executor;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::home_extension_authorizer;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::home_extension_execution_policy;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::home_mcp_proxy_executor;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::home_room_browser_runtime;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::home_script_executor;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::list_page;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::local_mcp_call_audit;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::messages;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::notification;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::permission_prompt;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::popup;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::recall;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::remote_capability_sync;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::remote_extension_control_plane;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::script;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::session_agent_listing;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::skills;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::slice;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::terminal;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::ui_agent;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::worker_home_credential_client;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::worker_home_extension_client;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::worker_home_room_browser_client;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::workflow_authenticated;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::workspace_live_sync_access;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::workspace_live_sync_local;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::workspace_live_sync_managed_fanout;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::workspace_live_sync_permission;
    #[allow(unused_imports)]
    pub use chariox_kernel_state::runtime::state::tool_dispatch::workspace_live_sync_remote_dispatch;
    pub use chariox_kernel_state::runtime::state::tool_dispatch::*;
    #[allow(unused_imports)]
    pub(crate) use workspace_live_sync_managed_fanout::*;
    pub mod agent_wakes {
        #[allow(unused_imports)]
        pub(crate) use super::*;
        #[allow(unused_imports)]
        pub(crate) use crate::durable_state::agent_lifecycle::{
            self as ledger, AgentTaskExecution, AgentWake,
        };
        pub use chariox_kernel_state::runtime::state::tool_dispatch::agent_wakes::*;
        #[cfg(feature = "test-group-state")]
        #[cfg(all(test, target_os = "linux"))]
        pub(crate) mod confinement_tests;
        #[cfg(feature = "test-group-state")]
        #[cfg(test)]
        pub(crate) mod security_tests;
        #[cfg(feature = "test-group-state")]
        #[cfg(all(test, target_os = "linux"))]
        pub(crate) mod sibling_worktree_tests;
    }
    pub mod app {
        #[allow(unused_imports)]
        pub(crate) use super::*;
        #[allow(unused_imports)]
        pub(crate) use crate::{
            extension::{ExtensionKind, RemoteExtensionTool},
            transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec},
        };
        #[allow(unused_imports)]
        pub use chariox_kernel_state::runtime::state::tool_dispatch::app::dev_push;
        #[allow(unused_imports)]
        pub use chariox_kernel_state::runtime::state::tool_dispatch::app::invocation;
        #[allow(unused_imports)]
        pub(crate) use std::collections::BTreeSet;
        pub mod view_agent {
            #[allow(unused_imports)]
            pub(crate) use super::*;
            #[allow(unused_imports)]
            pub(crate) use crate::durable_state::app_agent_rules::AgentSwitch;
            #[allow(unused_imports)]
            pub(crate) use crate::local::AppViewChannelError as ViewError;
            #[allow(unused_imports)]
            pub(crate) use crate::runtime::{
                app_agent_decision::{AppFacts, Decision},
                app_view_authority::{self, AppViewAuthority},
                app_views::AppViewBinding,
            };
            #[allow(unused_imports)]
            pub(crate) use crate::session::RuntimeInteraction;
            #[allow(unused_imports)]
            pub(crate) use chariox_app_package::v2::{self as declared_actions, group_of};
            #[allow(unused_imports)]
            pub use chariox_kernel_state::runtime::state::tool_dispatch::app::view_agent::backend;
            #[allow(unused_imports)]
            pub use chariox_kernel_state::runtime::state::tool_dispatch::app::view_agent::confirmation;
            #[allow(unused_imports)]
            pub use chariox_kernel_state::runtime::state::tool_dispatch::app::view_agent::gate;
            #[allow(unused_imports)]
            pub use chariox_kernel_state::runtime::state::tool_dispatch::app::view_agent::remote;
            #[allow(unused_imports)]
            pub use chariox_kernel_state::runtime::state::tool_dispatch::app::view_agent::remote_assistant;
            pub use chariox_kernel_state::runtime::state::tool_dispatch::app::view_agent::*;
            #[allow(unused_imports)]
            pub(crate) use serde::Deserialize;
            #[allow(unused_imports)]
            pub(crate) use serde_json::{json, Value};
            #[cfg(feature = "test-group-state")]
            #[cfg(test)]
            pub(crate) mod tests;
        }
    }
    pub mod meta {
        #[allow(unused_imports)]
        pub(crate) use self::session_tools::{metaagent_plan_payload, metaagent_task_payload};
        #[allow(unused_imports)]
        pub(crate) use self::trace::suggest_metaagent_event_kinds;
        #[allow(unused_imports)]
        pub(crate) use super::*;
        #[allow(unused_imports)]
        pub(crate) use crate::transport::runtime_tools::{
            MetaAckEventArgs, MetaCommandListArgs, MetaCommandSearchArgs, MetaCompleteTaskArgs,
            MetaGuideListArgs, MetaGuideSearchArgs, MetaListEventsArgs, MetaMarkBlockedArgs,
            MetaPollTraceArgs, MetaReadEventArgs, MetaReadGuideArgs, MetaReadPlanArgs,
            MetaReadTaskArgs, MetaSessionOverviewArgs, MetaSubscribeEventsArgs,
            MetaSubscribeTraceArgs, MetaTurnBlobArgs, MetaTurnOverviewArgs,
            MetaUnsubscribeEventsArgs, MetaUnsubscribeTraceArgs, MetaUpdatePlanArgs,
            MetaUpdateTaskArgs, MetaWorkflowCodeApplyArgs, MetaWorkflowCodeCanvasContractArgs,
            MetaWorkflowCodeCreateArgs, MetaWorkflowCodeDeleteArgs, MetaWorkflowCodeExportArgs,
            MetaWorkflowCodeImportArgs, MetaWorkflowCodeListArgs,
            MetaWorkflowCodePackageExportArgs, MetaWorkflowCodePackageImportArgs,
            MetaWorkflowCodeReadArgs, MetaWorkflowCodeRunArgs, MetaWorkflowCodeSourceExportArgs,
            MetaWorkflowCodeSourceExportDirArgs, MetaWorkflowCodeUpdateArgs,
            MetaWorkflowCodeValidateArgs, MetaWorkflowRegistryAddArgs,
            MetaWorkflowRegistryAddFromWorkflowArgs, MetaWorkflowRegistryDeleteArgs,
            MetaWorkflowRegistryGetArgs, MetaWorkflowRegistryListArgs,
            MetaWorkflowRegistryLoadArgs, MetaWorkflowRegistryRunArgs, RoomHistoryReadArgs,
            RuntimeToolResult, META_ACK_EVENT_TOOL, META_COMMAND_DOCS_TOOL,
            META_COMPLETE_TASK_TOOL, META_EVENT_KINDS, META_LIST_COMMANDS_TOOL,
            META_LIST_EVENTS_TOOL, META_LIST_GUIDES_TOOL, META_LIST_SUBSCRIPTIONS_TOOL,
            META_MARK_BLOCKED_TOOL, META_POLL_TRACE_TOOL, META_READ_EVENT_TOOL,
            META_READ_GUIDE_TOOL, META_READ_PLAN_TOOL, META_READ_TASK_TOOL, META_RUN_COMMAND_TOOL,
            META_SEARCH_COMMANDS_TOOL, META_SEARCH_GUIDES_TOOL, META_SESSION_OVERVIEW_TOOL,
            META_SUBSCRIBE_EVENTS_TOOL, META_SUBSCRIBE_TRACE_TOOL, META_TURN_BLOB_TOOL,
            META_TURN_OVERVIEW_TOOL, META_UNSUBSCRIBE_EVENTS_TOOL, META_UNSUBSCRIBE_TRACE_TOOL,
            META_UPDATE_PLAN_TOOL, META_UPDATE_TASK_TOOL, META_WAIT_TRACE_TOOL,
            META_WORKFLOW_CODE_APPLY_TOOL, META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL,
            META_WORKFLOW_CODE_CREATE_TOOL, META_WORKFLOW_CODE_DELETE_TOOL,
            META_WORKFLOW_CODE_EXPORT_TOOL, META_WORKFLOW_CODE_IMPORT_TOOL,
            META_WORKFLOW_CODE_LIST_TOOL, META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL,
            META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL, META_WORKFLOW_CODE_READ_TOOL,
            META_WORKFLOW_CODE_RUN_TOOL, META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL,
            META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL, META_WORKFLOW_CODE_UPDATE_TOOL,
            META_WORKFLOW_CODE_VALIDATE_TOOL, META_WORKFLOW_REGISTRY_ADD_FROM_WORKFLOW_TOOL,
            META_WORKFLOW_REGISTRY_ADD_TOOL, META_WORKFLOW_REGISTRY_DELETE_TOOL,
            META_WORKFLOW_REGISTRY_GET_TOOL, META_WORKFLOW_REGISTRY_LIST_TOOL,
            META_WORKFLOW_REGISTRY_LOAD_TOOL, META_WORKFLOW_REGISTRY_RUN_TOOL,
        };
        #[allow(unused_imports)]
        pub use chariox_kernel_state::runtime::state::tool_dispatch::meta::trace;
        #[allow(unused_imports)]
        pub use chariox_kernel_state::runtime::state::tool_dispatch::meta::workflow_code;
        pub mod session_tools;
    }
    pub mod worker_home_relay_client;
    pub mod workflow_forwarding {
        #[allow(unused_imports)]
        pub(crate) use super::*;
        #[cfg(feature = "test-group-state")]
        #[cfg(test)]
        pub(crate) mod tests;
    }
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "history_search_tests.rs"]
    pub(crate) mod history_search_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "hosted_worker_tests.rs"]
    pub(crate) mod hosted_worker_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "recall_scope_tests.rs"]
    pub(crate) mod recall_scope_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    #[path = "ui_agent_tests.rs"]
    pub(crate) mod ui_agent_tests;
}
pub mod user_app_view_runtime;
pub mod user_domain_access_runtime {
    #[allow(unused_imports)]
    pub(crate) use super::kernel_browser_runtime::host_error;
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod vault_entry_copy {
    #[allow(unused_imports)]
    pub(crate) use super::provider_account_copy::{receiver_enrolled, unlocked};
    #[allow(unused_imports)]
    pub(crate) use super::runtime_vault_unlock_state::{
        expand_vault_path, vault_unlock_request_lock,
    };
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::config::{UserCredentialConfig, UserCredentialSourceConfig};
    #[allow(unused_imports)]
    pub(crate) use crate::vault_entry_copy::{
        failure, VaultEntryCopyBinding, VaultEntryCopyReceipt, VaultEntryCopySecret,
        VAULT_ENTRY_COPY_CAPABILITY,
    };
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod waiting_tool_call_handover;
pub mod workflow_completion_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::workflow_completion_owned_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod lock_order_tests;
}
pub mod workflow_notification_peers {
    #[allow(unused_imports)]
    pub(crate) use super::workflow_notification_router::{source_available, summaries};
    #[allow(unused_imports)]
    pub(crate) use super::*;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::{
        notification_target::WorkflowNotificationTarget,
        workflow_notifications::{self as store, NotificationOperation, NotificationOutcome},
    };
    #[allow(unused_imports)]
    pub(crate) use crate::local::*;
    pub use chariox_kernel_state::runtime::state::workflow_notification_peers::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod workflow_notification_router {
    #[allow(unused_imports)]
    pub(crate) use super::{KernelRuntimeOwnedState, KernelRuntimeState};
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::{
        notification_target::WorkflowNotificationTarget,
        workflow_notifications::{
            self as store, naming,
            remote_install::Generation,
            subscription_settings::{self, Hold},
            NotificationOperation, NotificationOutcome, PreparedNotification, SourceAdmission,
        },
    };
    #[allow(unused_imports)]
    pub(crate) use crate::{error::DaemonError, local::*, session::SessionService};
    pub use chariox_kernel_state::runtime::state::workflow_notification_router::*;
    #[allow(unused_imports)]
    pub(crate) use std::collections::BTreeSet;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_admission_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_app_event_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_follow_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_kernel_presence_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_listing_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_person_cards_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_agent_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod outside_follow_tests;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod workflow_prompt_queue_owned_state {
    #[allow(unused_imports)]
    pub(crate) use super::*;
    pub use chariox_kernel_state::runtime::state::workflow_prompt_queue_owned_state::*;
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub mod workflow_publication_runtime_lifecycle {
    #[allow(unused_imports)]
    pub(crate) use super::workflow_publication_owned_state::ExportAppPlan;
    #[allow(unused_imports)]
    pub(crate) use super::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        BindWorkflowPublicationDeploymentRequest, ControlWorkflowPublicationRuntimeRequest,
        LocalDaemonResponse, RegisterWorkflowPublicationEndpointRequest,
        WorkflowPublicationRuntimeAction,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::projection::DaemonConfigProjectionStore;
    #[allow(unused_imports)]
    pub(crate) use crate::session::WorkflowPublicationDefinition;
    #[allow(unused_imports)]
    pub(crate) use crate::transport::relay_ports::RelayPeerClientPort;
    #[allow(unused_imports)]
    pub(crate) use base64::Engine as _;
    pub use chariox_kernel_state::runtime::state::workflow_publication_runtime_lifecycle::*;
    #[allow(unused_imports)]
    pub(crate) use rand::RngCore;
    #[allow(unused_imports)]
    pub(crate) use std::collections::{BTreeMap, BTreeSet};
    #[allow(unused_imports)]
    pub(crate) use std::fs::{self, OpenOptions};
    #[allow(unused_imports)]
    pub(crate) use std::io::Write;
    #[allow(unused_imports)]
    pub(crate) use std::net::{TcpListener, TcpStream};
    #[allow(unused_imports)]
    #[cfg(unix)]
    pub(crate) use std::os::unix::fs::OpenOptionsExt;
    #[allow(unused_imports)]
    pub(crate) use std::path::{Path, PathBuf};
    #[allow(unused_imports)]
    pub(crate) use std::process::Stdio;
    #[allow(unused_imports)]
    pub(crate) use std::sync::Arc;
    #[allow(unused_imports)]
    pub(crate) use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[allow(unused_imports)]
    pub(crate) use tokio::net::TcpStream as TokioTcpStream;
    #[allow(unused_imports)]
    pub(crate) use tokio::process::{Child, Command};
    #[allow(unused_imports)]
    pub(crate) use tokio::sync::Mutex;
    #[allow(unused_imports)]
    pub(crate) use tokio::time::{sleep, Duration, Instant};
    #[cfg(feature = "test-group-state")]
    #[cfg(test)]
    pub(crate) mod tests;
}
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_delivery_recovery_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_inbox_brief_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_inbox_delivery_race_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_membership_read_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_reply_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_start_retry_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_task_cancellation_sweep_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_trigger_address_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod agent_turn_task_tests;
#[cfg(feature = "test-group-state")]
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub(crate) mod app_event_path_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod device_events_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod file_copy_tool_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod idle_agent_load_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_agent_deadline_rearm_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_agent_deadline_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_computer_runtime_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_failed_start_queue_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_mid_turn_settings_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_queue_ready_run_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod leased_worker_route_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod lifecycle_sweep_load_tests;
#[cfg(feature = "test-group-state")]
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
pub(crate) mod locked_turn_hold_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod peer_gone_tests;
#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
pub(crate) mod provider_output_runtime_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod published_waits_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod pump_stall_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod remote_queue_advance_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod resident_room_scan_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod saving_stopped_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod vault_leased_run_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod watchers_tests;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
pub(crate) mod workflow_blocked_claim_retry_tests;
pub mod workflow_run_request_runtime_state;

/// Check both the conversation after reopening and the live terminal feed.
#[cfg(any(feature = "test-group-runtime", feature = "test-group-state"))]
fn assert_exit_lines(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
    run: &str,
    expected: &[&str],
) {
    use crate::history::{RuntimeNoticeKind as Notice, SessionHistoryEntryKind as Entry};
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(room, Some(agent))
        .unwrap();
    let history: Vec<_> = entries
        .iter()
        .filter(|e| {
            e.provider_run_id.as_deref() == Some(run)
                && (e.kind == Entry::ProviderError
                    || e.kind == Entry::Notice && e.notice_kind == Some(Notice::Error))
        })
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(history, expected, "conversation");
    let stream = &runtime.owned.terminal_stream;
    assert!(
        !stream
            .output_records()
            .iter()
            .any(|e| e.provider_run_id == run
                && e.kind == crate::terminal::TerminalOutputKind::ProviderError),
        "extra live provider error"
    );
    let notices = stream.notice_records();
    let live: Vec<_> = notices
        .iter()
        .filter(|e| e.provider_run_id.as_deref() == Some(run) && e.notice_kind == Notice::Error)
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(live, expected, "live notices");
}
