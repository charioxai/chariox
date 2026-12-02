//! Host-wide L17 predecessor App Tab cutover barrier orchestration.
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::local::{AppTabCutoverBarrierAction, LocalDaemonResponse};
use crate::runtime::browser_controller_app_view::BrowserAppViewRequest;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand, RoomBrowserControllerResult,
};

/// Bounded Begin lease TTL so an abrupt Setup crash or lost reply cannot wedge
/// App Tab admission on a live host indefinitely.
const APP_TAB_CUTOVER_LEASE_TTL: Duration = Duration::from_secs(300);
const MAX_SAVED_CUTOVER_RECEIPTS: usize = 128;

#[derive(Debug, Clone)]
pub(crate) struct AppTabCutoverLease {
    pub operation_id: String,
    pub expires_at: Instant,
    /// Minted when Verify succeeds (`ready: true`); prevents any concurrent or
    /// queued Abort (without this token) or racing Begin from releasing the
    /// verified fence between Verify returning and the service manager stopping
    /// the kernel.
    pub verified_handoff_token: Option<String>,
    /// True once CommitStop has consumed the verified operation and triggered
    /// graceful kernel shutdown under the held fence.
    pub committed_for_shutdown: bool,
}

impl KernelRuntimeState {
    pub(crate) fn cutover_shutdown_notify(&self) -> std::sync::Arc<tokio::sync::Notify> {
        std::sync::Arc::clone(&self.owned.app_tab_cutover_shutdown)
    }

    pub(crate) fn local_owner_user_id(&self) -> String {
        self.owned.config_projection.local_owner_user_id()
    }

    pub(crate) fn is_app_tab_cutover_active(&self) -> bool {
        self.active_app_tab_cutover_lease().is_some()
    }

    pub(crate) fn record_app_cutover_save_receipt(&self, session_id: &str, mut receipt: Value) {
        if let Some(obj) = receipt.as_object_mut() {
            obj.entry("scope")
                .or_insert_with(|| Value::String(format!("room:{session_id}")));
        }
        let receipt_id = receipt
            .get("saveReceiptId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let Ok(mut guard) = self.owned.app_cutover_save_receipts.lock() else {
            return;
        };
        if let Some(id) = receipt_id {
            guard.retain(|entry| entry.get("saveReceiptId").and_then(Value::as_str) != Some(&id));
        }
        guard.push(receipt);
        if guard.len() > MAX_SAVED_CUTOVER_RECEIPTS {
            let drain = guard.len() - MAX_SAVED_CUTOVER_RECEIPTS;
            guard.drain(0..drain);
        }
    }

    fn collect_app_cutover_save_receipts(&self, hosts: &[Value]) -> Vec<Value> {
        let mut seen = BTreeSet::new();
        let mut receipts = Vec::new();
        let mut push_receipt = |entry: Value| {
            let key = entry
                .get("saveReceiptId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(id) = key {
                if !seen.insert(id) {
                    return;
                }
            }
            receipts.push(entry);
        };
        for host in hosts {
            if let Some(items) = host
                .get("result")
                .and_then(|r| r.get("saveReceipts"))
                .and_then(Value::as_array)
            {
                for item in items {
                    push_receipt(item.clone());
                }
            }
        }
        if let Ok(guard) = self.owned.app_cutover_save_receipts.lock() {
            for item in guard.iter() {
                push_receipt(item.clone());
            }
        }
        receipts
    }

