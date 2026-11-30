//! Row 582: a managed machine this kernel acquired waits for its owner's logins (`awaiting_context`).
//! The kernel asks the connected service for the transfer ticket (`context_transfer`) and starts its
//! own transfer. Offload machines (`offload_job`) never use this path.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::error::DaemonError;
use crate::local::{ControlPlaneMachineRow, ControlPlaneRequest, ControlPlaneResponse};
use crate::managed_context::outbound_service::ManagedContextTransferTicket;
use crate::runtime::state::KernelRuntimeState;

/// A kernel that advertises this starts the install of its owner's logins on a machine it acquires.
pub(crate) const AGENT_MACHINE_INSTALL_CAPABILITY: &str = "agent_machine_install_v1";

const AWAITING_CONTEXT: &str = "awaiting_context";
const WATCH_POLL_INTERVAL: Duration = Duration::from_secs(3);
const WATCH_MAX_POLLS: usize = 200;

/// Starts the transfer a ticket names, from this kernel as its source. Handed over at spawn by the
/// router, which owns the relay state and the transfer store.
pub(crate) type InstallStarter =
    Arc<dyn Fn(ManagedContextTransferTicket) -> Result<(), DaemonError> + Send + Sync>;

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

    /// A try that failed for a reason the next read may not share, or left `awaiting_context`: ask again then.
    pub(crate) fn forget(&self, allocation_ref: &str) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(allocation_ref);
    }
}

