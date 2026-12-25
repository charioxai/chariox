pub(crate) use chariox_kernel_base::runtime::aegs_network_policy;
pub(crate) use chariox_kernel_base::runtime::agent_account_admission;
pub(crate) use chariox_kernel_state::runtime::action_facts;
#[cfg(not(test))]
pub use chariox_kernel_state::runtime::agent_actor;
#[cfg(test)]
pub mod agent_actor {
    pub use chariox_kernel_state::runtime::agent_actor::*;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests {
        pub(crate) mod kernel_access {
            pub(crate) mod remote_controls;
        }
    }
}
pub(crate) use chariox_kernel_state::runtime::agent_control_executor;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::agent_machine_install;
#[cfg(test)]
pub(crate) mod agent_machine_install {
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        ControlPlaneMachineRow, ControlPlaneRequest, ControlPlaneResponse,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::managed_context::outbound_service::{
        ManagedContextOutboundOperationPhase, ManagedContextOutboundOperationStatus,
        ManagedContextTransferTicket,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::KernelRuntimeState;
    pub use chariox_kernel_state::runtime::agent_machine_install::*;
    #[allow(unused_imports)]
    pub(crate) use std::collections::{BTreeMap, BTreeSet};
    #[allow(unused_imports)]
    pub(crate) use std::sync::{Arc, Mutex};
    #[allow(unused_imports)]
    pub(crate) use std::time::Duration;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub use chariox_kernel_state::runtime::agent_prompt_service;
pub(crate) use chariox_kernel_state::runtime::agent_tree_projection;
pub(crate) use chariox_kernel_state::runtime::agent_utility_executor;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_agent_decision;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::app_agents_broker;
#[cfg(test)]
pub(crate) mod app_agents_broker {
    #[allow(unused_imports)]
    pub(crate) use super::app_event_routing_broker::RoutingHostSlot;
    #[allow(unused_imports)]
    pub(crate) use super::app_operation_budget::AppOperationBudget;
    #[allow(unused_imports)]
    pub(crate) use super::state::app_agent_prompt_card::{
        AppPromptAnswer, AppPromptFailure, AppPromptSender,
    };
    #[allow(unused_imports)]
    pub(crate) use super::state::app_agent_remote_prompt::RemotePromptTarget;
    #[allow(unused_imports)]
    pub(crate) use crate::agent::AgentState;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::{StoredNotice, APP_NOTIFY_NOTICE_PREFIX};
    #[allow(unused_imports)]
    pub(crate) use crate::local::PersonInboxPriority;
    #[allow(unused_imports)]
    pub(crate) use crate::session::SessionStatus;
    #[allow(unused_imports)]
    pub(crate) use chariox_app_package::AssetAccess;
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
    pub use chariox_kernel_state::runtime::app_agents_broker::*;
    #[allow(unused_imports)]
    pub(crate) use serde::Deserialize;
    #[allow(unused_imports)]
    pub(crate) use serde_json::{json, Value};
    #[allow(unused_imports)]
    pub(crate) use sha2::{Digest, Sha256};
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_state::runtime::app_approved_operations;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_backend_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_call_errors;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_connection_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_contacts_broker;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::app_control;
#[cfg(test)]
pub(crate) mod app_control {
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::{apps::AppRegistryError, DurableKernelStateStore};
    #[allow(unused_imports)]
    pub(crate) use crate::local::*;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::{
        KernelCallerKind, KernelCommand, KernelCommandSource,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::DEFAULT_LOCAL_USER_ID;
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::installation::{
        CapabilityDecision, InstallationError, UpdatePhase,
    };
    pub use chariox_kernel_state::runtime::app_control::*;
    #[allow(unused_imports)]
    pub(crate) use std::sync::Arc;
    #[allow(unused_imports)]
    pub(crate) use tokio::sync::Semaphore;
    pub mod request_receipts {
        #[allow(unused_imports)]
        pub(crate) use crate::{
            local::{AppRequestErrorCode, LocalDaemonRequest, LocalDaemonResponse},
            runtime::command::KernelCommand,
            runtime_transport::command_cache::{
                is_receipt_capacity_error, is_receipt_expired_error, CommandFingerprint,
                CommandReservation, CommandResultCache,
            },
        };
        pub use chariox_kernel_state::runtime::app_control::request_receipts::*;
        #[allow(unused_imports)]
        pub(crate) use std::{future::Future, path::PathBuf, sync::Arc};
        #[cfg(feature = "test-group-runtime")]
        #[cfg(test)]
        pub(crate) mod tests;
    }
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_dev_push;
pub(crate) use chariox_kernel_state::runtime::app_device_camera_broker;
pub(crate) use chariox_kernel_state::runtime::app_device_sound_broker;
pub(crate) use chariox_kernel_state::runtime::app_event_pump;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_event_routing_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_file_grant_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_files_broker;
pub(crate) use chariox_kernel_state::runtime::app_folder_grants;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_harness_broker;
pub(crate) use chariox_kernel_state::runtime::app_host_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_http;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_install_control;
#[cfg(all(
    not(test),
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub(crate) use chariox_kernel_state::runtime::app_lifecycle;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub(crate) mod app_lifecycle {
    #[allow(unused_imports)]
    pub(crate) use crate::{
        durable_state::{
            app_installation_operations::{
                ApprovedFirstInstall, InstallOperationError, InstallPhase,
            },
            app_worker_lifecycle::{ActiveStartAdmission, LifecycleStoreError, WorkerPhase},
            DurableKernelStateStore,
        },
        runtime::{
            app_control::AppWorkerPublisher,
            app_operation_budget::{AppOperationBudget, AppOperationStopped},
        },
    };
    pub use chariox_kernel_state::runtime::app_lifecycle::*;
    #[allow(unused_imports)]
    pub(crate) use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Condvar, Mutex,
        },
        thread::JoinHandle,
        time::{Duration, Instant},
    };
    #[allow(unused_imports)]
    pub(crate) use tokio::{
        runtime::Handle,
        sync::{OwnedSemaphorePermit, Semaphore},
    };
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_base::runtime::app_lock;
pub(crate) use chariox_kernel_base::runtime::app_operation_budget;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_log_broker;
pub(crate) use chariox_kernel_state::runtime::app_memory_pressure;
pub(crate) use chariox_kernel_state::runtime::app_oauth;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_on_demand;
pub(crate) use chariox_kernel_state::runtime::app_package_preparation;
pub(crate) use chariox_kernel_state::runtime::app_package_upload_control;
pub(crate) use chariox_kernel_state::runtime::app_publisher_control;
#[cfg(all(
    not(test),
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub use chariox_kernel_state::runtime::app_scheduled_events_runtime;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub mod app_scheduled_events_runtime {
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_active_release::{ActiveRelease, ActiveReleaseError};
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::app_worker_lifecycle::StartGate;
    #[allow(unused_imports)]
    pub(crate) use crate::durable_state::apps::AppRegistryError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::AppRequestErrorCode;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::event_catalog_control::AegsManagementHttpClient;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::{
        KernelRuntimeState, RouteSpec, RoutingError, RoutingScope,
    };
    #[allow(unused_imports)]
    pub(crate) use chariox_app_package::{EventRouting, ScheduleAccess, VerifiedApp};
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::app_inbox::{InboxError, InboxRoute};
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::installation::InstallationError;
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::scheduled_events::{
        sample_schedule_payloads, validate_schedule_event_schema, EventFilterRuleRecord,
        EventScheduleRecord, LifecycleStanding, RouteFilterDecision, ScheduledEventError,
        SubscriptionStanding, UpsertFilterRuleRequest, UpsertScheduleRequest,
    };
    pub use chariox_kernel_state::runtime::app_scheduled_events_runtime::*;
    #[allow(unused_imports)]
    pub(crate) use serde_json::Value;
    #[allow(unused_imports)]
    pub(crate) use std::collections::{HashMap, HashSet};
    #[allow(unused_imports)]
    pub(crate) use std::sync::Mutex;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
#[cfg(all(
    not(test),
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub(crate) use chariox_kernel_base::runtime::app_worker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_schedules_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_snapshot_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_snapshot_restore;
pub(crate) use chariox_kernel_state::runtime::app_sound;
pub(crate) use chariox_kernel_state::runtime::app_state_broker;
pub(crate) use chariox_kernel_state::runtime::app_tcp;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::app_validation_broker;
pub(crate) use chariox_kernel_state::runtime::app_view_authority;
pub(crate) use chariox_kernel_state::runtime::app_views;
pub(crate) use chariox_kernel_state::runtime::app_wake_pump;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub mod app_worker {
    pub use chariox_kernel_base::runtime::app_worker::*;
    #[cfg(feature = "test-group-runtime")]
    mod tests;
    pub mod startup {
        pub use chariox_kernel_base::runtime::app_worker::startup::*;
        #[cfg(feature = "test-group-runtime")]
        mod tests;
    }
}
#[cfg(not(test))]
pub(crate) use chariox_kernel_base::runtime::bounded_process;
pub(crate) use chariox_kernel_state::runtime::app_workspace_broker;
pub(crate) use chariox_kernel_state::runtime::assistant_view;
#[cfg(test)]
pub mod bounded_process {
    pub use chariox_kernel_base::runtime::bounded_process::*;
    #[cfg(feature = "test-group-runtime")]
    mod progress_tests;
}
pub(crate) use chariox_kernel_base::runtime::browser_artifact;
pub(crate) use chariox_kernel_base::runtime::browser_controller_action;
pub(crate) use chariox_kernel_base::runtime::browser_controller_compatibility;
pub(crate) use chariox_kernel_base::runtime::browser_controller_event;
pub(crate) use chariox_kernel_base::runtime::browser_controller_file_transfer;
pub(crate) use chariox_kernel_base::runtime::browser_controller_history;
pub(crate) use chariox_kernel_base::runtime::browser_controller_permission;
pub(crate) use chariox_kernel_base::runtime::browser_controller_snapshot;
pub(crate) use chariox_kernel_base::runtime::browser_controller_tab;
pub(crate) use chariox_kernel_base::runtime::browser_import_payload;
pub(crate) use chariox_kernel_base::runtime::checked_lock;
pub(crate) use chariox_kernel_base::runtime::child_shutdown;
#[cfg(not(test))]
pub(crate) use chariox_kernel_base::runtime::cloud_api_client;
pub(crate) use chariox_kernel_state::runtime::browser_controller_process;
pub(crate) use chariox_kernel_state::runtime::browser_import_admission;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use chariox_kernel_state::runtime::builtin_apps;
pub use chariox_kernel_state::runtime::capability_executor;
pub(crate) use chariox_kernel_state::runtime::capability_registry;
pub(crate) use chariox_kernel_state::runtime::card_action;
pub(crate) use chariox_kernel_state::runtime::claude_setup_token_login;
pub use chariox_kernel_state::runtime::client_app_view_confirm;
pub use chariox_kernel_state::runtime::client_app_view_vault;
pub(crate) use chariox_kernel_state::runtime::client_catalog_revisions;
#[cfg(test)]
pub mod cloud_api_client {
    pub use chariox_kernel_base::runtime::cloud_api_client::*;
    pub mod account_client_token {
        pub use chariox_kernel_base::runtime::cloud_api_client::account_client_token::*;
        #[cfg(feature = "test-group-runtime")]
        mod tests;
    }
}
pub(crate) use chariox_kernel_state::runtime::cloud_machine_notices;
pub(crate) use chariox_kernel_state::runtime::cloud_machine_rebind;
pub(crate) use chariox_kernel_state::runtime::cloud_relay_authorization;
pub(crate) use chariox_kernel_state::runtime::cloud_relay_client_tokens;
pub(crate) mod cloud_relay_connection_executor;
pub(crate) use chariox_kernel_base::runtime::cloud_relay_control;
pub(crate) mod cloud_relay_executor;
pub(crate) use chariox_kernel_state::runtime::cloud_relay_login_executor;
pub(crate) use chariox_kernel_state::runtime::cloud_relay_logout;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::cloud_relay_profile_store;
#[cfg(test)]
pub(crate) mod cloud_relay_profile_store {
    #[allow(unused_imports)]
    pub(crate) use crate::config::{CloudKernelRemoval, PersistedCloudRelayProfile};
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::cloud_api_client::{
        cloud_error_code, is_stale_cloud_link_error,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::projection::DaemonConfigProjectionStore;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::KernelRuntimeState;
    pub use chariox_kernel_state::runtime::cloud_relay_profile_store::*;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
#[cfg(not(test))]
pub use chariox_kernel_base::runtime::command;
#[cfg(test)]
pub mod command {
    pub use chariox_kernel_base::runtime::command::*;
    #[cfg(feature = "test-group-runtime")]
    mod tests;
}
pub(crate) use chariox_kernel_base::runtime::command_latency;
pub use chariox_kernel_base::runtime::containment;
pub(crate) use chariox_kernel_state::runtime::command_response_refresh;
pub(crate) use chariox_kernel_state::runtime::computer_input_action;
pub(crate) use chariox_kernel_state::runtime::computer_input_execution;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::control_plane;
#[cfg(test)]
pub(crate) mod control_plane {
    #[allow(unused_imports)]
    pub(crate) use crate::config::DaemonConfig;
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        ControlPlaneRequest, ControlPlaneResponse, LocalDaemonResponse, MachineAcquisitionRequest,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::KernelCommand;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::KernelRuntimeState;
    pub use chariox_kernel_state::runtime::control_plane::*;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub use chariox_kernel_base::runtime::cpu_attribution;
pub(crate) use chariox_kernel_state::runtime::credential_enrollment_control;
pub(crate) mod daemon_health_projection;
pub use chariox_kernel_base::runtime::disk_usage;
pub(crate) use chariox_kernel_state::runtime::debug_bundle_control;
pub(crate) use chariox_kernel_state::runtime::event_catalog_control;
pub use chariox_kernel_state::runtime::event_log;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::external_provider_session_control;
#[cfg(test)]
pub(crate) mod external_provider_session_control {
    #[allow(unused_imports)]
    pub(crate) use self::alias::*;
    #[allow(unused_imports)]
    pub(crate) use self::history::*;
    #[allow(unused_imports)]
    pub(crate) use self::import::*;
    #[allow(unused_imports)]
    pub(crate) use self::poller::*;
    #[allow(unused_imports)]
    pub(crate) use self::targets::*;
    #[allow(unused_imports)]
    pub(crate) use crate::agent::{AgentInstance, CreateAgentRequest};
    #[allow(unused_imports)]
    pub(crate) use crate::app::{
        AttachedProviderTranscriptCursorKey, AttachedProviderTranscriptCursorStore, DaemonApp,
        ExternalProviderSessionAttachmentRef,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::history::{
        ExternalImportHistoryEntry, SessionHistoryEntry, EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        ExternalProviderSessionRecord, ImportExternalProviderAgentRequest,
        ImportExternalProviderSessionRequest, ListExternalProviderSessionsRequest,
        LocalDaemonRequest, LocalDaemonResponse,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::provider::{
        external_provider_import_model, external_provider_session_providers,
        normalized_observed_prompt_text, observed_prompt_segments_without_system_context,
        ExternalProviderImportMetadata, ExternalProviderObservationPolicy,
        ExternalProviderObservedCursor, LaunchProviderRequest, ObservedExternalProviderTurn,
        ObservedExternalProviderTurnRole, ProviderResumeState, ProviderRunState,
        RuntimeProviderRun,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::KernelRuntimeState;
    #[allow(unused_imports)]
    #[cfg(test)]
    pub(crate) use crate::session::PromptStatus;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        CreateSessionRequest, PromptQueueItem, RuntimeSession, SessionAgentDefaults,
    };
    pub use chariox_kernel_state::runtime::external_provider_session_control::*;
    #[allow(unused_imports)]
    pub(crate) use std::collections::{BTreeMap, BTreeSet};
    #[allow(unused_imports)]
    pub(crate) use std::path::PathBuf;
    #[allow(unused_imports)]
    pub(crate) use std::sync::Arc;
    #[allow(unused_imports)]
    pub(crate) use std::time::{Duration, Instant};
    #[allow(unused_imports)]
    pub(crate) use tokio::sync::{watch, Mutex};
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::external_response;
#[cfg(test)]
pub(crate) mod external_response {
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::LocalDaemonResponse;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::KernelCommand;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::kernel_access::Refusal;
    pub use chariox_kernel_state::runtime::external_response::*;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_state::runtime::fresh_remote_relay_inventory;
pub(crate) use chariox_kernel_state::runtime::history_executor;
#[doc(hidden)]
pub use chariox_kernel_state::runtime::history_requests;
pub(crate) use chariox_kernel_state::runtime::interactive_command_dispatcher;
pub(crate) use chariox_kernel_state::runtime::invite_tokens;
pub(crate) use chariox_kernel_state::runtime::kernel_browser_actors;
pub(crate) use chariox_kernel_state::runtime::kernel_browser_assets;
pub(crate) use chariox_kernel_state::runtime::kernel_browser_display_gate;
pub(crate) use chariox_kernel_state::runtime::kernel_browser_features;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::kernel_browser_host;
#[cfg(test)]
pub(crate) mod kernel_browser_host {
    #[allow(unused_imports)]
    pub(crate) use super::browser_controller_process::{
        BrowserCancellation, BrowserControllerProcessBackend, BrowserControllerProcessStdioBackend,
        RetireLane, ShutdownHandle,
    };
    #[allow(unused_imports)]
    pub(crate) use super::kernel_browser_actors::{
        filter_tabs, HandoffTabReservation, KernelBrowserActors, TabOwnerFilter,
        DESKTOP_VIEWER_LEASE,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::session::{
        EnvironmentActionTerminal, EnvironmentActor, EnvironmentActorKind, TakeoverOutcome,
    };
    pub use chariox_kernel_state::runtime::kernel_browser_host::*;
    #[allow(unused_imports)]
    pub(crate) use serde_json::Value;
    #[allow(unused_imports)]
    pub(crate) use sha2::{Digest, Sha256};
    #[allow(unused_imports)]
    pub(crate) use std::collections::{BTreeMap, BTreeSet};
    #[allow(unused_imports)]
    pub(crate) use std::path::PathBuf;
    #[allow(unused_imports)]
    pub(crate) use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    #[allow(unused_imports)]
    pub(crate) use std::sync::{mpsc, Arc, Mutex};
    #[allow(unused_imports)]
    pub(crate) use std::time::{Duration, Instant};
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod shutdown_tests;
}
pub(crate) use chariox_kernel_base::runtime::kernel_files;
pub(crate) use chariox_kernel_base::runtime::kernel_presence;
pub(crate) use chariox_kernel_base::runtime::kernel_trash;
pub(crate) use chariox_kernel_state::runtime::kernel_lifecycle_executor;
pub(crate) use chariox_kernel_state::runtime::kernel_process_identity;
pub(crate) use chariox_kernel_state::runtime::kernel_runtime_role_policy;
pub(crate) mod kernel_wedge_watchdog;
pub(crate) use chariox_kernel_base::runtime::machine_presence;
pub(crate) use chariox_kernel_state::runtime::managed_bootstrap_observation_control;
pub(crate) mod managed_context_outbound_control;
pub(crate) use chariox_kernel_state::runtime::managed_context_target_control;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::managed_kernel_activity;
#[cfg(test)]
pub(crate) mod managed_kernel_activity {
    #[allow(unused_imports)]
    pub(crate) use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::managed_bootstrap::ConfirmedManagedKernelRegistration;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::cloud_api_client::post_cloud_json;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::KernelRuntimeState;
    pub use chariox_kernel_state::runtime::managed_kernel_activity::*;
    #[allow(unused_imports)]
    pub(crate) use hmac::{Hmac, Mac};
    #[allow(unused_imports)]
    pub(crate) use rand::Rng;
    #[allow(unused_imports)]
    pub(crate) use serde::{Deserialize, Serialize};
    #[allow(unused_imports)]
    pub(crate) use sha2::Sha256;
    #[allow(unused_imports)]
    pub(crate) use std::time::Duration;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_base::runtime::metaagent_event;
pub(crate) use chariox_kernel_base::runtime::metaagent_trace;
pub(crate) use chariox_kernel_state::runtime::managed_kernel_quiescence;
pub(crate) use chariox_kernel_state::runtime::metaagent_command_registry;
pub(crate) use chariox_kernel_state::runtime::metaagent_event_control;
pub(crate) use chariox_kernel_state::runtime::metaagent_guides;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::native_interaction_bridge;
#[cfg(test)]
pub(crate) mod native_interaction_bridge {
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        LocalDaemonResponse, NativeProviderInteractionResolution,
        RequestNativeProviderTurnInteractionRequest,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::provider::{
        CodexApprovalHandover, CodexApprovalOutcome, ProviderNativeInteractionBridge,
        ProviderNativeInteractionResolution, ProviderProcessServiceStore,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::state::KernelRuntimeState;
    #[allow(unused_imports)]
    pub(crate) use crate::session::{RuntimeInteraction, RuntimeInteractionKind};
    #[allow(unused_imports)]
    pub(crate) use crate::transport::relay_peer::RemoteNativeInteractionContext;
    pub use chariox_kernel_state::runtime::native_interaction_bridge::*;
    #[allow(unused_imports)]
    pub(crate) use std::collections::HashMap;
    #[allow(unused_imports)]
    pub(crate) use std::sync::{Arc, Mutex, OnceLock};
    #[allow(unused_imports)]
    pub(crate) use std::time::{Duration, Instant};
    #[allow(unused_imports)]
    pub(crate) use tokio::runtime::Handle;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_base::runtime::owned_process_signals;
pub(crate) use chariox_kernel_state::runtime::notes;
pub(crate) use chariox_kernel_state::runtime::opencode_console_login;
pub(crate) mod pairing_invite_executor;
pub(crate) use chariox_kernel_base::runtime::perf_timing;
#[cfg(any(target_os = "linux", test))]
pub(crate) use chariox_kernel_base::runtime::proc_file;
#[cfg(not(test))]
pub use chariox_kernel_base::runtime::process_health;
pub(crate) use chariox_kernel_state::runtime::pane_feed;
pub(crate) use chariox_kernel_state::runtime::pane_feed_stripes;
pub(crate) use chariox_kernel_state::runtime::path_in_use;
pub(crate) use chariox_kernel_state::runtime::person_inbox;
pub(crate) use chariox_kernel_state::runtime::phone_let_in;
#[cfg(test)]
pub mod process_health {
    pub use chariox_kernel_base::runtime::process_health::*;
    #[cfg(feature = "test-group-runtime")]
    mod tests;
}
pub(crate) use chariox_kernel_base::runtime::process_resources;
pub use chariox_kernel_base::runtime::projection;
pub use chariox_kernel_base::runtime::prompt_state;
pub(crate) use chariox_kernel_state::runtime::prompt_settings_executor;
pub(crate) use chariox_kernel_state::runtime::provider_account_control;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::provider_account_portability;
#[cfg(test)]
pub(crate) mod provider_account_portability {
    #[allow(unused_imports)]
    pub(crate) use crate::account_profile::{
        provider_account_authority_owner_user_id, ProviderAccountAuthState,
        ProviderAccountContextTransfer, ProviderAccountProfile, ProviderAccountProfileRegistry,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::config::DaemonConfig;
    #[allow(unused_imports)]
    pub(crate) use crate::error::DaemonError;
    #[allow(unused_imports)]
    pub(crate) use crate::local::{
        LocalDaemonResponse, PreflightProviderAccountPortabilityRequest,
        ProviderAccountTransferSelection,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::managed_context::package::ManagedContextKernelSelection;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::claude_setup_token_login::{
        CLAUDE_SETUP_TOKEN_METHOD, CLAUDE_SUBSCRIPTION_METHOD,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::command::KernelCommand;
    pub use chariox_kernel_state::runtime::provider_account_portability::*;
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_state::runtime::provider_auth_control;
pub(crate) use chariox_kernel_state::runtime::provider_capability_import;
pub(crate) use chariox_kernel_state::runtime::provider_catalog_control;
pub use chariox_kernel_state::runtime::provider_launch_executor;
pub(crate) use chariox_kernel_state::runtime::provider_login_input;
pub(crate) use chariox_kernel_state::runtime::provider_login_terminal;
pub(crate) use chariox_kernel_state::runtime::provider_login_vault_entry;
pub(crate) use chariox_kernel_state::runtime::provider_process_control;
pub(crate) use chariox_kernel_state::runtime::provider_run_control;
pub(crate) use chariox_kernel_state::runtime::provider_usage_refresh;
pub(crate) mod relay_config_control;
pub(crate) mod relay_peer_runtime_executor;
pub(crate) use chariox_kernel_state::runtime::remote_machine_registry;
pub(crate) mod remote_relay_inventory;
pub(crate) use chariox_kernel_state::runtime::resource_telemetry;
pub(crate) use chariox_kernel_state::runtime::response_redaction;
pub(crate) use chariox_kernel_state::runtime::room_list_activity;
pub(crate) mod room_list_control;
pub(crate) use chariox_kernel_state::runtime::room_list_launch_directory;
pub(crate) use chariox_kernel_state::runtime::room_list_projection;
pub(crate) use chariox_kernel_state::runtime::room_list_sessions;
pub(crate) use chariox_kernel_state::runtime::room_tab_outline;
pub mod router;
pub(crate) use chariox_kernel_base::runtime::runtime_tool_catalog;
pub(crate) use chariox_kernel_state::runtime::runtime_lane_cleanup;
pub(crate) use chariox_kernel_state::runtime::runtime_mcp_proxy_dispatcher;
pub(crate) use chariox_kernel_state::runtime::semantic_recall_utility;
pub use chariox_kernel_state::runtime::session_actor;
pub(crate) use chariox_kernel_state::runtime::session_collaboration_executor;
pub(crate) use chariox_kernel_state::runtime::session_membership;
pub(crate) use chariox_kernel_state::runtime::session_projection_refresh;
pub(crate) use chariox_kernel_state::runtime::session_read_control;
pub(crate) use chariox_kernel_state::runtime::shell_notifications;
pub(crate) mod slice_command_executor;
pub(crate) use chariox_kernel_base::runtime::stall_watchdog;
pub(crate) use chariox_kernel_state::runtime::start_gate;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::state;
#[cfg(test)]
#[path = "state_tests/mod.rs"]
pub(crate) mod state;
pub(crate) use chariox_kernel_base::runtime::terminal_pairings;
pub(crate) use chariox_kernel_base::runtime::ui_surface;
pub use chariox_kernel_base::runtime::workspace_coordinator;
pub(crate) use chariox_kernel_base::runtime::workspace_git_common;
pub use chariox_kernel_base::runtime::workspace_identity_monitor;
pub(crate) use chariox_kernel_base::runtime::workspace_search;
pub(crate) use chariox_kernel_base::runtime::workspace_worktrees;
pub(crate) use chariox_kernel_state::runtime::store;
pub(crate) use chariox_kernel_state::runtime::terminal_command_catalog;
pub use chariox_kernel_state::runtime::terminal_output_executor;
pub(crate) use chariox_kernel_state::runtime::usage_alerts;
pub(crate) use chariox_kernel_state::runtime::user_config_executor;
pub(crate) use chariox_kernel_state::runtime::user_config_policy;
pub use chariox_kernel_state::runtime::workflow_actor;
pub(crate) use chariox_kernel_state::runtime::workflow_projection;
pub(crate) use chariox_kernel_state::runtime::workspace_command_executor;
pub(crate) use chariox_kernel_state::runtime::workspace_commit_message_utility;
pub(crate) use chariox_kernel_state::runtime::workspace_git_actions;
pub(crate) use chariox_kernel_state::runtime::workspace_git_changes;
pub(crate) use chariox_kernel_state::runtime::workspace_git_overview;
pub(crate) use chariox_kernel_state::runtime::workspace_repo_files;

#[cfg(not(test))]
pub(crate) use chariox_kernel_base::runtime::kernel_access;
#[cfg(test)]
pub mod kernel_access {
    pub use chariox_kernel_base::runtime::kernel_access::*;
    pub mod requester {
        pub use chariox_kernel_base::runtime::kernel_access::requester::*;
        #[cfg(feature = "test-group-runtime")]
        mod tests;
    }
}
pub(crate) mod kernel_gateway;

pub(crate) use chariox_kernel_base::runtime::relay_peer_authority;
pub(crate) use chariox_kernel_state::runtime::relay_issuer;
pub(crate) use chariox_kernel_state::runtime::self_host_terminal_grants;

pub(crate) use chariox_kernel_state::runtime::room_tool_admission;

pub use chariox_kernel_state::runtime::client_app_view_handoff;
#[cfg(not(test))]
pub(crate) use chariox_kernel_state::runtime::client_app_views;
#[cfg(test)]
pub(crate) mod client_app_views {
    #[allow(unused_imports)]
    pub(crate) use crate::{
        config::{UserCredentialSourceConfig, UserCredentialVaultConfig},
        credential::CharioxCredentialRegistry,
        durable_state::{app_bindings::AppBindingError, DurableKernelStateStore},
        local::{
            AppRequestErrorCode as Error, ClientAppViewDescriptor as Descriptor,
            ClientAppViewRequest as Request, ClientAppViewResponse as Response, ClientAppViewTier,
            ClientAppViewTrust, VaultPassphrase,
        },
        runtime::client_app_view_handoff::{
            ClientAppViewHandoffCoordinator, HandoffStore, OpenGate, OpenWaiter,
        },
        runtime::{
            app_views::{AppViewBinding, AppViews},
            client_app_view_vault::{
                AppViewVaultError, AppViewVaultScope, ClientAppViewVaultRegistry,
                OwnerVaultFillRequest,
            },
            user_app_views::UserAppViews,
        },
        secret::{is_chariox_vault_locked_error, RuntimeSecretService},
    };
    #[allow(unused_imports)]
    pub(crate) use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
    #[allow(unused_imports)]
    pub(crate) use chariox_app_package::{
        v2::VerifiedPackageV2, TrustedPublisher, VerifiedApp, VerifiedAppPackage,
    };
    #[allow(unused_imports)]
    pub(crate) use chariox_app_runtime::{
        installation::{InstallationError, VerifiedStageError},
        publisher_trust::PublisherTrustError,
        release_store::{ReleaseStore, VerifiedReleaseLease},
    };
    pub use chariox_kernel_state::runtime::client_app_views::*;
    #[allow(unused_imports)]
    pub(crate) use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    #[cfg(feature = "test-group-runtime")]
    #[cfg(test)]
    pub(crate) mod tests;
}
pub(crate) use chariox_kernel_base::runtime::room_dispatch_registration;
pub(crate) use chariox_kernel_state::runtime::user_app_views;

pub(crate) use chariox_kernel_state::runtime::account_join;
pub(crate) use chariox_kernel_state::runtime::own_machine_enrollment;

pub use chariox_kernel_base::runtime::request_metrics;
