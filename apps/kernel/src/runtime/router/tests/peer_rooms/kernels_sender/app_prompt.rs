//! Issue 467: an App on kernel A prompts an agent of a room on kernel B, after the person allowed
//! it on A while they chose the agent.
use super::*;
use crate::local::{
    AppAgentMachine, AppAgentPromptDecision, AppRequestErrorCode, LocalDaemonRequest,
    LocalDaemonResponse, SetAppAgentPermissionRequest,
};
use crate::runtime::app_agents_broker::AppAgentsBroker;
use crate::runtime::app_event_routing_broker::{RoutingHost, RoutingHostSlot};
use crate::runtime::app_scheduled_events_runtime::tests::install_scheduled_test_app;
use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};
use serde_json::{json, Value};

const APP: &str = "inst-todo-1";

struct TodoOn<'a> {
    a: &'a Kernel,
    broker: AppAgentsBroker,
    _host: Arc<RoutingHost>,
}

impl<'a> TodoOn<'a> {
    async fn new(a: &'a Kernel) -> Self {
        let state = a.router.runtime_state.clone();
        install_scheduled_test_app(state.durable_state_store(), OWNER, APP);
        let host = Arc::new(RoutingHost {
            state,
            management: Default::default(),
        });
        let slot = RoutingHostSlot::default();
        slot.attach(&host);
        let broker = AppAgentsBroker::new(
            OWNER.into(),
            APP.into(),
            "com.chariox.todo".into(),
            "Todo".into(),
            vec![chariox_app_package::AssetAccess::Activate],
            slot,
        );
        Self {
            a,
            broker,
            _host: host,
        }
    }

    async fn answer(
        &self,
        b: &Kernel,
        decision: AppAgentPromptDecision,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        self.a
            .router
            .runtime_state
            .app_agent_permission_request(
                OWNER.into(),
                APP.into(),
                LocalDaemonRequest::SetAppAgentPermission(SetAppAgentPermissionRequest {
                    installation_id: APP.into(),
                    agent_id: b.agent.id().into(),
                    decision,
                    machine: Some(AppAgentMachine {
                        machine_id: b.id.clone(),
                        agent_label: "worker in Infra on Server".into(),
                    }),
                }),
            )
            .await
    }

    async fn prompt(&self, b: &Kernel, key: &str) -> Result<Value, (String, bool)> {
        self.prompt_agent(b, b.agent.id(), key).await
    }

    async fn prompt_agent(
        &self,
        b: &Kernel,
        agent_id: &str,
        key: &str,
    ) -> Result<Value, (String, bool)> {
        let (_signal, cancellation) = BrokerCancellation::fixture();
        self.broker
            .dispatch(BrokerRequest {
                id: "req-1".into(),
                method: "agents.prompt".into(),
                params: json!({
                    "targetId": agent_id, "roomId": b.room, "machineId": b.id,
                    "text": format!("Todo due now: {key}"), "idempotencyKey": key,
                }),
                deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(30),
                cancellation,
                callers: vec![],
                open_calls: vec![],
            })
            .await
            .map_err(|error| (error.code, error.retryable == Some(true)))
    }
}

/// The App's prompts one agent on kernel B got, oldest first.
async fn prompts_from_app_for(b: &Kernel, agent_id: &str) -> Vec<String> {
    let snapshot = b
        .router
        .runtime_state
        .session_snapshot(&b.room)
        .await
        .unwrap();
    snapshot
        .active_prompt_for_agent(agent_id)
        .into_iter()
        .chain(
            snapshot
                .queued_prompts_for_agent(agent_id)
                .into_iter()
                .flatten(),
        )
        .map(|item| item.prompt().to_owned())
        .filter(|text| text.starts_with("[App: Todo (com.chariox.todo)]"))
        .collect()
}

/// The App's prompts the agent got, oldest first.
async fn prompts_from_app(b: &Kernel) -> Vec<String> {
    prompts_from_app_for(b, b.agent.id()).await
}

