//! Row 582: a managed machine this kernel acquired waits for its owner's logins (`awaiting_context`).
//! The kernel asks the connected service for the transfer ticket (`context_transfer`) and drives its
//! own transfer to completion or terminal refusal, carrying the acquiring Room's Vault unlock
//! context. Offload machines (`offload_job`) never use this path.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::error::DaemonError;
use crate::local::{ControlPlaneMachineRow, ControlPlaneRequest, ControlPlaneResponse};
use crate::managed_context::outbound_service::{
    ManagedContextOutboundOperationPhase, ManagedContextOutboundOperationStatus,
    ManagedContextTransferTicket,
};
use crate::runtime::state::KernelRuntimeState;

/// A kernel that advertises this starts the install of its owner's logins on a machine it acquires.
pub(crate) use chariox_kernel_base::boundary_constants::AGENT_MACHINE_INSTALL_CAPABILITY;

const AWAITING_CONTEXT: &str = "awaiting_context";
const READY_STATE: &str = "ready";
const WATCH_POLL_INTERVAL: Duration = Duration::from_secs(3);
const TRANSFER_POLL_INTERVAL: Duration = Duration::from_millis(500);
const WATCH_MAX_POLLS: usize = 200;
const TRANSFER_MAX_POLLS: usize = 600;

/// Acquiring Room and launch identity bound to one acquired managed machine so its login export
/// uses the exact Vault carry hold established at preflight.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AgentInstallContext {
    pub(crate) session_id: Option<String>,
    pub(crate) launch_id: Option<String>,
}

/// Persisted binding for one acquired managed machine: its acquiring Room/launch identity plus
/// any fetched transfer ticket kept until source-side completion lands (including recovery in `READY`).
#[derive(Debug, Clone, Default)]
pub(crate) struct AgentInstallBinding {
    pub(crate) context: AgentInstallContext,
    pub(crate) pending_ticket: Option<ManagedContextTransferTicket>,
}

/// Starts the transfer a ticket names and reads its asynchronous status, handed over at spawn by
/// the router which owns the relay state and transfer store.
#[allow(clippy::type_complexity)]
#[derive(Clone)]
pub(crate) struct AgentInstallDriver {
    pub(crate) start: Arc<
        dyn Fn(
                ManagedContextTransferTicket,
                AgentInstallContext,
            ) -> Result<ManagedContextOutboundOperationStatus, DaemonError>
            + Send
            + Sync,
    >,
    pub(crate) status: Arc<
        dyn Fn(&str) -> Result<ManagedContextOutboundOperationStatus, DaemonError> + Send + Sync,
    >,
    pub(crate) report_stopped: Arc<
        dyn Fn(
                ManagedContextTransferTicket,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            + Send
            + Sync,
    >,
}

/// Per-allocation acquiring context + pending transfer ticket cache (backed by durable state).
/// Lock ordering: never acquire `acquire_attempts` while holding `bindings`.
#[derive(Default)]
pub(crate) struct AgentInstallContexts {
    bindings: Mutex<BTreeMap<String, AgentInstallBinding>>,
    acquire_attempts: Mutex<()>,
}

impl AgentInstallContexts {
    pub(crate) fn with_bindings_lock<T>(
        &self,
        f: impl FnOnce(&mut BTreeMap<String, AgentInstallBinding>) -> T,
    ) -> T {
        let mut guard = self
            .bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }

    pub(crate) fn with_acquire_attempts_lock<T>(&self, f: impl FnOnce() -> T) -> T {
        let _guard = self
            .acquire_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f()
    }

    #[cfg(test)]
    pub(crate) fn forget(&self, allocation_ref: &str) {
        self.with_bindings_lock(|map| {
            map.remove(allocation_ref);
        });
    }
}

/// The allocations this process already asked about while they wait.
#[derive(Default)]
pub(crate) struct InstallAttempts(Mutex<BTreeSet<String>>);

impl InstallAttempts {
    /// The allocations in `awaiting_context` not yet tried, now marked tried. A machine that left
    /// the state is forgotten, so a machine restarted into it is tried again.
    #[cfg(test)]
    pub(crate) fn due(&self, machines: &[ControlPlaneMachineRow]) -> Vec<String> {
        let mut tried = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let waiting: BTreeSet<&str> = machines
            .iter()
            .filter(|row| row.state == AWAITING_CONTEXT)
            .map(|row| row.allocation_ref.as_str())
            .collect();
        tried.retain(|allocation| waiting.contains(allocation.as_str()));
        waiting
            .into_iter()
            .filter(|allocation| tried.insert((*allocation).to_string()))
            .map(str::to_string)
            .collect()
    }

    /// Marks one allocation as tried; returns `false` if this process already tried it while waiting.
    pub(crate) fn claim_one(&self, allocation_ref: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(allocation_ref.to_string())
    }

    /// A try that failed for a retryable reason, or left `awaiting_context`: allow another try.
    pub(crate) fn forget(&self, allocation_ref: &str) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(allocation_ref);
    }
}

/// Active per-allocation watcher deduplication so repeated retries of `machines.acquire`, `get`,
/// or `list` never pile up concurrent watchers for the same allocation.
#[derive(Default)]
pub(crate) struct InstallWatchers(Mutex<BTreeSet<String>>);

impl InstallWatchers {
    fn claim(&self, allocation_ref: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(allocation_ref.to_string())
    }

    fn release(&self, allocation_ref: &str) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(allocation_ref);
    }
}

struct WatcherGuard {
    state: KernelRuntimeState,
    allocation_ref: String,
}

impl Drop for WatcherGuard {
    fn drop(&mut self) {
        self.state
            .agent_install_watchers()
            .release(&self.allocation_ref);
    }
}

#[derive(Debug)]
enum InstallAttemptOutcome {
    /// Transfer finished cleanly or reached a terminal refusal (stop watching).
    Done,
    /// Transient ticket, start, or outbound-transfer failure (claim cleared; retry on next poll).
    Retry {
        /// Set when a retryable transfer failure deferred its `CopyBlock::Stopped` report to Cloud.
        deferred_stopped_ticket: Option<Box<ManagedContextTransferTicket>>,
    },
}

/// The service answers only the kernel that acquired the machine: any other kernel is told once
/// that the allocation is not found, and is not asked again until the machine leaves the state.
pub(crate) fn refusal_is_final(error: &DaemonError) -> bool {
    error.to_string().contains("not found")
}

/// States before a newly acquired managed machine finishes receiving its owner's logins.
pub(crate) fn is_pre_ready_install_state(state: &str) -> bool {
    matches!(
        state,
        "requested" | "provisioning" | "bootstrapping" | AWAITING_CONTEXT
    )
}

impl KernelRuntimeState {
    /// Called with every list read of the owner's machines: ensures one watcher follows each
    /// waiting allocation through completion or terminal refusal.
    pub(crate) fn watch_awaiting_machines(
        &self,
        machines: &[ControlPlaneMachineRow],
        request_ids: &std::collections::HashMap<String, String>,
        api_url: &str,
        account_id: &str,
        credential: &str,
    ) {
        for row in machines {
            if let Some(req_id) = request_ids.get(&row.allocation_ref) {
                self.recover_agent_install_context(
                    &row.allocation_ref,
                    Some(req_id.as_str()),
                    None,
                );
            }
            let needs_ready_recovery = row.state == READY_STATE
                && self
                    .pending_agent_install_ticket(&row.allocation_ref)
                    .is_some();
            if row.state == AWAITING_CONTEXT || needs_ready_recovery {
                self.spawn_acquired_machine_install_watcher(
                    row.allocation_ref.clone(),
                    row.state.clone(),
                    api_url.to_string(),
                    account_id.to_string(),
                    credential.to_string(),
                );
            } else {
                self.agent_install_attempts().forget(&row.allocation_ref);
            }
        }
    }

