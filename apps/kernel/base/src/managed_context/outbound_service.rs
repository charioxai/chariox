#[path = "outbound_completion.rs"]
mod completion;
#[path = "outbound_operation_store.rs"]
pub mod operation_store;
#[path = "outbound_report.rs"]
mod outbound_report;
#[cfg(test)]
#[path = "outbound_setup_burst_tests.rs"]
mod setup_burst_tests;
use completion::{
    cleanup_durable_completion, complete_outbound_operation, load_transfer_checkpoint,
    persist_transfer_checkpoint,
};

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::managed_bootstrap::ManagedKernelContextPlan;
use crate::managed_context::development::{
    DevelopmentContextExportRequest, DevelopmentRepositorySelection,
};
use crate::managed_context::kernel::{export_kernel_context, KernelContextExportRequest};
use crate::managed_context::outbound::{
    random_managed_context_capability, transfer_managed_context_package_with_resume,
    ManagedContextOutboundTransferRequest, RelayManagedContextPeerTransport,
};
use crate::managed_context::package::{
    export_managed_context_package, ManagedContextDevelopmentSelection,
    ManagedContextEventConnectionSelection, ManagedContextGitCredentialSelection,
    ManagedContextKernelSelection, ManagedContextPackageDevelopment,
    ManagedContextPackageDevelopmentArchive, ManagedContextPackageEventConnections,
    ManagedContextPackageExportRequest, ManagedContextPackageGitCredentials,
    ManagedContextPackageKernel, ManagedContextPackageProviderAccounts,
    ManagedContextProviderAccountSelection, MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES,
};
use crate::runtime::cloud_api_client::{cloud_error_is_retryable, post_cloud_json};
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::runtime::workspace_worktrees::registered_workspace_worktree;
use crate::secret::export_transferred_vault_snapshot_filtered;
use crate::transport::relay_peer::{
    RelayManagedContextImportReceipt, RelayManagedContextImportedRepository,
    RelayManagedDevelopmentContextImportReceipt, RelayManagedKernelContextImportReceipt,
};
use crate::transport::relay_ports::RelayPeerPort;