    fn active_app_tab_cutover_lease(&self) -> Option<AppTabCutoverLease> {
        let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
            return None;
        };
        match guard.as_ref() {
            Some(lease) if Instant::now() < lease.expires_at => Some(lease.clone()),
            Some(_) => {
                *guard = None;
                None
            }
            None => None,
        }
    }

    fn active_app_tab_cutover_operation_id(&self) -> Option<String> {
        self.active_app_tab_cutover_lease()
            .map(|lease| lease.operation_id)
    }

    fn set_app_tab_cutover_lease(&self, lease: Option<AppTabCutoverLease>) {
        if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
            *guard = lease;
        }
    }

    pub(crate) async fn execute_app_tab_cutover_barrier(
        &self,
        action: AppTabCutoverBarrierAction,
        requested_operation_id: Option<String>,
        requested_handoff_token: Option<String>,
        resolution: Option<Value>,
        authenticated_owner: String,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // Serialize Begin / Verify / Abort operation transitions so an overlapping
        // Abort cannot release a controller mid-Verify and let Verify report ready: true.
        let _op_guard = if action != AppTabCutoverBarrierAction::Resolve {
            Some(self.owned.app_tab_cutover_op_lock.lock().await)
        } else {
            None
        };
        let requested_op_id = requested_operation_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let requested_token = requested_handoff_token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let lease_ttl_ms = APP_TAB_CUTOVER_LEASE_TTL.as_millis() as u64;
        // Anchor lease renewal BEFORE fan-out so controller fan-out latency is subtracted
        // from rather than added to the remaining live-fence window.
        let op_started = Instant::now();
        let (request, operation_id) = match action {
            AppTabCutoverBarrierAction::Begin => {
                if let Some(active) = self.active_app_tab_cutover_lease() {
                    if active.verified_handoff_token.is_some() {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_stop_handoff_active",
                                "message": format!(
                                    "Cannot start a replacement cutover while verified operation {} is handing off to service stop",
                                    active.operation_id
                                ),
                            })],
                            state: json!({
                                "action": "begin",
                                "operationId": active.operation_id,
                                "admissionClosed": true,
                                "hosts": [],
                                "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                            }),
                        });
                    }
                }
                let op_id = requested_op_id
                    .unwrap_or_else(|| format!("cutover-op-{:016x}", rand::random::<u64>()));
                self.set_app_tab_cutover_lease(Some(AppTabCutoverLease {
                    operation_id: op_id.clone(),
                    expires_at: op_started + APP_TAB_CUTOVER_LEASE_TTL,
                    verified_handoff_token: None,
                    committed_for_shutdown: false,
                }));
                (
                    BrowserAppViewRequest::CutoverBegin {
                        operation_id: op_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(op_id),
                )
            }
            AppTabCutoverBarrierAction::Verify => {
                let Some(active) = self.active_app_tab_cutover_lease() else {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_not_started",
                            "message": "App Tab cutover barrier has not been started or its lease expired on this kernel",
                        })],
                        state: json!({
                            "action": "verify",
                            "admissionClosed": false,
                            "hosts": [],
                            "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                        }),
                    });
                };
                if let Some(req_op) = requested_op_id.as_deref() {
                    if req_op != active.operation_id {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_operation_mismatch",
                                "message": format!(
                                    "Cutover Verify operation mismatch (expected {}, got {req_op})",
                                    active.operation_id
                                ),
                            })],
                            state: json!({
                                "action": "verify",
                                "operationId": active.operation_id,
                                "requestedOperationId": req_op,
                                "admissionClosed": true,
                                "hosts": [],
                                "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                            }),
                        });
                    }
                }
                self.set_app_tab_cutover_lease(Some(AppTabCutoverLease {
                    operation_id: active.operation_id.clone(),
                    expires_at: op_started + APP_TAB_CUTOVER_LEASE_TTL,
                    verified_handoff_token: active.verified_handoff_token.clone(),
                    committed_for_shutdown: active.committed_for_shutdown,
                }));
                (
                    BrowserAppViewRequest::CutoverVerify {
                        operation_id: active.operation_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(active.operation_id),
                )
            }
            AppTabCutoverBarrierAction::CommitStop => {
                let Some(active) = self.active_app_tab_cutover_lease() else {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_not_started",
                            "message": "Cannot commit cutover shutdown: barrier has not been started or its lease expired",
                        })],
                        state: json!({
                            "action": "commit_stop",
                            "committed": false,
                            "admissionClosed": false,
                            "hosts": [],
                        }),
                    });
                };
                if requested_op_id.as_deref() != Some(active.operation_id.as_str()) {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_operation_mismatch",
                            "message": format!(
                                "Cannot commit cutover shutdown: operation mismatch (expected {}, got {:?})",
                                active.operation_id, requested_op_id
                            ),
                        })],
                        state: json!({
                            "action": "commit_stop",
                            "committed": false,
                            "operationId": active.operation_id,
                            "admissionClosed": true,
                            "hosts": [],
                        }),
                    });
                }
                if active.verified_handoff_token.is_none()
                    || requested_token.as_deref() != active.verified_handoff_token.as_deref()
                {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_stop_handoff_protected",
                            "message": format!(
                                "Cannot commit cutover shutdown: operation {} requires the verified handoffToken",
                                active.operation_id
                            ),
                        })],
                        state: json!({
                            "action": "commit_stop",
                            "committed": false,
                            "operationId": active.operation_id,
                            "admissionClosed": true,
                            "hosts": [],
                        }),
                    });
                }
                (
                    BrowserAppViewRequest::CutoverVerify {
                        operation_id: active.operation_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(active.operation_id),
                )
            }
            AppTabCutoverBarrierAction::Abort => {
                if let Some(active) = self.active_app_tab_cutover_lease() {
                    if active.committed_for_shutdown {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_shutdown_committed",
                                "message": format!(
                                    "Refused cutover Abort: operation {} has already committed graceful kernel shutdown",
                                    active.operation_id
                                ),
                            })],
                            state: json!({
                                "action": "abort",
                                "ignored": true,
                                "operationId": active.operation_id,
                                "admissionClosed": true,
                                "hosts": [],
                            }),
                        });
                    }
                    if requested_op_id.as_deref() != Some(active.operation_id.as_str()) {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_operation_mismatch",
                                "message": format!(
                                    "Refused cutover Abort: active operation {} does not match requested operation {:?}",
                                    active.operation_id, requested_op_id
                                ),
                            })],
                            state: json!({
                                "action": "abort",
                                "ignored": true,
                                "operationId": active.operation_id,
                                "requestedOperationId": requested_op_id,
                                "admissionClosed": true,
                                "hosts": [],
                            }),
                        });
                    }
                    if let Some(expected_token) = active.verified_handoff_token.as_deref() {
                        if requested_token.as_deref() != Some(expected_token) {
                            return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                                ready: false,
                                blockers: vec![json!({
                                    "kind": "cutover_stop_handoff_protected",
                                    "message": format!(
                                        "Refused cutover Abort: verified operation {} is owned through service stop handoff and requires its handoffToken",
                                        active.operation_id
                                    ),
                                })],
                                state: json!({
                                    "action": "abort",
                                    "ignored": true,
                                    "operationId": active.operation_id,
                                    "admissionClosed": true,
                                    "hosts": [],
                                }),
                            });
                        }
                    }
                    (
                        BrowserAppViewRequest::CutoverAbort {
                            operation_id: Some(active.operation_id.clone()),
                        },
                        Some(active.operation_id),
                    )
                } else {
                    (
                        BrowserAppViewRequest::CutoverAbort {
                            operation_id: requested_op_id.clone(),
                        },
                        requested_op_id,
                    )
                }
            }
            AppTabCutoverBarrierAction::Resolve => {
                let mut map = match resolution {
                    Some(Value::Object(map)) => map,
                    _ => {
                        return Err(DaemonError::MachineRequest {
                            code: "invalid_request".into(),
                            message:
                                "App Tab cutover resolve requires a JSON object resolution payload"
                                    .into(),
                        });
                    }
                };
                // Never trust caller-supplied internal owner fields; stamp the kernel-authenticated owner.
                map.remove("_authenticatedOwner");
                map.remove("_authenticated_owner");
                map.insert(
                    "_authenticatedOwner".into(),
                    Value::String(authenticated_owner),
                );
                (
                    BrowserAppViewRequest::CutoverResolve {
                        resolution: Value::Object(map),
                    },
                    self.active_app_tab_cutover_operation_id(),
                )
            }
        };

        let mut blockers: Vec<Value> = Vec::new();
        let mut hosts: Vec<Value> = Vec::new();
        let mut resolve_matched = 0usize;

        // 1. User-domain kernel browser hosts (both live and cold on-disk profiles).
        let browser_host = self.owned.kernel_browser_host.clone();
        let method = request.method();
        let params = request.params();
        match tokio::task::spawn_blocking(move || browser_host.cutover_barrier(method, params))
            .await
        {
            Ok(Ok(results)) => {
                for (scope, result) in results {
                    if action == AppTabCutoverBarrierAction::Resolve {
                        if result.get("matched") != Some(&Value::Bool(false)) {
                            resolve_matched += 1;
                            hosts.push(json!({ "scope": scope, "result": result }));
                        }
                    } else {
                        collect_host_cutover_outcome(scope, result, &mut blockers, &mut hosts);
                    }
                }
            }
            Ok(Err(error)) => {
                if action == AppTabCutoverBarrierAction::Resolve {
                    return Err(DaemonError::MachineRequest {
                        code: "app_cutover_resolve_failed".into(),
                        message: format!("kernel browser host cutover resolution failed: {error}"),
                    });
                }
                blockers.push(json!({
                    "kind": "host_unreachable",
                    "scope": "kernel_browser_host",
                    "message": format!("kernel browser host cutover barrier failed: {error}"),
                }));
            }
            Err(error) => {
                if action == AppTabCutoverBarrierAction::Resolve {
                    return Err(DaemonError::MachineRequest {
                        code: "app_cutover_resolve_failed".into(),
                        message: format!(
                            "kernel browser host cutover resolution task failed: {error}"
                        ),
                    });
                }
                blockers.push(json!({
                    "kind": "host_unreachable",
                    "scope": "kernel_browser_host",
                    "message": format!("kernel browser host cutover task failed: {error}"),
                }));
            }
        }

        // 2. Active Room browser controllers: BOTH running environment slices AND any
        // locally leased Room browser controller that has no environment-slice record.
        let mut room_sessions: BTreeSet<String> = self
            .owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .filter_map(|session| {
                let slice = self.owned.slice_store.environment_slice(session.id())?;
                (slice.status == crate::slice::SliceStatus::Running)
                    .then(|| session.id().to_string())
            })
            .collect();
        if self
            .owned
            .config_projection
            .snapshot()
            .room_environment_worker_binding
            .is_none()
        {
            if let Some(local_session_id) = self
                .owned
                .browser_controller_processes
                .local_leased_session_id()
            {
                room_sessions.insert(local_session_id);
            }
        }

        for session_id in room_sessions {
            let scope = format!("room:{session_id}");
            match Box::pin(self.room_browser_controller_command(
                &session_id,
                RoomBrowserControllerCommand::AppView {
                    request: request.clone(),
                },
            ))
            .await
            {
                Ok(RoomBrowserControllerResult::AppView {
                    result: Some(value),
                }) => {
                    if action == AppTabCutoverBarrierAction::Resolve {
                        resolve_matched += 1;
                        hosts.push(json!({ "scope": scope, "result": value }));
                    } else {
                        collect_host_cutover_outcome(scope, value, &mut blockers, &mut hosts);
                    }
                }
                Ok(_) => {
                    if action != AppTabCutoverBarrierAction::Resolve {
                        blockers.push(json!({
                            "kind": "host_unreachable",
                            "scope": scope,
                            "message": "Room browser controller returned no cutover barrier state",
                        }));
                    }
                }
                Err(error) => {
                    let message = error.to_string();
                    if action == AppTabCutoverBarrierAction::Resolve {
                        if !message.contains("app_cutover_unknown_item")
                            && !message.contains("Unknown cutover item")
                        {
                            return Err(DaemonError::MachineRequest {
                                code: "app_cutover_resolve_failed".into(),
                                message: format!("Room browser controller cutover resolution failed ({scope}): {message}"),
                            });
                        }
                    } else {
                        blockers.push(json!({
                            "kind": "host_unreachable",
                            "scope": scope,
                            "message": format!("Room browser controller cutover barrier failed: {message}"),
                        }));
                    }
                }
            }
        }

        if action == AppTabCutoverBarrierAction::Resolve {
            if resolve_matched == 0 {
                return Err(DaemonError::MachineRequest {
                    code: "app_cutover_unknown_item".into(),
                    message: "No browser host owns the requested cutover item".into(),
                });
            }
            return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                ready: true,
                blockers: Vec::new(),
                state: json!({
                    "action": "resolve",
                    "admissionClosed": self.is_app_tab_cutover_active(),
                    "resolved": resolve_matched,
                    "hosts": hosts,
                }),
            });
        }

        if action == AppTabCutoverBarrierAction::Abort {
            self.set_app_tab_cutover_lease(None);
        }

        let admission_closed = self.is_app_tab_cutover_active();
        let mut handoff_token: Option<String> = None;
        let mut lease_remaining_ms: Option<u64> = None;
        let mut shutdown_committed = false;
        if matches!(
            action,
            AppTabCutoverBarrierAction::Verify | AppTabCutoverBarrierAction::CommitStop
        ) {
            let active_lease = self.active_app_tab_cutover_lease();
            let still_same_operation = operation_id.as_deref().is_some_and(|op| {
                active_lease.as_ref().map(|l| l.operation_id.as_str()) == Some(op)
            });
            let any_host_unfenced = hosts
                .iter()
                .any(|h| h["result"].get("admissionClosed") == Some(&Value::Bool(false)));
            let min_host_remaining_ms = hosts
                .iter()
                .filter_map(|h| h["result"].get("leaseRemainingMs").and_then(Value::as_u64))
                .min();
            let clamped_expires_at = {
                let kernel_deadline = op_started + APP_TAB_CUTOVER_LEASE_TTL;
                match min_host_remaining_ms {
                    Some(ms) => kernel_deadline.min(op_started + Duration::from_millis(ms)),
                    None => kernel_deadline,
                }
            };
            let remaining = clamped_expires_at.saturating_duration_since(Instant::now());
            if !admission_closed
                || !still_same_operation
                || any_host_unfenced
                || remaining.is_zero()
            {
                blockers.push(json!({
                    "kind": "cutover_lease_lost",
                    "message": "Cutover barrier lost its active lease or fence before verification completed",
                }));
            } else if blockers.is_empty() {
                if let Some(mut lease) = active_lease {
                    let token = lease.verified_handoff_token.clone().unwrap_or_else(|| {
                        format!("cutover-handoff-{:016x}", rand::random::<u64>())
                    });
                    lease.verified_handoff_token = Some(token.clone());
                    // Never extend the kernel lease past the pre-fan-out or controller-clamped deadline.
                    lease.expires_at = clamped_expires_at;
                    if action == AppTabCutoverBarrierAction::CommitStop {
                        lease.committed_for_shutdown = true;
                        shutdown_committed = true;
                    }
                    self.set_app_tab_cutover_lease(Some(lease));
                    handoff_token = Some(token);
                    lease_remaining_ms = Some(remaining.as_millis() as u64);
                    if shutdown_committed {
                        let notify = self.cutover_shutdown_notify();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            notify.notify_one();
                        });
                    }
                }
            }
        }

        let action_label = match action {
            AppTabCutoverBarrierAction::Begin => "begin",
            AppTabCutoverBarrierAction::Verify => "verify",
            AppTabCutoverBarrierAction::CommitStop => "commit_stop",
            AppTabCutoverBarrierAction::Abort => "abort",
            AppTabCutoverBarrierAction::Resolve => "resolve",
        };
        let ready = match action {
            AppTabCutoverBarrierAction::Verify => blockers.is_empty() && admission_closed,
            AppTabCutoverBarrierAction::CommitStop => {
                blockers.is_empty() && admission_closed && shutdown_committed
            }
            _ => blockers.is_empty(),
        };
        let save_receipts = self.collect_app_cutover_save_receipts(&hosts);
        let mut state_obj = serde_json::Map::new();
        state_obj.insert("action".into(), json!(action_label));
        state_obj.insert("operationId".into(), json!(operation_id));
        if action == AppTabCutoverBarrierAction::CommitStop {
            state_obj.insert("committed".into(), json!(shutdown_committed));
        }
        if let Some(token) = handoff_token {
            if action == AppTabCutoverBarrierAction::Verify {
                state_obj.insert("handoffToken".into(), json!(token));
            }
        }
        if let Some(remaining_ms) = lease_remaining_ms {
            state_obj.insert("leaseRemainingMs".into(), json!(remaining_ms));
        }
        state_obj.insert("admissionClosed".into(), json!(admission_closed));
        state_obj.insert("hosts".into(), json!(hosts));
        if matches!(
            action,
            AppTabCutoverBarrierAction::Begin | AppTabCutoverBarrierAction::Verify
        ) {
            state_obj.insert("saveReceipts".into(), json!(save_receipts));
        }

        Ok(LocalDaemonResponse::AppTabCutoverBarrier {
            ready,
            blockers,
            state: Value::Object(state_obj),
        })
    }
}