    /// Watches one newly acquired managed machine until its login transfer completes or hits a
    /// terminal refusal (or the machine leaves pre-ready states, unless a retained ticket still
    /// needs source-side completion recovery in `ready`). Retries transient ticket fetch failures
    /// and retryable asynchronous outbound failures automatically without a second client request.
    pub(crate) fn spawn_acquired_machine_install_watcher(
        &self,
        allocation_ref: String,
        initial_state: String,
        api_url: String,
        account_id: String,
        credential: String,
    ) {
        self.spawn_acquired_machine_install_watcher_with_intervals(
            allocation_ref,
            initial_state,
            api_url,
            account_id,
            credential,
            WATCH_POLL_INTERVAL,
            TRANSFER_POLL_INTERVAL,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_acquired_machine_install_watcher_with_intervals(
        &self,
        allocation_ref: String,
        initial_state: String,
        api_url: String,
        account_id: String,
        credential: String,
        watch_interval: Duration,
        transfer_poll_interval: Duration,
    ) {
        let Some(driver) = self.agent_install_driver() else {
            return;
        };
        let needs_ready_recovery = initial_state == READY_STATE
            && self.pending_agent_install_ticket(&allocation_ref).is_some();
        if !is_pre_ready_install_state(&initial_state) && !needs_ready_recovery {
            return;
        }
        if !self.agent_install_watchers().claim(&allocation_ref) {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let _guard = WatcherGuard {
                state: state.clone(),
                allocation_ref: allocation_ref.clone(),
            };
            watch_acquired_machine_install(
                &state,
                &driver,
                &allocation_ref,
                &initial_state,
                watch_interval,
                transfer_poll_interval,
                |allocation| {
                    let (live_api_url, live_account_id, live_credential) =
                        state.current_cloud_enrollment().unwrap_or_else(|| {
                            (api_url.clone(), account_id.clone(), credential.clone())
                        });
                    let allocation = allocation.to_string();
                    async move {
                        fetch_machine_state(
                            &live_api_url,
                            &live_account_id,
                            &live_credential,
                            &allocation,
                        )
                        .await
                    }
                },
                |allocation| {
                    let (live_api_url, live_account_id, live_credential) =
                        state.current_cloud_enrollment().unwrap_or_else(|| {
                            (api_url.clone(), account_id.clone(), credential.clone())
                        });
                    let allocation = allocation.to_string();
                    async move {
                        fetch_ticket(
                            &live_api_url,
                            &live_account_id,
                            &live_credential,
                            &allocation,
                        )
                        .await
                    }
                },
            )
            .await;
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn watch_acquired_machine_install<FState, StateFut, FTicket, TicketFut>(
    state: &KernelRuntimeState,
    driver: &AgentInstallDriver,
    allocation_ref: &str,
    initial_state: &str,
    watch_interval: Duration,
    transfer_poll_interval: Duration,
    read_machine_state: FState,
    read_ticket: FTicket,
) where
    FState: FnMut(&str) -> StateFut,
    StateFut: std::future::Future<Output = Result<Option<(String, Option<String>)>, DaemonError>>,
    FTicket: FnMut(&str) -> TicketFut,
    TicketFut: std::future::Future<Output = Result<ManagedContextTransferTicket, DaemonError>>,
{
    watch_acquired_machine_install_with_max_polls(
        state,
        driver,
        allocation_ref,
        initial_state,
        watch_interval,
        transfer_poll_interval,
        WATCH_MAX_POLLS,
        read_machine_state,
        read_ticket,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn watch_acquired_machine_install_with_max_polls<FState, StateFut, FTicket, TicketFut>(
    state: &KernelRuntimeState,
    driver: &AgentInstallDriver,
    allocation_ref: &str,
    initial_state: &str,
    watch_interval: Duration,
    transfer_poll_interval: Duration,
    max_polls: usize,
    mut read_machine_state: FState,
    mut read_ticket: FTicket,
) where
    FState: FnMut(&str) -> StateFut,
    StateFut: std::future::Future<Output = Result<Option<(String, Option<String>)>, DaemonError>>,
    FTicket: FnMut(&str) -> TicketFut,
    TicketFut: std::future::Future<Output = Result<ManagedContextTransferTicket, DaemonError>>,
{
    let mut current_state = initial_state.to_string();
    let mut last_deferred_stopped_ticket: Option<ManagedContextTransferTicket> = None;
    for attempt in 0..max_polls {
        if attempt > 0 {
            tokio::time::sleep(watch_interval).await;
            match read_machine_state(allocation_ref).await {
                Ok(Some((machine_state, purpose))) => {
                    if purpose.as_deref() == Some("offload_job") {
                        state.forget_agent_install(allocation_ref);
                        return;
                    }
                    current_state = machine_state;
                }
                Ok(None) => return,
                Err(error) if refusal_is_final(&error) => return,
                Err(_) => continue,
            }
        }
        let needs_ready_recovery = current_state == READY_STATE
            && state.pending_agent_install_ticket(allocation_ref).is_some();
        if current_state == AWAITING_CONTEXT || needs_ready_recovery {
            if !state.agent_install_attempts().claim_one(allocation_ref) {
                return;
            }
            match run_install_attempt(
                state,
                driver,
                allocation_ref,
                &current_state,
                transfer_poll_interval,
                &mut read_ticket,
            )
            .await
            {
                InstallAttemptOutcome::Done => return,
                InstallAttemptOutcome::Retry {
                    deferred_stopped_ticket,
                } => {
                    if let Some(ticket) = deferred_stopped_ticket {
                        last_deferred_stopped_ticket = Some(*ticket);
                    }
                    continue;
                }
            }
        }
        if !is_pre_ready_install_state(&current_state) {
            state.agent_install_attempts().forget(allocation_ref);
            state.forget_agent_install(allocation_ref);
            return;
        }
    }
    if let Some(ticket) = last_deferred_stopped_ticket {
        (driver.report_stopped)(ticket).await;
    }
}

/// Resolves the acquiring context for one automatic install attempt. When a pending copy was
/// discovered without a persisted acquiring Room or launch binding (e.g. after a lost acquire
/// response), synthesize an explicit per-allocation launch id so `vault_for_login_export` never
/// falls back to the most recent unrelated launch's Vault carry hold.
fn explicit_install_context(
    state: &KernelRuntimeState,
    allocation_ref: &str,
) -> AgentInstallContext {
    let recorded = state
        .agent_install_binding(allocation_ref)
        .map(|binding| binding.context)
        .unwrap_or_default();
    if recorded.launch_id.is_some() || recorded.session_id.is_some() {
        recorded
    } else {
        AgentInstallContext {
            session_id: None,
            launch_id: Some(format!("agent-install-unrecorded:{allocation_ref}")),
        }
    }
}

async fn run_install_attempt<FTicket, TicketFut>(
    state: &KernelRuntimeState,
    driver: &AgentInstallDriver,
    allocation_ref: &str,
    machine_state: &str,
    transfer_poll_interval: Duration,
    read_ticket: &mut FTicket,
) -> InstallAttemptOutcome
where
    FTicket: FnMut(&str) -> TicketFut,
    TicketFut: std::future::Future<Output = Result<ManagedContextTransferTicket, DaemonError>>,
{
    let retained_ticket = state.pending_agent_install_ticket(allocation_ref);
    let ticket = if machine_state == READY_STATE {
        match retained_ticket {
            Some(ticket) => ticket,
            None => {
                state.agent_install_attempts().forget(allocation_ref);
                return InstallAttemptOutcome::Done;
            }
        }
    } else {
        match read_ticket(allocation_ref).await {
            Ok(ticket) => {
                state.record_agent_install_ticket(allocation_ref, ticket.clone());
                ticket
            }
            Err(error) if refusal_is_final(&error) => {
                if let Some(ticket) = retained_ticket {
                    ticket
                } else {
                    state.forget_agent_install(allocation_ref);
                    return InstallAttemptOutcome::Done;
                }
            }
            Err(error) => {
                if let Some(ticket) = retained_ticket {
                    ticket
                } else {
                    crate::logging::warn_with_fields(
                        "cloud.agent_machine_install",
                        "could not read the transfer ticket; retrying automatically",
                        serde_json::json!({ "allocation_ref": allocation_ref, "error": error.to_string() }),
                    );
                    state.agent_install_attempts().forget(allocation_ref);
                    return InstallAttemptOutcome::Retry {
                        deferred_stopped_ticket: None,
                    };
                }
            }
        }
    };
    let context = explicit_install_context(state, allocation_ref);
    let initial_status = match (driver.start)(ticket.clone(), context) {
        Ok(status) => status,
        Err(error) => {
            crate::logging::warn_with_fields(
                "cloud.agent_machine_install",
                "could not start the transfer of the owner's logins; retrying automatically",
                serde_json::json!({ "allocation_ref": allocation_ref, "error": error.to_string() }),
            );
            state.agent_install_attempts().forget(allocation_ref);
            return InstallAttemptOutcome::Retry {
                deferred_stopped_ticket: None,
            };
        }
    };
    let mut status = initial_status;
    for _ in 0..TRANSFER_MAX_POLLS {
        match status.phase {
            ManagedContextOutboundOperationPhase::Completed => {
                state.agent_install_attempts().forget(allocation_ref);
                state.forget_agent_install(allocation_ref);
                return InstallAttemptOutcome::Done;
            }
            ManagedContextOutboundOperationPhase::Failed => {
                if status.retryable {
                    crate::logging::warn_with_fields(
                        "cloud.agent_machine_install",
                        "login transfer failed with a retryable error; retrying automatically",
                        serde_json::json!({
                            "allocation_ref": allocation_ref,
                            "context_id": status.context_id,
                            "failure_code": status.failure_code,
                            "failure_message": status.failure_message,
                        }),
                    );
                    state.agent_install_attempts().forget(allocation_ref);
                    return InstallAttemptOutcome::Retry {
                        deferred_stopped_ticket: Some(Box::new(ticket)),
                    };
                }
                crate::logging::warn_with_fields(
                    "cloud.agent_machine_install",
                    "login transfer stopped with a terminal refusal",
                    serde_json::json!({
                        "allocation_ref": allocation_ref,
                        "context_id": status.context_id,
                        "failure_code": status.failure_code,
                        "failure_message": status.failure_message,
                    }),
                );
                state.forget_agent_install(allocation_ref);
                return InstallAttemptOutcome::Done;
            }
            ManagedContextOutboundOperationPhase::Preparing
            | ManagedContextOutboundOperationPhase::Uploading
            | ManagedContextOutboundOperationPhase::Importing => {
                tokio::time::sleep(transfer_poll_interval).await;
                match (driver.status)(&status.context_id) {
                    Ok(next) => status = next,
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "cloud.agent_machine_install",
                            "could not read login transfer status; retrying automatically",
                            serde_json::json!({
                                "allocation_ref": allocation_ref,
                                "context_id": status.context_id,
                                "error": error.to_string(),
                            }),
                        );
                        state.agent_install_attempts().forget(allocation_ref);
                        return InstallAttemptOutcome::Retry {
                            deferred_stopped_ticket: None,
                        };
                    }
                }
            }
        }
    }
    state.agent_install_attempts().forget(allocation_ref);
    InstallAttemptOutcome::Retry {
        deferred_stopped_ticket: None,
    }
}

async fn fetch_machine_state(
    api_url: &str,
    account_id: &str,
    credential: &str,
    allocation_ref: &str,
) -> Result<Option<(String, Option<String>)>, DaemonError> {
    let fetched = crate::runtime::control_plane::post_cloud_control_plane(
        api_url.to_string(),
        serde_json::json!({
            "accountId": account_id,
            "kernelCredential": credential,
            "request": ControlPlaneRequest::Get { allocation_ref: allocation_ref.to_string() },
        }),
    )
    .await?
    .response;
    match fetched {
        ControlPlaneResponse::Machine { state, purpose, .. } => Ok(Some((state, purpose))),
        _ => Ok(None),
    }
}

async fn fetch_ticket(
    api_url: &str,
    account_id: &str,
    credential: &str,
    allocation_ref: &str,
) -> Result<ManagedContextTransferTicket, DaemonError> {
    let response = crate::runtime::control_plane::post_cloud_control_plane(
        api_url.to_string(),
        crate::runtime::control_plane::cloud_request_body(
            account_id,
            credential,
            &ControlPlaneRequest::ContextTransfer {
                allocation_ref: allocation_ref.to_string(),
            },
        ),
    )
    .await?
    .response;
    match response {
        ControlPlaneResponse::ContextTransfer { ticket } => Ok(*ticket),
        _ => Err(DaemonError::LocalTransport {
            operation: "agent_machine_install",
            message: "The connected service answered the transfer ticket with another response"
                .into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed_bootstrap::ManagedKernelContextPlan;
    use crate::managed_context::outbound_service::ManagedContextTransferTarget;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[allow(clippy::type_complexity)]
    fn noop_report_stopped() -> Arc<
        dyn Fn(
                ManagedContextTransferTicket,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            + Send
            + Sync,
    > {
        Arc::new(|_ticket| Box::pin(async {}))
    }

    fn row(allocation: &str, state: &str) -> ControlPlaneMachineRow {
        ControlPlaneMachineRow {
            allocation_ref: allocation.into(),
            name: allocation.into(),
            state: state.into(),
            revision: 1,
            since: "2026-11-25T00:00:00Z".into(),
            kernel_id: None,
            machine_id: None,
            available_actions: Vec::new(),
            reason: None,
            class_id: None,
            region: None,
            created_at: None,
            hard_stop_at: None,
            billed_cost: None,
        }
    }

    fn dummy_ticket(context_id: &str) -> ManagedContextTransferTicket {
        let plan_json = serde_json::json!({
            "schemaVersion": 1,
            "contextId": context_id,
            "planDigest": format!("sha256:{}", "a".repeat(64)),
            "source": {
                "sourceTargetId": "target-src",
                "relayRealmId": "realm-1",
                "machineId": "machine-src",
                "kernelId": "kernel-src",
                "keyThumbprint": "b".repeat(64)
            },
            "kernelContext": "empty",
            "developmentSetup": { "kind": "empty" },
            "providerAccounts": { "kind": "all" },
            "gitCredentials": { "kind": "none" }
        });
        let context_plan: ManagedKernelContextPlan =
            serde_json::from_value(plan_json).expect("valid plan");
        ManagedContextTransferTicket {
            environment_id: "env-1".into(),
            context_plan,
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm-1".into(),
                machine_id: "machine-dst".into(),
                kernel_id: "kernel-dst".into(),
                relay_public_key: "pk".into(),
                key_thumbprint: "c".repeat(64),
            },
        }
    }

    fn status(
        context_id: &str,
        phase: ManagedContextOutboundOperationPhase,
        retryable: bool,
    ) -> ManagedContextOutboundOperationStatus {
        ManagedContextOutboundOperationStatus {
            context_id: context_id.into(),
            plan_digest: format!("sha256:{}", "a".repeat(64)),
            phase,
            accepted_bytes: 0,
            package_size_bytes: 0,
            receipt: None,
            failure_code: (phase == ManagedContextOutboundOperationPhase::Failed)
                .then(|| "relay_transient".into()),
            failure_message: (phase == ManagedContextOutboundOperationPhase::Failed)
                .then(|| "temporary failure".into()),
            retryable,
            updated_at_ms: 1,
        }
    }

    fn runtime_state_from_app(app: crate::DaemonApp) -> KernelRuntimeState {
        let config_projection = app.config_projection_store();
        let session_store = app.session_state_store();
        let agent_store = app.agents().clone();
        let attachment_store = app.attachments().clone();
        let provider_store = app.providers().clone();
        let provider_process_tracking = app.provider_process_tracking_store();
        let slice_store = app.slices();
        let session_projection = app.session_state_projection_store();
        let provider_run_projection = app.provider_run_projection_store();
        let operational_history_store = app.operational_history_store();
        let durable_state_store = app.durable_state_store();
        let prompt_state_owner = app.prompt_state_owner();
        let active_turns = app.active_turn_store();
        let prompt_activity = app.prompt_activity_store();
        let prompt_workspace_claims = app.prompt_workspace_claim_store();
        let structured_output_records = app.structured_output_record_store();
        let terminal_stream = app.terminal_stream_store();
        let workflow_design_events = app.workflow_design_event_store();
        let metaagent_events = app.metaagent_event_store();
        let workspace_coordinator = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    fn test_runtime_state() -> KernelRuntimeState {
        let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("bootstrap test app");
        runtime_state_from_app(app)
    }

    #[test]
    fn awaiting_allocations_are_tried_once_and_forgotten_when_they_leave_the_state() {
        let attempts = InstallAttempts::default();
        assert_eq!(
            attempts.due(&[row("env-1", "awaiting_context"), row("env-2", "ready")]),
            vec!["env-1"]
        );
        assert!(attempts.due(&[row("env-1", "awaiting_context")]).is_empty());
        assert!(attempts.due(&[row("env-1", "ready")]).is_empty());
        assert_eq!(
            attempts.due(&[row("env-1", "awaiting_context")]),
            vec!["env-1"]
        );
    }

    #[test]
    fn forgetting_a_failed_try_allows_the_next_read_to_retry() {
        let attempts = InstallAttempts::default();
        assert_eq!(
            attempts.due(&[row("env-1", "awaiting_context")]),
            vec!["env-1"]
        );
        attempts.forget("env-1");
        assert_eq!(
            attempts.due(&[row("env-1", "awaiting_context")]),
            vec!["env-1"]
        );
    }

    #[test]
    fn only_not_found_stops_retries_while_the_machine_waits() {
        let not_found = DaemonError::LocalTransport {
            operation: "connected control plane",
            message: "Machine allocation not found".into(),
        };
        let offline = DaemonError::LocalTransport {
            operation: "connected control plane",
            message: "connection refused".into(),
        };
        assert!(refusal_is_final(&not_found));
        assert!(!refusal_is_final(&offline));
    }

    #[test]
    fn single_allocation_claim_and_watcher_dedup_prevent_duplicate_work() {
        let attempts = InstallAttempts::default();
        assert!(attempts.claim_one("env-1"));
        assert!(!attempts.claim_one("env-1"));
        attempts.forget("env-1");
        assert!(attempts.claim_one("env-1"));

        let watchers = InstallWatchers::default();
        assert!(watchers.claim("env-1"));
        assert!(!watchers.claim("env-1"));
        watchers.release("env-1");
        assert!(watchers.claim("env-1"));
        assert!(is_pre_ready_install_state("requested"));
        assert!(is_pre_ready_install_state("awaiting_context"));
        assert!(!is_pre_ready_install_state("ready"));
    }

    #[tokio::test]
    async fn watcher_retries_transient_ticket_error_when_initial_state_is_awaiting_context_without_second_client_request(
    ) {
        let state = test_runtime_state();
        state.record_agent_install_context(
            "env-1",
            AgentInstallContext {
                session_id: Some("room-42".into()),
                launch_id: Some("agent-acquire:req-1".into()),
            },
        );
        let ticket_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let observed_context = Arc::new(Mutex::new(None));
        let start_calls_clone = Arc::clone(&start_calls);
        let observed_context_clone = Arc::clone(&observed_context);
        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, ctx| {
                start_calls_clone.fetch_add(1, Ordering::SeqCst);
                *observed_context_clone.lock().unwrap() = Some(ctx);
                Ok(status(
                    &ticket.context_plan.package_binding().context_id,
                    ManagedContextOutboundOperationPhase::Completed,
                    false,
                ))
            }),
            status: Arc::new(|ctx_id| {
                Ok(status(
                    ctx_id,
                    ManagedContextOutboundOperationPhase::Completed,
                    false,
                ))
            }),
            report_stopped: noop_report_stopped(),
        };
        let ticket_calls_clone = Arc::clone(&ticket_calls);
        watch_acquired_machine_install(
            &state,
            &driver,
            "env-1",
            AWAITING_CONTEXT,
            Duration::from_millis(5),
            Duration::from_millis(5),
            |_| async { Ok(Some((AWAITING_CONTEXT.to_string(), None))) },
            move |_| {
                let calls = Arc::clone(&ticket_calls_clone);
                async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(DaemonError::LocalTransport {
                            operation: "agent_machine_install",
                            message: "temporary network error".into(),
                        })
                    } else {
                        Ok(dummy_ticket("ctx-retry-ticket"))
                    }
                }
            },
        )
        .await;
        assert_eq!(ticket_calls.load(Ordering::SeqCst), 2);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            *observed_context.lock().unwrap(),
            Some(AgentInstallContext {
                session_id: Some("room-42".into()),
                launch_id: Some("agent-acquire:req-1".into()),
            })
        );
    }

    #[tokio::test]
    async fn watcher_retries_retryable_outbound_transfer_failure_without_second_client_request() {
        let state = test_runtime_state();
        let start_calls = Arc::new(AtomicUsize::new(0));
        let status_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_clone = Arc::clone(&start_calls);
        let status_calls_clone = Arc::clone(&status_calls);
        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, _| {
                let attempt = start_calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(status(
                    &format!(
                        "{}-{}",
                        ticket.context_plan.package_binding().context_id,
                        attempt
                    ),
                    ManagedContextOutboundOperationPhase::Uploading,
                    true,
                ))
            }),
            status: Arc::new(move |ctx_id| {
                let poll = status_calls_clone.fetch_add(1, Ordering::SeqCst);
                if poll == 0 {
                    Ok(status(
                        ctx_id,
                        ManagedContextOutboundOperationPhase::Failed,
                        true,
                    ))
                } else {
                    Ok(status(
                        ctx_id,
                        ManagedContextOutboundOperationPhase::Completed,
                        false,
                    ))
                }
            }),
            report_stopped: noop_report_stopped(),
        };
        watch_acquired_machine_install(
            &state,
            &driver,
            "env-2",
            "provisioning",
            Duration::from_millis(5),
            Duration::from_millis(5),
            |_| async { Ok(Some((AWAITING_CONTEXT.to_string(), None))) },
            |_| async { Ok(dummy_ticket("ctx-async-fail")) },
        )
        .await;
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            2,
            "retryable async outbound failure cleared the claim and retried automatically"
        );
        assert_eq!(status_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn watcher_stops_on_non_retryable_transfer_failure_and_not_found() {
        let state = test_runtime_state();
        let start_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_clone = Arc::clone(&start_calls);
        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, _| {
                start_calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(status(
                    &ticket.context_plan.package_binding().context_id,
                    ManagedContextOutboundOperationPhase::Uploading,
                    false,
                ))
            }),
            status: Arc::new(|ctx_id| {
                Ok(status(
                    ctx_id,
                    ManagedContextOutboundOperationPhase::Failed,
                    false,
                ))
            }),
            report_stopped: noop_report_stopped(),
        };
        watch_acquired_machine_install(
            &state,
            &driver,
            "env-terminal",
            AWAITING_CONTEXT,
            Duration::from_millis(5),
            Duration::from_millis(5),
            |_| async { Ok(Some((AWAITING_CONTEXT.to_string(), None))) },
            |_| async { Ok(dummy_ticket("ctx-terminal")) },
        )
        .await;
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            1,
            "non-retryable transfer failure ends watching cleanly"
        );
    }

