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
pub use chariox_kernel_base::boundary_constants::AGENT_MACHINE_INSTALL_CAPABILITY;

pub const AWAITING_CONTEXT: &str = "awaiting_context";
pub const READY_STATE: &str = "ready";
pub const WATCH_POLL_INTERVAL: Duration = Duration::from_secs(3);
pub const TRANSFER_POLL_INTERVAL: Duration = Duration::from_millis(500);
pub const WATCH_MAX_POLLS: usize = 200;
pub const TRANSFER_MAX_POLLS: usize = 600;

/// Acquiring Room and launch identity bound to one acquired managed machine so its login export
/// uses the exact Vault carry hold established at preflight.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentInstallContext {
    pub session_id: Option<String>,
    pub launch_id: Option<String>,
}

/// Persisted binding for one acquired managed machine: its acquiring Room/launch identity plus
/// any fetched transfer ticket kept until source-side completion lands (including recovery in `READY`).
#[derive(Debug, Clone, Default)]
pub struct AgentInstallBinding {
    pub context: AgentInstallContext,
    pub pending_ticket: Option<ManagedContextTransferTicket>,
}

/// Starts the transfer a ticket names and reads its asynchronous status, handed over at spawn by
/// the router which owns the relay state and transfer store.
#[allow(clippy::type_complexity)]
#[derive(Clone)]
pub struct AgentInstallDriver {
    pub start: Arc<
        dyn Fn(
                ManagedContextTransferTicket,
                AgentInstallContext,
            ) -> Result<ManagedContextOutboundOperationStatus, DaemonError>
            + Send
            + Sync,
    >,
    pub status: Arc<
        dyn Fn(&str) -> Result<ManagedContextOutboundOperationStatus, DaemonError> + Send + Sync,
    >,
    pub report_stopped: Arc<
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
pub struct AgentInstallContexts {
    pub bindings: Mutex<BTreeMap<String, AgentInstallBinding>>,
    pub acquire_attempts: Mutex<()>,
}

impl AgentInstallContexts {
    pub fn with_bindings_lock<T>(
        &self,
        f: impl FnOnce(&mut BTreeMap<String, AgentInstallBinding>) -> T,
    ) -> T {
        let mut guard = self
            .bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }

    pub fn with_acquire_attempts_lock<T>(&self, f: impl FnOnce() -> T) -> T {
        let _guard = self
            .acquire_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn forget(&self, allocation_ref: &str) {
        self.with_bindings_lock(|map| {
            map.remove(allocation_ref);
        });
    }
}

/// The allocations this process already asked about while they wait.
#[derive(Default)]
pub struct InstallAttempts(pub Mutex<BTreeSet<String>>);

impl InstallAttempts {
    /// The allocations in `awaiting_context` not yet tried, now marked tried. A machine that left
    /// the state is forgotten, so a machine restarted into it is tried again.
    #[cfg(any(test, feature = "test-support"))]
    pub fn due(&self, machines: &[ControlPlaneMachineRow]) -> Vec<String> {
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
    pub fn claim_one(&self, allocation_ref: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(allocation_ref.to_string())
    }

    /// A try that failed for a retryable reason, or left `awaiting_context`: allow another try.
    pub fn forget(&self, allocation_ref: &str) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(allocation_ref);
    }
}

/// Active per-allocation watcher deduplication so repeated retries of `machines.acquire`, `get`,
/// or `list` never pile up concurrent watchers for the same allocation.
#[derive(Default)]
pub struct InstallWatchers(pub Mutex<BTreeSet<String>>);

impl InstallWatchers {
    pub fn claim(&self, allocation_ref: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(allocation_ref.to_string())
    }

    pub fn release(&self, allocation_ref: &str) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(allocation_ref);
    }
}

pub struct WatcherGuard {
    pub state: KernelRuntimeState,
    pub allocation_ref: String,
}

impl Drop for WatcherGuard {
    fn drop(&mut self) {
        self.state
            .agent_install_watchers()
            .release(&self.allocation_ref);
    }
}

#[derive(Debug)]
pub enum InstallAttemptOutcome {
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
pub fn refusal_is_final(error: &DaemonError) -> bool {
    error.to_string().contains("not found")
}

/// States before a newly acquired managed machine finishes receiving its owner's logins.
pub fn is_pre_ready_install_state(state: &str) -> bool {
    matches!(
        state,
        "requested" | "provisioning" | "bootstrapping" | AWAITING_CONTEXT
    )
}

impl KernelRuntimeState {
    /// Called with every list read of the owner's machines: ensures one watcher follows each
    /// waiting allocation through completion or terminal refusal.
    pub fn watch_awaiting_machines(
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
    pub fn spawn_acquired_machine_install_watcher(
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
    pub fn spawn_acquired_machine_install_watcher_with_intervals(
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
pub async fn watch_acquired_machine_install<FState, StateFut, FTicket, TicketFut>(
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
pub async fn watch_acquired_machine_install_with_max_polls<FState, StateFut, FTicket, TicketFut>(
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
pub fn explicit_install_context(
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

pub async fn run_install_attempt<FTicket, TicketFut>(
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

pub async fn fetch_machine_state(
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

pub async fn fetch_ticket(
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