const OUTBOUND_ARTIFACT_SCHEMA_VERSION: u32 = 2;
const MAX_OUTBOUND_ARTIFACT_STATE_BYTES: u64 = 128 * 1024;
pub const MAX_OUTBOUND_OPERATIONS: usize = 256;
/// Transfers share these slots. A setup that carries only logins and settings takes one, so a
/// burst of newly acquired machines sets up side by side.
const OUTBOUND_TRANSFER_SLOTS: u32 = 8;
/// A copy of this kernel or of source projects packages far more: two of those run at once.
pub const BULK_TRANSFER_SLOTS: u32 = OUTBOUND_TRANSFER_SLOTS / 2;
/// Room for packages kept for copies that stopped and may resume. A package with a kernel copy or
/// source projects takes half of it, so two of those are kept; one with only logins and settings
/// takes 1. Kept packages never refuse a new transfer: the oldest beyond the room are retired.
const RETAINED_OUTBOUND_ARTIFACT_ROOM: usize = 16;
const BULK_RETAINED_ARTIFACT_ROOM: usize = RETAINED_OUTBOUND_ARTIFACT_ROOM / 2;
const MAX_OUTBOUND_ARTIFACT_SCAN_ENTRIES: usize = 256;
const OUTBOUND_ARTIFACT_RETENTION_MS: u64 = 24 * 60 * 60 * 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextTransferTarget {
    pub relay_realm_id: String,
    pub machine_id: String,
    pub kernel_id: String,
    pub relay_public_key: String,
    pub key_thumbprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextTransferTicket {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub environment_id: String,
    pub context_plan: ManagedKernelContextPlan,
    pub target: ManagedContextTransferTarget,
}

/// Public local-daemon receipt projection. Relay receipt structs intentionally
/// retain their snake_case wire format; this adapter is the one public
/// camelCase boundary consumed by Cloud and browser clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextOutboundImportReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<crate::managed_context::owner_managed::OwnerManagedDestination>,
    pub transfer_id: String,
    pub archive_sha256: String,
    pub plan_digest: String,
    pub development: ManagedContextOutboundDevelopmentImportReceipt,
    pub kernel_context: ManagedContextOutboundKernelContextImportReceipt,
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ManagedContextOutboundDevelopmentImportReceipt {
    Empty,
    FromSource {
        projects: Vec<ManagedContextOutboundImportedProject>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextOutboundImportedProject {
    pub project_id: String,
    pub destination_root: String,
    pub primary_repository_id: String,
    pub repositories: Vec<ManagedContextOutboundImportedRepository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextOutboundImportedRepository {
    #[serde(
        default,
        skip_serializing_if = "crate::managed_context::development::DevelopmentWorkspaceKind::is_git"
    )]
    pub workspace_kind: crate::managed_context::development::DevelopmentWorkspaceKind,
    pub repository_id: String,
    pub role: crate::managed_context::development::DevelopmentRepositoryRole,
    pub target_directory: String,
    pub workspace_path: String,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ManagedContextOutboundKernelContextImportReceipt {
    Empty,
    FromKernel {
        context_id: String,
        source_kernel_id: String,
        source_key_thumbprint: String,
        snapshot_sha256: String,
        extension_count: usize,
        dependency_count: usize,
    },
}

impl From<RelayManagedContextImportReceipt> for ManagedContextOutboundImportReceipt {
    fn from(receipt: RelayManagedContextImportReceipt) -> Self {
        Self {
            destination: receipt.destination.clone(),
            transfer_id: receipt.transfer_id,
            archive_sha256: receipt.archive_sha256,
            plan_digest: receipt.plan_digest,
            development: receipt.development.into(),
            kernel_context: receipt.kernel_context.into(),
            receipt_sha256: receipt.receipt_sha256,
        }
    }
}

impl From<RelayManagedDevelopmentContextImportReceipt>
    for ManagedContextOutboundDevelopmentImportReceipt
{
    fn from(receipt: RelayManagedDevelopmentContextImportReceipt) -> Self {
        match receipt {
            RelayManagedDevelopmentContextImportReceipt::Empty => Self::Empty,
            RelayManagedDevelopmentContextImportReceipt::FromSource { projects } => {
                Self::FromSource {
                    projects: projects
                        .into_iter()
                        .map(|project| ManagedContextOutboundImportedProject {
                            project_id: project.project_id,
                            destination_root: project.destination_root,
                            primary_repository_id: project.primary_repository_id,
                            repositories: project
                                .repositories
                                .into_iter()
                                .map(Into::into)
                                .collect(),
                        })
                        .collect(),
                }
            }
        }
    }
}

impl From<RelayManagedContextImportedRepository> for ManagedContextOutboundImportedRepository {
    fn from(repository: RelayManagedContextImportedRepository) -> Self {
        Self {
            workspace_kind: repository.workspace_kind,
            repository_id: repository.repository_id,
            role: repository.role,
            target_directory: repository.target_directory,
            workspace_path: repository.destination_path,
            head_sha: repository.head_sha,
        }
    }
}

impl From<RelayManagedKernelContextImportReceipt>
    for ManagedContextOutboundKernelContextImportReceipt
{
    fn from(receipt: RelayManagedKernelContextImportReceipt) -> Self {
        match receipt {
            RelayManagedKernelContextImportReceipt::Empty => Self::Empty,
            RelayManagedKernelContextImportReceipt::FromKernel {
                context_id,
                source_kernel_id,
                source_key_thumbprint,
                snapshot_sha256,
                extension_count,
                dependency_count,
            } => Self::FromKernel {
                context_id,
                source_kernel_id,
                source_key_thumbprint,
                snapshot_sha256,
                extension_count,
                dependency_count,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedContextOutboundOperationPhase {
    Preparing,
    Uploading,
    Importing,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextOutboundOperationStatus {
    pub context_id: String,
    pub plan_digest: String,
    pub phase: ManagedContextOutboundOperationPhase,
    pub accepted_bytes: u64,
    pub package_size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<ManagedContextOutboundImportReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_message: Option<String>,
    pub retryable: bool,
    pub updated_at_ms: u64,
}

#[derive(Clone)]
pub struct ManagedContextOutboundOperationStore {
    pub state: Arc<Mutex<BTreeMap<String, ManagedContextOutboundOperationStatus>>>,
    active: Arc<Mutex<BTreeSet<String>>>,
    transfer_slots: Arc<Semaphore>,
    artifact_lock: Arc<Mutex<()>>,
    artifact_parent: Option<Arc<PathBuf>>,
}

impl Default for ManagedContextOutboundOperationStore {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(BTreeMap::new())),
            active: Arc::new(Mutex::new(BTreeSet::new())),
            transfer_slots: Arc::new(Semaphore::new(OUTBOUND_TRANSFER_SLOTS as usize)),
            artifact_lock: Arc::new(Mutex::new(())),
            artifact_parent: None,
        }
    }
}

impl ManagedContextOutboundOperationStore {
    pub fn open(artifact_parent: PathBuf) -> Result<Self, DaemonError> {
        create_private_directory(&artifact_parent)?;
        let store = Self {
            artifact_parent: Some(Arc::new(artifact_parent)),
            ..Self::default()
        };
        let guard = store
            .artifact_lock
            .lock()
            .expect("managed-context outbound artifact lock");
        reconcile_outbound_artifacts(
            store
                .artifact_parent
                .as_deref()
                .expect("configured artifact parent"),
            &BTreeSet::new(),
            crate::session::unix_epoch_ms(),
        )?;
        drop(guard);
        store.reclaim_operation_metadata_at_startup()?;
        Ok(store)
    }

    /// Startup variant: keep unresolved artifacts and old entries intact on disk and defer
    /// optional cleanup rather than stopping the kernel from opening.
    pub fn open_for_startup(artifact_parent: PathBuf) -> Self {
        if let Err(error) = create_private_directory(&artifact_parent) {
            let kept_beside = keep_damaged_outbound_entry_beside(&artifact_parent);
            let retry_error = kept_beside
                .as_ref()
                .and_then(|_| create_private_directory(&artifact_parent).err());
            crate::logging::warn_with_fields(
                "daemon.managed_context_outbound",
                "Could not open the outgoing transfers folder at startup; kept the old entry beside it and continued starting.",
                serde_json::json!({
                    "path": artifact_parent.display().to_string(),
                    "kept_beside": kept_beside.as_ref().map(|p| p.display().to_string()),
                    "error": error.to_string(),
                    "retry_error": retry_error.as_ref().map(ToString::to_string),
                }),
            );
            return Self {
                artifact_parent: Some(Arc::new(artifact_parent)),
                ..Self::default()
            };
        }
        let store = Self {
            artifact_parent: Some(Arc::new(artifact_parent)),
            ..Self::default()
        };
        let guard = store
            .artifact_lock
            .lock()
            .expect("managed-context outbound artifact lock");
        if let Err(error) = reconcile_outbound_artifacts(
            store
                .artifact_parent
                .as_deref()
                .expect("configured artifact parent"),
            &BTreeSet::new(),
            crate::session::unix_epoch_ms(),
        ) {
            crate::logging::warn_with_fields(
                "daemon.managed_context_outbound",
                "Could not finish cleaning up old outgoing transfer files at startup; kept the existing files in place and deferred cleanup.",
                serde_json::json!({
                    "path": store
                        .artifact_parent
                        .as_deref()
                        .map(|p| p.display().to_string()),
                    "error": error.to_string(),
                }),
            );
        }
        drop(guard);
        if let Err(error) = store.reclaim_operation_metadata_at_startup() {
            crate::logging::warn_with_fields(
                "daemon.managed_context_outbound",
                "Could not finish retiring old outgoing transfer records at startup; kept the existing files in place and deferred retirement.",
                serde_json::json!({
                    "path": store
                        .artifact_parent
                        .as_deref()
                        .map(|p| p.display().to_string()),
                    "error": error.to_string(),
                }),
            );
        }
        store
    }

    /// `restart_failed`: a person asked for this copy again, so a failed copy runs again whether or not it said it could.
    /// `slots`: how many transfer slots the copy holds while it runs (`transfer_slots_for`).
    pub fn start(
        &self,
        context_id: &str,
        plan_digest: &str,
        restart_failed: bool,
        slots: u32,
    ) -> Result<
        (
            ManagedContextOutboundOperationStatus,
            Option<OwnedSemaphorePermit>,
        ),
        DaemonError,
    > {
        self.reclaim_operation_metadata(Some(context_id))?;
        // Serialize recovery/admission with retirement and owner rebinding.
        let _guard = self.artifact_lock.lock().expect("operation admission lock");
        let recovered = self.get(context_id);
        let mut state = self
            .state
            .lock()
            .expect("managed-context outbound operation lock");
        if let Some(mut recovered) = recovered {
            if !state.contains_key(context_id) {
                if matches!(
                    recovered.phase,
                    ManagedContextOutboundOperationPhase::Preparing
                        | ManagedContextOutboundOperationPhase::Uploading
                        | ManagedContextOutboundOperationPhase::Importing
                ) {
                    recovered.phase = ManagedContextOutboundOperationPhase::Failed;
                    recovered.retryable = true;
                }
                state.insert(context_id.to_string(), recovered);
            }
        }
        if let Some(existing) = state.get(context_id) {
            if existing.plan_digest != plan_digest {
                return Err(outbound_service_error(
                    "managed-context operation ID was reused with a different plan",
                    false,
                ));
            }
            if existing.phase != ManagedContextOutboundOperationPhase::Failed
                || !(existing.retryable || restart_failed)
            {
                return Ok((existing.clone(), None));
            }
            if self
                .active
                .lock()
                .expect("managed-context outbound active lock")
                .contains(context_id)
            {
                return Ok((existing.clone(), None));
            }
        }
        let permit = match self.transfer_slots.clone().try_acquire_many_owned(slots) {
            Ok(permit) => permit,
            Err(_) => {
                drop(state);
                drop(_guard);
                self.reclaim_rejected_preparation(context_id)?;
                return Err(outbound_service_error_with_code(
                    "managed_context_copy_limit_reached",
                    "managed-context transfer concurrency limit is reached",
                    true,
                ));
            }
        };
        while state.len() >= MAX_OUTBOUND_OPERATIONS {
            let Some(oldest_terminal_id) = state
                .values()
                .filter(|status| {
                    status.phase == ManagedContextOutboundOperationPhase::Completed
                        || (status.phase == ManagedContextOutboundOperationPhase::Failed
                            && !status.retryable)
                })
                .min_by_key(|status| status.updated_at_ms)
                .map(|status| status.context_id.clone())
            else {
                return Err(outbound_service_error_with_code(
                    "managed_context_copy_limit_reached",
                    "too many managed-context transfers are active or retryable",
                    true,
                ));
            };
            state.remove(&oldest_terminal_id);
        }
        let status = ManagedContextOutboundOperationStatus {
            context_id: context_id.to_string(),
            plan_digest: plan_digest.to_string(),
            phase: ManagedContextOutboundOperationPhase::Preparing,
            accepted_bytes: 0,
            package_size_bytes: 0,
            receipt: None,
            failure_code: None,
            failure_message: None,
            retryable: false,
            updated_at_ms: crate::session::unix_epoch_ms(),
        };
        // MP-08/MP-11: a failed durable start must leave no phantom Preparing
        // operation and must preserve an existing retryable failure.
        self.persist_status(&status)?;
        state.insert(context_id.to_string(), status.clone());
        self.active
            .lock()
            .expect("managed-context outbound active lock")
            .insert(context_id.to_string());
        Ok((status, Some(permit)))
    }

    pub fn update(
        &self,
        context_id: &str,
        update: impl FnOnce(&mut ManagedContextOutboundOperationStatus),
    ) -> bool {
        let mut state = self
            .state
            .lock()
            .expect("managed-context outbound operation lock");
        if let Some(status) = state.get_mut(context_id) {
            update(status);
            status.updated_at_ms = crate::session::unix_epoch_ms();
            if self.persist_status(status).is_err() {
                status.phase = ManagedContextOutboundOperationPhase::Failed;
                status.failure_code = Some("managed_context_status_persistence_failed".to_string());
                status.failure_message = Some("Transfer status could not be persisted".to_string());
                status.retryable = true;
                return false;
            }
            return true;
        }
        false
    }

    pub fn finish(&self, context_id: &str) {
        self.active
            .lock()
            .expect("managed-context outbound active lock")
            .remove(context_id);
    }

    pub fn active_context_ids(&self) -> BTreeSet<String> {
        self.active
            .lock()
            .expect("managed-context outbound active lock")
            .clone()
    }

    fn artifact_parent(&self, config: &DaemonConfig) -> Result<PathBuf, DaemonError> {
        if let Some(parent) = self.artifact_parent.as_deref() {
            return Ok(parent.clone());
        }
        config
            .durable_state_path()
            .parent()
            .map(|root| root.join("managed-context-outbound"))
            .ok_or_else(|| outbound_service_error("durable state path has no parent", false))
    }
}

/// The kernel runtime and the user a transfer was started for.
pub struct ManagedContextOutboundCaller {
    pub runtime: Arc<dyn crate::managed_context::ManagedContextRuntimePort>,
    pub user_id: String,
    /// The session whose Vault unlock the export may take over.
    pub session_id: Option<String>,
    /// The launch whose Vault unlock the export takes over, when the client named one.
    pub launch_id: Option<String>,
    /// True when an automatic retry watcher (`agent_machine_install`) owns retrying transient
    /// failures and will report `CopyBlock::Stopped` itself if retries exhaust.
    pub defer_transient_stopped_report: bool,
}

pub fn start_managed_context_outbound_operation(
    config: DaemonConfig,
    relay_state: Arc<dyn RelayPeerPort>,
    store: ManagedContextOutboundOperationStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    ticket: ManagedContextTransferTicket,
    caller: Option<ManagedContextOutboundCaller>,
    interactive: bool,
) -> Result<ManagedContextOutboundOperationStatus, DaemonError> {
    validate_ticket(&config, &ticket)?;
    let plan = ticket.context_plan.package_binding();
    let (status, permit) = store.start(
        &plan.context_id,
        &plan.plan_digest,
        interactive,
        transfer_slots_for(&plan),
    )?;
    let Some(permit) = permit else {
        return Ok(status);
    };
    let context_id = plan.context_id.clone();
    let active = ActiveOutboundOperation::new(store.clone(), context_id.clone());
    let report_policy = if caller
        .as_ref()
        .is_some_and(|caller| caller.defer_transient_stopped_report)
    {
        outbound_report::ReportPolicy::DeferTransientStopped
    } else {
        outbound_report::ReportPolicy::Immediate
    };
    tokio::spawn(async move {
        let report = outbound_report::ReportTarget::new(&config, &store, &ticket);
        run_outbound_operation(
            config,
            relay_state,
            store,
            provider_account_profiles,
            ticket,
            caller,
            interactive,
        )
        .await;
        // The outcome is read while the transfer still holds its admission; the report to Cloud waits
        // without it, so a retry started after the failure is not turned away by a slow Cloud.
        let failed = report.capture(report_policy);
        drop(active);
        drop(permit);
        if let Some(failed) = failed {
            failed.send().await;
        }
    });
    Ok(status)
}

/// Reports a deferred `CopyBlock::Stopped` failure to Cloud once `agent_machine_install` exhausts
/// automatic retries (no-op if a later attempt succeeded or an explicit/terminal block was already
/// reported).
pub async fn report_deferred_stopped_transfer(
    config: DaemonConfig,
    store: ManagedContextOutboundOperationStore,
    ticket: ManagedContextTransferTicket,
) {
    if let Some(failed) = outbound_report::ReportTarget::new(&config, &store, &ticket)
        .capture(outbound_report::ReportPolicy::DeferredStoppedOnly)
    {
        failed.send().await;
    }
}

/// The transfer slots a plan holds while it runs.
fn transfer_slots_for(plan: &crate::managed_context::package::ManagedContextPlanBinding) -> u32 {
    let logins_and_settings_only = plan.kernel_context == ManagedContextKernelSelection::Empty
        && plan.development == ManagedContextDevelopmentSelection::Empty;
    if logins_and_settings_only {
        1
    } else {
        BULK_TRANSFER_SLOTS
    }
}

/// One transfer from preflight to the target's import; it ends by leaving the operation Completed or Failed in the store.
async fn run_outbound_operation(
    config: DaemonConfig,
    relay_state: Arc<dyn RelayPeerPort>,
    store: ManagedContextOutboundOperationStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    ticket: ManagedContextTransferTicket,
    caller: Option<ManagedContextOutboundCaller>,
    interactive: bool,
) {
    let plan = ticket.context_plan.package_binding();
    let context_id = plan.context_id.clone();
    let authoritative_ticket = match fetch_authoritative_ticket(&config, &store, &ticket).await {
        Ok(authoritative) if authoritative == ticket => authoritative,
        Ok(_) => {
            let error = outbound_service_error(
                "caller-supplied managed-context ticket does not match Cloud",
                false,
            );
            let retirement_error =
                retire_matching_artifact_after_terminal_preflight(&config, &store, &ticket).err();
            store.update(&context_id, |status| {
                fail_terminal_preflight_status(status, &error, retirement_error.as_ref())
            });
            return;
        }
        Err(error) => {
            let retirement_error = if error_is_retryable(&error) {
                None
            } else {
                retire_matching_artifact_after_terminal_preflight(&config, &store, &ticket).err()
            };
            store.update(&context_id, |status| {
                fail_terminal_preflight_status(status, &error, retirement_error.as_ref())
            });
            return;
        }
    };
    // MP-08/MP-11: owner confirmation gates every selection, including
    // kernel-only copies, before either development preparation or packaging.
    let owner_copy = authoritative_ticket
        .context_plan
        .package_binding()
        .destination
        .is_some();
    if owner_copy {
        let review = match (caller.as_ref(), interactive) {
            (Some(caller), true) => {
                caller
                    .runtime
                    .review_credential_free_owner_context(
                        &authoritative_ticket
                            .context_plan
                            .package_binding()
                            .development,
                        &context_id,
                        &authoritative_ticket.target.machine_id,
                    )
                    .await
            }
            _ => Err(crate::managed_context::owner_managed::admission_error(
                "Owner-managed context copy requires native source confirmation",
            )),
        };
        if let Err(error) = review {
            let retirement_error = retire_matching_artifact_after_terminal_preflight(
                &config,
                &store,
                &authoritative_ticket,
            )
            .err();
            store.update(&context_id, |status| {
                fail_terminal_preflight_status(status, &error, retirement_error.as_ref())
            });
            return;
        }
    }
    // A Vault login or this kernel's own Vault is read from the Vault, which preflight's unlock
    // may no longer cover.
    let vault_open = match caller.as_ref() {
        Some(caller) => match package_export_reads_vault(
            &config,
            &store,
            &provider_account_profiles,
            &authoritative_ticket,
        ) {
            Ok(true) => caller
                .runtime
                .vault_for_login_export(caller.session_id.as_deref(), caller.launch_id.as_deref())
                .await
                .map(Some)
                .map_err(|_| vault_locked_error()),
            Ok(false) => Ok(None),
            Err(error) => Err(error),
        },
        None => Ok(None),
    };
    let _vault_open = match vault_open {
        Ok(vault_open) => vault_open,
        Err(error) => {
            store.update(&context_id, |status| fail_status(status, &error));
            return;
        }
    };
    let task_store = store.clone();
    let task_context_id = context_id.clone();
    let task_config = config.clone();
    let task_ticket = authoritative_ticket.clone();
    let task_provider_account_profiles = provider_account_profiles.clone();
    let task_project_names = caller
        .as_ref()
        .map(|caller| {
            collect_source_project_names(
                caller.runtime.as_ref(),
                &authoritative_ticket.context_plan.package_binding(),
            )
        })
        .unwrap_or_default();
    let task_event_connections = caller.map(|caller| {
        EventConnectionSource::new(
            caller.runtime.event_connection_registry(),
            &config,
            &caller.user_id,
        )
    });
    let package_store = task_store.clone();
    let package = tokio::task::spawn_blocking(move || {
        prepare_managed_context_package_for_ticket(
            &task_config,
            &package_store,
            &task_provider_account_profiles,
            task_event_connections.as_ref(),
            &task_project_names,
            &task_ticket,
        )
    })
    .await
    .map_err(|error| {
        outbound_service_error(format!("managed-context export task failed: {error}"), true)
    })
    .and_then(|result| result);
    let prepared = match package {
        Ok(result) => result,
        Err(error) => {
            task_store.update(&task_context_id, |status| fail_status(status, &error));
            return;
        }
    };
    task_store.update(&task_context_id, |status| {
        status.phase = ManagedContextOutboundOperationPhase::Uploading;
        status.package_size_bytes = prepared.package.package_size_bytes;
    });
    let transport = RelayManagedContextPeerTransport::new(
        config,
        relay_state,
        authoritative_ticket.target.kernel_id.clone(),
        authoritative_ticket.target.relay_public_key.clone(),
    );
    let resume = match load_transfer_checkpoint(&prepared.artifact_root) {
        Ok(resume) => resume,
        Err(error) => {
            task_store.update(&task_context_id, |status| fail_status(status, &error));
            return;
        }
    };
    let target_machine_id = authoritative_ticket.target.machine_id.clone();
    let transfer = transfer_managed_context_package_with_resume(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan,
                target_environment_id: authoritative_ticket.environment_id,
                target_kernel_id: authoritative_ticket.target.kernel_id,
                target_key_thumbprint: authoritative_ticket.target.key_thumbprint,
                package: prepared.package,
                capability: prepared.capability,
            },
            resume,
            |checkpoint| persist_transfer_checkpoint(&prepared.artifact_root, checkpoint),
            |target_status| {
                task_store.update(&task_context_id, |status| {
                    status.accepted_bytes = target_status.accepted_bytes;
                    status.package_size_bytes = target_status.archive_size_bytes;
                    if matches!(
                        target_status.phase,
                        crate::transport::relay_peer::RelayManagedContextTransferPhase::Importing
                            | crate::transport::relay_peer::RelayManagedContextTransferPhase::ReadyToImport
                    ) {
                        status.phase = ManagedContextOutboundOperationPhase::Importing;
                    }
                });
            },
        )
        .await;
    match transfer {
        Ok(result) => {
            approve_transfer_target_machine(&target_machine_id);
            complete_outbound_operation(
                &task_store,
                &task_context_id,
                &prepared.artifact_root,
                result,
            )
        }
        Err(error) => {
            if error_is_retryable(&error) {
                task_store.update(&task_context_id, |status| fail_status(status, &error));
            } else {
                let terminal_error = retire_artifact_root(&prepared.artifact_root).err();
                task_store.update(&task_context_id, |status| {
                    fail_status(status, terminal_error.as_ref().unwrap_or(&error));
                });
            }
        }
    }
}

// MP-08/MP-10: Cloud's ticket names the machine this home asked Cloud for and the transfer proved its kernel key,
// so the owner's own managed machine needs no `/machine approve` on this home.
fn approve_transfer_target_machine(machine_id: &str) {
    if let Err(error) = crate::config::DaemonConfig::approve_remote_machine(machine_id) {
        tracing::warn!(machine_id, %error, "managed machine stays pending: approval could not be saved; approve it with /machine approve");
    }
}

async fn fetch_authoritative_ticket(
    config: &DaemonConfig,
    store: &ManagedContextOutboundOperationStore,
    requested: &ManagedContextTransferTicket,
) -> Result<ManagedContextTransferTicket, DaemonError> {
    if requested
        .context_plan
        .package_binding()
        .destination
        .is_some()
    {
        return crate::managed_context::owner_authority::authorize_export(config, requested, store)
            .await;
    }
    let body = outbound_report::source_identity_body(config, &requested.environment_id)?;
    let cloud = config.cloud_relay.as_ref().ok_or_else(|| {
        outbound_service_error_with_code(
            outbound_report::SOURCE_CLOUD_UNREACHABLE,
            "source kernel is not connected to Chariox Cloud",
            true,
        )
    })?;
    post_cloud_json(cloud.api_url.clone(), "/v1/kernels/context/ticket", body)
        .await
        .map_err(|error| {
            let retryable = cloud_error_is_retryable(&error);
            if requested
                .context_plan
                .package_binding()
                .destination
                .is_some()
            {
                crate::managed_context::owner_managed::cloud_admission_error(error)
            } else {
                // Only a Cloud that could not be reached says the source is unreachable.
                outbound_service_error_with_code(
                    if retryable {
                        outbound_report::SOURCE_CLOUD_UNREACHABLE
                    } else {
                        "managed_context_source_unavailable"
                    },
                    format!(
                        "Cloud could not authorize the managed-context transfer ticket: {error}"
                    ),
                    retryable,
                )
            }
        })
}

fn retire_matching_artifact_after_terminal_preflight(
    config: &DaemonConfig,
    store: &ManagedContextOutboundOperationStore,
    ticket: &ManagedContextTransferTicket,
) -> Result<bool, DaemonError> {
    let plan = ticket.context_plan.package_binding();
    let artifact_parent = store.artifact_parent(config)?;
    if !path_entry_exists(&artifact_parent)? {
        return Ok(false);
    }
    validate_artifact_root(&artifact_parent)?;
    let _artifact_guard = store
        .artifact_lock
        .lock()
        .expect("managed-context outbound artifact lock");
    let artifact_root = artifact_parent.join(&plan.context_id);
    if !path_entry_exists(&artifact_root)? {
        return Ok(false);
    }
    validate_artifact_root(&artifact_root)?;
    let state_path = artifact_root.join("state.json");
    if !path_entry_exists(&state_path)? {
        return Ok(false);
    }
    let state_bytes = read_bounded_regular_file(&state_path, MAX_OUTBOUND_ARTIFACT_STATE_BYTES)?;
    let persisted =
        serde_json::from_slice::<PersistedOutboundArtifact>(&state_bytes).map_err(|error| {
            outbound_service_error(
                format!("parse managed-context outbound state before retirement: {error}"),
                true,
            )
        })?;
    if !persisted_artifact_matches_ticket(&persisted, ticket, &plan) {
        return Ok(false);
    }
    retire_artifact_root(&artifact_root)?;
    Ok(true)
}

#[cfg(test)]
fn prepare_managed_context_package(
    config: &DaemonConfig,
    store: &ManagedContextOutboundOperationStore,
    provider_account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    ticket: &ManagedContextTransferTicket,
) -> Result<PreparedOutboundArtifact, DaemonError> {
    let empty_project_names = BTreeMap::new();
    prepare_managed_context_package_for_ticket(
        config,
        store,
        provider_account_profiles,
        None,
        &empty_project_names,
        ticket,
    )
}

fn collect_source_project_names(
    runtime: &dyn crate::managed_context::ManagedContextRuntimePort,
    plan: &crate::managed_context::package::ManagedContextPlanBinding,
) -> BTreeMap<String, String> {
    let ManagedContextDevelopmentSelection::SourceProjects { projects } = &plan.development else {
        return BTreeMap::new();
    };
    let mut names = BTreeMap::new();
    for project in projects {
        if let Some(name) = runtime.project_name_for_export(&project.project_id) {
            names.insert(project.project_id.clone(), name);
        }
    }
    names
}

/// The registry that holds the event connections a transfer may copy, and the
/// user they belong to.
pub struct EventConnectionSource {
    pub registry: crate::event_connection::EventConnectionRegistry,
    pub owner_user_id: String,
}

impl EventConnectionSource {
    pub fn new(
        registry: crate::event_connection::EventConnectionRegistry,
        config: &DaemonConfig,
        caller_user_id: &str,
    ) -> Self {
        Self {
            registry,
            owner_user_id: crate::event_connection::event_connection_user_id(
                config,
                caller_user_id,
            ),
        }
    }
}

fn prepare_managed_context_package_for_ticket(
    config: &DaemonConfig,
    store: &ManagedContextOutboundOperationStore,
    provider_account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    event_connections: Option<&EventConnectionSource>,
    project_names: &BTreeMap<String, String>,
    ticket: &ManagedContextTransferTicket,
) -> Result<PreparedOutboundArtifact, DaemonError> {
    let plan = ticket.context_plan.package_binding();
    let artifact_parent = store.artifact_parent(config)?;
    create_private_directory(&artifact_parent)?;
    let artifact_guard = store
        .artifact_lock
        .lock()
        .expect("managed-context outbound artifact lock");
    let mut active_context_ids = store.active_context_ids();
    active_context_ids.remove(&plan.context_id);
    let inventory = reconcile_outbound_artifacts(
        &artifact_parent,
        &active_context_ids,
        crate::session::unix_epoch_ms(),
    )?;
    retire_oldest_retained_artifacts(inventory.retained, &plan.context_id)?;
    let artifact_root = artifact_parent.join(&plan.context_id);
    if path_entry_exists(&artifact_root)? {
        validate_artifact_root(&artifact_root)?;
        let state_path = artifact_root.join("state.json");
        if path_entry_exists(&state_path)? {
            let restored =
                restore_prepared_artifact(ticket, plan.clone(), artifact_root.clone(), &state_path);
            if matches!(
                &restored,
                Err(DaemonError::ManagedContext {
                    code: "managed_context_outbound_artifact_incomplete",
                    ..
                })
            ) {
                remove_artifact_root(&artifact_root)?;
            } else {
                return restored;
            }
        }
        remove_artifact_root(&artifact_root)?;
    }
    if inventory.root_count >= MAX_OUTBOUND_ARTIFACT_SCAN_ENTRIES {
        return Err(outbound_service_error_with_code(
            "managed_context_copy_limit_reached",
            "managed-context outbound artifact root quota is reached",
            false,
        ));
    }
    create_private_directory(&artifact_root)?;
    drop(artifact_guard);
    let mut cleanup = ArtifactRootCleanup::new(artifact_root.clone());
    let development = match &plan.development {
        ManagedContextDevelopmentSelection::Empty => ManagedContextPackageDevelopment::Empty,
        ManagedContextDevelopmentSelection::SourceProjects { projects } => {
            let mut archives = Vec::with_capacity(projects.len());
            for (index, project) in projects.iter().enumerate() {
                let selections = project
                    .repositories
                    .iter()
                    .map(resolve_repository_selection)
                    .collect::<Result<Vec<_>, DaemonError>>()?;
                let vault = super::development::vault_artifacts::ExportVault::new(
                    config,
                    &plan.context_id,
                    &ticket.target.kernel_id,
                    &ticket.target.relay_public_key,
                    &project.project_id,
                );
                let exported = super::development::export_development_context_with_vault(
                    DevelopmentContextExportRequest {
                        project_id: project.project_id.clone(),
                        repositories: selections,
                        archive_path: artifact_root.join(format!("development-{index}.tar.gz")),
                    },
                    project_names.get(&project.project_id).map(String::as_str),
                    Some(&vault),
                )?;
                archives.push(ManagedContextPackageDevelopmentArchive {
                    archive_path: exported.archive_path,
                    archive_sha256: exported.archive_sha256,
                });
            }
            ManagedContextPackageDevelopment::FromSource { archives }
        }
    };
    let mut selected_claude_credential_ids = std::collections::BTreeSet::new();
    let provider_accounts = match &plan.provider_accounts {
        ManagedContextProviderAccountSelection::None => ManagedContextPackageProviderAccounts::None,
        ManagedContextProviderAccountSelection::All => {
            return Err(outbound_service_error(
                "this machine was ordered before its logins had to be named, so none is copied to it. Order another one and name the logins it needs",
                false,
            ))
        }
        ManagedContextProviderAccountSelection::Selected { accounts } => {
            let owner_user_id = source_account_owner(config)?;
            let mut materializations = Vec::with_capacity(accounts.len());
            let mut vault_logins = Vec::new();
            let mut serialized_component_bytes = 2u64;
            for account in accounts {
                let unavailable = |_| {
                    outbound_service_error(
                        format!(
                            "selected {} provider account `{}` has no transferable credentials",
                            account.provider, account.account_profile
                        ),
                        false,
                    )
                };
                if provider_account_profiles
                    .login_is_vault_credential(
                        &owner_user_id,
                        &account.provider,
                        &account.account_profile,
                    )
                    .map_err(unavailable)?
                {
                    if crate::provider::canonical_provider_family(&account.provider)
                        == Some("claude")
                    {
                        let source = provider_account_profiles
                            .credential_source_profile_id(
                                &owner_user_id,
                                "claude",
                                &account.account_profile,
                            )
                            .unwrap_or_else(|_| account.account_profile.clone());
                        selected_claude_credential_ids.insert(
                            crate::provider::provider_account_credential_id(
                                &owner_user_id,
                                "claude",
                                &source,
                            ),
                        );
                        selected_claude_credential_ids.insert(
                            crate::provider::provider_account_credential_id(
                                &owner_user_id,
                                "claude",
                                &account.account_profile,
                            ),
                        );
                    }
                    vault_logins.push(
                        provider_account_profiles
                            .export_vault_login(
                                config,
                                &owner_user_id,
                                &account.provider,
                                &account.account_profile,
                                &crate::account_profile::VaultLoginSeal {
                                    source_private_key: &config.relay_private_key,
                                    target_public_key: &ticket.target.relay_public_key,
                                    context_id: &plan.context_id,
                                    source_kernel_id: &config.daemon_id,
                                    target_kernel_id: &ticket.target.kernel_id,
                                },
                            )
                            .map_err(vault_login_export_error)?,
                    );
                    continue;
                }
                if crate::provider::canonical_provider_family(&account.provider) == Some("claude") {
                    return Err(outbound_service_error(
                            format!(
                                "selected {} provider account `{}` has no transferable credentials; create a Claude setup token in Provider Accounts first",
                                account.provider, account.account_profile
                            ),
                            false,
                        ));
                }
                let materialization = provider_account_profiles
                    .export_managed_context_materialization(
                        &owner_user_id,
                        &account.provider,
                        &account.account_profile,
                    )
                    .map_err(|_| {
                        outbound_service_error(
                            format!(
                                "selected {} provider account `{}` has no transferable credentials",
                                account.provider, account.account_profile
                            ),
                            false,
                        )
                    })?;
                provider_account_profiles
                    .record_credential_issued(&owner_user_id, &materialization)
                    .map_err(|error| outbound_service_error(error.to_string(), false))?;
                append_bounded_provider_account_materialization(
                    &mut materializations,
                    &mut serialized_component_bytes,
                    materialization,
                )?;
            }
            // Row 582: logins that live in the Vault need a Vault to land in. A kernel context
            // carries the source Vault itself; without one, the target creates its own from
            // this kernel's key, sealed for it, the way a client-created Vault is made.
            let vault_seed = if !vault_logins.is_empty()
                && plan.kernel_context == ManagedContextKernelSelection::Empty
            {
                Some(Box::new(
                    crate::secret::export_vault_key_seed(
                        &config.user_config.credential_vault.path,
                        &config.daemon_id,
                        &config.relay_private_key,
                        &ticket.target.kernel_id,
                        &ticket.target.relay_public_key,
                    )
                    .map_err(vault_login_export_error)?,
                ))
            } else {
                None
            };
            ManagedContextPackageProviderAccounts::Selected {
                materializations,
                vault_logins,
                vault_seed,
            }
        }
    };
    let git_credentials = match &plan.git_credentials {
        ManagedContextGitCredentialSelection::None => ManagedContextPackageGitCredentials::None,
        selection @ ManagedContextGitCredentialSelection::Selected { .. } => {
            let command_context =
                crate::managed_context::scm::GitCredentialCommandContext::source_from_process()?;
            let materializations = crate::managed_context::scm::export_selected_git_credentials(
                selection,
                &command_context,
            )?;
            ManagedContextPackageGitCredentials::Selected { materializations }
        }
    };
    let event_connections = match (&plan.event_connections, event_connections) {
        (ManagedContextEventConnectionSelection::None, _) => {
            ManagedContextPackageEventConnections::None
        }
        (selection, Some(source)) => ManagedContextPackageEventConnections::Selected {
            records: crate::managed_context::event_connections::export_selected(
                selection,
                &source.registry,
                &source.owner_user_id,
            )?,
        },
        (_, None) => {
            return Err(outbound_service_error(
                "source kernel has no event connections to transfer",
                false,
            ))
        }
    };
    let source_key_thumbprint = public_key_thumbprint(&config.relay_public_key);
    let kernel_context = match plan.kernel_context {
        ManagedContextKernelSelection::Empty => ManagedContextPackageKernel::Empty,
        ManagedContextKernelSelection::SourceKernelWithoutCredentials => {
            ManagedContextPackageKernel::FromKernel(Box::new(
                crate::managed_context::kernel::export_kernel_context_without_credentials(
                    KernelContextExportRequest {
                        context_id: plan.context_id.clone(),
                        source_kernel_id: config.daemon_id.clone(),
                        source_key_thumbprint: source_key_thumbprint.clone(),
                        target_kernel_id: ticket.target.kernel_id.clone(),
                        target_key_thumbprint: ticket.target.key_thumbprint.clone(),
                        vault: None,
                        allowed_claude_provider_credential_ids: None,
                    },
                )?,
            ))
        }
        ManagedContextKernelSelection::SourceKernel => {
            let vault = export_transferred_vault_snapshot_filtered(
                &config.user_config.credential_vault.path,
                &plan.context_id,
                &config.daemon_id,
                &config.relay_private_key,
                &ticket.target.kernel_id,
                &ticket.target.relay_public_key,
                Some(&selected_claude_credential_ids),
            )?;
            ManagedContextPackageKernel::FromKernel(Box::new(export_kernel_context(
                KernelContextExportRequest {
                    context_id: plan.context_id.clone(),
                    source_kernel_id: config.daemon_id.clone(),
                    source_key_thumbprint: source_key_thumbprint.clone(),
                    target_kernel_id: ticket.target.kernel_id.clone(),
                    target_key_thumbprint: ticket.target.key_thumbprint.clone(),
                    vault: Some(vault),
                    allowed_claude_provider_credential_ids: Some(selected_claude_credential_ids),
                },
            )?))
        }
    };
    if plan.destination.is_some() {
        if let (
            ManagedContextPackageDevelopment::FromSource { archives },
            ManagedContextDevelopmentSelection::SourceProjects { projects },
        ) = (&development, &plan.development)
        {
            for (archive, project) in archives.iter().zip(projects) {
                crate::managed_context::credential_free::validate_development_archive(
                    &archive.archive_path,
                    &project.project_id,
                    Some(&project.repositories),
                )?;
            }
        }
    }
    let development_archive_paths: Vec<PathBuf> = match &development {
        ManagedContextPackageDevelopment::Empty => Vec::new(),
        ManagedContextPackageDevelopment::FromSource { archives } => archives
            .iter()
            .map(|archive| archive.archive_path.clone())
            .collect(),
    };
    let package = export_managed_context_package(ManagedContextPackageExportRequest {
        plan,
        target_environment_id: ticket.environment_id.clone(),
        source_kernel_id: config.daemon_id.clone(),
        source_key_thumbprint,
        target_kernel_id: ticket.target.kernel_id.clone(),
        target_key_thumbprint: ticket.target.key_thumbprint.clone(),
        development,
        kernel_context,
        provider_accounts,
        git_credentials,
        event_connections,
        package_path: artifact_root.join("managed-context.pkg"),
    })?;
    for path in development_archive_paths {
        fs::remove_file(path).map_err(|error| {
            outbound_service_io_error("remove packaged development context archive", error)
        })?;
    }
    let capability = random_managed_context_capability();
    let persisted = PersistedOutboundArtifact {
        destination: ticket.context_plan.package_binding().destination.clone(),
        schema_version: OUTBOUND_ARTIFACT_SCHEMA_VERSION,
        created_at_ms: crate::session::unix_epoch_ms(),
        environment_id: ticket.environment_id.clone(),
        plan_digest: package.plan.plan_digest.clone(),
        target_kernel_id: ticket.target.kernel_id.clone(),
        target_key_thumbprint: ticket.target.key_thumbprint.clone(),
        package_sha256: package.package_sha256.clone(),
        package_size_bytes: package.package_size_bytes,
        development_archive_sha256s: package.development_archive_sha256s.clone(),
        kernel_context_snapshot_sha256: package.kernel_context_snapshot_sha256.clone(),
        provider_accounts_sha256: package.provider_accounts_sha256.clone(),
        git_credentials_sha256: package.git_credentials_sha256.clone(),
        capability: capability.clone(),
    };
    let state_bytes = serde_json::to_vec(&persisted).map_err(|error| {
        outbound_service_error(
            format!("serialize managed-context outbound state: {error}"),
            true,
        )
    })?;
    if state_bytes.len() as u64 > MAX_OUTBOUND_ARTIFACT_STATE_BYTES {
        return Err(outbound_service_error(
            "managed-context outbound state exceeds its size limit",
            false,
        ));
    }
    crate::config::write_private_file(&artifact_root.join("state.json"), &state_bytes).map_err(
        |error| outbound_service_io_error("persist managed-context outbound state", error),
    )?;
    cleanup.keep();
    Ok(PreparedOutboundArtifact {
        package,
        capability,
        artifact_root,
    })
}

fn append_bounded_provider_account_materialization(
    materializations: &mut Vec<crate::account_profile::ProviderAccountMaterialization>,
    serialized_component_bytes: &mut u64,
    materialization: crate::account_profile::ProviderAccountMaterialization,
) -> Result<(), DaemonError> {
    let item_bytes = serde_json::to_vec(&materialization)
        .map_err(|error| outbound_service_error(error.to_string(), false))?
        .len() as u64;
    let separator_bytes = u64::from(!materializations.is_empty());
    let next_bytes = serialized_component_bytes
        .checked_add(separator_bytes)
        .and_then(|bytes| bytes.checked_add(item_bytes))
        .ok_or_else(|| {
            outbound_service_error(
                "selected provider accounts exceed the managed-context component limit",
                false,
            )
        })?;
    if next_bytes > MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES {
        return Err(outbound_service_error(
            "selected provider accounts exceed the managed-context component limit",
            false,
        ));
    }
    *serialized_component_bytes = next_bytes;
    materializations.push(materialization);
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedOutboundArtifact {
    schema_version: u32,
    created_at_ms: u64,
    environment_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<crate::managed_context::owner_managed::OwnerManagedDestination>,
    plan_digest: String,
    target_kernel_id: String,
    target_key_thumbprint: String,
    package_sha256: String,
    package_size_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    development_archive_sha256s: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kernel_context_snapshot_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_accounts_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_credentials_sha256: Option<String>,
    capability: crate::transport::relay_peer::RelayManagedContextCapability,
}

fn persisted_artifact_matches_ticket(
    persisted: &PersistedOutboundArtifact,
    ticket: &ManagedContextTransferTicket,
    plan: &crate::managed_context::package::ManagedContextPlanBinding,
) -> bool {
    persisted.schema_version == OUTBOUND_ARTIFACT_SCHEMA_VERSION
        && persisted.destination == plan.destination
        && persisted.environment_id == ticket.environment_id
        && persisted.plan_digest == plan.plan_digest
        && persisted.target_kernel_id == ticket.target.kernel_id
        && persisted.target_key_thumbprint == ticket.target.key_thumbprint
}

struct OutboundArtifactInventory {
    root_count: usize,
    /// Packages of copies that are not running now and may still resume.
    retained: Vec<RetainedOutboundArtifact>,
}

struct RetainedOutboundArtifact {
    context_id: String,
    created_at_ms: u64,
    root: PathBuf,
    /// How much of `RETAINED_OUTBOUND_ARTIFACT_ROOM` the package takes.
    room: usize,
}

/// Keeps retained packages, newest first, while they fit the room and retires the rest, so copies
/// that stopped long ago never stand in the way of a new one. The copy being prepared keeps its
/// own package.
fn retire_oldest_retained_artifacts(
    mut retained: Vec<RetainedOutboundArtifact>,
    preparing_context_id: &str,
) -> Result<(), DaemonError> {
    retained.retain(|artifact| artifact.context_id != preparing_context_id);
    retained.sort_by(|left, right| {
        (right.created_at_ms, &right.context_id).cmp(&(left.created_at_ms, &left.context_id))
    });
    let mut room = RETAINED_OUTBOUND_ARTIFACT_ROOM;
    for artifact in &retained {
        if artifact.room <= room {
            room -= artifact.room;
        } else {
            retire_artifact_root(&artifact.root)?;
        }
    }
    Ok(())
}

fn keep_damaged_outbound_entry_beside(path: &Path) -> Option<PathBuf> {
    if fs::symlink_metadata(path).is_err() {
        return None;
    }
    let file_name = path.file_name()?.to_string_lossy();
    let stamp = crate::session::unix_epoch_ms();
    for attempt in 0..1000_u32 {
        let candidate_name = if attempt == 0 {
            format!("{file_name}.damaged-{stamp}")
        } else {
            format!("{file_name}.damaged-{stamp}-{attempt}")
        };
        let candidate = path.with_file_name(candidate_name);
        if fs::symlink_metadata(&candidate).is_err() {
            if fs::rename(path, &candidate).is_ok() {
                return Some(candidate);
            }
            return None;
        }
    }
    None
}

fn reconcile_outbound_artifacts(
    artifact_parent: &Path,
    active_context_ids: &BTreeSet<String>,
    now_ms: u64,
) -> Result<OutboundArtifactInventory, DaemonError> {
    create_private_directory(artifact_parent)?;
    let entries = fs::read_dir(artifact_parent)
        .map_err(|error| outbound_service_io_error("list outbound artifacts", error))?
        .take(MAX_OUTBOUND_ARTIFACT_SCAN_ENTRIES + 2)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| outbound_service_io_error("list outbound artifacts", error))?;
    if entries.len() > MAX_OUTBOUND_ARTIFACT_SCAN_ENTRIES + 1 {
        return Err(outbound_service_error_with_code(
            "managed_context_copy_limit_reached",
            "managed-context outbound artifact inventory exceeds its scan limit",
            false,
        ));
    }
    let mut inventory = OutboundArtifactInventory {
        root_count: 0,
        retained: Vec::new(),
    };
    for entry in entries {
        if entry.file_name().to_str() == Some(".operations") {
            validate_artifact_root(&entry.path())?;
            continue;
        }
        if let Err(error) = reconcile_outbound_artifact_entry(
            &mut inventory,
            artifact_parent,
            active_context_ids,
            now_ms,
            &entry,
        ) {
            tracing::warn!(
                path = %entry.path().display(),
                %error,
                "Skipping strange or unreadable managed-context outbound entry; leaving it untouched"
            );
        }
    }
    Ok(inventory)
}

fn reconcile_outbound_artifact_entry(
    inventory: &mut OutboundArtifactInventory,
    artifact_parent: &Path,
    active_context_ids: &BTreeSet<String>,
    now_ms: u64,
    entry: &fs::DirEntry,
) -> Result<(), DaemonError> {
    let name = entry.file_name().into_string().map_err(|_| {
        outbound_service_error(
            "managed-context outbound artifact name is not portable UTF-8",
            false,
        )
    })?;
    if !valid_artifact_name(&name) {
        return Err(outbound_service_error(
            "managed-context outbound artifact name is invalid",
            false,
        ));
    }
    let root = entry.path();
    validate_artifact_root(&root)?;
    if active_context_ids.contains(&name) {
        inventory.root_count = inventory.root_count.saturating_add(1);
        return Ok(());
    }
    let state_path = root.join("state.json");
    if !path_entry_exists(&state_path)? {
        remove_artifact_root(&root)?;
        return Ok(());
    }
    let state_bytes = read_bounded_regular_file(&state_path, MAX_OUTBOUND_ARTIFACT_STATE_BYTES)?;
    let persisted = match serde_json::from_slice::<PersistedOutboundArtifact>(&state_bytes) {
        Ok(persisted) => persisted,
        Err(_) => {
            remove_artifact_root(&root)?;
            return Ok(());
        }
    };
    if persisted.schema_version != OUTBOUND_ARTIFACT_SCHEMA_VERSION
        || persisted.created_at_ms == 0
        || persisted.package_size_bytes == 0
    {
        remove_artifact_root(&root)?;
        return Ok(());
    }
    if cleanup_durable_completion(artifact_parent, &name, &persisted)? {
        return Ok(());
    }
    let retired_marker = root.join("retired");
    if path_entry_exists(&retired_marker)? {
        if retired_marker_age_ms(&retired_marker, now_ms)? >= OUTBOUND_ARTIFACT_RETENTION_MS {
            remove_artifact_root(&root)?;
            return Ok(());
        }
        retire_artifact_root(&root)?;
        validate_settled_artifact_entries(&root)?;
        inventory.root_count = inventory.root_count.saturating_add(1);
        return Ok(());
    }
    if now_ms.saturating_sub(persisted.created_at_ms) >= OUTBOUND_ARTIFACT_RETENTION_MS {
        retire_artifact_root(&root)?;
        validate_settled_artifact_entries(&root)?;
        inventory.root_count = inventory.root_count.saturating_add(1);
        return Ok(());
    }
    let package_path = root.join("managed-context.pkg");
    if !path_entry_exists(&package_path)? {
        retire_artifact_root(&root)?;
        validate_settled_artifact_entries(&root)?;
        inventory.root_count = inventory.root_count.saturating_add(1);
        return Ok(());
    }
    let actual_size = bounded_regular_file_size(
        &package_path,
        u64::MAX,
        "inspect retained managed-context package",
    )?;
    if actual_size != persisted.package_size_bytes {
        retire_artifact_root(&root)?;
        validate_settled_artifact_entries(&root)?;
        inventory.root_count = inventory.root_count.saturating_add(1);
        return Ok(());
    }
    validate_settled_artifact_entries(&root)?;
    inventory.root_count = inventory.root_count.saturating_add(1);
    let logins_and_settings_only = persisted.development_archive_sha256s.is_empty()
        && persisted.kernel_context_snapshot_sha256.is_none();
    inventory.retained.push(RetainedOutboundArtifact {
        context_id: name,
        created_at_ms: persisted.created_at_ms,
        root,
        room: if logins_and_settings_only {
            1
        } else {
            BULK_RETAINED_ARTIFACT_ROOM
        },
    });
    Ok(())
}

fn valid_artifact_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && (value.as_bytes()[0].is_ascii_lowercase() || value.as_bytes()[0].is_ascii_digit())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'.' | b'_' | b':' | b'-')
        })
}