    #[tokio::test]
    async fn acquire_preflight_unlocks_closed_vault_and_carries_session_and_launch_id_to_export() {
        let _env = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "agent-acquire-closed-vault-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let vault_path = root.join("vault.json");
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &root);

        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault_path.display().to_string();
        config.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::Ttl;

        crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "test-passphrase")
            .expect("create encrypted vault");
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("unlock to seed claude token");

        let app = crate::DaemonApp::bootstrap(config.clone()).expect("bootstrap");
        let profiles = app.provider_account_profile_registry();
        let profile = profiles
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Primary")
            .expect("create claude profile");
        crate::test_support::authenticate_provider_account(
            &profiles,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
        )
        .expect("authenticate");
        crate::provider::store_provider_account_credential(
            &config,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
            "sk-ant-oat01-synthetic-vault-token",
            false,
        )
        .expect("store vault login");
        // Now lock the Vault before running acquire preflight.
        crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault");
        assert!(
            !crate::secret::chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked,
            "Vault starts locked before acquire"
        );

        let runtime = runtime_state_from_app(app);
        let launch_id = "agent-acquire:req-closed-vault";
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "acquire-closed-vault",
            None,
            None,
            &crate::local::LocalDaemonRequest::ControlPlane(ControlPlaneRequest::Acquire {
                capability_revision: "rev".into(),
                request_id: "req-closed-vault".into(),
                class_id: None,
                region: None,
                timeout_s: None,
                logins: Vec::new(),
            }),
        );
        let selection = crate::local::ProviderAccountTransferSelection::Selected {
            accounts: vec![crate::local::ProviderAccountTransferProfile {
                provider: "claude".into(),
                account_profile: profile.profile_id.clone(),
            }],
        };
        // Without a Room session, a closed Vault is refused BEFORE paying for the machine.
        let err = crate::runtime::provider_account_portability::execute_authorized_preflight(
            &runtime,
            &config,
            &profiles,
            &command,
            &crate::local::PreflightProviderAccountPortabilityRequest {
                provider_accounts: selection.clone(),
                kernel_context:
                    crate::managed_context::package::ManagedContextKernelSelection::Empty,
                launch_id: Some(launch_id.into()),
            },
        )
        .await
        .expect_err("closed Vault without an unlock interaction refuses acquire before paying");
        assert!(
            crate::secret::is_chariox_vault_locked_error(&err)
                || err.to_string().contains("Vault")
                || err.to_string().contains("locked"),
            "unexpected error: {err}"
        );

        // Once unlocked, preflight holds the carry lease under this exact acquisition launch_id and
        // `vault_for_login_export` takes that exact hold.
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-passphrase",
            crate::secret::VaultUnlockLease::TtlMinutes(5),
        )
        .expect("owner unlocks vault");
        crate::runtime::provider_account_portability::execute_authorized_preflight(
            &runtime,
            &config,
            &profiles,
            &command,
            &crate::local::PreflightProviderAccountPortabilityRequest {
                provider_accounts: selection.clone(),
                kernel_context:
                    crate::managed_context::package::ManagedContextKernelSelection::Empty,
                launch_id: Some(launch_id.into()),
            },
        )
        .await
        .expect("preflight succeeds and records carry hold");
        let guard = runtime
            .vault_for_login_export(command.session_id.as_deref(), Some(launch_id))
            .await
            .expect("export takes the acquisition-bound Vault carry hold");
        assert!(guard.still_unlocked());

        crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
        match previous_home {
            Some(v) => std::env::set_var("CHARIOX_HOME", v),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn watcher_picks_up_rotated_enrollment_credential_before_boot_without_separate_inventory_request(
    ) {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "http://127.0.0.1:1".into(),
            account_id: "acct-1".into(),
            kernel_credential: Some("initial-grant-cred".into()),
            ..Default::default()
        });
        let app = crate::DaemonApp::bootstrap(config).expect("bootstrap test app");
        let projection = app.config_projection_store();
        let runtime = runtime_state_from_app(app);
        let started = Arc::new(AtomicUsize::new(0));
        let started_for_driver = Arc::clone(&started);
        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, _context| {
                started_for_driver.fetch_add(1, Ordering::SeqCst);
                let plan = ticket.context_plan.package_binding();
                Ok(ManagedContextOutboundOperationStatus {
                    context_id: plan.context_id,
                    plan_digest: plan.plan_digest,
                    phase: ManagedContextOutboundOperationPhase::Completed,
                    accepted_bytes: 1,
                    package_size_bytes: 1,
                    receipt: None,
                    failure_code: None,
                    failure_message: None,
                    retryable: false,
                    updated_at_ms: 1,
                })
            }),
            status: Arc::new(|context_id| {
                Ok(ManagedContextOutboundOperationStatus {
                    context_id: context_id.into(),
                    plan_digest: format!("sha256:{}", "a".repeat(64)),
                    phase: ManagedContextOutboundOperationPhase::Completed,
                    accepted_bytes: 1,
                    package_size_bytes: 1,
                    receipt: None,
                    failure_code: None,
                    failure_message: None,
                    retryable: false,
                    updated_at_ms: 1,
                })
            }),
            report_stopped: noop_report_stopped(),
        };

        let seen_state_creds = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_ticket_creds = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let poll_count = Arc::new(AtomicUsize::new(0));
        let state_creds_ref = Arc::clone(&seen_state_creds);
        let ticket_creds_ref = Arc::clone(&seen_ticket_creds);
        let poll_ref = Arc::clone(&poll_count);
        let projection_for_rotate = projection.clone();
        let runtime_for_state = runtime.clone();
        let runtime_for_ticket = runtime.clone();

        watch_acquired_machine_install(
            &runtime,
            &driver,
            "env-rotated",
            "provisioning",
            Duration::from_millis(5),
            Duration::from_millis(5),
            move |_allocation| {
                let (_, _, cred) =
                    runtime_for_state
                        .current_cloud_enrollment()
                        .unwrap_or_else(|| {
                            (
                                "http://127.0.0.1:1".into(),
                                "acct-1".into(),
                                "initial-grant-cred".into(),
                            )
                        });
                let state_creds_ref = Arc::clone(&state_creds_ref);
                let poll_ref = Arc::clone(&poll_ref);
                let projection_for_rotate = projection_for_rotate.clone();
                async move {
                    state_creds_ref.lock().unwrap().push(cred.clone());
                    let n = poll_ref.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        // Rotate the source kernel's enrollment credential before the new machine reaches awaiting_context.
                        let mut updated = projection_for_rotate.snapshot();
                        updated.cloud_relay.as_mut().unwrap().kernel_credential =
                            Some("rotated-grant-cred".into());
                        projection_for_rotate.update(updated);
                        return Ok(Some(("provisioning".into(), Some("user_machine".into()))));
                    }
                    if cred != "rotated-grant-cred" {
                        return Err(DaemonError::LocalTransport {
                            operation: "control_plane",
                            message: "authorization_denied: revoked credential".into(),
                        });
                    }
                    Ok(Some((AWAITING_CONTEXT.into(), Some("user_machine".into()))))
                }
            },
            move |_allocation| {
                let (_, _, cred) = runtime_for_ticket
                    .current_cloud_enrollment()
                    .unwrap_or_else(|| {
                        (
                            "http://127.0.0.1:1".into(),
                            "acct-1".into(),
                            "initial-grant-cred".into(),
                        )
                    });
                let ticket_creds_ref = Arc::clone(&ticket_creds_ref);
                async move {
                    ticket_creds_ref.lock().unwrap().push(cred.clone());
                    if cred != "rotated-grant-cred" {
                        return Err(DaemonError::LocalTransport {
                            operation: "control_plane",
                            message: "authorization_denied: revoked credential".into(),
                        });
                    }
                    Ok(dummy_ticket("ctx-rotated"))
                }
            },
        )
        .await;

        assert_eq!(
            *seen_state_creds.lock().unwrap(),
            vec!["initial-grant-cred", "rotated-grant-cred"],
            "watcher refreshes the source credential from live config after rotation"
        );
        assert_eq!(
            *seen_ticket_creds.lock().unwrap(),
            vec!["rotated-grant-cred"],
            "ticket fetch uses the rotated credential automatically without any separate inventory request"
        );
        assert_eq!(started.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn watcher_resumes_retained_transfer_when_cloud_is_already_ready_after_lost_target_reply()
    {
        let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("bootstrap test app");
        let runtime = runtime_state_from_app(app);
        let start_calls = Arc::new(AtomicUsize::new(0));
        let ticket_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_driver = Arc::clone(&start_calls);
        let ticket_calls_read = Arc::clone(&ticket_calls);

        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, _context| {
                let n = start_calls_driver.fetch_add(1, Ordering::SeqCst);
                let plan = ticket.context_plan.package_binding();
                if n == 0 {
                    // Simulate: target committed & marked Cloud READY, but relay reply back to source was lost.
                    Ok(ManagedContextOutboundOperationStatus {
                        context_id: plan.context_id,
                        plan_digest: plan.plan_digest,
                        phase: ManagedContextOutboundOperationPhase::Failed,
                        accepted_bytes: 1,
                        package_size_bytes: 1,
                        receipt: None,
                        failure_code: Some("relay_reply_lost".into()),
                        failure_message: Some("relay reply lost after target completion".into()),
                        retryable: true,
                        updated_at_ms: 1,
                    })
                } else {
                    // Resumed attempt via authoritative source-ticket path lands source-side completion.
                    Ok(ManagedContextOutboundOperationStatus {
                        context_id: plan.context_id,
                        plan_digest: plan.plan_digest,
                        phase: ManagedContextOutboundOperationPhase::Completed,
                        accepted_bytes: 1,
                        package_size_bytes: 1,
                        receipt: None,
                        failure_code: None,
                        failure_message: None,
                        retryable: false,
                        updated_at_ms: 2,
                    })
                }
            }),
            status: Arc::new(|context_id| {
                Ok(ManagedContextOutboundOperationStatus {
                    context_id: context_id.into(),
                    plan_digest: format!("sha256:{}", "a".repeat(64)),
                    phase: ManagedContextOutboundOperationPhase::Completed,
                    accepted_bytes: 1,
                    package_size_bytes: 1,
                    receipt: None,
                    failure_code: None,
                    failure_message: None,
                    retryable: false,
                    updated_at_ms: 2,
                })
            }),
            report_stopped: noop_report_stopped(),
        };

        watch_acquired_machine_install(
            &runtime,
            &driver,
            "env-ready-recover",
            AWAITING_CONTEXT,
            Duration::from_millis(5),
            Duration::from_millis(5),
            |_allocation| async {
                // On retry poll, Cloud already transitioned the machine to READY.
                Ok(Some((READY_STATE.into(), Some("user_machine".into()))))
            },
            move |_allocation| {
                let ticket_calls_read = Arc::clone(&ticket_calls_read);
                async move {
                    let n = ticket_calls_read.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        Ok(dummy_ticket("ctx-ready-recover"))
                    } else {
                        Err(DaemonError::LocalTransport {
                            operation: "control_plane",
                            message: "control-plane context_transfer only prepares tickets in awaiting_context".into(),
                        })
                    }
                }
            },
        )
        .await;

        assert_eq!(
            ticket_calls.load(Ordering::SeqCst),
            1,
            "recovery in READY must use the retained ticket without calling awaiting_context-only control-plane context_transfer again"
        );
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            2,
            "watcher must resume the known outbound operation in READY so source-side completion and machine approval land"
        );
        assert!(
            runtime
                .pending_agent_install_ticket("env-ready-recover")
                .is_none(),
            "retained ticket is cleared after source-side completion"
        );
    }

    #[tokio::test]
    async fn persisted_install_context_survives_restart_and_unrecorded_install_never_takes_unrelated_hold(
    ) {
        let root = std::env::temp_dir().join(format!(
            "chariox-agent-install-binding-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let vault_path = root.join("vault.json");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::Always;
        config.user_config.credential_vault.path = vault_path.display().to_string();

        crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "binding-pass")
            .expect("create vault");
        crate::secret::lock_chariox_encrypted_vault(&vault_path).unwrap();

        let app = crate::DaemonApp::bootstrap(config.clone()).expect("bootstrap app");
        let runtime = runtime_state_from_app(app);

        // 1. Persist acquiring context for env-persisted, then clear in-memory cache to simulate a
        // source kernel restart. Reload must recover the exact Room + launch_id from durable state.
        runtime.record_agent_install_context(
            "env-persisted",
            AgentInstallContext {
                session_id: Some("room-owner-a".into()),
                launch_id: Some("agent-acquire:req-persisted".into()),
            },
        );
        runtime.agent_install_contexts().forget("env-persisted");
        let recovered = explicit_install_context(&runtime, "env-persisted");
        assert_eq!(recovered.session_id.as_deref(), Some("room-owner-a"));
        assert_eq!(
            recovered.launch_id.as_deref(),
            Some("agent-acquire:req-persisted")
        );

        // 2. An unrecorded allocation (no persisted context) synthesizes an explicit launch_id so
        // `vault_for_login_export` cannot steal an unrelated launch's Vault carry hold.
        let unrecorded = explicit_install_context(&runtime, "env-unrecorded");
        assert_eq!(unrecorded.session_id, None);
        assert_eq!(
            unrecorded.launch_id.as_deref(),
            Some("agent-install-unrecorded:env-unrecorded")
        );

        // Hold an unrelated launch's single-use Vault unlock in memory.
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "binding-pass",
            crate::secret::VaultUnlockLease::SingleUse,
        )
        .unwrap();
        let unrelated_guard = crate::runtime::state::VaultUnlockGuard::for_existing_unlock(
            vault_path.clone(),
            "unrelated-agent",
        )
        .unwrap()
        .expect("guard");
        let unrelated_cmd = crate::runtime::command::KernelCommand::from_local_request(
            "unrelated",
            None,
            None,
            &crate::local::LocalDaemonRequest::GetCredentialVaultStatus(
                crate::local::GetCredentialVaultStatusRequest,
            ),
        );
        runtime.hold_vault_for_login_export(
            unrelated_guard,
            &unrelated_cmd,
            Some("unrelated-launch-id"),
        );
        // Lock the vault file in memory so only the unrelated carry hold's entry exists, or verify
        // that requesting export for `env-unrecorded` does NOT consume `unrelated-launch-id`'s hold.
        crate::secret::lock_chariox_encrypted_vault(&vault_path).unwrap();
        let err = runtime
            .vault_for_login_export(
                unrecorded.session_id.as_deref(),
                unrecorded.launch_id.as_deref(),
            )
            .await
            .expect_err("unrecorded automatic install must not fall back to an unrelated launch's Vault hold");
        assert!(
            matches!(err, DaemonError::VaultUnlock { .. }),
            "expected locked Vault refusal, got {err:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn interleaved_discovery_and_ticket_publication_preserves_ticket_for_ready_recovery() {
        let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("bootstrap app");
        let runtime = runtime_state_from_app(app);
        runtime.record_agent_acquire_posting(
            "req-interleave",
            Some("room-owner-a"),
            "agent-acquire:req-interleave",
            Some("small"),
            Some("south"),
        );

        let start_calls = Arc::new(AtomicUsize::new(0));
        let ticket_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_driver = Arc::clone(&start_calls);
        let ticket_calls_read = Arc::clone(&ticket_calls);
        let runtime_discovery = runtime.clone();

        // Spawn a concurrent thread invoking `recover_agent_install_context` continuously while
        // the watcher fetches and persists its ticket and transitions to READY recovery.
        let stop_discovery = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_discovery);
        let discovery_runtime = runtime.clone();
        let discovery_task = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                discovery_runtime.recover_agent_install_context(
                    "env-interleave",
                    Some("req-interleave"),
                    None,
                );
                std::thread::yield_now();
            }
        });

        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, _context| {
                let n = start_calls_driver.fetch_add(1, Ordering::SeqCst);
                let plan = ticket.context_plan.package_binding();
                if n == 0 {
                    // Interleave both warm-cache and cold-cache discovery reads right after ticket
                    // publication and before the completion reply is lost.
                    runtime_discovery.recover_agent_install_context(
                        "env-interleave",
                        Some("req-interleave"),
                        None,
                    );
                    runtime_discovery
                        .agent_install_contexts()
                        .forget("env-interleave");
                    runtime_discovery.recover_agent_install_context(
                        "env-interleave",
                        Some("req-interleave"),
                        None,
                    );
                    assert!(
                        runtime_discovery
                            .pending_agent_install_ticket("env-interleave")
                            .is_some(),
                        "interleaved discovery must never overwrite the watcher's published ticket"
                    );
                    Err(DaemonError::LocalTransport {
                        operation: "managed_context.export",
                        message: "lost completion reply after target reached ready".into(),
                    })
                } else {
                    Ok(ManagedContextOutboundOperationStatus {
                        context_id: plan.context_id,
                        plan_digest: plan.plan_digest,
                        phase: ManagedContextOutboundOperationPhase::Completed,
                        accepted_bytes: 1,
                        package_size_bytes: 1,
                        receipt: None,
                        failure_code: None,
                        failure_message: None,
                        retryable: false,
                        updated_at_ms: 2,
                    })
                }
            }),
            status: Arc::new(|context_id| {
                Ok(ManagedContextOutboundOperationStatus {
                    context_id: context_id.into(),
                    plan_digest: format!("sha256:{}", "a".repeat(64)),
                    phase: ManagedContextOutboundOperationPhase::Completed,
                    accepted_bytes: 1,
                    package_size_bytes: 1,
                    receipt: None,
                    failure_code: None,
                    failure_message: None,
                    retryable: false,
                    updated_at_ms: 2,
                })
            }),
            report_stopped: noop_report_stopped(),
        };

        watch_acquired_machine_install(
            &runtime,
            &driver,
            "env-interleave",
            AWAITING_CONTEXT,
            Duration::from_millis(5),
            Duration::from_millis(5),
            |_allocation| async {
                // Cloud already transitioned to READY before the retry poll.
                Ok(Some((READY_STATE.into(), Some("user_machine".into()))))
            },
            move |_allocation| {
                let ticket_calls_read = Arc::clone(&ticket_calls_read);
                async move {
                    let n = ticket_calls_read.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        Ok(dummy_ticket("ctx-interleave"))
                    } else {
                        Err(DaemonError::LocalTransport {
                            operation: "control_plane",
                            message: "context_transfer unavailable in ready".into(),
                        })
                    }
                }
            },
        )
        .await;

        stop_discovery.store(true, Ordering::Relaxed);
        discovery_task.join().expect("discovery thread");

        assert_eq!(
            ticket_calls.load(Ordering::SeqCst),
            1,
            "READY recovery must reuse the retained ticket preserved across discovery reads"
        );
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            2,
            "watcher must complete source-side recovery in READY even when discovery raced ticket publication"
        );
        assert!(
            runtime
                .pending_agent_install_ticket("env-interleave")
                .is_none(),
            "retained ticket is cleared after source-side completion"
        );
    }

    #[tokio::test]
    async fn production_watcher_uses_rotated_enrollment_credential_over_http_without_extra_inventory_read(
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local control-plane fixture server");
        let api_url = format!("http://{}", listener.local_addr().unwrap());

        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: api_url.clone(),
            account_id: "acct-1".into(),
            kernel_credential: Some("initial-grant-cred".into()),
            ..Default::default()
        });
        let app = crate::DaemonApp::bootstrap(config).expect("bootstrap test app");
        let projection = app.config_projection_store();
        let runtime = runtime_state_from_app(app);

        let started = Arc::new(AtomicUsize::new(0));
        let started_for_driver = Arc::clone(&started);
        runtime.set_agent_install_driver(AgentInstallDriver {
            start: Arc::new(move |ticket, _context| {
                started_for_driver.fetch_add(1, Ordering::SeqCst);
                let plan = ticket.context_plan.package_binding();
                Ok(ManagedContextOutboundOperationStatus {
                    context_id: plan.context_id,
                    plan_digest: plan.plan_digest,
                    phase: ManagedContextOutboundOperationPhase::Completed,
                    accepted_bytes: 1,
                    package_size_bytes: 1,
                    receipt: None,
                    failure_code: None,
                    failure_message: None,
                    retryable: false,
                    updated_at_ms: 1,
                })
            }),
            status: Arc::new(|context_id| {
                Ok(ManagedContextOutboundOperationStatus {
                    context_id: context_id.into(),
                    plan_digest: format!("sha256:{}", "a".repeat(64)),
                    phase: ManagedContextOutboundOperationPhase::Completed,
                    accepted_bytes: 1,
                    package_size_bytes: 1,
                    receipt: None,
                    failure_code: None,
                    failure_message: None,
                    retryable: false,
                    updated_at_ms: 1,
                })
            }),
            report_stopped: noop_report_stopped(),
        });

        let seen_get_creds = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_ticket_creds = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let get_creds_srv = Arc::clone(&seen_get_creds);
        let ticket_creds_srv = Arc::clone(&seen_ticket_creds);
        let projection_srv = projection.clone();

        let server_task = tokio::spawn(async move {
            let mut get_calls = 0usize;
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut content_len = None;
                let mut header_end = None;
                loop {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&raw[..pos]);
                            for line in headers.lines() {
                                if let Some(val) = line
                                    .split_once(':')
                                    .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                    .map(|(_, v)| v.trim())
                                {
                                    content_len = val.parse::<usize>().ok();
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len.unwrap_or(0) {
                            break;
                        }
                    }
                }
                let body_bytes = &raw[header_end.unwrap_or(raw.len())..];
                let payload: serde_json::Value =
                    serde_json::from_slice(body_bytes).unwrap_or(serde_json::Value::Null);
                let cred = payload["kernelCredential"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let action = payload["request"]["action"].as_str().unwrap_or_default();
                let (status_line, resp_body) = match action {
                    "get" => {
                        get_creds_srv.lock().unwrap().push(cred.clone());
                        let current_call = get_calls;
                        get_calls += 1;
                        if current_call == 0 {
                            let mut updated = projection_srv.snapshot();
                            updated.cloud_relay.as_mut().unwrap().kernel_credential =
                                Some("rotated-grant-cred".into());
                            projection_srv.update(updated);
                            (
                                "200 OK",
                                serde_json::json!({
                                    "kind": "machine",
                                    "request_id": "req-http-rot",
                                    "allocation_ref": "env-http-rot",
                                    "state": "provisioning",
                                    "revision": 1,
                                    "available_actions": [],
                                    "access_state": "pending",
                                    "access_reason": null,
                                    "kernel_target": null
                                })
                                .to_string(),
                            )
                        } else if cred != "rotated-grant-cred" {
                            (
                                "403 Forbidden",
                                serde_json::json!({
                                    "error": {
                                        "code": "authorization_denied",
                                        "message": "revoked credential"
                                    }
                                })
                                .to_string(),
                            )
                        } else {
                            (
                                "200 OK",
                                serde_json::json!({
                                    "kind": "machine",
                                    "request_id": "req-http-rot",
                                    "allocation_ref": "env-http-rot",
                                    "state": AWAITING_CONTEXT,
                                    "revision": 1,
                                    "available_actions": [],
                                    "access_state": "pending",
                                    "access_reason": null,
                                    "kernel_target": null
                                })
                                .to_string(),
                            )
                        }
                    }
                    "context_transfer" => {
                        ticket_creds_srv.lock().unwrap().push(cred.clone());
                        if cred != "rotated-grant-cred" {
                            (
                                "403 Forbidden",
                                serde_json::json!({
                                    "error": {
                                        "code": "authorization_denied",
                                        "message": "revoked credential"
                                    }
                                })
                                .to_string(),
                            )
                        } else {
                            (
                                "200 OK",
                                serde_json::to_string(&ControlPlaneResponse::ContextTransfer {
                                    ticket: Box::new(dummy_ticket("ctx-http-rot")),
                                })
                                .unwrap(),
                            )
                        }
                    }
                    other => panic!("unexpected /control-plane action: {other}"),
                };
                let http = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = socket.write_all(http.as_bytes()).await;
            }
        });

        runtime.spawn_acquired_machine_install_watcher_with_intervals(
            "env-http-rot".into(),
            "provisioning".into(),
            api_url,
            "acct-1".into(),
            "initial-grant-cred".into(),
            Duration::from_millis(15),
            Duration::from_millis(15),
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while started.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "production watcher did not fetch ticket and start transfer after credential rotation"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        server_task.abort();

        assert_eq!(
            *seen_get_creds.lock().unwrap(),
            vec!["initial-grant-cred", "rotated-grant-cred"],
            "production watcher refreshes live enrollment credential across HTTP polls"
        );
        assert_eq!(
            *seen_ticket_creds.lock().unwrap(),
            vec!["rotated-grant-cred"],
            "production watcher sends rotated credential to /control-plane context_transfer automatically"
        );
    }

    /// A login the export can read, so an install only fails for the target it cannot reach.
    fn stand_in_codex_login(app: &crate::DaemonApp) -> String {
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let profiles = app.provider_account_profile_registry();
        let profile = profiles
            .create_managed(owner, "codex", "Stand-in")
            .expect("create stand-in login");
        let environment = profiles
            .resolve_environment(owner, "codex", &profile.profile_id)
            .expect("resolve stand-in login");
        let home = std::path::Path::new(&environment["CODEX_HOME"]);
        std::fs::create_dir_all(home).expect("create stand-in home");
        std::fs::write(home.join("auth.json"), r#"{"token":"stand-in"}"#)
            .expect("write stand-in login");
        profile.profile_id
    }

    #[tokio::test]
    async fn transient_retryable_install_failure_followed_by_success_never_reports_stopped() {
        use crate::runtime::terminal_pairings::public_key_thumbprint;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let temp = crate::test_support::TestTempDir::new("chariox-agent-install-defer-stopped");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local cloud fixture server");
        let api_url = format!("http://{}", listener.local_addr().unwrap());

        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(temp.path().join("state.db").display().to_string());
        config.user_config_path = temp.path().join("config.toml");
        config.user_config.history.operational.path =
            Some(temp.path().join("operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(temp.path().join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(temp.path().join("artifacts.db").display().to_string());
        config = config.with_session_history_root(temp.path().join("sessions"));
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: api_url.clone(),
            account_id: "acct-defer".into(),
            user_id: "owner-defer".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-defer-credential".into()),
            ..Default::default()
        });
        let app = crate::DaemonApp::bootstrap(config.clone()).expect("bootstrap test app");
        let login = stand_in_codex_login(&app);
        let target_private = crate::transport::relay_crypto::generate_private_key_base64();
        let target_public =
            crate::transport::relay_crypto::public_key_from_private_key_base64(&target_private)
                .expect("valid X25519 target public key");
        let plan = ManagedKernelContextPlan::provider_accounts_for_tests(
            "ctx-defer-stopped",
            &config.daemon_id,
            &public_key_thumbprint(&config.relay_public_key),
            &[("codex", &login)],
        );
        let ticket = ManagedContextTransferTicket {
            environment_id: "env-defer".to_string(),
            context_plan: plan,
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".to_string(),
                machine_id: "machine-dst".to_string(),
                kernel_id: "kernel-dst".to_string(),
                relay_public_key: target_public.clone(),
                key_thumbprint: public_key_thumbprint(&target_public),
            },
        };
        let ticket_for_server = ticket.clone();
        let ticket_requests = Arc::new(AtomicUsize::new(0));
        let ticket_requests_for_server = Arc::clone(&ticket_requests);
        let reported_reasons = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let reported_for_server = Arc::clone(&reported_reasons);

        let server_task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut content_len = None;
                let mut header_end = None;
                loop {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&raw[..pos]);
                            for line in headers.lines() {
                                if let Some(val) = line
                                    .split_once(':')
                                    .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                    .map(|(_, v)| v.trim())
                                {
                                    content_len = val.parse::<usize>().ok();
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len.unwrap_or(0) {
                            break;
                        }
                    }
                }
                let head = String::from_utf8_lossy(&raw[..header_end.unwrap_or(raw.len())]);
                let body_bytes = &raw[header_end.unwrap_or(raw.len())..];
                let (status_line, resp_body) =
                    if head.starts_with("POST /v1/kernels/context/ticket ") {
                        ticket_requests_for_server.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            serde_json::to_string(&ticket_for_server).expect("serialize ticket"),
                        )
                    } else if head.starts_with("POST /v1/kernels/context/report ") {
                        let payload: serde_json::Value =
                            serde_json::from_slice(body_bytes).unwrap_or(serde_json::Value::Null);
                        if let Some(reason) = payload["reason"].as_str() {
                            reported_for_server.lock().unwrap().push(reason.to_string());
                        }
                        ("200 OK", r#"{"recorded":true}"#.to_string())
                    } else {
                        ("404 Not Found", r#"{"error":"unexpected"}"#.to_string())
                    };
                let http = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = socket.write_all(http.as_bytes()).await;
            }
        });

        let router = Arc::new(
            crate::runtime::router::CommandRouter::with_interactive_capacity(
                Arc::new(tokio::sync::Mutex::new(app)),
                4,
            ),
        );
        let runtime = router.runtime_state();
        let start_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_driver = Arc::clone(&start_calls);
        let saw_retryable_failure = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_retryable_for_status = Arc::clone(&saw_retryable_failure);
        let router_for_start = Arc::clone(&router);
        let router_for_status = Arc::clone(&router);
        let router_for_report = Arc::clone(&router);

        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, context| {
                let attempt = start_calls_driver.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    // Real production start path: relay is not connected, so outbound fails with
                    // retryable `managed_context_target_stopped` (CopyBlock::Stopped).
                    let started = router_for_start
                        .start_agent_machine_install(ticket, context)
                        .expect("start_agent_machine_install must accept valid ticket");
                    Ok(started)
                } else {
                    let plan = ticket.context_plan.package_binding();
                    Ok(ManagedContextOutboundOperationStatus {
                        context_id: plan.context_id,
                        plan_digest: plan.plan_digest,
                        phase: ManagedContextOutboundOperationPhase::Completed,
                        accepted_bytes: 1,
                        package_size_bytes: 1,
                        receipt: None,
                        failure_code: None,
                        failure_message: None,
                        retryable: false,
                        updated_at_ms: 2,
                    })
                }
            }),
            status: Arc::new(move |context_id| {
                let status = router_for_status.agent_machine_install_status(context_id)?;
                if status.phase == ManagedContextOutboundOperationPhase::Failed && status.retryable
                {
                    saw_retryable_for_status.store(true, Ordering::SeqCst);
                }
                Ok(status)
            }),
            report_stopped: Arc::new(move |ticket| {
                let router = Arc::clone(&router_for_report);
                Box::pin(async move {
                    router.report_agent_machine_install_stopped(ticket).await;
                })
            }),
        };

        let ticket_for_watch = ticket.clone();
        watch_acquired_machine_install(
            &runtime,
            &driver,
            "env-defer",
            AWAITING_CONTEXT,
            Duration::from_millis(80),
            Duration::from_millis(15),
            |_allocation| async {
                Ok(Some((AWAITING_CONTEXT.into(), Some("user_machine".into()))))
            },
            move |_allocation| {
                let ticket_for_watch = ticket_for_watch.clone();
                async move { Ok(ticket_for_watch) }
            },
        )
        .await;

        tokio::time::sleep(Duration::from_millis(80)).await;
        server_task.abort();

        assert!(
            ticket_requests.load(Ordering::SeqCst) >= 1,
            "attempt 0 must authorize its transfer ticket through Cloud"
        );
        assert!(
            saw_retryable_failure.load(Ordering::SeqCst),
            "attempt 0 must observe a real retryable outbound failure before retry"
        );
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            2,
            "watcher must retry the transient failure and succeed on attempt 2"
        );
        assert!(
            reported_reasons.lock().unwrap().is_empty(),
            "transient retryable failure followed by retry success must never post reason `stopped` to Cloud, saw {:?}",
            *reported_reasons.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn exhausted_retryable_install_reports_stopped_once_after_retries_end() {
        use crate::runtime::terminal_pairings::public_key_thumbprint;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let temp = crate::test_support::TestTempDir::new("chariox-agent-install-exhaust-stopped");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local cloud fixture server");
        let api_url = format!("http://{}", listener.local_addr().unwrap());

        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(temp.path().join("state.db").display().to_string());
        config.user_config_path = temp.path().join("config.toml");
        config.user_config.history.operational.path =
            Some(temp.path().join("operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(temp.path().join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(temp.path().join("artifacts.db").display().to_string());
        config = config.with_session_history_root(temp.path().join("sessions"));
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: api_url.clone(),
            account_id: "acct-exhaust".into(),
            user_id: "owner-exhaust".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-exhaust-credential".into()),
            ..Default::default()
        });
        let app = crate::DaemonApp::bootstrap(config.clone()).expect("bootstrap test app");
        let login = stand_in_codex_login(&app);
        let target_private = crate::transport::relay_crypto::generate_private_key_base64();
        let target_public =
            crate::transport::relay_crypto::public_key_from_private_key_base64(&target_private)
                .expect("valid X25519 target public key");
        let plan = ManagedKernelContextPlan::provider_accounts_for_tests(
            "ctx-exhaust-stopped",
            &config.daemon_id,
            &public_key_thumbprint(&config.relay_public_key),
            &[("codex", &login)],
        );
        let ticket = ManagedContextTransferTicket {
            environment_id: "env-exhaust".to_string(),
            context_plan: plan,
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".to_string(),
                machine_id: "machine-dst".to_string(),
                kernel_id: "kernel-dst".to_string(),
                relay_public_key: target_public.clone(),
                key_thumbprint: public_key_thumbprint(&target_public),
            },
        };
        let ticket_for_server = ticket.clone();
        let reported_reasons = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let reported_for_server = Arc::clone(&reported_reasons);

        let server_task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut content_len = None;
                let mut header_end = None;
                loop {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&raw[..pos]);
                            for line in headers.lines() {
                                if let Some(val) = line
                                    .split_once(':')
                                    .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                    .map(|(_, v)| v.trim())
                                {
                                    content_len = val.parse::<usize>().ok();
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len.unwrap_or(0) {
                            break;
                        }
                    }
                }
                let head = String::from_utf8_lossy(&raw[..header_end.unwrap_or(raw.len())]);
                let body_bytes = &raw[header_end.unwrap_or(raw.len())..];
                let (status_line, resp_body) =
                    if head.starts_with("POST /v1/kernels/context/ticket ") {
                        (
                            "200 OK",
                            serde_json::to_string(&ticket_for_server).expect("serialize ticket"),
                        )
                    } else if head.starts_with("POST /v1/kernels/context/report ") {
                        let payload: serde_json::Value =
                            serde_json::from_slice(body_bytes).unwrap_or(serde_json::Value::Null);
                        if let Some(reason) = payload["reason"].as_str() {
                            reported_for_server.lock().unwrap().push(reason.to_string());
                        }
                        ("200 OK", r#"{"recorded":true}"#.to_string())
                    } else {
                        ("404 Not Found", r#"{"error":"unexpected"}"#.to_string())
                    };
                let http = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = socket.write_all(http.as_bytes()).await;
            }
        });

        let router = Arc::new(
            crate::runtime::router::CommandRouter::with_interactive_capacity(
                Arc::new(tokio::sync::Mutex::new(app)),
                4,
            ),
        );
        let runtime = router.runtime_state();
        let start_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_driver = Arc::clone(&start_calls);
        let reported_before_second_attempt = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let reported_snapshot_target = Arc::clone(&reported_before_second_attempt);
        let reported_for_check = Arc::clone(&reported_reasons);
        let router_for_start = Arc::clone(&router);
        let router_for_status = Arc::clone(&router);
        let router_for_report = Arc::clone(&router);

        let driver = AgentInstallDriver {
            start: Arc::new(move |ticket, context| {
                let attempt = start_calls_driver.fetch_add(1, Ordering::SeqCst);
                if attempt == 1 {
                    *reported_snapshot_target.lock().unwrap() =
                        reported_for_check.lock().unwrap().clone();
                }
                router_for_start.start_agent_machine_install(ticket, context)
            }),
            status: Arc::new(move |context_id| {
                router_for_status.agent_machine_install_status(context_id)
            }),
            report_stopped: Arc::new(move |ticket| {
                let router = Arc::clone(&router_for_report);
                Box::pin(async move {
                    router.report_agent_machine_install_stopped(ticket).await;
                })
            }),
        };

        let ticket_for_watch = ticket.clone();
        watch_acquired_machine_install_with_max_polls(
            &runtime,
            &driver,
            "env-exhaust",
            AWAITING_CONTEXT,
            Duration::from_millis(80),
            Duration::from_millis(15),
            2,
            |_allocation| async {
                Ok(Some((AWAITING_CONTEXT.into(), Some("user_machine".into()))))
            },
            move |_allocation| {
                let ticket_for_watch = ticket_for_watch.clone();
                async move { Ok(ticket_for_watch) }
            },
        )
        .await;

        server_task.abort();

        assert_eq!(start_calls.load(Ordering::SeqCst), 2);
        assert!(
            reported_before_second_attempt.lock().unwrap().is_empty(),
            "no `stopped` report may be posted while retries remain, saw {:?}",
            *reported_before_second_attempt.lock().unwrap()
        );
        assert_eq!(
            *reported_reasons.lock().unwrap(),
            vec!["stopped"],
            "exhausted retries must report `stopped` once to Cloud"
        );
    }
}