/// Active per-allocation watcher deduplication so repeated retries of `machines.acquire` never pile up tasks.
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
    /// Called with every list read of the owner's machines.
    pub(crate) async fn install_awaiting_machines(
        &self,
        machines: &[ControlPlaneMachineRow],
        api_url: &str,
        account_id: &str,
        credential: &str,
    ) {
        let Some(starter) = self.agent_install_starter() else {
            return;
        };
        for allocation_ref in self.agent_install_attempts().due(machines) {
            self.run_install_attempt(&starter, api_url, account_id, credential, &allocation_ref)
                .await;
        }
    }

    /// Tries once to fetch and start the transfer for one managed allocation currently in `awaiting_context`.
    pub(crate) async fn install_awaiting_allocation(
        &self,
        allocation_ref: &str,
        api_url: &str,
        account_id: &str,
        credential: &str,
    ) -> bool {
        let Some(starter) = self.agent_install_starter() else {
            return false;
        };
        if !self.agent_install_attempts().claim_one(allocation_ref) {
            return false;
        }
        self.run_install_attempt(&starter, api_url, account_id, credential, allocation_ref)
            .await
    }

    /// Watches one newly acquired managed machine until it reaches `awaiting_context` and starts
    /// the owner's login transfer automatically (or exits when the machine moves past install).
    pub(crate) fn spawn_acquired_machine_install_watcher(
        &self,
        allocation_ref: String,
        initial_state: String,
        api_url: String,
        account_id: String,
        credential: String,
    ) {
        if self.agent_install_starter().is_none() || !is_pre_ready_install_state(&initial_state) {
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
            if initial_state == AWAITING_CONTEXT {
                let _ = state
                    .install_awaiting_allocation(
                        &allocation_ref,
                        &api_url,
                        &account_id,
                        &credential,
                    )
                    .await;
                return;
            }
            for _ in 0..WATCH_MAX_POLLS {
                tokio::time::sleep(WATCH_POLL_INTERVAL).await;
                let fetched = crate::runtime::cloud_api_client::post_cloud_json::<
                    ControlPlaneResponse,
                >(
                    api_url.clone(),
                    "/control-plane",
                    serde_json::json!({
                        "accountId": &account_id,
                        "kernelCredential": &credential,
                        "request": ControlPlaneRequest::Get { allocation_ref: allocation_ref.clone() },
                    }),
                )
                .await;
                match fetched {
                    Ok(ControlPlaneResponse::Machine {
                        state: machine_state,
                        purpose,
                        ..
                    }) => {
                        if purpose.as_deref() == Some("offload_job") {
                            return;
                        }
                        if machine_state == AWAITING_CONTEXT {
                            if state
                                .install_awaiting_allocation(
                                    &allocation_ref,
                                    &api_url,
                                    &account_id,
                                    &credential,
                                )
                                .await
                            {
                                return;
                            }
                        } else if !is_pre_ready_install_state(&machine_state) {
                            state.agent_install_attempts().forget(&allocation_ref);
                            return;
                        }
                    }
                    Ok(_) => return,
                    Err(error) if refusal_is_final(&error) => return,
                    Err(_) => {}
                }
            }
        });
    }

    async fn run_install_attempt(
        &self,
        starter: &InstallStarter,
        api_url: &str,
        account_id: &str,
        credential: &str,
        allocation_ref: &str,
    ) -> bool {
        match fetch_ticket(api_url, account_id, credential, allocation_ref).await {
            Ok(ticket) => {
                if let Err(error) = starter(ticket) {
                    crate::logging::warn_with_fields(
                        "cloud.agent_machine_install",
                        "could not start the transfer of the owner's logins; trying again at the next read",
                        serde_json::json!({ "allocation_ref": allocation_ref, "error": error.to_string() }),
                    );
                    self.agent_install_attempts().forget(allocation_ref);
                    false
                } else {
                    true
                }
            }
            Err(error) if refusal_is_final(&error) => true,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "cloud.agent_machine_install",
                    "could not read the transfer ticket; trying again at the next read",
                    serde_json::json!({ "allocation_ref": allocation_ref, "error": error.to_string() }),
                );
                self.agent_install_attempts().forget(allocation_ref);
                false
            }
        }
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

    #[test]
    fn only_machines_waiting_for_their_context_are_due_and_each_is_due_once() {
        let attempts = InstallAttempts::default();
        let machines = [
            row("a", "awaiting_context"),
            row("b", "ready"),
            row("c", "provisioning"),
            row("d", "awaiting_context"),
        ];
        assert_eq!(attempts.due(&machines), ["a", "d"]);
        assert!(
            attempts.due(&machines).is_empty(),
            "the next read asks nothing again"
        );
    }

    #[test]
    fn a_machine_that_left_the_state_is_forgotten_and_tried_again_when_it_returns() {
        let attempts = InstallAttempts::default();
        assert_eq!(attempts.due(&[row("a", "awaiting_context")]), ["a"]);
        assert!(attempts.due(&[row("a", "ready")]).is_empty());
        assert_eq!(attempts.due(&[row("a", "awaiting_context")]), ["a"]);
    }

    #[test]
    fn a_failed_try_is_asked_again_at_the_next_read() {
        let attempts = InstallAttempts::default();
        let machines = [row("a", "awaiting_context")];
        assert_eq!(attempts.due(&machines), ["a"]);
        attempts.forget("a");
        assert_eq!(attempts.due(&machines), ["a"]);
    }

    #[test]
    fn a_machine_the_service_says_is_not_ours_is_final() {
        let refused = DaemonError::LocalTransport {
            operation: "cloud",
            message: "Machine allocation not found".into(),
        };
        let down = DaemonError::LocalTransport {
            operation: "cloud",
            message: "connection refused".into(),
        };
        assert!(refusal_is_final(&refused));
        assert!(!refusal_is_final(&down));
    }

    #[test]
    fn the_context_transfer_request_has_the_wire_shape_the_service_reads() {
        assert_eq!(
            serde_json::to_value(ControlPlaneRequest::ContextTransfer {
                allocation_ref: "env-1".into()
            })
            .unwrap(),
            serde_json::json!({"action": "context_transfer", "allocation_ref": "env-1"})
        );
    }

    #[test]
    fn pre_ready_install_states_cover_only_boot_and_context_wait() {
        assert!(is_pre_ready_install_state("requested"));
        assert!(is_pre_ready_install_state("provisioning"));
        assert!(is_pre_ready_install_state("bootstrapping"));
        assert!(is_pre_ready_install_state("awaiting_context"));
        assert!(!is_pre_ready_install_state("ready"));
        assert!(!is_pre_ready_install_state("failed"));
        assert!(!is_pre_ready_install_state("deleted"));
    }
}