fn validate_settled_artifact_entries(root: &Path) -> Result<(), DaemonError> {
    let entries = fs::read_dir(root)
        .map_err(|error| outbound_service_io_error("list retained outbound artifact", error))?
        .take(5)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| outbound_service_io_error("list retained outbound artifact", error))?;
    if entries.len() > 4
        || entries.iter().any(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("state.json" | "managed-context.pkg" | "retired" | "transfer.json")
            )
        })
    {
        return Err(outbound_service_error(
            "managed-context outbound artifact contains unexpected files",
            false,
        ));
    }
    Ok(())
}

fn bounded_regular_file_size(
    path: &Path,
    maximum: u64,
    operation: &'static str,
) -> Result<u64, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    configure_no_follow(&mut options);
    let file = options
        .open(path)
        .map_err(|error| outbound_service_io_error(operation, error))?;
    let metadata = file
        .metadata()
        .map_err(|error| outbound_service_io_error(operation, error))?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > maximum {
        return Err(outbound_service_error(
            "managed-context outbound artifact is not a bounded regular file",
            false,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(outbound_service_error(
                "managed-context outbound artifact must not be hard-linked",
                false,
            ));
        }
    }
    Ok(metadata.len())
}

fn retired_marker_age_ms(marker: &Path, now_ms: u64) -> Result<u64, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    configure_no_follow(&mut options);
    let file = options.open(marker).map_err(|error| {
        outbound_service_io_error("open retired outbound artifact marker", error)
    })?;
    let metadata = file.metadata().map_err(|error| {
        outbound_service_io_error("inspect retired outbound artifact marker", error)
    })?;
    if !metadata.is_file() || metadata.len() > 64 {
        return Err(outbound_service_error(
            "managed-context retired artifact marker is invalid",
            false,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(outbound_service_error(
                "managed-context retired artifact marker must not be hard-linked",
                false,
            ));
        }
    }
    let modified_ms = metadata
        .modified()
        .map_err(|error| {
            outbound_service_io_error("read retired outbound artifact marker time", error)
        })?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| {
            outbound_service_error(
                "managed-context retired artifact marker time is invalid",
                false,
            )
        })?
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    Ok(now_ms.saturating_sub(modified_ms))
}

