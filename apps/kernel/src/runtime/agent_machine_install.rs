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
pub(crate) const AGENT_MACHINE_INSTALL_CAPABILITY: &str = "agent_machine_install_v1";

const AWAITING_CONTEXT: &str = "awaiting_context";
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

/// Starts the transfer a ticket names and reads its asynchronous status, handed over at spawn by
/// the router which owns the relay state and transfer store.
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
}

/// Per-allocation acquiring context (Room session + preflight launch id).
#[derive(Default)]
pub(crate) struct AgentInstallContexts(Mutex<BTreeMap<String, AgentInstallContext>>);

impl AgentInstallContexts {
    pub(crate) fn record(&self, allocation_ref: &str, context: AgentInstallContext) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(allocation_ref.to_string(), context);
    }

    pub(crate) fn get(&self, allocation_ref: &str) -> AgentInstallContext {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(allocation_ref)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn forget(&self, allocation_ref: &str) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(allocation_ref);
    }
}

/// The allocations this process already asked about while they wait.
#[derive(Default)]
pub(crate) struct InstallAttempts(Mutex<BTreeSet<String>>);

impl InstallAttempts {
    /// The allocations in `awaiting_context` not yet tried, now marked tried. A machine that left
    /// the state is forgotten, so a machine restarted into it is tried again.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallAttemptOutcome {
    /// Transfer finished cleanly or reached a terminal refusal (stop watching).
    Done,
    /// Transient ticket, start, or outbound-transfer failure (claim cleared; retry on next poll).
    Retry,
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
        api_url: &str,
        account_id: &str,
        credential: &str,
    ) {
        for row in machines {
            if row.state == AWAITING_CONTEXT {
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
    /// terminal refusal (or the machine leaves pre-ready states). Retries transient ticket fetch
    /// failures and retryable asynchronous outbound failures automatically without a second client
    /// request.
    pub(crate) fn spawn_acquired_machine_install_watcher(
        &self,
        allocation_ref: String,
        initial_state: String,
        api_url: String,
        account_id: String,
        credential: String,
    ) {
        let Some(driver) = self.agent_install_driver() else {
            return;
        };
        if !is_pre_ready_install_state(&initial_state) {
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
                WATCH_POLL_INTERVAL,
                TRANSFER_POLL_INTERVAL,
                |allocation| {
                    let api_url = api_url.clone();
                    let account_id = account_id.clone();
                    let credential = credential.clone();
                    let allocation = allocation.to_string();
                    async move { fetch_machine_state(&api_url, &account_id, &credential, &allocation).await }
                },
                |allocation| {
                    let api_url = api_url.clone();
                    let account_id = account_id.clone();
                    let credential = credential.clone();
                    let allocation = allocation.to_string();
                    async move { fetch_ticket(&api_url, &account_id, &credential, &allocation).await }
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
    mut read_machine_state: FState,
    mut read_ticket: FTicket,
) where
    FState: FnMut(&str) -> StateFut,
    StateFut: std::future::Future<Output = Result<Option<(String, Option<String>)>, DaemonError>>,
    FTicket: FnMut(&str) -> TicketFut,
    TicketFut: std::future::Future<Output = Result<ManagedContextTransferTicket, DaemonError>>,
{
    let mut current_state = initial_state.to_string();
    for attempt in 0..WATCH_MAX_POLLS {
        if attempt > 0 {
            tokio::time::sleep(watch_interval).await;
            match read_machine_state(allocation_ref).await {
                Ok(Some((machine_state, purpose))) => {
                    if purpose.as_deref() == Some("offload_job") {
                        state.agent_install_contexts().forget(allocation_ref);
                        return;
                    }
                    current_state = machine_state;
                }
                Ok(None) => return,
                Err(error) if refusal_is_final(&error) => return,
                Err(_) => continue,
            }
        }
        if current_state == AWAITING_CONTEXT {
            if !state.agent_install_attempts().claim_one(allocation_ref) {
                return;
            }
            match run_install_attempt(
                state,
                driver,
                allocation_ref,
                transfer_poll_interval,
                &mut read_ticket,
            )
            .await
            {
                InstallAttemptOutcome::Done => return,
                InstallAttemptOutcome::Retry => continue,
            }
        }
        if !is_pre_ready_install_state(&current_state) {
            state.agent_install_attempts().forget(allocation_ref);
            state.agent_install_contexts().forget(allocation_ref);
            return;
        }
    }
}

async fn run_install_attempt<FTicket, TicketFut>(
    state: &KernelRuntimeState,
    driver: &AgentInstallDriver,
    allocation_ref: &str,
    transfer_poll_interval: Duration,
    read_ticket: &mut FTicket,
) -> InstallAttemptOutcome
where
    FTicket: FnMut(&str) -> TicketFut,
    TicketFut: std::future::Future<Output = Result<ManagedContextTransferTicket, DaemonError>>,
{
    let ticket = match read_ticket(allocation_ref).await {
        Ok(ticket) => ticket,
        Err(error) if refusal_is_final(&error) => {
            state.agent_install_contexts().forget(allocation_ref);
            return InstallAttemptOutcome::Done;
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "cloud.agent_machine_install",
                "could not read the transfer ticket; retrying automatically",
                serde_json::json!({ "allocation_ref": allocation_ref, "error": error.to_string() }),
            );
            state.agent_install_attempts().forget(allocation_ref);
            return InstallAttemptOutcome::Retry;
        }
    };
    let context = state.agent_install_contexts().get(allocation_ref);
    let initial_status = match (driver.start)(ticket, context) {
        Ok(status) => status,
        Err(error) => {
            crate::logging::warn_with_fields(
                "cloud.agent_machine_install",
                "could not start the transfer of the owner's logins; retrying automatically",
                serde_json::json!({ "allocation_ref": allocation_ref, "error": error.to_string() }),
            );
            state.agent_install_attempts().forget(allocation_ref);
            return InstallAttemptOutcome::Retry;
        }
    };
    let mut status = initial_status;
    for _ in 0..TRANSFER_MAX_POLLS {
        match status.phase {
            ManagedContextOutboundOperationPhase::Completed => {
                state.agent_install_attempts().forget(allocation_ref);
                state.agent_install_contexts().forget(allocation_ref);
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
                    return InstallAttemptOutcome::Retry;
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
                state.agent_install_contexts().forget(allocation_ref);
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
                        return InstallAttemptOutcome::Retry;
                    }
                }
            }
        }
    }
    state.agent_install_attempts().forget(allocation_ref);
    InstallAttemptOutcome::Retry
}

async fn fetch_machine_state(
    api_url: &str,
    account_id: &str,
    credential: &str,
    allocation_ref: &str,
) -> Result<Option<(String, Option<String>)>, DaemonError> {
    let fetched = crate::runtime::cloud_api_client::post_cloud_json::<ControlPlaneResponse>(
        api_url.to_string(),
        "/control-plane",
        serde_json::json!({
            "accountId": account_id,
            "kernelCredential": credential,
            "request": ControlPlaneRequest::Get { allocation_ref: allocation_ref.to_string() },
        }),
    )
    .await?;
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
    let response = crate::runtime::cloud_api_client::post_cloud_json::<ControlPlaneResponse>(
        api_url.to_string(),
        "/control-plane",
        serde_json::json!({
            "accountId": account_id,
            "kernelCredential": credential,
            "request": ControlPlaneRequest::ContextTransfer { allocation_ref: allocation_ref.to_string() },
        }),
    )
    .await?;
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
    async fn watcher_retries_transient_ticket_error_when_initial_state_is_awaiting_context_without_second_client_request()
    {
        let state = test_runtime_state();
        state.agent_install_contexts().record(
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
            }),
        );
        // Without a Room session, a closed Vault is refused BEFORE paying for the machine.
        let err = crate::runtime::provider_account_portability::execute_authorized_preflight(
            &runtime,
            &config,
            &profiles,
            &command,
            &crate::local::PreflightProviderAccountPortabilityRequest {
                provider_accounts: crate::local::ProviderAccountTransferSelection::All,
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
                provider_accounts: crate::local::ProviderAccountTransferSelection::All,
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
}