#[test]
fn an_app_prompts_an_allowed_agent_on_another_kernel_once() {
    run_peer_test("peer-kernel-app-prompt", || async {
        let (a, b) = two_kernels(
            "peer-kernel-app-prompt",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let todo = TodoOn::new(&a).await;
        assert_eq!(
            todo.prompt(&b, "early").await,
            Err(("PERMISSION_REQUIRED".into(), false)),
            "nothing leaves this kernel before the person's answer"
        );
        assert!(prompts_from_app(&b).await.is_empty());

        let kept = todo
            .answer(&b, AppAgentPromptDecision::Always)
            .await
            .unwrap();
        assert!(
            matches!(&kept, LocalDaemonResponse::AppAgentPermissions { permissions, .. }
                if permissions.len() == 1 && permissions[0].agent_name == "worker in Infra on Server"),
            "{kept:?}"
        );
        let first = todo.prompt(&b, "todo-1:1").await.unwrap();
        assert!(
            first["promptId"].as_str().is_some_and(|id| !id.is_empty()),
            "{first}"
        );
        assert_eq!(todo.prompt(&b, "todo-1:1").await.unwrap(), first);
        assert_eq!(prompts_from_app(&b).await.len(), 1);

        todo.answer(&b, AppAgentPromptDecision::Deny).await.unwrap();
        assert_eq!(
            todo.prompt(&b, "todo-2:1").await,
            Err(("PERMISSION_DENIED".into(), false))
        );
        assert_eq!(prompts_from_app(&b).await.len(), 1);
        unlink(&[&a, &b]);
    });
}

#[test]
fn an_app_given_remote_agent_a_reaches_agent_a_but_not_remote_agent_b() {
    run_peer_test("peer-kernel-app-prompt-scope", || async {
        let (a, b) = two_kernels(
            "peer-kernel-app-prompt-scope",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let agent_b = {
            let mut app = b.app.lock().await;
            owned_agent(
                &mut app,
                &b.room,
                "other-worker",
                OWNER,
                AgentPermissionLevel::Yolo,
            )
        };
        let todo = TodoOn::new(&a).await;

        // Given no remote agent, the App reaches neither agent A nor agent B.
        assert_eq!(
            todo.prompt(&b, "none-a").await,
            Err(("PERMISSION_REQUIRED".into(), false))
        );
        assert_eq!(
            todo.prompt_agent(&b, agent_b.id(), "none-b").await,
            Err(("PERMISSION_REQUIRED".into(), false))
        );
        assert!(prompts_from_app(&b).await.is_empty());
        assert!(prompts_from_app_for(&b, agent_b.id()).await.is_empty());

        // Picking remote agent A grants access to A alone; remote agent B stays unreachable.
        todo.answer(&b, AppAgentPromptDecision::Always)
            .await
            .unwrap();
        let sent_a = todo.prompt(&b, "for-a").await.unwrap();
        assert!(sent_a["promptId"].as_str().is_some_and(|id| !id.is_empty()));
        assert_eq!(prompts_from_app(&b).await.len(), 1);

        assert_eq!(
            todo.prompt_agent(&b, agent_b.id(), "for-b").await,
            Err(("PERMISSION_REQUIRED".into(), false))
        );
        assert!(prompts_from_app_for(&b, agent_b.id()).await.is_empty());

        // Revoking remote agent A stops future prompts to A.
        a.router
            .runtime_state
            .app_agent_permission_request(
                OWNER.into(),
                APP.into(),
                LocalDaemonRequest::RevokeAppAgentPermission(
                    crate::local::RevokeAppAgentPermissionRequest {
                        installation_id: APP.into(),
                        agent_id: b.agent.id().into(),
                    },
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            todo.prompt(&b, "after-revoke").await,
            Err(("PERMISSION_REQUIRED".into(), false))
        );
        assert_eq!(prompts_from_app(&b).await.len(), 1);
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_prompt_whose_answer_was_lost_or_whose_kernel_was_off_lands_once_on_a_repeat() {
    run_peer_test("peer-kernel-app-retry", || async {
        let (a, b) = two_kernels(
            "peer-kernel-app-retry",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let todo = TodoOn::new(&a).await;
        todo.answer(&b, AppAgentPromptDecision::Always)
            .await
            .unwrap();
        // Off: the relay does not know the kernel.
        let failing = |delivers: bool| {
            let router = b.router.clone();
            peer_agent_link_for_tests::register(
                &b.id,
                &b.name,
                Arc::new(
                    move |from: String, owner: String, request: RelayPeerRequest| {
                        let router = router.clone();
                        Box::pin(async move {
                            if delivers {
                                router.relay_peer_agent(&from, &owner, request).await?;
                            }
                            Err(crate::DaemonError::RelayTransport {
                                operation: "read relay peer response",
                                code: if delivers {
                                    "target_disconnected".into()
                                } else {
                                    "target_not_connected".into()
                                },
                                message: "gone".into(),
                                retryable: true,
                            })
                        })
                    },
                ),
            );
        };
        failing(false);
        assert_eq!(
            todo.prompt(&b, "todo-1:1").await,
            Err(("MACHINE_UNREACHABLE".into(), true))
        );
        assert!(prompts_from_app(&b).await.is_empty());
        // It took the message, and its answer got lost.
        failing(true);
        assert_eq!(
            todo.prompt(&b, "todo-1:1").await,
            Err(("MACHINE_UNREACHABLE".into(), true))
        );
        link(&b);
        assert!(todo.prompt(&b, "todo-1:1").await.unwrap()["promptId"].is_string());
        assert_eq!(prompts_from_app(&b).await.len(), 1);
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_kernel_without_the_shared_account_keeps_no_answer_for_another_kernel() {
    run_peer_test("peer-kernel-app-signed-out", || async {
        let a = kernel(
            "peer-kernel-app-signed-out-a",
            AgentPermissionLevel::Yolo,
            false,
        );
        let b = kernel(
            "peer-kernel-app-signed-out-b",
            AgentPermissionLevel::Yolo,
            true,
        );
        link(&b);
        let todo = TodoOn::new(&a).await;
        assert!(matches!(
            todo.answer(&b, AppAgentPromptDecision::Always).await,
            Err(AppRequestErrorCode::Unauthorized)
        ));
        unlink(&[&b]);
    });
}