fn retire_artifact_root(root: &Path) -> Result<(), DaemonError> {
    let marker = root.join("retired");
    if path_entry_exists(&marker)? {
        retired_marker_age_ms(&marker, crate::session::unix_epoch_ms())?;
    } else {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        let mut file = options
            .open(&marker)
            .map_err(|error| outbound_service_io_error("retire outbound artifact", error))?;
        file.write_all(b"retired\n")
            .and_then(|_| file.sync_all())
            .map_err(|error| outbound_service_io_error("retire outbound artifact", error))?;
    }
    for path in [
        root.join("managed-context.pkg"),
        root.join("development.tar.gz"),
        root.join("transfer.json"),
    ] {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(outbound_service_io_error(
                    "remove retired outbound artifact",
                    error,
                ))
            }
        }
    }
    Ok(())
}

struct PreparedOutboundArtifact {
    package: crate::managed_context::package::ManagedContextPackageExportResult,
    capability: crate::transport::relay_peer::RelayManagedContextCapability,
    artifact_root: PathBuf,
}

fn restore_prepared_artifact(
    ticket: &ManagedContextTransferTicket,
    plan: crate::managed_context::package::ManagedContextPlanBinding,
    artifact_root: PathBuf,
    state_path: &Path,
) -> Result<PreparedOutboundArtifact, DaemonError> {
    if path_entry_exists(&artifact_root.join("retired"))? {
        return Err(outbound_service_error(
            "managed-context source artifacts were retired; create a new managed context",
            false,
        ));
    }
    let state_bytes = read_bounded_regular_file(state_path, MAX_OUTBOUND_ARTIFACT_STATE_BYTES)?;
    let persisted =
        serde_json::from_slice::<PersistedOutboundArtifact>(&state_bytes).map_err(|error| {
            outbound_service_error_with_code(
                "managed_context_outbound_artifact_incomplete",
                format!("parse managed-context outbound state: {error}"),
                true,
            )
        })?;
    if !persisted_artifact_matches_ticket(&persisted, ticket, &plan)
        || persisted.created_at_ms == 0
        || persisted.package_size_bytes == 0
    {
        return Err(outbound_service_error(
            "persisted managed-context outbound state conflicts with the launch ticket",
            false,
        ));
    }
    if crate::session::unix_epoch_ms().saturating_sub(persisted.created_at_ms)
        >= OUTBOUND_ARTIFACT_RETENTION_MS
    {
        retire_artifact_root(&artifact_root)?;
        return Err(outbound_service_error(
            "managed-context source artifacts expired; create a new managed context",
            false,
        ));
    }
    let package_path = artifact_root.join("managed-context.pkg");
    if !path_entry_exists(&package_path)? {
        retire_artifact_root(&artifact_root)?;
        return Err(outbound_service_error(
            "persisted managed-context package is missing; create a new managed context",
            false,
        ));
    }
    Ok(PreparedOutboundArtifact {
        package: crate::managed_context::package::ManagedContextPackageExportResult {
            plan,
            package_path,
            package_sha256: persisted.package_sha256,
            package_size_bytes: persisted.package_size_bytes,
            development_archive_sha256s: persisted.development_archive_sha256s,
            kernel_context_snapshot_sha256: persisted.kernel_context_snapshot_sha256,
            provider_accounts_sha256: persisted.provider_accounts_sha256,
            git_credentials_sha256: persisted.git_credentials_sha256,
        },
        capability: persisted.capability,
        artifact_root,
    })
}

pub fn validate_ticket(
    config: &DaemonConfig,
    ticket: &ManagedContextTransferTicket,
) -> Result<(), DaemonError> {
    ticket
        .context_plan
        .validate()
        .map_err(|message| outbound_service_error(message, false))?;
    let source = ticket.context_plan.source_binding().ok_or_else(|| {
        outbound_service_error(
            "managed-context plan does not select this source kernel",
            false,
        )
    })?;
    let cloud = config.cloud_relay.as_ref().ok_or_else(|| {
        outbound_service_error("source kernel is not connected to Chariox Cloud", true)
    })?;
    let source_thumbprint = public_key_thumbprint(&config.relay_public_key);
    let source_machine_id = cloud.machine_id.as_deref().ok_or_else(|| {
        outbound_service_error("source kernel Cloud Machine identity is unavailable", true)
    })?;
    if source.kernel_id != config.daemon_id
        || source.machine_id != source_machine_id
        || source.key_thumbprint != source_thumbprint
        || source.relay_realm_id != cloud.realm_id
        || ticket.target.relay_realm_id != cloud.realm_id
    {
        return Err(outbound_service_error(
            "managed-context ticket does not match the source kernel identity or relay realm",
            false,
        ));
    }
    let binding = ticket.context_plan.package_binding();
    crate::managed_context::owner_managed::validate_destination_binding(
        &ticket.environment_id,
        binding.destination.as_ref(),
        &ticket.target.kernel_id,
    )?;
    if binding
        .destination
        .as_ref()
        .is_some_and(|destination| destination.machine_id() != ticket.target.machine_id)
    {
        return Err(outbound_service_error(
            "owner context machine pin does not match destination",
            false,
        ));
    }
    if ticket.target.machine_id.trim().is_empty()
        || ticket.target.kernel_id.trim().is_empty()
        || public_key_thumbprint(&ticket.target.relay_public_key) != ticket.target.key_thumbprint
    {
        return Err(outbound_service_error(
            "managed-context target identity is invalid",
            false,
        ));
    }
    Ok(())
}

pub fn resolve_repository_selection(
    binding: &crate::managed_context::development::DevelopmentSourceRepositoryBinding,
) -> Result<DevelopmentRepositorySelection, DaemonError> {
    let worktree_path = match binding.worktree_id.as_deref() {
        None => PathBuf::from(&binding.workspace_id),
        Some(worktree_id) => registered_workspace_worktree(&binding.workspace_id, worktree_id)?
            .ok_or_else(|| {
                outbound_service_error(
                    format!(
                        "`{worktree_id}` is not a Git worktree of Workspace `{workspace}`. Run `git worktree list` in `{workspace}` and retry with a listed checkout.",
                        workspace = binding.workspace_id
                    ),
                    false,
                )
            })?,
    };
    Ok(DevelopmentRepositorySelection {
        workspace_id: binding.workspace_id.clone(),
        worktree_id: binding.worktree_id.clone(),
        worktree_path,
        role: binding.role,
    })
}

fn fail_status(status: &mut ManagedContextOutboundOperationStatus, error: &DaemonError) {
    status.phase = ManagedContextOutboundOperationPhase::Failed;
    status.failure_message = Some(match error {
        DaemonError::ManagedContext { message, .. } => message.clone(),
        _ => error.to_string(),
    });
    match error {
        DaemonError::ManagedContext {
            code, retryable, ..
        } => {
            status.failure_code = Some((*code).to_string());
            status.retryable = *retryable;
        }
        DaemonError::RelayTransport { retryable, .. } => {
            status.failure_code = Some(
                if *retryable {
                    "managed_context_target_stopped"
                } else {
                    "managed_context_transfer_failed"
                }
                .to_string(),
            );
            status.retryable = *retryable;
        }
        DaemonError::ExternalRequestFailed { retryable, .. } => {
            status.failure_code = Some("managed_context_transfer_failed".to_string());
            status.retryable = *retryable;
        }
        _ => {
            status.failure_code = Some("managed_context_transfer_failed".to_string());
            status.retryable = true;
        }
    }
}

fn fail_terminal_preflight_status(
    status: &mut ManagedContextOutboundOperationStatus,
    terminal_error: &DaemonError,
    retirement_error: Option<&DaemonError>,
) {
    fail_status(status, terminal_error);
    if retirement_error.is_some() {
        status.failure_message = Some(format!(
            "{}; retained artifact cleanup did not complete",
            status
                .failure_message
                .as_deref()
                .unwrap_or("managed-context transfer authorization failed")
        ));
    }
}

fn error_is_retryable(error: &DaemonError) -> bool {
    match error {
        DaemonError::ManagedContext { retryable, .. }
        | DaemonError::RelayTransport { retryable, .. }
        | DaemonError::ExternalRequestFailed { retryable, .. } => *retryable,
        _ => true,
    }
}

pub fn create_private_directory(path: &Path) -> Result<(), DaemonError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|error| {
                    outbound_service_io_error("secure outbound artifact directory", error)
                })?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(outbound_service_io_error(
                "create outbound artifact directory",
                error,
            ));
        }
    }
    validate_artifact_root(path)
}

fn path_entry_exists(path: &Path) -> Result<bool, DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(outbound_service_io_error(
            "inspect outbound artifact path",
            error,
        )),
    }
}

fn configure_no_follow(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
}

fn validate_artifact_root(path: &Path) -> Result<(), DaemonError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| outbound_service_io_error("inspect outbound artifact root", error))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(outbound_service_error(
            "managed-context outbound artifact root is not a private directory",
            false,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(outbound_service_error(
                "managed-context outbound artifact root ownership or mode is invalid",
                false,
            ));
        }
    }
    Ok(())
}

fn read_bounded_regular_file(path: &Path, maximum: u64) -> Result<Vec<u8>, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    configure_no_follow(&mut options);
    let file = options
        .open(path)
        .map_err(|error| outbound_service_io_error("open outbound state", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| outbound_service_io_error("inspect outbound state", error))?;
    if !metadata.is_file() || metadata.len() > maximum {
        return Err(outbound_service_error(
            "managed-context outbound state is not a bounded regular file",
            false,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(outbound_service_error(
                "managed-context outbound state must not be hard-linked",
                false,
            ));
        }
    }
    use std::io::Read;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| outbound_service_io_error("read outbound state", error))?;
    if bytes.len() as u64 > maximum {
        return Err(outbound_service_error(
            "managed-context outbound state exceeds its size limit",
            false,
        ));
    }
    Ok(bytes)
}

fn remove_artifact_root(path: &Path) -> Result<(), DaemonError> {
    if path_entry_exists(path)? {
        validate_artifact_root(path)?;
    }
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(outbound_service_io_error(
            "remove outbound artifacts",
            error,
        )),
    }
}

pub struct ArtifactRootCleanup {
    path: PathBuf,
    keep: bool,
}

struct ActiveOutboundOperation {
    store: ManagedContextOutboundOperationStore,
    context_id: String,
}

impl ActiveOutboundOperation {
    fn new(store: ManagedContextOutboundOperationStore, context_id: String) -> Self {
        Self { store, context_id }
    }
}

impl Drop for ActiveOutboundOperation {
    fn drop(&mut self) {
        self.store.finish(&self.context_id);
    }
}

