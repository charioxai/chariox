//! Host-wide L17 predecessor App Tab cutover barrier orchestration.
use std::sync::atomic::Ordering;

use serde_json::{json, Value};

use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::local::{AppTabCutoverBarrierAction, LocalDaemonResponse};
use crate::runtime::browser_controller_app_view::BrowserAppViewRequest;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand, RoomBrowserControllerResult,
};

impl KernelRuntimeState {
    pub(crate) fn is_app_tab_cutover_active(&self) -> bool {
        self.owned.app_tab_cutover_active.load(Ordering::SeqCst)
    }

    pub(crate) async fn execute_app_tab_cutover_barrier(
        &self,
        action: AppTabCutoverBarrierAction,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let request = match action {
            AppTabCutoverBarrierAction::Begin => {
                self.owned
                    .app_tab_cutover_active
                    .store(true, Ordering::SeqCst);
                BrowserAppViewRequest::CutoverBegin
            }
            AppTabCutoverBarrierAction::Verify => {
                if !self.is_app_tab_cutover_active() {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_not_started",
                            "message": "App Tab cutover barrier has not been started on this kernel",
                        })],
                        state: json!({
                            "action": "verify",
                            "admissionClosed": false,
                            "hosts": [],
                        }),
                    });
                }
                BrowserAppViewRequest::CutoverVerify
            }
            AppTabCutoverBarrierAction::Abort => BrowserAppViewRequest::CutoverAbort,
        };

        let mut blockers: Vec<Value> = Vec::new();
        let mut hosts: Vec<Value> = Vec::new();

        // 1. User-domain kernel browser hosts (both live and cold on-disk profiles).
        let browser_host = self.owned.kernel_browser_host.clone();
        let method = request.method();
        match tokio::task::spawn_blocking(move || browser_host.cutover_barrier(method)).await {
            Ok(Ok(results)) => {
                for (scope, result) in results {
                    collect_host_cutover_outcome(scope, result, &mut blockers, &mut hosts);
                }
            }
            Ok(Err(error)) => {
                blockers.push(json!({
                    "kind": "host_unreachable",
                    "scope": "kernel_browser_host",
                    "message": format!("kernel browser host cutover barrier failed: {error}"),
                }));
            }
            Err(error) => {
                blockers.push(json!({
                    "kind": "host_unreachable",
                    "scope": "kernel_browser_host",
                    "message": format!("kernel browser host cutover task failed: {error}"),
                }));
            }
        }

        // 2. Active Room browser controllers (running environment slices).
        let running_rooms: Vec<String> = self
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

        for session_id in running_rooms {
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
                    collect_host_cutover_outcome(scope, value, &mut blockers, &mut hosts);
                }
                Ok(_) => {
                    blockers.push(json!({
                        "kind": "host_unreachable",
                        "scope": scope,
                        "message": "Room browser controller returned no cutover barrier state",
                    }));
                }
                Err(error) => {
                    blockers.push(json!({
                        "kind": "host_unreachable",
                        "scope": scope,
                        "message": format!("Room browser controller cutover barrier failed: {error}"),
                    }));
                }
            }
        }

        if action == AppTabCutoverBarrierAction::Abort {
            self.owned
                .app_tab_cutover_active
                .store(false, Ordering::SeqCst);
        }

        let action_label = match action {
            AppTabCutoverBarrierAction::Begin => "begin",
            AppTabCutoverBarrierAction::Verify => "verify",
            AppTabCutoverBarrierAction::Abort => "abort",
        };
        let ready = match action {
            AppTabCutoverBarrierAction::Verify => blockers.is_empty(),
            AppTabCutoverBarrierAction::Begin => blockers.is_empty(),
            AppTabCutoverBarrierAction::Abort => blockers.is_empty(),
        };

        Ok(LocalDaemonResponse::AppTabCutoverBarrier {
            ready,
            blockers,
            state: json!({
                "action": action_label,
                "admissionClosed": self.is_app_tab_cutover_active(),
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
        let verified = router.dispatch(host_verify_2, verify_req).await.unwrap();
        match verified {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(ready);
                assert!(blockers.is_empty());
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let abort_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Abort,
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
    }
}
