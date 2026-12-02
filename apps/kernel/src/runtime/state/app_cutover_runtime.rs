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

impl KernelRuntimeState {
    pub(crate) fn local_owner_user_id(&self) -> String {
        self.owned.config_projection.local_owner_user_id()
    }

    pub(crate) fn is_app_tab_cutover_active(&self) -> bool {
        self.active_app_tab_cutover_operation_id().is_some()
    }

    fn active_app_tab_cutover_operation_id(&self) -> Option<String> {
        let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
            return None;
        };
        match guard.as_ref() {
            Some((op_id, expires_at)) if Instant::now() < *expires_at => Some(op_id.clone()),
            Some(_) => {
                *guard = None;
                None
            }
            None => None,
        }
    }

    fn set_app_tab_cutover_lease(&self, lease: Option<(String, Instant)>) {
        if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
            *guard = lease;
        }
    }

    pub(crate) async fn execute_app_tab_cutover_barrier(
        &self,
        action: AppTabCutoverBarrierAction,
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
        let lease_ttl_ms = APP_TAB_CUTOVER_LEASE_TTL.as_millis() as u64;
        let (request, operation_id) = match action {
            AppTabCutoverBarrierAction::Begin => {
                let op_id = format!("cutover-op-{:016x}", rand::random::<u64>());
                self.set_app_tab_cutover_lease(Some((
                    op_id.clone(),
                    Instant::now() + APP_TAB_CUTOVER_LEASE_TTL,
                )));
                (
                    BrowserAppViewRequest::CutoverBegin {
                        operation_id: op_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(op_id),
                )
            }
            AppTabCutoverBarrierAction::Verify => {
                let Some(op_id) = self.active_app_tab_cutover_operation_id() else {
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
                        }),
                    });
                };
                self.set_app_tab_cutover_lease(Some((
                    op_id.clone(),
                    Instant::now() + APP_TAB_CUTOVER_LEASE_TTL,
                )));
                (
                    BrowserAppViewRequest::CutoverVerify {
                        operation_id: op_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(op_id),
                )
            }
            AppTabCutoverBarrierAction::Abort => {
                let op_id = self
                    .owned
                    .app_tab_cutover_lease
                    .lock()
                    .ok()
                    .and_then(|guard| guard.as_ref().map(|(id, _)| id.clone()));
                (
                    BrowserAppViewRequest::CutoverAbort {
                        operation_id: op_id.clone(),
                    },
                    op_id,
                )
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
        if action == AppTabCutoverBarrierAction::Verify {
            let still_same_operation = operation_id.as_deref().is_some_and(|op| {
                self.active_app_tab_cutover_operation_id().as_deref() == Some(op)
            });
            let any_host_unfenced = hosts
                .iter()
                .any(|h| h["result"].get("admissionClosed") == Some(&Value::Bool(false)));
            if !admission_closed || !still_same_operation || any_host_unfenced {
                blockers.push(json!({
                    "kind": "cutover_lease_lost",
                    "message": "Cutover barrier lost its active lease or fence before verification completed",
                }));
            }
        }

        let action_label = match action {
            AppTabCutoverBarrierAction::Begin => "begin",
            AppTabCutoverBarrierAction::Verify => "verify",
            AppTabCutoverBarrierAction::Abort => "abort",
            AppTabCutoverBarrierAction::Resolve => "resolve",
        };
        let ready = match action {
            AppTabCutoverBarrierAction::Verify => blockers.is_empty() && admission_closed,
            _ => blockers.is_empty(),
        };

        Ok(LocalDaemonResponse::AppTabCutoverBarrier {
            ready,
            blockers,
            state: json!({
                "action": action_label,
                "operationId": operation_id,
                "admissionClosed": admission_closed,
                "hosts": hosts,
            }),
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

        // Begin -> admission fenced -> Verify ready (no hosts/tabs) -> Abort releases fence.
        let begin_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Begin,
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
        match verified {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(ready);
                assert!(blockers.is_empty());
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Expiring the Begin lease automatically reopens admission and makes Verify fail closed.
        router
            .runtime_state_for_tests()
            .set_app_tab_cutover_lease(Some((
                "cutover-op-expired".into(),
                Instant::now() - Duration::from_secs(1),
            )));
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

        // Overlapping / delayed Verify with an intervening Abort: Verify MUST NEVER report
        // ready: true when admissionClosed is false!
        let begin_req_2 = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Begin,
            resolution: None,
        });
        let mut host_begin_2 =
            KernelCommand::from_local_request("cutover-host-begin-2", None, None, &begin_req_2);
        host_begin_2.caller = host_begin_2
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        router.dispatch(host_begin_2, begin_req_2).await.unwrap();

        let abort_req_2 = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Abort,
            resolution: None,
        });
        let mut host_abort_2 =
            KernelCommand::from_local_request("cutover-host-abort-2", None, None, &abort_req_2);
        host_abort_2.caller = host_abort_2
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let verify_req_2 = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            resolution: None,
        });
        let mut host_verify_race = KernelCommand::from_local_request(
            "cutover-host-verify-race",
            None,
            None,
            &verify_req_2,
        );
        host_verify_race.caller = host_verify_race
            .caller
            .with_connection_class(KernelConnectionClass::Host);

        // Hold the op lock briefly while both Abort and Verify queue behind it, simulating
        // a delayed Verify arriving with an intervening Abort.
        let lock = router
            .runtime_state_for_tests()
            .owned
            .app_tab_cutover_op_lock
            .clone();
        let held = lock.lock().await;
        let abort_fut = router.dispatch(host_abort_2, abort_req_2);
        let verify_fut = router.dispatch(host_verify_race, verify_req_2);
        drop(held);
        let (abort_res, verify_res) = tokio::join!(abort_fut, verify_fut);
        abort_res.unwrap();
        match verify_res.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                // Whether Verify ran before or after Abort, it can NEVER report ready=true with admissionClosed=false.
                if state["admissionClosed"] == json!(false) {
                    assert!(
                        !ready,
                        "Verify must never report ready=true when admissionClosed=false"
                    );
                }
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }
}