impl ArtifactRootCleanup {
    pub fn new(path: PathBuf) -> Self {
        Self { path, keep: false }
    }

    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for ArtifactRootCleanup {
    fn drop(&mut self) {
        if !self.keep {
            let _ = remove_artifact_root(&self.path);
        }
    }
}

/// A locked Vault is the owner's to open and the same export is repeated afterwards.
fn source_account_owner(config: &DaemonConfig) -> Result<String, DaemonError> {
    let cloud_user_id = config
        .cloud_relay
        .as_ref()
        .map(|profile| profile.user_id.as_str())
        .ok_or_else(|| {
            outbound_service_error(
                "source kernel has no Cloud owner for provider-account transfer",
                false,
            )
        })?;
    Ok(crate::account_profile::provider_account_authority_owner_user_id(config, cloud_user_id))
}

fn vault_locked_error() -> DaemonError {
    outbound_service_error_with_code(
        outbound_report::SOURCE_VAULT_LOCKED,
        "the Vault this copy reads is locked",
        true,
    )
}

fn vault_login_export_error(error: DaemonError) -> DaemonError {
    let locked = matches!(
        &error,
        DaemonError::LocalTransport { message, .. } if message.contains("vault is locked")
    );
    if locked {
        vault_locked_error()
    } else {
        outbound_service_error(
            "a selected provider login could not be read from the Vault",
            false,
        )
    }
}

/// Whether preparing this package reads the Vault (a selected Vault login, or this kernel's own
/// Vault for a copy of it), so the Vault must be open for it. A retry that finds its package
/// already prepared reads nothing.
fn package_export_reads_vault(
    config: &DaemonConfig,
    store: &ManagedContextOutboundOperationStore,
    provider_account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    ticket: &ManagedContextTransferTicket,
) -> Result<bool, DaemonError> {
    let plan = ticket.context_plan.package_binding();
    let mut uses_vault = plan.kernel_context == ManagedContextKernelSelection::SourceKernel;
    if let ManagedContextProviderAccountSelection::Selected { accounts } = &plan.provider_accounts {
        let owner_user_id = source_account_owner(config)?;
        for account in accounts {
            uses_vault |= provider_account_profiles
                .login_is_vault_credential(
                    &owner_user_id,
                    &account.provider,
                    &account.account_profile,
                )
                .unwrap_or(false);
        }
    }
    let prepared = store
        .artifact_parent(config)?
        .join(&plan.context_id)
        .join("state.json");
    Ok(uses_vault && !path_entry_exists(&prepared)?)
}

fn outbound_service_error(message: impl Into<String>, retryable: bool) -> DaemonError {
    outbound_service_error_with_code("managed_context_source_unavailable", message, retryable)
}

fn outbound_service_error_with_code(
    code: &'static str,
    message: impl Into<String>,
    retryable: bool,
) -> DaemonError {
    DaemonError::ManagedContext {
        code,
        operation: "prepare managed context",
        message: message.into(),
        retryable,
    }
}

fn outbound_service_io_error(operation: &'static str, error: std::io::Error) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_source_unavailable",
        operation,
        message: error.to_string(),
        retryable: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_profile::{
        ProviderAccountMaterialization, ProviderAccountMaterializationFile,
        ProviderAccountProfileOrigin, ProviderAccountReplicaMetadata,
    };
    use crate::config::PersistedCloudRelayProfile;
    use crate::transport::relay_crypto;

    #[test]
    fn mp08_a_successful_transfer_approves_the_target_machine_on_this_home() {
        crate::test_support::isolated_env_test!();
        let approved = |machine_id: &str| {
            DaemonConfig::machine_registry_entries()
                .iter()
                .any(|entry| entry.machine_id == machine_id && entry.approved)
        };
        assert!(!approved("machine-target"));
        approve_transfer_target_machine("machine-target");
        assert!(approved("machine-target"));
        assert!(!approved("machine-other"));
    }

    /// Two real kernels on this host: the source prepares the package through the outbound
    /// service for a ticket naming the new machine, whose Vault was created from the source's
    /// sealed key seed (local 973); the new machine applies it. A fake token only; no provider call.
    #[test]
    fn a_vault_login_reaches_the_new_machines_own_vault_through_the_outbound_service() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        let _claude = crate::test_support::TestClaudeExecutable::new();
        const TOKEN: &str = "sk-ant-oat01-FAKETWOKERNELPROOF-0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrs";
        // A Cloud-owned kernel keeps its owner's accounts under the local account authority.
        const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-carry-proof-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let kernel = |id: &str| {
            let home = root.join(id);
            std::fs::create_dir_all(&home).unwrap();
            let mut config = DaemonConfig::new(id, id, "owner");
            config.user_config.credential_vault.backend =
                crate::config::CredentialVaultBackend::CharioxEncrypted;
            config.user_config.credential_vault.path =
                home.join("vault.json").display().to_string();
            config.cloud_relay = Some(PersistedCloudRelayProfile {
                user_id: "owner-a".into(),
                realm_id: "realm".into(),
                ..Default::default()
            });
            let profiles = crate::account_profile::ProviderAccountProfileRegistry::open(
                home.join("accounts.json"),
            )
            .unwrap();
            (home, config, profiles)
        };
        let (home_a, config_a, profiles_a) = kernel("kernel-a");
        let (home_b, config_b, profiles_b) = kernel("kernel-b");

        // Kernel A holds the Vault-backed profile.
        std::env::set_var("CHARIOX_HOME", &home_a);
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config_a.user_config.credential_vault.path),
            "two-kernel-proof-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let profile = profiles_a
            .create_managed(OWNER, "claude", "Vault token")
            .unwrap();
        crate::test_support::authenticate_provider_account(
            &profiles_a,
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .unwrap();
        crate::provider::store_provider_account_credential(
            &config_a,
            OWNER,
            "claude",
            &profile.profile_id,
            TOKEN,
            false,
        )
        .unwrap();
        // The new machine's own Vault comes from A's sealed key (local 973).
        let seed = crate::secret::export_vault_key_seed(
            Path::new(&config_a.user_config.credential_vault.path),
            &config_a.daemon_id,
            &config_a.relay_private_key,
            &config_b.daemon_id,
            &config_b.relay_public_key,
        )
        .unwrap();
        crate::secret::create_vault_from_key_seed(
            Path::new(&config_b.user_config.credential_vault.path),
            &seed,
            &config_b.daemon_id,
            &config_b.relay_private_key,
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();

        let source_thumbprint = public_key_thumbprint(&config_a.relay_public_key);
        let ticket = ManagedContextTransferTicket {
            environment_id: "environment-b".into(),
            context_plan: ManagedKernelContextPlan::provider_accounts_for_tests(
                "context-two-kernels",
                "kernel-a",
                &source_thumbprint,
                &[("claude", &profile.profile_id)],
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "kernel-b".into(),
                kernel_id: "kernel-b".into(),
                key_thumbprint: public_key_thumbprint(&config_b.relay_public_key),
                relay_public_key: config_b.relay_public_key.clone(),
            },
        };
        let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
        std::env::set_var("CHARIOX_HOME", &home_a);
        let prepared = prepare_managed_context_package(&config_a, &store, &profiles_a, &ticket)
            .expect("the outbound service seals the Vault login for the new machine");
        let package = std::fs::read(&prepared.package.package_path).unwrap();
        assert!(!package
            .windows(TOKEN.len())
            .any(|window| window == TOKEN.as_bytes()));

        // The new machine applies it.
        std::env::set_var("CHARIOX_HOME", &home_b);
        let receipt = crate::managed_context::package::apply_managed_context_package(
            crate::managed_context::package::ManagedContextPackageApplicationRequest {
                transfer_id: "ctx_two_kernels".into(),
                package_path: prepared.package.package_path.clone(),
                expected_package_sha256: prepared.package.package_sha256.clone(),
                expected_binding: crate::managed_context::package::ManagedContextPackageBinding {
                    plan: prepared.package.plan.clone(),
                    target_environment_id: ticket.environment_id.clone(),
                    source_kernel_id: config_a.daemon_id.clone(),
                    source_key_thumbprint: source_thumbprint,
                    target_kernel_id: config_b.daemon_id.clone(),
                    target_key_thumbprint: ticket.target.key_thumbprint.clone(),
                },
                development_destination_root: root.join("unused-development"),
                target_private_key: config_b.relay_private_key.clone(),
                context_import_target: None,
                provider_account_target: Some(
                    crate::managed_context::package::ManagedContextProviderAccountImportTarget {
                        registry: profiles_b.clone(),
                        owner_user_id: OWNER.into(),
                        config: config_b.clone(),
                    },
                ),
                git_credential_target: None,
                event_connection_target: None,
            },
        )
        .expect("the new machine applies the package");

        assert!(
            !format!("{receipt:?}{}", serde_json::to_string(&receipt).unwrap()).contains(TOKEN)
        );
        let imported = profiles_b
            .get(OWNER, "claude", &profile.profile_id)
            .unwrap();
        assert_eq!(
            imported.auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        assert!(
            imported.last_validated_at_ms.is_some(),
            "the verified marker"
        );
        let env = crate::provider::resolve_provider_account_credentials(
            &config_b,
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .unwrap();
        assert_eq!(
            env.iter().map(|(_, value)| value).collect::<Vec<_>>(),
            vec![TOKEN],
            "B's own Vault holds the token under the same handle"
        );
        // Nothing either kernel left on disk holds the token: not the package, the receipt, the
        // outbound state, the profile registries, the logs, nor the Vaults (sealed data only).
        assert_eq!(
            crate::test_support::secret_scan::files_holding_secret(&root, TOKEN),
            Vec::new(),
            "no file of the carry holds the token in plain, hex or base64 form"
        );
        // The same passphrase opens both Vaults; each kernel keeps its own file.
        crate::secret::lock_chariox_encrypted_vault(&config_b.user_config.credential_vault.path)
            .unwrap();
        crate::secret::clear_vault_secret_process_cache().unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config_b.user_config.credential_vault.path),
            "two-kernel-proof-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("the same passphrase opens the new machine's Vault");
        crate::secret::lock_chariox_encrypted_vault(&config_a.user_config.credential_vault.path)
            .unwrap();
        crate::secret::lock_chariox_encrypted_vault(&config_b.user_config.credential_vault.path)
            .unwrap();
        retire_artifact_root(&prepared.artifact_root).unwrap();
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(&root);
    }
    // Row 582: end-to-end Fresh outbound export (kernel_context: Empty) with a Vault-backed login
    // embeds a sealed vault_seed automatically, and an unopened target creates its own Vault and
    // imports the login without any prior SealCredentialVaultKey/CreateCredentialVault RPCs.
    #[test]
    fn fresh_outbound_export_seals_vault_seed_and_unopened_target_creates_vault_and_installs_vault_login(
    ) {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        let _claude = crate::test_support::TestClaudeExecutable::new();
        const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
        const TOKEN: &str = "sk-ant-oat01-FAKEFRESHVAULTSEED-0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnop";
        let root = std::env::temp_dir().join(format!(
            "chariox-fresh-vault-seed-proof-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let kernel = |id: &str| {
            let home = root.join(id);
            std::fs::create_dir_all(&home).unwrap();
            let mut config = DaemonConfig::new(id, id, "owner");
            config.user_config.credential_vault.backend =
                crate::config::CredentialVaultBackend::CharioxEncrypted;
            config.user_config.credential_vault.path =
                home.join("vault.json").display().to_string();
            config.cloud_relay = Some(PersistedCloudRelayProfile {
                user_id: "owner-a".into(),
                realm_id: "realm".into(),
                ..Default::default()
            });
            let profiles = crate::account_profile::ProviderAccountProfileRegistry::open(
                home.join("accounts.json"),
            )
            .unwrap();
            (home, config, profiles)
        };
        let (home_a, config_a, profiles_a) = kernel("kernel-a");
        let (home_b, config_b, profiles_b) = kernel("kernel-b");

        std::env::set_var("CHARIOX_HOME", &home_a);
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config_a.user_config.credential_vault.path),
            "fresh-seed-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let profile = profiles_a
            .create_managed(OWNER, "claude", "Vault token")
            .unwrap();
        crate::test_support::authenticate_provider_account(
            &profiles_a,
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .unwrap();
        crate::provider::store_provider_account_credential(
            &config_a,
            OWNER,
            "claude",
            &profile.profile_id,
            TOKEN,
            false,
        )
        .unwrap();
        // Kernel B starts completely unopened with NO pre-created Vault file.
        let target_vault_path = Path::new(&config_b.user_config.credential_vault.path);
        assert!(
            !target_vault_path.exists(),
            "target machine must start with no pre-created Vault"
        );

        let source_thumbprint = public_key_thumbprint(&config_a.relay_public_key);
        let ticket = ManagedContextTransferTicket {
            environment_id: "environment-b".into(),
            context_plan: ManagedKernelContextPlan::provider_accounts_for_tests(
                "context-fresh-unopened-vault",
                "kernel-a",
                &source_thumbprint,
                &[("claude", &profile.profile_id)],
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "kernel-b".into(),
                kernel_id: "kernel-b".into(),
                key_thumbprint: public_key_thumbprint(&config_b.relay_public_key),
                relay_public_key: config_b.relay_public_key.clone(),
            },
        };
        let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
        std::env::set_var("CHARIOX_HOME", &home_a);
        let prepared = prepare_managed_context_package(&config_a, &store, &profiles_a, &ticket)
            .expect("outbound Fresh export automatically seals the Vault seed and Vault login");
        let package = std::fs::read(&prepared.package.package_path).unwrap();
        assert!(!package
            .windows(TOKEN.len())
            .any(|window| window == TOKEN.as_bytes()));

        std::env::set_var("CHARIOX_HOME", &home_b);
        let receipt = crate::managed_context::package::apply_managed_context_package(
            crate::managed_context::package::ManagedContextPackageApplicationRequest {
                transfer_id: "ctx_fresh_unopened_vault".into(),
                package_path: prepared.package.package_path.clone(),
                expected_package_sha256: prepared.package.package_sha256.clone(),
                expected_binding: crate::managed_context::package::ManagedContextPackageBinding {
                    plan: prepared.package.plan.clone(),
                    target_environment_id: ticket.environment_id.clone(),
                    source_kernel_id: config_a.daemon_id.clone(),
                    source_key_thumbprint: source_thumbprint,
                    target_kernel_id: config_b.daemon_id.clone(),
                    target_key_thumbprint: ticket.target.key_thumbprint.clone(),
                },
                development_destination_root: root.join("unused-development"),
                target_private_key: config_b.relay_private_key.clone(),
                context_import_target: None,
                provider_account_target: Some(
                    crate::managed_context::package::ManagedContextProviderAccountImportTarget {
                        registry: profiles_b.clone(),
                        owner_user_id: OWNER.into(),
                        config: config_b.clone(),
                    },
                ),
                git_credential_target: None,
                event_connection_target: None,
            },
        )
        .expect(
            "unopened target creates its own Vault from the outbound seed and imports the login",
        );

        assert!(
            target_vault_path.exists(),
            "import created the target Vault from the outbound-sealed seed"
        );
        assert!(
            !format!("{receipt:?}{}", serde_json::to_string(&receipt).unwrap()).contains(TOKEN)
        );
        let imported = profiles_b
            .get(OWNER, "claude", &profile.profile_id)
            .unwrap();
        assert_eq!(
            imported.auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        let env = crate::provider::resolve_provider_account_credentials(
            &config_b,
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .unwrap();
        assert_eq!(
            env.iter().map(|(_, value)| value).collect::<Vec<_>>(),
            vec![TOKEN],
            "target's seed-created Vault holds the imported login"
        );
        assert_eq!(
            crate::test_support::secret_scan::files_holding_secret(&root, TOKEN),
            Vec::new(),
            "no file holds the secret in plain, hex, or base64 form"
        );
        crate::secret::lock_chariox_encrypted_vault(&config_b.user_config.credential_vault.path)
            .unwrap();
        crate::secret::clear_vault_secret_process_cache().unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            target_vault_path,
            "fresh-seed-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("the owner's passphrase opens the seed-created target Vault");
        crate::secret::lock_chariox_encrypted_vault(&config_a.user_config.credential_vault.path)
            .unwrap();
        crate::secret::lock_chariox_encrypted_vault(&config_b.user_config.credential_vault.path)
            .unwrap();
        retire_artifact_root(&prepared.artifact_root).unwrap();
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn row_457_outbound_rental_copies_only_claude_setup_token_and_strips_claude_from_whole_vault_when_left_out(
    ) {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        let _claude = crate::test_support::TestClaudeExecutable::new();
        const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
        const SETUP_TOKEN: &str = "sk-ant-oat01-FAKE457SETUPTOKEN-0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnop";
        const NATIVE_REFRESH: &str = "synthetic-457-native-refresh-must-never-travel";
        const OTHER_SECRET: &str = "synthetic-457-non-claude-vault-secret";
        let root = std::env::temp_dir().join(format!(
            "chariox-row457-outbound-proof-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let kernel = |id: &str| {
            let home = root.join(id);
            std::fs::create_dir_all(&home).unwrap();
            let mut config = DaemonConfig::new(id, id, "owner-a");
            config.user_config.credential_vault.backend =
                crate::config::CredentialVaultBackend::CharioxEncrypted;
            config.user_config.credential_vault.path =
                home.join("vault.json").display().to_string();
            config.cloud_relay = Some(PersistedCloudRelayProfile {
                user_id: "owner-a".into(),
                realm_id: "realm".into(),
                ..Default::default()
            });
            let profiles = crate::account_profile::ProviderAccountProfileRegistry::open(
                home.join("accounts.json"),
            )
            .unwrap();
            (home, config, profiles)
        };
        let (home_a, config_a, profiles_a) = kernel("kernel-a");
        let (home_b, config_b, profiles_b) = kernel("kernel-b");
        let (home_c, config_c, profiles_c) = kernel("kernel-c");

        std::env::set_var("CHARIOX_HOME", &home_a);
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config_a.user_config.credential_vault.path),
            "row457-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();

        // 1. Native-only Claude account (.credentials.json, no Vault setup token).
        let native_claude = profiles_a
            .create_managed(OWNER, "claude", "Native Claude")
            .unwrap();
        let native_env = profiles_a
            .resolve_environment(OWNER, "claude", &native_claude.profile_id)
            .unwrap();
        std::fs::write(
            Path::new(&native_env["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
            format!(r#"{{"claudeAiOauth":{{"refreshToken":"{NATIVE_REFRESH}"}}}}"#),
        )
        .unwrap();
        crate::test_support::authenticate_provider_account(
            &profiles_a,
            OWNER,
            "claude",
            &native_claude.profile_id,
        )
        .unwrap();

        // 2. Setup-token Claude account (Vault token + a decoy .credentials.json alongside).
        let token_claude = profiles_a
            .create_managed(OWNER, "claude", "Token Claude")
            .unwrap();
        let token_env = profiles_a
            .resolve_environment(OWNER, "claude", &token_claude.profile_id)
            .unwrap();
        std::fs::write(
            Path::new(&token_env["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
            format!(r#"{{"claudeAiOauth":{{"refreshToken":"{NATIVE_REFRESH}"}}}}"#),
        )
        .unwrap();
        crate::test_support::authenticate_provider_account(
            &profiles_a,
            OWNER,
            "claude",
            &token_claude.profile_id,
        )
        .unwrap();
        crate::provider::store_provider_account_credential(
            &config_a,
            OWNER,
            "claude",
            &token_claude.profile_id,
            SETUP_TOKEN,
            false,
        )
        .unwrap();

        // 3. Non-Claude Vault secret (must survive whole-Vault copy even when Claude is left out).
        let cred_registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let secret_service = crate::secret::RuntimeSecretService::with_vault_config(
            Vec::new(),
            &config_a.user_config.credential_vault,
        )
        .unwrap();
        secret_service
            .upsert_vault_backed_credential_with_secret(
                &cred_registry,
                crate::config::UserCredentialConfig {
                    id: "non-claude-api".into(),
                    description: None,
                    source: crate::config::UserCredentialSourceConfig::Vault {
                        key: "non-claude-api".into(),
                    },
                    allowed_hosts: vec!["api.example.test".into()],
                    allowed_uses: vec![crate::config::UserCredentialUse::Http],
                    injection: crate::config::UserCredentialInjectionConfig::Header {
                        name: "Authorization".into(),
                        value: "Bearer ${secret}".into(),
                    },
                    metadata: None,
                },
                OTHER_SECRET,
                true,
            )
            .unwrap();

        let source_thumbprint = public_key_thumbprint(&config_a.relay_public_key);
        let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();

        // A. Explicitly selecting native-only Claude is refused.
        let refused_ticket = ManagedContextTransferTicket {
            environment_id: "env-refused".into(),
            context_plan: ManagedKernelContextPlan::provider_accounts_for_tests(
                "ctx-refused-native",
                "kernel-a",
                &source_thumbprint,
                &[("claude", &native_claude.profile_id)],
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "kernel-b".into(),
                kernel_id: "kernel-b".into(),
                key_thumbprint: public_key_thumbprint(&config_b.relay_public_key),
                relay_public_key: config_b.relay_public_key.clone(),
            },
        };
        let refused_err =
            prepare_managed_context_package(&config_a, &store, &profiles_a, &refused_ticket)
                .err()
                .expect("native-only Claude account must be refused for rental");
        assert!(
            refused_err.to_string().contains("setup token"),
            "{refused_err}"
        );

        // B. Naming the setup-token Claude account transfers only that one; the native-only Claude
        // account stays behind and no `.credentials.json` travels.
        let all_ticket = ManagedContextTransferTicket {
            environment_id: "env-all".into(),
            context_plan: ManagedKernelContextPlan::provider_accounts_for_tests(
                "ctx-all-457",
                "kernel-a",
                &source_thumbprint,
                &[("claude", &token_claude.profile_id)],
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "kernel-b".into(),
                kernel_id: "kernel-b".into(),
                key_thumbprint: public_key_thumbprint(&config_b.relay_public_key),
                relay_public_key: config_b.relay_public_key.clone(),
            },
        };
        let prepared_all =
            prepare_managed_context_package(&config_a, &store, &profiles_a, &all_ticket)
                .expect("All rental should succeed without native-only Claude");
        std::env::set_var("CHARIOX_HOME", &home_b);
        crate::managed_context::package::apply_managed_context_package(
            crate::managed_context::package::ManagedContextPackageApplicationRequest {
                transfer_id: "ctx_all_457".into(),
                package_path: prepared_all.package.package_path.clone(),
                expected_package_sha256: prepared_all.package.package_sha256.clone(),
                expected_binding: crate::managed_context::package::ManagedContextPackageBinding {
                    plan: prepared_all.package.plan.clone(),
                    target_environment_id: all_ticket.environment_id.clone(),
                    source_kernel_id: config_a.daemon_id.clone(),
                    source_key_thumbprint: source_thumbprint.clone(),
                    target_kernel_id: config_b.daemon_id.clone(),
                    target_key_thumbprint: all_ticket.target.key_thumbprint.clone(),
                },
                development_destination_root: root.join("unused-dev-b"),
                target_private_key: config_b.relay_private_key.clone(),
                context_import_target: None,
                provider_account_target: Some(
                    crate::managed_context::package::ManagedContextProviderAccountImportTarget {
                        registry: profiles_b.clone(),
                        owner_user_id: OWNER.into(),
                        config: config_b.clone(),
                    },
                ),
                git_credential_target: None,
                event_connection_target: None,
            },
        )
        .expect("target B applies All package");
        assert!(profiles_b
            .get(OWNER, "claude", &native_claude.profile_id)
            .is_err());
        assert!(profiles_b
            .get(OWNER, "claude", &token_claude.profile_id)
            .is_ok());
        let b_token_env = profiles_b
            .resolve_environment(OWNER, "claude", &token_claude.profile_id)
            .unwrap();
        assert!(
            !Path::new(&b_token_env["CLAUDE_CONFIG_DIR"])
                .join(".credentials.json")
                .exists(),
            "rented machine must never receive Claude .credentials.json"
        );
        assert_eq!(
            crate::test_support::secret_scan::files_holding_secret(&home_b, NATIVE_REFRESH),
            Vec::new(),
            "native Claude refresh token must never reach rented machine"
        );

        // C. Whole-Vault copy (`SourceKernel`) with Claude left out (`provider_accounts: None`):
        // target C receives `non-claude-api` in its Vault, and ZERO Claude tokens.
        std::env::set_var("CHARIOX_HOME", &home_a);
        let copy_no_claude_ticket = ManagedContextTransferTicket {
            environment_id: "env-copy-no-claude".into(),
            context_plan: ManagedKernelContextPlan::source_kernel_for_tests(
                "ctx-copy-no-claude",
                "kernel-a",
                &source_thumbprint,
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "kernel-c".into(),
                kernel_id: "kernel-c".into(),
                key_thumbprint: public_key_thumbprint(&config_c.relay_public_key),
                relay_public_key: config_c.relay_public_key.clone(),
            },
        };
        let prepared_copy =
            prepare_managed_context_package(&config_a, &store, &profiles_a, &copy_no_claude_ticket)
                .expect("whole-Vault copy without Claude should export");
        let cap_c = home_c.join("capabilities");
        std::env::set_var("CHARIOX_HOME", &home_c);
        std::env::set_var("CHARIOX_CAPABILITY_ISOLATION_ROOT", &cap_c);
        std::env::set_var(
            "CHARIOX_MANAGED_VAULT_PATH",
            &config_c.user_config.credential_vault.path,
        );
        crate::managed_context::package::apply_managed_context_package(
            crate::managed_context::package::ManagedContextPackageApplicationRequest {
                transfer_id: "ctx_copy_no_claude".into(),
                package_path: prepared_copy.package.package_path.clone(),
                expected_package_sha256: prepared_copy.package.package_sha256.clone(),
                expected_binding: crate::managed_context::package::ManagedContextPackageBinding {
                    plan: prepared_copy.package.plan.clone(),
                    target_environment_id: copy_no_claude_ticket.environment_id.clone(),
                    source_kernel_id: config_a.daemon_id.clone(),
                    source_key_thumbprint: source_thumbprint,
                    target_kernel_id: config_c.daemon_id.clone(),
                    target_key_thumbprint: copy_no_claude_ticket.target.key_thumbprint.clone(),
                },
                development_destination_root: root.join("unused-dev-c"),
                target_private_key: config_c.relay_private_key.clone(),
                context_import_target: Some(config_c.clone()),
                provider_account_target: Some(
                    crate::managed_context::package::ManagedContextProviderAccountImportTarget {
                        registry: profiles_c.clone(),
                        owner_user_id: OWNER.into(),
                        config: config_c.clone(),
                    },
                ),
                git_credential_target: None,
                event_connection_target: None,
            },
        )
        .expect("target C applies whole-Vault copy");
        crate::secret::restore_transferred_vault_unlock(
            &config_c.user_config.credential_vault.path,
            &config_c.daemon_id,
            &config_c.relay_private_key,
        )
        .expect("target C Vault unlocks");
        let c_vault = crate::secret::CharioxEncryptedCredentialVaultStore::new(
            &config_c.user_config.credential_vault.path,
        );
        let claude_cred_id = crate::provider::provider_account_credential_id(
            OWNER,
            "claude",
            &token_claude.profile_id,
        );
        use crate::secret::CredentialVaultStore as _;
        assert_eq!(
            c_vault.find_secret("chariox", &claude_cred_id).unwrap(),
            None,
            "leaving Claude out must strip Claude setup token from whole-Vault copy"
        );
        assert_eq!(
            c_vault
                .find_secret("chariox", "non-claude-api")
                .unwrap()
                .as_deref(),
            Some(OTHER_SECRET),
            "non-Claude secrets must remain in whole-Vault copy"
        );
        assert!(
            crate::provider::resolve_provider_account_credentials(
                &config_c,
                OWNER,
                "claude",
                &token_claude.profile_id,
            )
            .unwrap()
            .is_empty(),
            "target C credential registry must not contain omitted Claude token"
        );

        let _ = crate::secret::lock_chariox_encrypted_vault(
            &config_a.user_config.credential_vault.path,
        );
        let _ = crate::secret::lock_chariox_encrypted_vault(
            &config_b.user_config.credential_vault.path,
        );
        let _ = crate::secret::lock_chariox_encrypted_vault(
            &config_c.user_config.credential_vault.path,
        );
        retire_artifact_root(&prepared_all.artifact_root).unwrap();
        retire_artifact_root(&prepared_copy.artifact_root).unwrap();
        std::env::remove_var("CHARIOX_CAPABILITY_ISOLATION_ROOT");
        std::env::remove_var("CHARIOX_MANAGED_VAULT_PATH");
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_export_opens_the_vault_for_a_vault_login_or_a_copy_of_this_kernel_until_prepared() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-login-needed-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("CHARIOX_HOME", &root);
        let mut config = DaemonConfig::new("kernel-a", "kernel-a", "owner");
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = root.join("vault.json").display().to_string();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            user_id: "owner-a".into(),
            realm_id: "realm".into(),
            ..Default::default()
        });
        let profiles = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("accounts.json"),
        )
        .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config.user_config.credential_vault.path),
            "login-needed-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let profile = profiles
            .create_managed(OWNER, "claude", "Vault token")
            .unwrap();
        crate::test_support::authenticate_provider_account(
            &profiles,
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .unwrap();
        crate::provider::store_provider_account_credential(
            &config,
            OWNER,
            "claude",
            &profile.profile_id,
            "FAKE-needed-token-0123456789",
            false,
        )
        .unwrap();
        let ticket = |accounts: &[(&str, &str)]| ManagedContextTransferTicket {
            environment_id: "environment-b".into(),
            context_plan: ManagedKernelContextPlan::provider_accounts_for_tests(
                "context-needed",
                "kernel-a",
                &public_key_thumbprint(&config.relay_public_key),
                accounts,
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "kernel-b".into(),
                kernel_id: "kernel-b".into(),
                key_thumbprint: "thumbprint-b".into(),
                relay_public_key: "key-b".into(),
            },
        };
        let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
        let selected = ticket(&[("claude", &profile.profile_id)]);
        assert!(
            package_export_reads_vault(&config, &store, &profiles, &selected).unwrap(),
            "a selected Vault login is read from the Vault"
        );
        assert!(
            !package_export_reads_vault(&config, &store, &profiles, &ticket(&[])).unwrap(),
            "no selected login reads nothing"
        );
        let copy = ManagedContextTransferTicket {
            context_plan: ManagedKernelContextPlan::source_kernel_for_tests(
                "context-needed",
                "kernel-a",
                &public_key_thumbprint(&config.relay_public_key),
            ),
            ..ticket(&[])
        };
        assert!(
            package_export_reads_vault(&config, &store, &profiles, &copy).unwrap(),
            "a copy of this kernel exports its Vault"
        );
        let prepared = store
            .artifact_parent(&config)
            .unwrap()
            .join("context-needed");
        std::fs::create_dir_all(&prepared).unwrap();
        std::fs::write(prepared.join("state.json"), b"{}").unwrap();
        assert!(
            !package_export_reads_vault(&config, &store, &profiles, &selected).unwrap(),
            "a retry that finds its package prepared reads nothing"
        );
        crate::secret::lock_chariox_encrypted_vault(&config.user_config.credential_vault.path)
            .unwrap();
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mp08_mp11_source_vault_seals_inline_shell_credentials_in_overlay_and_history() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        {
            // MP-08 MP-11 source vault seals compound shell assignments in overlay.
            assert_source_vault_seals_inline_shell(
                "FOO=bar API_KEY=synthetic-canary curl https://example.test\n",
                false,
            );
        }
        {
            // MP-08 MP-11 source vault seals basic auth in overlay.
            assert_source_vault_seals_inline_shell(
                "curl --user owner:synthetic-canary https://example.test\n",
                false,
            );
        }
        {
            // MP-08 MP-11 source vault seals compound shell assignments in history.
            assert_source_vault_seals_inline_shell(
                "FOO=bar API_KEY=synthetic-canary curl https://example.test\n",
                true,
            );
        }
        {
            // MP-08 MP-11 source vault seals basic auth in history.
            assert_source_vault_seals_inline_shell(
                "curl --user owner:synthetic-canary https://example.test\n",
                true,
            );
        }
    }

    fn assert_source_vault_seals_inline_shell(text: &str, history: bool) {
        assert_source_shell_result(text, history, false);
    }

    #[test]
    fn mp08_mp11_source_accepts_ordinary_short_flags_in_overlay_and_history() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        for history in [false, true] {
            assert_source_shell_result(
                "set -euo pipefail\npython -u worker.py\ngit add -u\n",
                history,
                true,
            );
        }
    }

    fn assert_source_shell_result(text: &str, history: bool, accepted: bool) {
        let fixture =
            crate::managed_context::credential_free::tests::InlineShellFixture::new(text, history);
        assert_source_fixture_result(fixture, accepted);
    }

    fn assert_source_fixture_result(
        fixture: crate::managed_context::credential_free::tests::InlineShellFixture,
        accepted: bool,
    ) {
        use crate::managed_context::owner_managed::*;
        let mut config = DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = fixture
            .root
            .join("source-vault.json")
            .to_string_lossy()
            .into_owned();
        crate::secret::create_chariox_encrypted_vault_for_test(
            Path::new(&config.user_config.credential_vault.path),
            "supplementary-test-passphrase",
        )
        .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            &config.user_config.credential_vault.path,
            "supplementary-test-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            realm_id: "realm".into(),
            machine_id: Some(config.host_machine_id.clone()),
            ..Default::default()
        });
        let selection = OwnerManagedTransfer {
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "target-machine".into(),
                kernel_id: "target-kernel".into(),
                relay_public_key: config.relay_public_key.clone(),
                key_thumbprint: public_key_thumbprint(&config.relay_public_key),
            },
            context_selection: OwnerManagedContextSelection {
                event_connections: Default::default(),
                kernel_context: OwnerManagedKernelSelection::Empty,
                development_setup: OwnerManagedDevelopmentSelection::SourceProjects {
                    projects: vec![
                        crate::managed_context::owner_managed::OwnerManagedSourceProject {
                            project_id: "project".into(),
                            repositories: vec![OwnerManagedRepositorySelection {
                                role: super::super::development::DevelopmentRepositoryRole::Primary,
                                workspace_id: fixture.project.display().to_string(),
                                worktree_id: None,
                            }],
                        },
                    ],
                },
            },
        };
        let ticket = ManagedContextTransferTicket {
            environment_id: String::new(),
            context_plan: ManagedKernelContextPlan::for_owner_managed(&config, &selection).unwrap(),
            target: selection.target,
        };
        let store =
            ManagedContextOutboundOperationStore::open(fixture.root.join("outbound")).unwrap();
        let profiles = crate::account_profile::ProviderAccountProfileRegistry::open(
            fixture.root.join("profiles.json"),
        )
        .unwrap();
        let result = prepare_managed_context_package(&config, &store, &profiles, &ticket)
            .expect("MP-08 shared Copy must seal detected secrets instead of refusing them");
        let extracted = crate::managed_context::package::extract_managed_context_package(
            crate::managed_context::package::ManagedContextPackageImportRequest {
                package_path: result.package.package_path.clone(),
                expected_package_sha256: result.package.package_sha256.clone(),
                expected_binding: crate::managed_context::package::ManagedContextPackageBinding {
                    plan: result.package.plan.clone(),
                    target_environment_id: ticket.environment_id.clone(),
                    source_kernel_id: config.daemon_id.clone(),
                    source_key_thumbprint: public_key_thumbprint(&config.relay_public_key),
                    target_kernel_id: ticket.target.kernel_id.clone(),
                    target_key_thumbprint: ticket.target.key_thumbprint.clone(),
                },
            },
        )
        .expect("MP-08 inspect the actual packaged archive after source staging is retired");
        let crate::managed_context::package::ExtractedManagedContextDevelopment::FromSource {
            archives,
        } = &extracted.development
        else {
            panic!("MP-08 selected Project component missing")
        };
        let archive_path = &archives[0].archive_path;
        let manifest = super::super::development::extract_verified_development_archive(
            archive_path,
            "project",
            None,
            &fixture.root.join("inspect"),
        )
        .expect("MP-11 encrypted archive remains structurally valid");
        assert_eq!(
            manifest.vault_artifacts.is_empty(),
            accepted,
            "MP-11 ordinary content copies normally; detected credentials use Vault artifacts"
        );
        crate::secret::lock_chariox_encrypted_vault(&config.user_config.credential_vault.path)
            .unwrap();
        retire_artifact_root(&result.artifact_root).unwrap();
    }

    #[test]
    fn mp08_mp11_source_vault_classification_table_in_overlay_and_history() {
        // Each case starts about 90 git programs.
        crate::test_support::isolated_env_test!(std::time::Duration::from_secs(600));
        let _lock = crate::env_lock::lock();
        use crate::managed_context::credential_free::tests::{boundary_cases, InlineShellFixture};
        for history in [false, true] {
            for (path, bytes, data) in boundary_cases() {
                eprintln!("MP-08/MP-11 case {path} history={history} {bytes:?}");
                assert_source_fixture_result(InlineShellFixture::file(path, &bytes, history), data);
            }
        }
    }

    #[test]
    fn mp08_mp11_source_accepts_package_metadata_in_overlay_and_history() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        use crate::managed_context::credential_free::tests::{
            InlineShellFixture, PACKAGE_METADATA,
        };
        for history in [false, true] {
            for (path, bytes) in PACKAGE_METADATA {
                assert_source_fixture_result(InlineShellFixture::file(path, bytes, history), true);
            }
        }
    }

    #[test]
    fn mp08_mp11_operation_recovers_after_initial_status_write_failure() {
        let root = std::env::temp_dir().join(format!(
            "chariox-status-write-{:032x}",
            rand::random::<u128>()
        ));
        let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
        let _cleanup = ArtifactRootCleanup::new(root.clone());
        let blocked = root.join(".operations");
        fs::write(&blocked, b"synthetic storage failure").unwrap();
        assert!(store.start("context", "sha256:one", false, 1).is_err());
        assert!(
            store.get("context").is_none(),
            "MP-08 failed durable start must not leave Preparing in memory"
        );
        assert!(store.active_context_ids().is_empty());
        assert_eq!(
            store.transfer_slots.available_permits(),
            OUTBOUND_TRANSFER_SLOTS as usize
        );
        fs::remove_file(&blocked).unwrap();
        let (status, permit) = store.start("context", "sha256:one", false, 1).unwrap();
        assert!(
            permit.is_some(),
            "MP-08 recovery must acquire an execution permit"
        );
        assert_eq!(
            status.phase,
            ManagedContextOutboundOperationPhase::Preparing
        );
        assert!(store.active_context_ids().contains("context"));
        let reopened = ManagedContextOutboundOperationStore::open(root).unwrap();
        assert_eq!(reopened.get("context"), Some(status));
        drop(permit);
        store.finish("context");
    }

    #[test]
    fn mp08_mp11_final_status_failure_retains_restart_artifact() {
        let root = std::env::temp_dir().join(format!(
            "chariox-final-status-{:032x}",
            rand::random::<u128>()
        ));
        let _cleanup = ArtifactRootCleanup::new(root.clone());
        let store = ManagedContextOutboundOperationStore::open(root.clone()).unwrap();
        let ticket = persisted_test_ticket("context-final");
        let plan = ticket.context_plan.package_binding();
        let (_, permit) = store
            .start(&plan.context_id, &plan.plan_digest, false, 1)
            .unwrap();
        let artifact = root.join(&plan.context_id);
        write_persisted_test_artifact(
            &artifact,
            &ticket,
            crate::session::unix_epoch_ms(),
            Some(b"package"),
        );
        let status_path = root
            .join(".operations")
            .join(format!("{}.json", plan.context_id));
        fs::remove_file(&status_path).unwrap();
        fs::create_dir(&status_path).unwrap();
        complete_outbound_operation(
            &store,
            &plan.context_id,
            &artifact,
            super::super::outbound::ManagedContextOutboundTransferResult {
                transfer_id: "transfer".into(),
                package_sha256: "c".repeat(64),
                package_size_bytes: 7,
                receipt: RelayManagedContextImportReceipt {
                    destination: None,
                    transfer_id: "transfer".into(),
                    archive_sha256: "c".repeat(64),
                    plan_digest: plan.plan_digest.clone(),
                    development: RelayManagedDevelopmentContextImportReceipt::Empty,
                    kernel_context: RelayManagedKernelContextImportReceipt::Empty,
                    receipt_sha256: "d".repeat(64),
                },
            },
        );
        assert!(
            artifact.join("managed-context.pkg").exists(),
            "MP-08 final status failure must retain recovery artifacts"
        );
        fs::remove_dir(&status_path).unwrap();
        drop(permit);
        store.finish(&plan.context_id);
        let reopened = ManagedContextOutboundOperationStore::open(root).unwrap();
        assert!(restore_prepared_artifact(
            &ticket,
            plan,
            artifact.clone(),
            &artifact.join("state.json")
        )
        .is_ok());
        drop(reopened);
    }

    #[tokio::test]
    async fn mp08_mp11_transfer_ticket_authority_with_and_without_an_environment() {
        {
            // Kernel only profile requests authoritative transfer ticket.
            assert_kernel_ticket_authority(false).await;
        }
        {
            // MP-08 MP-11 owner transfer reauthorizes without an environment.
            assert_kernel_ticket_authority(true).await;
        }
    }

    async fn assert_kernel_ticket_authority(owner_managed: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: format!("http://{}", listener.local_addr().unwrap()),
            account_id: "account-1".into(),
            realm_id: "realm-1".into(),
            machine_id: Some(config.host_machine_id.clone()),
            kernel_credential: Some("synthetic-kernel-only-ticket-credential".into()),
            ..Default::default()
        });
        let mut ticket = source_project_test_ticket(&config, "ticket-request", "public-target-key");
        if owner_managed {
            let selection = crate::managed_context::owner_managed::OwnerManagedTransfer {
                target: ticket.target.clone(),
                context_selection: crate::managed_context::owner_managed::OwnerManagedContextSelection {
                    event_connections: Default::default(),
                    kernel_context: crate::managed_context::owner_managed::OwnerManagedKernelSelection::SourceKernelWithoutCredentials,
                    development_setup: crate::managed_context::owner_managed::OwnerManagedDevelopmentSelection::Empty,
                },
            };
            ticket.context_plan =
                ManagedKernelContextPlan::for_owner_managed(&config, &selection).unwrap();
            ticket.environment_id.clear();
        }
        let expected_plan = serde_json::to_value(&ticket.context_plan).unwrap();
        let expected_target = serde_json::to_value(&ticket.target).unwrap();
        let source = serde_json::json!({ "kernelId": config.daemon_id, "machineId": config.host_machine_id,
            "relayRealmId": "realm-1", "relayPublicKey": config.relay_public_key,
            "keyThumbprint": public_key_thumbprint(&config.relay_public_key) });
        let selection = serde_json::json!({ "kernelContext": expected_plan["kernelContext"], "developmentSetup": expected_plan["developmentSetup"] });
        let binding = serde_json::json!({ "kind": "owner_managed_machine", "sourceTargetId": "directory-source-id",
            "source": source, "target": expected_target, "contextSelection": selection });
        let legacy_response = serde_json::to_value(&ticket).unwrap();
        let server = tokio::spawn(async move {
            for step in 0..if owner_managed { 4 } else { 1 } {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut buf = [0; 4096];
                    let size = stream.read(&mut buf).await.unwrap();
                    assert!(size > 0);
                    request.extend_from_slice(&buf[..size]);
                    let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&request[..end]);
                    let len: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() < end + 4 + len {
                        continue;
                    }
                    let body: serde_json::Value = if len == 0 {
                        serde_json::json!({})
                    } else {
                        serde_json::from_slice(&request[end + 4..end + 4 + len]).unwrap()
                    };
                    let mut status = "200 OK";
                    let response = if !owner_managed {
                        assert!(headers.starts_with("POST /v1/kernels/context/ticket "));
                        assert!(body.get("kernelCredential").is_some());
                        assert!(body.get("machineCredential").is_none());
                        legacy_response.clone()
                    } else {
                        assert!(body.get("environmentId").is_none());
                        match step {
                            0 => {
                                assert!(headers.starts_with("POST /v1/kernels/context/ticket "));
                                assert!(body["ownerManagedExport"].is_object());
                                status = "403 Forbidden";
                                serde_json::json!({ "error": { "code": "authorization_expired", "message": "Not consumed" } })
                            }
                            1 => {
                                assert!(headers
                                    .starts_with("GET /v1/owner-managed-context-tickets/peers "));
                                assert!(headers
                                    .to_ascii_lowercase()
                                    .contains("x-chariox-kernel-credential:"));
                                serde_json::json!({ "peers": [{ "targetId": "directory-source-id", "peer": source }] })
                            }
                            2 => {
                                assert!(
                                    headers.starts_with("POST /v1/owner-managed-context-tickets ")
                                );
                                assert!(headers
                                    .to_ascii_lowercase()
                                    .contains("x-chariox-kernel-credential:"));
                                assert_eq!(body["sourceTargetId"], "directory-source-id");
                                assert_eq!(body["contextSelection"], selection);
                                let mut issued = binding.clone();
                                issued["ticket"] = serde_json::json!("synthetic-single-use-ticket");
                                issued
                            }
                            _ => {
                                assert!(headers.starts_with("POST /v1/kernels/context/ticket "));
                                assert!(body.get("kernelCredential").is_some());
                                assert!(body.get("admission").is_none());
                                assert_eq!(
                                    body["ownerManaged"]["ticket"],
                                    "synthetic-single-use-ticket"
                                );
                                assert_eq!(body["ownerManaged"]["source"], source);
                                assert_eq!(
                                    body["ownerManaged"]["contextId"],
                                    expected_plan["contextId"]
                                );
                                assert_eq!(
                                    body["ownerManaged"]["planDigest"],
                                    expected_plan["planDigest"]
                                );
                                binding.clone()
                            }
                        }
                    };
                    let response = serde_json::to_vec(&response).unwrap();
                    let header = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len());
                    stream.write_all(header.as_bytes()).await.unwrap();
                    stream.write_all(&response).await.unwrap();
                    break;
                }
            }
        });
        let result = fetch_authoritative_ticket(
            &config,
            &ManagedContextOutboundOperationStore::default(),
            &ticket,
        )
        .await;
        assert!(
            result.is_ok(),
            "kernel-only profile must reach Cloud ticket authorization"
        );
        assert_eq!(result.unwrap().environment_id, ticket.environment_id);
        server.await.unwrap();
    }

    fn classified(error: &DaemonError) -> outbound_report::CopyBlock {
        let store = ManagedContextOutboundOperationStore::default();
        store
            .start("context-cause", "sha256:one", false, 1)
            .unwrap();
        store.update("context-cause", |status| fail_status(status, error));
        outbound_report::CopyBlock::of(&store.get("context-cause").unwrap())
    }

    #[tokio::test]
    async fn real_source_failures_are_classified_by_their_cause() {
        // A source that cannot reach Cloud for its ticket.
        let config = DaemonConfig::for_tests();
        let ticket = source_project_test_ticket(&config, "cause", "public-target-key");
        let unreachable = fetch_authoritative_ticket(
            &config,
            &ManagedContextOutboundOperationStore::default(),
            &ticket,
        )
        .await
        .expect_err("no Cloud connection");
        assert_eq!(
            classified(&unreachable),
            outbound_report::CopyBlock::SourceUnreachable
        );
        // A locked source Vault is the source's to unlock, not a missing Vault on the target.
        let locked = vault_login_export_error(DaemonError::LocalTransport {
            operation: "read login",
            message: "vault is locked".into(),
        });
        assert_eq!(
            classified(&locked),
            outbound_report::CopyBlock::SourceLocked
        );
        // Anything else that cannot retry is content the copy cannot carry.
        assert_eq!(
            classified(&outbound_service_error("no transferable login", false)),
            outbound_report::CopyBlock::NotCopyable
        );
    }

    #[tokio::test]
    async fn a_retry_is_not_turned_away_while_the_failure_report_waits_on_cloud() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: format!("http://{}", listener.local_addr().unwrap()),
            account_id: "account-1".into(),
            realm_id: "realm-1".into(),
            machine_id: Some("source-machine-test".into()),
            kernel_credential: Some("synthetic-kernel-only-retry-credential".into()),
            ..Default::default()
        });
        let ticket =
            source_project_test_ticket(&config, "retry-while-reporting", "public-target-key");
        let parent = std::env::temp_dir().join(format!(
            "chariox-report-retry-{:032x}",
            rand::random::<u128>()
        ));
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).unwrap();
        // Cloud refuses the ticket, then holds the failure report open until the test ends.
        let server = tokio::spawn(async move {
            let (mut ticket_stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 16384];
            assert!(ticket_stream.read(&mut request).await.unwrap() > 0);
            ticket_stream
                .write_all(
                    b"HTTP/1.1 403 Refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let (mut report_stream, _) = listener.accept().await.unwrap();
            assert!(report_stream.read(&mut request).await.unwrap() > 0);
            std::future::pending::<()>().await;
        });
        let start = |interactive: bool| {
            start_managed_context_outbound_operation(
                config.clone(),
                Arc::new(crate::transport::relay_ports::NoopRelayPeerPort),
                store.clone(),
                crate::account_profile::ProviderAccountProfileRegistry::open(
                    parent.join("profiles.json"),
                )
                .unwrap(),
                ticket.clone(),
                None,
                interactive,
            )
        };
        start(false).unwrap();
        let context_id = ticket.context_plan.package_binding().context_id;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if store.get(&context_id).unwrap().phase
                    == ManagedContextOutboundOperationPhase::Failed
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // The report is now waiting on Cloud; a person pressing Retry still starts the copy again.
        let retried = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let status = start(true).unwrap();
                if status.phase != ManagedContextOutboundOperationPhase::Failed {
                    break status;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Retry starts the copy while the report waits");
        assert_eq!(
            retried.phase,
            ManagedContextOutboundOperationPhase::Preparing
        );
        server.abort();
        let _ = fs::remove_dir_all(parent);
    }

    fn source_project_test_ticket(
        config: &DaemonConfig,
        context_id: &str,
        target_public_key: &str,
    ) -> ManagedContextTransferTicket {
        ManagedContextTransferTicket {
            environment_id: "environment-1".to_string(),
            context_plan: ManagedKernelContextPlan::source_project_for_tests(
                context_id,
                "realm-1",
                &config.daemon_id,
                &public_key_thumbprint(&config.relay_public_key),
                "project-1",
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".to_string(),
                machine_id: "target-machine".to_string(),
                kernel_id: "target-kernel".to_string(),
                key_thumbprint: public_key_thumbprint(target_public_key),
                relay_public_key: target_public_key.to_string(),
            },
        }
    }

    #[test]
    fn provider_account_component_budget_rejects_before_retaining_the_next_account() {
        fn materialization(profile_id: &str) -> ProviderAccountMaterialization {
            ProviderAccountMaterialization {
                profile: ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: "owner-a".to_string(),
                    provider: "codex".to_string(),
                    profile_id: profile_id.to_string(),
                    label: profile_id.to_string(),
                    origin: ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files: vec![ProviderAccountMaterializationFile {
                    relative_path: "auth.json".to_string(),
                    contents_base64: "A"
                        .repeat(MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES as usize / 2 + 1_024),
                }],
                generated_at_ms: 1,
            }
        }

        let mut materializations = Vec::new();
        let mut serialized_bytes = 2;
        append_bounded_provider_account_materialization(
            &mut materializations,
            &mut serialized_bytes,
            materialization("first"),
        )
        .expect("first provider account fits");
        assert_eq!(materializations.len(), 1);
        append_bounded_provider_account_materialization(
            &mut materializations,
            &mut serialized_bytes,
            materialization("second"),
        )
        .expect_err("second provider account exceeds aggregate limit");
        assert_eq!(materializations.len(), 1);
    }

    pub use super::test_artifact_helpers::*;

    #[test]
    fn operation_store_is_idempotent_and_retryable_failures_can_restart() {
        let store = ManagedContextOutboundOperationStore::default();
        let (first, first_permit) = store
            .start("context-1", "sha256:one", false, 1)
            .expect("first start");
        assert!(first_permit.is_some());
        let (same, duplicate_permit) = store
            .start("context-1", "sha256:one", false, 1)
            .expect("idempotent start");
        assert!(duplicate_permit.is_none());
        assert_eq!(same, first);
        drop(first_permit);
        store.finish("context-1");
        store.update("context-1", |status| {
            status.phase = ManagedContextOutboundOperationPhase::Failed;
            status.retryable = true;
        });
        let (retried, retry_permit) = store
            .start("context-1", "sha256:one", false, 1)
            .expect("retry start");
        assert!(retry_permit.is_some());
        assert_eq!(
            retried.phase,
            ManagedContextOutboundOperationPhase::Preparing
        );
        assert!(store.start("context-1", "sha256:two", false, 1).is_err());
    }

    #[test]
    fn a_failed_copy_that_cannot_retry_runs_again_only_when_a_person_asks() {
        let store = ManagedContextOutboundOperationStore::default();
        let (_, permit) = store.start("context-1", "sha256:one", false, 1).unwrap();
        drop(permit);
        store.finish("context-1");
        store.update("context-1", |status| {
            status.phase = ManagedContextOutboundOperationPhase::Failed;
            status.retryable = false;
        });
        let (same, permit) = store.start("context-1", "sha256:one", false, 1).unwrap();
        assert!(permit.is_none());
        assert_eq!(same.phase, ManagedContextOutboundOperationPhase::Failed);
        let (again, permit) = store.start("context-1", "sha256:one", true, 1).unwrap();
        assert!(permit.is_some());
        assert_eq!(again.phase, ManagedContextOutboundOperationPhase::Preparing);
    }

    #[test]
    fn operation_store_is_bounded_and_prunes_only_terminal_operations() {
        let store = ManagedContextOutboundOperationStore::default();
        for index in 0..MAX_OUTBOUND_OPERATIONS {
            let (_, permit) = store
                .start(&format!("context-{index:03}"), "sha256:one", false, 1)
                .expect("fill operation store");
            drop(permit);
            store.finish(&format!("context-{index:03}"));
        }
        assert!(store
            .start("context-overflow", "sha256:one", false, 1)
            .is_err());

        store.update("context-000", |status| {
            status.phase = ManagedContextOutboundOperationPhase::Completed;
        });
        let (_, permit) = store
            .start("context-replacement", "sha256:one", false, 1)
            .expect("terminal operation should be pruned");
        assert!(permit.is_some());
        assert!(store.get("context-000").is_none());
        assert!(store.get("context-replacement").is_some());
    }

    #[test]
    fn ticket_validation_binds_both_kernels_to_the_cloud_realm() {
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            realm_id: "realm-1".to_string(),
            machine_id: Some("source-machine-test".to_string()),
            ..PersistedCloudRelayProfile::default()
        });
        let source_thumbprint = public_key_thumbprint(&config.relay_public_key);
        let target_private_key = relay_crypto::generate_private_key_base64();
        let target_public_key =
            relay_crypto::public_key_from_private_key_base64(&target_private_key)
                .expect("target public key");
        let mut ticket = ManagedContextTransferTicket {
            environment_id: "environment-1".to_string(),
            context_plan: ManagedKernelContextPlan::source_project_for_tests(
                "context-1",
                "realm-1",
                &config.daemon_id,
                &source_thumbprint,
                "project-1",
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".to_string(),
                machine_id: "target-machine".to_string(),
                kernel_id: "target-kernel".to_string(),
                key_thumbprint: public_key_thumbprint(&target_public_key),
                relay_public_key: target_public_key,
            },
        };
        validate_ticket(&config, &ticket).expect("matching ticket");
        config
            .cloud_relay
            .as_mut()
            .expect("cloud profile")
            .machine_id = Some("another-source-machine".to_string());
        assert!(validate_ticket(&config, &ticket).is_err());
        config
            .cloud_relay
            .as_mut()
            .expect("cloud profile")
            .machine_id = Some("source-machine-test".to_string());
        ticket.target.relay_realm_id = "realm-2".to_string();
        assert!(validate_ticket(&config, &ticket).is_err());
    }

    #[tokio::test]
    async fn authoritative_ticket_is_fetched_with_the_source_machine_credential() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind Cloud fixture");
        let address = listener.local_addr().expect("Cloud fixture address");
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            api_url: format!("http://{address}"),
            account_id: "account-1".to_string(),
            realm_id: "realm-1".to_string(),
            machine_id: Some("source-machine-test".to_string()),
            machine_credential: Some(format!("mcred_{}", "s".repeat(43))),
            ..PersistedCloudRelayProfile::default()
        });
        let source_thumbprint = public_key_thumbprint(&config.relay_public_key);
        let target_private_key = relay_crypto::generate_private_key_base64();
        let target_public_key =
            relay_crypto::public_key_from_private_key_base64(&target_private_key)
                .expect("target public key");
        let ticket = ManagedContextTransferTicket {
            environment_id: "environment-1".to_string(),
            context_plan: ManagedKernelContextPlan::source_project_for_tests(
                "context-1",
                "realm-1",
                &config.daemon_id,
                &source_thumbprint,
                "project-1",
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".to_string(),
                machine_id: "target-machine".to_string(),
                kernel_id: "target-kernel".to_string(),
                key_thumbprint: public_key_thumbprint(&target_public_key),
                relay_public_key: target_public_key,
            },
        };
        let response = serde_json::to_vec(&ticket).expect("serialize ticket");
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept Cloud request");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("request timeout");
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let read = stream.read(&mut chunk).expect("read Cloud request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..header_end]);
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= header_end + 4 + content_length {
                        break;
                    }
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                response.len()
            )
            .expect("write Cloud response headers");
            stream.write_all(&response).expect("write Cloud response");
            String::from_utf8(request).expect("request UTF-8")
        });
        assert_eq!(
            fetch_authoritative_ticket(
                &config,
                &ManagedContextOutboundOperationStore::default(),
                &ticket,
            )
            .await
            .expect("authoritative ticket"),
            ticket
        );
        let request = fixture.join().expect("Cloud fixture thread");
        assert!(request.starts_with("POST /v1/kernels/context/ticket "));
        assert!(request.contains("\"machineId\":\"source-machine-test\""));
        assert!(request.contains("\"kernelId\":"));
        assert!(request.contains("\"machineCredential\":\"mcred_"));
    }

    #[test]
    fn mp08_mp11_copy_status_projects_safe_inner_owner_refusal() {
        let message = "This copy approval was revoked by the owner. Ask for a new approval.";
        let error = DaemonError::ManagedContext {
            code: "owner_context_authorization_revoked",
            operation: "owner context admission",
            message: message.to_owned(),
            retryable: false,
        };
        assert!(error
            .to_string()
            .starts_with("managed context `owner context admission` failed:"));
        let mut status = ManagedContextOutboundOperationStatus {
            context_id: "context-1".to_string(),
            plan_digest: "sha256:one".to_string(),
            phase: ManagedContextOutboundOperationPhase::Uploading,
            accepted_bytes: 0,
            package_size_bytes: 0,
            receipt: None,
            failure_code: None,
            failure_message: None,
            retryable: false,
            updated_at_ms: 0,
        };
        fail_status(&mut status, &error);
        // This is the actual kernel output consumed verbatim by /kernel copy-status.
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["failureMessage"], message);
        assert_eq!(value["failureCode"], "owner_context_authorization_revoked");
    }

    #[test]
    fn unknown_transport_failures_keep_restart_artifacts() {
        let error = DaemonError::LocalTransport {
            operation: "send peer request",
            message: "relay disconnected".to_string(),
        };
        assert!(error_is_retryable(&error));
        let mut status = ManagedContextOutboundOperationStatus {
            context_id: "context-1".to_string(),
            plan_digest: "sha256:one".to_string(),
            phase: ManagedContextOutboundOperationPhase::Uploading,
            accepted_bytes: 1,
            package_size_bytes: 2,
            receipt: None,
            failure_code: None,
            failure_message: None,
            retryable: false,
            updated_at_ms: 0,
        };
        fail_status(&mut status, &error);
        assert!(status.retryable);
    }

    #[test]
    fn non_retryable_relay_transport_failure_is_terminal_and_not_retried() {
        let terminal = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "unauthorized".to_string(),
            message: "relay machine identity has expired".to_string(),
            retryable: false,
        };
        assert!(!error_is_retryable(&terminal));
        let mut status = ManagedContextOutboundOperationStatus {
            context_id: "context-terminal-relay".to_string(),
            plan_digest: "sha256:one".to_string(),
            phase: ManagedContextOutboundOperationPhase::Preparing,
            accepted_bytes: 0,
            package_size_bytes: 2,
            receipt: None,
            failure_code: None,
            failure_message: None,
            retryable: true,
            updated_at_ms: 0,
        };
        fail_status(&mut status, &terminal);
        assert_eq!(status.phase, ManagedContextOutboundOperationPhase::Failed);
        assert_eq!(
            status.failure_code.as_deref(),
            Some("managed_context_transfer_failed")
        );
        assert!(!status.retryable);

        let retryable = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "target_not_connected".to_string(),
            message: "target daemon is not connected to relay".to_string(),
            retryable: true,
        };
        assert!(error_is_retryable(&retryable));
        fail_status(&mut status, &retryable);
        assert_eq!(
            status.failure_code.as_deref(),
            Some("managed_context_target_stopped")
        );
        assert!(status.retryable);
    }

    #[test]
    fn concurrency_limit_refusal_reports_copy_limit_reached_code() {
        let store = ManagedContextOutboundOperationStore::default();
        let (_s1, _p1) = store
            .start("ctx-1", "sha256:one", false, BULK_TRANSFER_SLOTS)
            .unwrap();
        let (_s2, _p2) = store
            .start("ctx-2", "sha256:two", false, BULK_TRANSFER_SLOTS)
            .unwrap();
        let error = store
            .start("ctx-3", "sha256:three", false, BULK_TRANSFER_SLOTS)
            .unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::ManagedContext {
                    code: "managed_context_copy_limit_reached",
                    retryable: true,
                    ..
                }
            ),
            "expected managed_context_copy_limit_reached, got {error:?}"
        );
    }

    #[test]
    fn cloud_ticket_failures_preserve_terminal_and_transient_classes() {
        let terminal = DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud relay request failed with 409: cloud_api_code=identity_conflict: body"
                .to_string(),
        };
        assert!(!cloud_error_is_retryable(&terminal));
        let unavailable = DaemonError::LocalTransport {
            operation: "cloud relay request",
            message:
                "cloud relay request failed with 503: cloud_api_code=dependency_unavailable: body"
                    .to_string(),
        };
        assert!(cloud_error_is_retryable(&unavailable));
        assert!(cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "network timeout".to_string(),
        }));
        assert!(!cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud relay request failed with 404".to_string(),
        }));
    }

    #[cfg(unix)]
    #[test]
    fn private_artifact_state_rejects_symbolic_and_hard_links() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-link-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        create_private_directory(&root).expect("artifact root");
        let target = root.join("target.json");
        fs::write(&target, b"{}").expect("target state");
        let symbolic = root.join("symbolic.json");
        symlink(&target, &symbolic).expect("symbolic link");
        assert!(read_bounded_regular_file(&symbolic, 128).is_err());
        let hard = root.join("hard.json");
        fs::hard_link(&target, &hard).expect("hard link");
        assert!(read_bounded_regular_file(&hard, 128).is_err());
        remove_artifact_root(&root).expect("cleanup");
    }

    #[test]
    fn prepared_package_and_capability_survive_source_restart() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-state-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        create_private_directory(&root).expect("artifact root");
        fs::write(root.join("managed-context.pkg"), b"package").expect("package file");
        let plan = ManagedKernelContextPlan::source_project_for_tests(
            "context-1",
            "realm-1",
            "source-kernel",
            &"a".repeat(64),
            "project-1",
        );
        let ticket = ManagedContextTransferTicket {
            environment_id: "environment-1".to_string(),
            context_plan: plan,
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".to_string(),
                machine_id: "target-machine".to_string(),
                kernel_id: "target-kernel".to_string(),
                relay_public_key: "target-public-key".to_string(),
                key_thumbprint: "b".repeat(64),
            },
        };
        let binding = ticket.context_plan.package_binding();
        let capability = crate::transport::relay_peer::RelayManagedContextCapability::new(
            "restart-capability-canary".to_string(),
        );
        let persisted = PersistedOutboundArtifact {
            destination: None,
            schema_version: OUTBOUND_ARTIFACT_SCHEMA_VERSION,
            created_at_ms: crate::session::unix_epoch_ms(),
            environment_id: ticket.environment_id.clone(),
            plan_digest: binding.plan_digest.clone(),
            target_kernel_id: ticket.target.kernel_id.clone(),
            target_key_thumbprint: ticket.target.key_thumbprint.clone(),
            package_sha256: "c".repeat(64),
            package_size_bytes: 7,
            development_archive_sha256s: vec!["d".repeat(64)],
            kernel_context_snapshot_sha256: Some("e".repeat(64)),
            provider_accounts_sha256: None,
            git_credentials_sha256: None,
            capability: capability.clone(),
        };
        crate::config::write_private_file(
            &root.join("state.json"),
            &serde_json::to_vec(&persisted).expect("state JSON"),
        )
        .expect("persist state");
        let restored =
            restore_prepared_artifact(&ticket, binding, root.clone(), &root.join("state.json"))
                .expect("restore prepared package");
        assert_eq!(restored.capability, capability);
        assert_eq!(restored.package.package_size_bytes, 7);
        assert_eq!(
            restored.package.package_path,
            root.join("managed-context.pkg")
        );
        let state_debug = format!("{persisted:?}");
        assert!(!state_debug.contains("restart-capability-canary"));
        remove_artifact_root(&root).expect("cleanup");
    }

    #[test]
    fn missing_persisted_package_is_retired_across_restarts() {
        let parent = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-retired-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        create_private_directory(&parent).expect("artifact parent");
        let root = parent.join("context-1");
        let ticket = persisted_test_ticket("context-1");
        write_persisted_test_artifact(&root, &ticket, crate::session::unix_epoch_ms(), None);
        let error = restore_prepared_artifact(
            &ticket,
            ticket.context_plan.package_binding(),
            root.clone(),
            &root.join("state.json"),
        )
        .err()
        .expect("missing package must retire the transfer");
        assert!(!error_is_retryable(&error));
        assert!(root.join("retired").is_file());
        let replay = restore_prepared_artifact(
            &ticket,
            ticket.context_plan.package_binding(),
            root.clone(),
            &root.join("state.json"),
        )
        .err()
        .expect("retired transfer must remain terminal");
        assert!(!error_is_retryable(&replay));
        let inventory = reconcile_outbound_artifacts(
            &parent,
            &BTreeSet::new(),
            crate::session::unix_epoch_ms(),
        )
        .expect("reconcile retired transfer");
        assert_eq!(inventory.root_count, 1);
        assert!(inventory.retained.is_empty());
        assert!(root.exists());
        remove_artifact_root(&parent).expect("cleanup");
    }

    #[tokio::test]
    async fn owner_cloud_outage_preserves_original_package_and_upload_checkpoint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: format!("http://{}", listener.local_addr().unwrap()),
            realm_id: "realm-1".into(),
            machine_id: Some(config.host_machine_id.clone()),
            kernel_credential: Some("synthetic-owner-credential".into()),
            ..Default::default()
        });
        let target_key = relay_crypto::public_key_from_private_key_base64(
            &relay_crypto::generate_private_key_base64(),
        )
        .unwrap();
        let mut ticket = source_project_test_ticket(&config, "unused", &target_key);
        let selection = crate::managed_context::owner_managed::OwnerManagedTransfer {
            target: ticket.target.clone(),
            context_selection: crate::managed_context::owner_managed::OwnerManagedContextSelection {
                event_connections: Default::default(),
                kernel_context: crate::managed_context::owner_managed::OwnerManagedKernelSelection::Empty,
                development_setup: crate::managed_context::owner_managed::OwnerManagedDevelopmentSelection::Empty,
            },
        };
        ticket.context_plan =
            ManagedKernelContextPlan::for_owner_managed(&config, &selection).unwrap();
        ticket.environment_id.clear();
        let binding = ticket.context_plan.package_binding();
        let parent = std::env::temp_dir().join(format!(
            "chariox-owner-outage-{:032x}",
            rand::random::<u128>()
        ));
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).unwrap();
        let root = parent.join(&binding.context_id);
        write_persisted_test_artifact(
            &root,
            &ticket,
            crate::session::unix_epoch_ms(),
            Some(b"package"),
        );
        let mut persisted = persisted_test_artifact(&ticket, crate::session::unix_epoch_ms(), 7);
        persisted.destination = binding.destination;
        crate::config::write_private_file(
            &root.join("state.json"),
            &serde_json::to_vec(&persisted).unwrap(),
        )
        .unwrap();
        crate::config::write_private_file(
            &root.join("transfer.json"),
            b"original-upload-checkpoint",
        )
        .unwrap();
        let server = tokio::spawn(async move {
            for status in [503, 403] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 16384];
                assert!(stream.read(&mut request).await.unwrap() > 0);
                stream.write_all(format!("HTTP/1.1 {status} Failure\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            }
        });
        start_managed_context_outbound_operation(
            config,
            Arc::new(crate::transport::relay_ports::NoopRelayPeerPort),
            store.clone(),
            crate::account_profile::ProviderAccountProfileRegistry::open(
                parent.join("profiles.json"),
            )
            .unwrap(),
            ticket,
            None,
            false,
        )
        .unwrap();
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let status = store.get(&binding.context_id).unwrap();
                if status.phase == ManagedContextOutboundOperationPhase::Failed {
                    break status;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        server.abort();
        let package_retained = fs::read(root.join("managed-context.pkg")).ok();
        let checkpoint_retained = fs::read(root.join("transfer.json")).ok();
        let retired = root.join("retired").exists();
        fs::remove_dir_all(parent).unwrap();
        assert_eq!(package_retained.as_deref(), Some(b"package".as_slice()));
        assert_eq!(
            checkpoint_retained.as_deref(),
            Some(b"original-upload-checkpoint".as_slice())
        );
        assert!(!retired);
        assert!(status.retryable);
    }

    #[test]
    fn terminal_preflight_retires_only_the_matching_persisted_artifact() {
        let parent = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-preflight-retirement-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
        let ticket = persisted_test_ticket("context-1");
        let root = parent.join("context-1");
        write_persisted_test_artifact(
            &root,
            &ticket,
            crate::session::unix_epoch_ms(),
            Some(b"package"),
        );

        let mut mismatched = ticket.clone();
        mismatched.target.kernel_id = "different-target-kernel".to_string();
        assert!(!retire_matching_artifact_after_terminal_preflight(
            &DaemonConfig::for_tests(),
            &store,
            &mismatched,
        )
        .expect("mismatched preflight must not mutate artifacts"));
        assert!(root.join("managed-context.pkg").is_file());
        assert!(!root.join("retired").exists());

        assert!(retire_matching_artifact_after_terminal_preflight(
            &DaemonConfig::for_tests(),
            &store,
            &ticket,
        )
        .expect("matching terminal preflight must retire artifacts"));
        assert!(!root.join("managed-context.pkg").exists());
        assert!(root.join("retired").is_file());
        remove_artifact_root(&parent).expect("cleanup");
    }

    #[test]
    fn terminal_preflight_remains_terminal_when_artifact_retirement_cannot_verify_binding() {
        let parent = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-preflight-corrupt-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
        let ticket = persisted_test_ticket("context-corrupt");
        let root = parent.join("context-corrupt");
        create_private_directory(&root).expect("artifact root");
        fs::write(root.join("state.json"), b"{partial").expect("partial state");
        fs::write(root.join("managed-context.pkg"), b"package").expect("package");

        let retirement_error = retire_matching_artifact_after_terminal_preflight(
            &DaemonConfig::for_tests(),
            &store,
            &ticket,
        )
        .expect_err("unverifiable binding must not be retired");
        let terminal_error = outbound_service_error("Cloud rejected the source ticket", false);
        let mut status = ManagedContextOutboundOperationStatus {
            context_id: "context-corrupt".to_string(),
            plan_digest: ticket.context_plan.package_binding().plan_digest,
            phase: ManagedContextOutboundOperationPhase::Preparing,
            accepted_bytes: 0,
            package_size_bytes: 0,
            receipt: None,
            failure_code: None,
            failure_message: None,
            retryable: true,
            updated_at_ms: 0,
        };
        fail_terminal_preflight_status(&mut status, &terminal_error, Some(&retirement_error));

        assert_eq!(status.phase, ManagedContextOutboundOperationPhase::Failed);
        assert!(!status.retryable);
        assert_eq!(
            status.failure_code.as_deref(),
            Some("managed_context_source_unavailable")
        );
        assert!(status
            .failure_message
            .as_deref()
            .is_some_and(|message| message.contains("cleanup did not complete")));
        assert!(root.join("managed-context.pkg").is_file());
        assert!(!root.join("retired").exists());
        remove_artifact_root(&parent).expect("cleanup");
    }

    #[test]
    fn startup_reconciliation_expires_packages_and_discards_partial_state() {
        let parent = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-reconcile-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        create_private_directory(&parent).expect("artifact parent");
        let now = crate::session::unix_epoch_ms();
        let current_ticket = persisted_test_ticket("context-current");
        write_persisted_test_artifact(
            &parent.join("context-current"),
            &current_ticket,
            now,
            Some(b"package"),
        );
        let expired_ticket = persisted_test_ticket("context-expired");
        write_persisted_test_artifact(
            &parent.join("context-expired"),
            &expired_ticket,
            now.saturating_sub(OUTBOUND_ARTIFACT_RETENTION_MS),
            Some(b"package"),
        );
        let partial_root = parent.join("context-partial");
        create_private_directory(&partial_root).expect("partial root");
        fs::write(partial_root.join("state.json"), b"{partial")
            .expect("partial state simulates an interrupted Windows write");
        let inventory = reconcile_outbound_artifacts(&parent, &BTreeSet::new(), now)
            .expect("startup reconciliation");
        assert_eq!(inventory.root_count, 2);
        assert_eq!(inventory.retained.len(), 1);
        assert!(parent.join("context-current").exists());
        assert!(parent.join("context-expired/retired").is_file());
        assert!(!parent.join("context-expired/managed-context.pkg").exists());
        assert!(!partial_root.exists());
        let second_ticket = persisted_test_ticket("context-second");
        write_persisted_test_artifact(
            &parent.join("context-second"),
            &second_ticket,
            now,
            Some(b"package"),
        );
        assert_eq!(
            reconcile_outbound_artifacts(&parent, &BTreeSet::new(), now)
                .expect("retained packages are listed")
                .retained
                .len(),
            2
        );
        remove_artifact_root(&parent).expect("cleanup");
    }

    #[test]
    fn retry_enforces_expiry_and_prunes_the_later_tombstone() {
        let parent = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-expiry-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
        let ticket = persisted_test_ticket("context-expired");
        let root = parent.join("context-expired");
        let now = crate::session::unix_epoch_ms();
        write_persisted_test_artifact(
            &root,
            &ticket,
            now.saturating_sub(OUTBOUND_ARTIFACT_RETENTION_MS),
            Some(b"package"),
        );
        store
            .active
            .lock()
            .expect("active operations")
            .insert("context-expired".to_string());

        let provider_accounts = crate::account_profile::ProviderAccountProfileRegistry::open(
            parent.with_extension("accounts.json"),
        )
        .expect("account registry");
        let error = prepare_managed_context_package(
            &DaemonConfig::for_tests(),
            &store,
            &provider_accounts,
            &ticket,
        )
        .err()
        .expect("expired retry must fail");
        assert!(!error_is_retryable(&error));
        assert!(root.join("retired").is_file());
        assert!(!root.join("managed-context.pkg").exists());

        let future = crate::session::unix_epoch_ms()
            .saturating_add(OUTBOUND_ARTIFACT_RETENTION_MS)
            .saturating_add(60_000);
        let inventory = reconcile_outbound_artifacts(&parent, &BTreeSet::new(), future)
            .expect("expired tombstone cleanup");
        assert_eq!(inventory.root_count, 0);
        assert!(!root.exists());
        remove_artifact_root(&parent).expect("cleanup");
    }

    #[test]
    fn retained_tombstones_consume_the_bounded_root_inventory() {
        let parent = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-root-quota-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
        let now = crate::session::unix_epoch_ms();
        for index in 0..MAX_OUTBOUND_ARTIFACT_SCAN_ENTRIES {
            let context_id = format!("context-{index:03}");
            let ticket = persisted_test_ticket(&context_id);
            let root = parent.join(&context_id);
            write_persisted_test_artifact(&root, &ticket, now, Some(b"package"));
            retire_artifact_root(&root).expect("retire artifact");
        }
        let inventory = reconcile_outbound_artifacts(&parent, &BTreeSet::new(), now)
            .expect("bounded tombstone inventory");
        assert_eq!(inventory.root_count, MAX_OUTBOUND_ARTIFACT_SCAN_ENTRIES);
        assert!(inventory.retained.is_empty());

        let overflow = persisted_test_ticket("context-overflow");
        let provider_accounts = crate::account_profile::ProviderAccountProfileRegistry::open(
            parent.with_extension("accounts.json"),
        )
        .expect("account registry");
        let error = prepare_managed_context_package(
            &DaemonConfig::for_tests(),
            &store,
            &provider_accounts,
            &overflow,
        )
        .err()
        .expect("root quota must reject another export");
        assert!(!error_is_retryable(&error));
        assert!(!parent.join("context-overflow").exists());
        remove_artifact_root(&parent).expect("cleanup");
    }

    #[test]
    fn row3382_strange_and_unreadable_entries_are_passed_over_and_untouched_during_copy() {
        let dir = crate::test_support::TestTempDir::new("row3382-outbound-strange-entries");
        let parent = dir.join("managed-context-outbound");
        let store = ManagedContextOutboundOperationStore::open(parent.clone()).expect("store");
        let now = crate::session::unix_epoch_ms();

        // Strange entries (invalid name, stray file) and unreadable/non-regular state entry.
        let strange_name = parent.join("STRANGE-ENTRY.txt");
        fs::write(&strange_name, b"keep-strange-entry").expect("write strange entry");
        let stray_file = parent.join("stray-file");
        fs::write(&stray_file, b"keep-stray-file").expect("write stray file");
        let unreadable_dir = parent.join("unreadable-state-dir");
        create_private_directory(&unreadable_dir).expect("unreadable dir");
        create_private_directory(&unreadable_dir.join("state.json"))
            .expect("directory in place of state.json");
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(
                dir.join("missing-target"),
                parent.join("dangling-link"),
            );
        }

        let inventory = reconcile_outbound_artifacts(&parent, &BTreeSet::new(), now)
            .expect("reconciliation must pass over strange and unreadable entries");
        assert_eq!(inventory.root_count, 0);
        assert!(inventory.retained.is_empty());

        let provider_accounts =
            crate::account_profile::ProviderAccountProfileRegistry::open(dir.join("accounts.json"))
                .expect("account registry");
        let mut config = DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path =
            dir.join("vault.json").to_string_lossy().into_owned();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            user_id: "owner-a".into(),
            realm_id: "realm-1".into(),
            ..Default::default()
        });
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config.user_config.credential_vault.path),
            "row3382-test-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("unlock test vault");
        let source_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let ticket = ManagedContextTransferTicket {
            environment_id: "env-row3382".into(),
            context_plan: ManagedKernelContextPlan::source_kernel_for_tests(
                "ctx-row3382-copy",
                &config.daemon_id,
                &source_thumbprint,
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".into(),
                machine_id: "target-machine".into(),
                kernel_id: "target-kernel".into(),
                relay_public_key: config.relay_public_key.clone(),
                key_thumbprint: source_thumbprint,
            },
        };
        let prepared =
            prepare_managed_context_package(&config, &store, &provider_accounts, &ticket).expect(
                "copying to another machine must succeed beside strange/unreadable entries",
            );
        assert!(prepared.package.package_path.is_file());
        assert_eq!(
            fs::read(&strange_name).expect("strange entry untouched"),
            b"keep-strange-entry"
        );
        assert_eq!(
            fs::read(&stray_file).expect("stray file untouched"),
            b"keep-stray-file"
        );
        assert!(unreadable_dir.join("state.json").is_dir());
        #[cfg(unix)]
        assert!(fs::symlink_metadata(parent.join("dangling-link")).is_ok());
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_input_fails_without_waiting_for_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| {
        read_bounded_regular_file(&path, 1024).is_err()
    });
}