fn collect_host_cutover_outcome(
    scope: String,
    result: Value,
    blockers: &mut Vec<Value>,
    hosts: &mut Vec<Value>,
) {
    if let Some(items) = result.get("blockers").and_then(Value::as_array) {
        for blocker in items {
            let mut entry = blocker.clone();
            if let Some(obj) = entry.as_object_mut() {
                obj.entry("scope")
                    .or_insert_with(|| Value::String(scope.clone()));
            }
            blockers.push(entry);
        }
    } else if result.get("ready") == Some(&Value::Bool(false)) {
        blockers.push(json!({
            "kind": "host_not_ready",
            "scope": scope,
            "message": "Browser host reported cutover not ready without blocker details",
        }));
    }
    hosts.push(json!({
        "scope": scope,
        "result": result,
    }));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::sync::Mutex;

    use super::*;
    use crate::app::DaemonApp;
    use crate::config::DaemonConfig;
    use crate::local::{
        AppTabCutoverBarrierAction, AppTabCutoverBarrierRequest, KernelConnectionClass,
        LocalDaemonRequest,
    };
    use crate::runtime::command::KernelCommand;
    use crate::runtime::router::CommandRouter;

    #[tokio::test]
    async fn cutover_barrier_fences_admission_fails_closed_before_begin_and_enforces_owner_gate() {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);

        // Non-owner terminal must be refused.
        let verify_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            operation_id: Some("cutover-op-main".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut stranger_cmd =
            KernelCommand::from_local_request("cutover-stranger", None, None, &verify_req);
        stranger_cmd.caller = stranger_cmd
            .caller
            .with_connection_class(KernelConnectionClass::Terminal);
        stranger_cmd.caller.user_id = Some("stranger".into());
        let refused = router
            .dispatch(stranger_cmd, verify_req.clone())
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("Only the local host or kernel owner"),
            "unexpected refusal: {refused}"
        );

        // Host caller: Verify before Begin fails closed with cutover_not_started.
        let mut host_verify =
            KernelCommand::from_local_request("cutover-host-verify-0", None, None, &verify_req);
        host_verify.caller = host_verify
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let before_begin = router
            .dispatch(host_verify, verify_req.clone())
            .await
            .unwrap();
        match before_begin {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_not_started"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Room Respond save receipts recorded on the kernel surface directly in Verify state.
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt(
                "room-sess-1",
                json!({
                    "saveReceiptId": "ctrl-save:t-univer:call-1:3",
                    "savedRevision": "3",
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "targetId": "t-univer",
                    "method": "save_workbook"
                }),
            );

        // Begin -> admission fenced -> Verify ready (mints handoffToken & surfaces saveReceipts).
        let begin_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Begin,
            operation_id: Some("cutover-op-main".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut host_begin =
            KernelCommand::from_local_request("cutover-host-begin", None, None, &begin_req);
        host_begin.caller = host_begin
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let begun = router.dispatch(host_begin, begin_req).await.unwrap();
        match begun {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["admissionClosed"], json!(true));
                assert_eq!(state["operationId"], json!("cutover-op-main"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let mut host_verify_2 =
            KernelCommand::from_local_request("cutover-host-verify-1", None, None, &verify_req);
        host_verify_2.caller = host_verify_2
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let verified = router
            .dispatch(host_verify_2, verify_req.clone())
            .await
            .unwrap();
        let handoff_token = match verified {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(ready);
                assert!(blockers.is_empty());
                assert_eq!(state["operationId"], json!("cutover-op-main"));
                let receipts = state["saveReceipts"].as_array().unwrap();
                assert!(receipts
                    .iter()
                    .any(|r| r["saveReceiptId"] == json!("ctrl-save:t-univer:call-1:3")));
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(handoff_token.starts_with("cutover-handoff-"));

        // Deterministic stop-handoff guard: once Verify returns ready: true, an Abort without
        // the minted handoffToken MUST be refused and MUST NOT release the active fence.
        let unauthed_post_verify_abort =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("cutover-op-main".into()),
                handoff_token: None,
                resolution: None,
            });
        let mut cmd_unauthed_abort = KernelCommand::from_local_request(
            "cutover-post-verify-abort-unauthed",
            None,
            None,
            &unauthed_post_verify_abort,
        );
        cmd_unauthed_abort.caller = cmd_unauthed_abort
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router
            .dispatch(cmd_unauthed_abort, unauthed_post_verify_abort)
            .await
            .unwrap()
        {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
                assert_eq!(state["ignored"], json!(true));
                assert_eq!(state["admissionClosed"], json!(true));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(router.runtime_state_for_tests().is_app_tab_cutover_active());

        // Expiring the Begin lease automatically reopens admission and makes Verify fail closed.
        router
            .runtime_state_for_tests()
            .set_app_tab_cutover_lease(Some(AppTabCutoverLease {
                operation_id: "cutover-op-expired".into(),
                expires_at: Instant::now() - Duration::from_secs(1),
                verified_handoff_token: None,
                committed_for_shutdown: false,
            }));
        assert!(
            !router.runtime_state_for_tests().is_app_tab_cutover_active(),
            "expired cutover lease must automatically reopen admission"
        );
        // Verify Room worker wire serialization carries operation_id and lease_ttl_ms for Begin/Verify/Abort.
        let begin_wire = RoomBrowserControllerCommand::AppView {
            request: BrowserAppViewRequest::CutoverBegin {
                operation_id: "cutover-op-room-1".into(),
                lease_ttl_ms: 300_000,
            },
        };
        let encoded = serde_json::to_vec(&begin_wire).unwrap();
        let decoded: RoomBrowserControllerCommand = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, begin_wire);
        if let RoomBrowserControllerCommand::AppView { request } = decoded {
            assert_eq!(request.method(), "browser.app.cutover.begin");
            assert_eq!(request.params()["operation_id"], json!("cutover-op-room-1"));
            assert_eq!(request.params()["lease_ttl_ms"], json!(300_000));
        } else {
            panic!("expected AppView command");
        }
        let mut host_verify_expired =
            KernelCommand::from_local_request("cutover-host-verify-exp", None, None, &verify_req);
        host_verify_expired.caller = host_verify_expired
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let after_expiry = router
            .dispatch(host_verify_expired, verify_req)
            .await
            .unwrap();
        match after_expiry {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_not_started"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Resolve without payload fails with invalid_request; Resolve with unknown item fails cleanly.
        let bad_resolve_req =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: None,
            });
        let mut host_bad_resolve = KernelCommand::from_local_request(
            "cutover-host-resolve-bad",
            None,
            None,
            &bad_resolve_req,
        );
        host_bad_resolve.caller = host_bad_resolve
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        assert!(router
            .dispatch(host_bad_resolve, bad_resolve_req)
            .await
            .is_err());

        let unknown_resolve_req =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "itemId": "profile-draft:missing:id:0000",
                    "kind": "discarded",
                    "_authenticatedOwner": "spoofed-attacker"
                })),
            });
        let mut host_unknown_resolve = KernelCommand::from_local_request(
            "cutover-host-resolve-unknown",
            None,
            None,
            &unknown_resolve_req,
        );
        host_unknown_resolve.caller = host_unknown_resolve
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let unknown_err = router
            .dispatch(host_unknown_resolve, unknown_resolve_req)
            .await
            .unwrap_err();
        assert!(
            unknown_err.to_string().contains("No browser host owns"),
            "unexpected resolve error: {unknown_err}"
        );

        let abort_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Abort,
            operation_id: Some("cutover-op-expired".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut host_abort =
            KernelCommand::from_local_request("cutover-host-abort", None, None, &abort_req);
        host_abort.caller = host_abort
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let aborted = router.dispatch(host_abort, abort_req).await.unwrap();
        match aborted {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["admissionClosed"], json!(false));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Stale Abort arriving after a new Begin (or Abort without operation_id) must NOT release
        // the replacement operation's fence.
        let begin_replacement =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("cutover-op-new".into()),
                handoff_token: None,
                resolution: None,
            });
        let mut host_begin_new = KernelCommand::from_local_request(
            "cutover-host-begin-new",
            None,
            None,
            &begin_replacement,
        );
        host_begin_new.caller = host_begin_new
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        router
            .dispatch(host_begin_new, begin_replacement)
            .await
            .unwrap();

        for (req_id, stale_op) in [
            ("cutover-stale-abort", Some("cutover-op-old".to_string())),
            ("cutover-missing-op-abort", None),
        ] {
            let stale_abort =
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Abort,
                    operation_id: stale_op,
                    handoff_token: None,
                    resolution: None,
                });
            let mut cmd = KernelCommand::from_local_request(req_id, None, None, &stale_abort);
            cmd.caller = cmd
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            match router.dispatch(cmd, stale_abort).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    assert!(!ready);
                    assert_eq!(blockers[0]["kind"], json!("cutover_operation_mismatch"));
                    assert_eq!(state["ignored"], json!(true));
                    assert_eq!(state["admissionClosed"], json!(true));
                    assert_eq!(state["operationId"], json!("cutover-op-new"));
                }
                other => panic!("unexpected response: {other:?}"),
            }
            assert!(router.runtime_state_for_tests().is_app_tab_cutover_active());
        }

        // Abort queued behind Verify cannot release the verified fence between Verify returning
        // and service stop; only an Abort carrying the minted handoffToken can release it.
        let verify_new = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            operation_id: Some("cutover-op-new".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut host_verify_new =
            KernelCommand::from_local_request("cutover-host-verify-new", None, None, &verify_new);
        host_verify_new.caller = host_verify_new
            .caller
            .with_connection_class(KernelConnectionClass::Host);

        let queued_abort_no_token =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("cutover-op-new".into()),
                handoff_token: None,
                resolution: None,
            });
        let mut host_queued_abort = KernelCommand::from_local_request(
            "cutover-host-abort-queued",
            None,
            None,
            &queued_abort_no_token,
        );
        host_queued_abort.caller = host_queued_abort
            .caller
            .with_connection_class(KernelConnectionClass::Host);

        let lock = router
            .runtime_state_for_tests()
            .owned
            .app_tab_cutover_op_lock
            .clone();
        let held = lock.lock().await;
        let verify_task = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(host_verify_new, verify_new).await }
        });
        tokio::task::yield_now().await;
        let abort_task = tokio::spawn({
            let router = router.clone();
            async move {
                router
                    .dispatch(host_queued_abort, queued_abort_no_token)
                    .await
            }
        });
        tokio::task::yield_now().await;
        drop(held);
        let verified_res = verify_task.await.unwrap().unwrap();
        let queued_abort_res = abort_task.await.unwrap().unwrap();
        let verified_token = match verified_res {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                if ready {
                    assert_eq!(state["admissionClosed"], json!(true));
                    state["handoffToken"].as_str().map(ToOwned::to_owned)
                } else {
                    None
                }
            }
            other => panic!("unexpected response: {other:?}"),
        };
        if let Some(tok) = verified_token {
            // Verify ran first and sealed stop-handoff: queued Abort without handoffToken MUST be refused.
            match queued_abort_res {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    assert!(!ready);
                    assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
                    assert_eq!(state["admissionClosed"], json!(true));
                }
                other => panic!("unexpected response: {other:?}"),
            }
            assert!(router.runtime_state_for_tests().is_app_tab_cutover_active());

            // Racing Begin during verified stop-handoff is also refused.
            let racing_begin =
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Begin,
                    operation_id: Some("cutover-op-racer".into()),
                    handoff_token: None,
                    resolution: None,
                });
            let mut cmd_racer =
                KernelCommand::from_local_request("cutover-racer", None, None, &racing_begin);
            cmd_racer.caller = cmd_racer
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            match router.dispatch(cmd_racer, racing_begin).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    assert!(!ready);
                    assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_active"));
                    assert_eq!(state["admissionClosed"], json!(true));
                }
                other => panic!("unexpected response: {other:?}"),
            }

            // Authorized Abort carrying matching operation_id + handoffToken cleanly releases the fence.
            let auth_abort =
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Abort,
                    operation_id: Some("cutover-op-new".into()),
                    handoff_token: Some(tok),
                    resolution: None,
                });
            let mut cmd_auth =
                KernelCommand::from_local_request("cutover-auth-abort", None, None, &auth_abort);
            cmd_auth.caller = cmd_auth
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            match router.dispatch(cmd_auth, auth_abort).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                    assert!(ready);
                    assert_eq!(state["admissionClosed"], json!(false));
                }
                other => panic!("unexpected response: {other:?}"),
            }
            assert!(!router.runtime_state_for_tests().is_app_tab_cutover_active());
        }

        // CommitStop consumes a live verified operation, triggers graceful shutdown notification,
        // and blocks subsequent Abort/Begin from reopening edits while shutting down.
        let begin_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Begin,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut cmd_begin_c =
            KernelCommand::from_local_request("cutover-begin-commit", None, None, &begin_commit);
        cmd_begin_c.caller = cmd_begin_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        router.dispatch(cmd_begin_c, begin_commit).await.unwrap();

        let verify_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut cmd_verify_c =
            KernelCommand::from_local_request("cutover-verify-commit", None, None, &verify_commit);
        cmd_verify_c.caller = cmd_verify_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let commit_token = match router.dispatch(cmd_verify_c, verify_commit).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected response: {other:?}"),
        };

        // Wrong handoffToken is refused without triggering shutdown.
        let bad_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::CommitStop,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: Some("wrong-token".into()),
            resolution: None,
        });
        let mut cmd_bad_c =
            KernelCommand::from_local_request("cutover-bad-commit", None, None, &bad_commit);
        cmd_bad_c.caller = cmd_bad_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router.dispatch(cmd_bad_c, bad_commit).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(state["committed"], json!(false));
                assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Matching (operation_id, handoffToken) consumes the verified operation and notifies shutdown.
        let shutdown_notify = router.runtime_state_for_tests().cutover_shutdown_notify();
        let shutdown_wait = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(2), shutdown_notify.notified())
                .await
                .is_ok()
        });
        let good_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::CommitStop,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: Some(commit_token.clone()),
            resolution: None,
        });
        let mut cmd_good_c =
            KernelCommand::from_local_request("cutover-good-commit", None, None, &good_commit);
        cmd_good_c.caller = cmd_good_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router.dispatch(cmd_good_c, good_commit).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["committed"], json!(true));
                assert_eq!(state["admissionClosed"], json!(true));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(
            shutdown_wait.await.unwrap(),
            "CommitStop must trigger graceful kernel shutdown while fence is held"
        );

        // Once shutdown is committed, even an Abort with the matching handoffToken is refused.
        let post_commit_abort =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("cutover-op-commit".into()),
                handoff_token: Some(commit_token),
                resolution: None,
            });
        let mut cmd_post_c = KernelCommand::from_local_request(
            "cutover-post-commit-abort",
            None,
            None,
            &post_commit_abort,
        );
        cmd_post_c.caller = cmd_post_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router
            .dispatch(cmd_post_c, post_commit_abort)
            .await
            .unwrap()
        {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_shutdown_committed"));
                assert_eq!(state["admissionClosed"], json!(true));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }
}