#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_metadata_and_retirement_inputs_fail_without_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| {
        bounded_regular_file_size(&path, 1024, "test").is_err()
    });
    crate::test_support::assert_fifo_rejected(|path| retired_marker_age_ms(&path, 0).is_err());
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_artifact_helpers {
    use super::*;
    pub fn persisted_test_artifact(
        ticket: &ManagedContextTransferTicket,
        created_at_ms: u64,
        package_size_bytes: u64,
    ) -> PersistedOutboundArtifact {
        PersistedOutboundArtifact {
            destination: None,
            schema_version: OUTBOUND_ARTIFACT_SCHEMA_VERSION,
            created_at_ms,
            environment_id: ticket.environment_id.clone(),
            plan_digest: ticket.context_plan.package_binding().plan_digest,
            target_kernel_id: ticket.target.kernel_id.clone(),
            target_key_thumbprint: ticket.target.key_thumbprint.clone(),
            package_sha256: "c".repeat(64),
            package_size_bytes,
            development_archive_sha256s: Vec::new(),
            kernel_context_snapshot_sha256: None,
            provider_accounts_sha256: None,
            git_credentials_sha256: None,
            capability: crate::transport::relay_peer::RelayManagedContextCapability::new(
                "restart-capability-canary".to_string(),
            ),
        }
    }

    pub fn persisted_test_ticket(context_id: &str) -> ManagedContextTransferTicket {
        ManagedContextTransferTicket {
            environment_id: "environment-1".to_string(),
            context_plan: ManagedKernelContextPlan::source_project_for_tests(
                context_id,
                "realm-1",
                "source-kernel",
                &"a".repeat(64),
                "project-1",
            ),
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".to_string(),
                machine_id: "target-machine".to_string(),
                kernel_id: "target-kernel".to_string(),
                relay_public_key: "target-public-key".to_string(),
                key_thumbprint: "b".repeat(64),
            },
        }
    }

    pub fn write_persisted_test_artifact(
        root: &Path,
        ticket: &ManagedContextTransferTicket,
        created_at_ms: u64,
        package: Option<&[u8]>,
    ) {
        create_private_directory(root).expect("artifact root");
        if let Some(package) = package {
            fs::write(root.join("managed-context.pkg"), package).expect("package file");
        }
        let persisted = persisted_test_artifact(
            ticket,
            created_at_ms,
            package.map_or(7, |bytes| bytes.len() as u64),
        );
        crate::config::write_private_file(
            &root.join("state.json"),
            &serde_json::to_vec(&persisted).expect("state JSON"),
        )
        .expect("persist state");
    }
}
