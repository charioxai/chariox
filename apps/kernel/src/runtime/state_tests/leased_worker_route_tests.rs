// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-09/MP-10/MP-11 A04: every home-to-worker request for a leased
//! agent takes the relay connection that already reaches the worker. A hosted
//! or slice worker is not visible to a temporary connection's metadata lookup.
use super::*;
use crate::room_terminal::TerminalActor;
use crate::runtime::router::CommandRouter;
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;
use crate::transport::relay_client::ConnectedWorkerRig;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

pub(super) const WORKER_RUN: &str = "worker-run";
pub(super) const LEASED_AGENT: &str = "leased";

/// A home kernel with one agent leased to a worker that is reachable only over
/// the home's connected relay connection (the relay URL is unresolvable).
pub(super) struct LeasedHome {
    pub(super) state: KernelRuntimeState,
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) rig: ConnectedWorkerRig,
    _workspace: crate::test_support::TestWorktree,
}

pub(super) async fn leased_home(name: &str) -> LeasedHome {
    let workspace = crate::test_support::TestWorktree::new(name);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some("ws://fixture.invalid".into());
    config.relay_token = Some("home-token".into());
    let mut app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let state = router.runtime_state();
    let rig =
        ConnectedWorkerRig::connect(state.owned.relay_state(), &config, "ws://fixture.invalid")
            .await;
    state
        .owned
        .agent_store
        .bind_remote_execution(
            agent.id(),
            serde_json::from_value(serde_json::json!({
                "worker_kernel_id": rig.worker_kernel_id(), "worker_machine_id": "machine",
                "execution_lease_id": "lease", "leased_agent_id": LEASED_AGENT,
                "active_worker_provider_run_id": WORKER_RUN,
                "relay_peer_protocol_version": crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
            }))
            .unwrap(),
        )
        .unwrap();
    LeasedHome {
        state,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        rig,
        _workspace: workspace,
    }
}

#[tokio::test]
async fn room_terminal_request_goes_over_the_connected_relay_that_reaches_the_worker() {
    let mut home = leased_home("leased-route-terminal").await;
    let call = home.state.route_room_terminal(
        &home.session_id,
        TerminalActor::User,
        Some(&home.agent_id),
        false,
        crate::local::RoomTerminalOperation::List,
    );
    let reply = home.rig.answer(|_| RelayPeerResponse::RoomTerminal {
        result: crate::local::RoomTerminalResult::Listed {
            terminals: vec![],
            unavailable: vec![],
        },
    });
    let (result, request) = tokio::join!(call, reply);
    result.expect("the worker answers the terminal request");
    assert!(matches!(
        request,
        RelayPeerRequest::RoomTerminal { leased_agent_id, .. } if leased_agent_id == LEASED_AGENT
    ));
}

#[tokio::test]
async fn prompt_completion_uses_the_connected_worker_without_new_discovery() {
    use crate::session::{PromptCompletion, PromptQueueItem, PromptStatus};

    let mut home = leased_home("leased-route-completion").await;
    let prompt_id = home
        .state
        .with_app_side_effect(|app| {
            let attachment = crate::app::KernelSessionService::new(app)
                .attach(crate::attachment::AttachRequest::new(
                    home.session_id.as_str(),
                    "completion-client",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .unwrap();
            let prompt = PromptQueueItem::new(
                app.sessions_mut().reserve_prompt_id(),
                attachment.id(),
                home.agent_id.as_str(),
                "finish",
                PromptStatus::Queued,
            );
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .prompt_owner_submit_prepared_prompt(&home.session_id, prompt, false)
                .unwrap()
            else {
                panic!("the worker prompt must be active");
            };
            app.mark_active_prompt_delivery(
                &home.session_id,
                &home.agent_id,
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(WORKER_RUN.into()),
                None,
            )
            .unwrap();
            prompt.id().to_owned()
        })
        .await;
    let complete = home.state.complete_remote_agent_prompt_if_remote(
        &home.session_id,
        &home.agent_id,
        None,
        None,
        None,
    );
    let reply = home
        .rig
        .answer(|_| RelayPeerResponse::LeasedPromptCompleted {
            provider_run_id: Some(WORKER_RUN.into()),
            provider_diagnostic: None,
            provider_termination: None,
            git_observations: vec![],
            workspace_live_sync_change: None,
            owner_cancellations_delivered: false,
            completion: PromptCompletion {
                completed: PromptQueueItem::new(
                    "worker-prompt",
                    "worker-attachment",
                    LEASED_AGENT,
                    "finish",
                    PromptStatus::Completed,
                ),
                started_next: None,
            },
        });
    let (result, request) = tokio::join!(complete, reply);
    assert!(matches!(
        request,
        RelayPeerRequest::CompleteLeasedPrompt {
            leased_agent_id, home_prompt_id, worker_provider_run_id,
        } if leased_agent_id == LEASED_AGENT && home_prompt_id == prompt_id
            && worker_provider_run_id == WORKER_RUN
    ));
    assert_eq!(result.unwrap().unwrap().completed.id(), prompt_id);
}

// MP-08 / MP-11: OpenCode's window at home asks the worker that runs the agent. No message
// carries the server's password.
#[tokio::test]
async fn a_request_of_opencodes_window_goes_to_the_worker_that_runs_the_agent() {
    use crate::local::{
        LocalDaemonResponse, NativeProviderServerRequest, NativeServerOperation, NativeServerResult,
    };

    let mut home = leased_home("leased-route-window").await;
    let owner = home
        .state
        .owned
        .agent_store
        .get_agent(&home.agent_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    let operation = NativeServerOperation::Request {
        method: "GET".into(),
        path: "/api/session/ses_1".into(),
        body: None,
    };
    let ask = NativeProviderServerRequest {
        session_id: home.session_id.clone(),
        agent_id: home.agent_id.clone(),
        operation: operation.clone(),
    };
    let answer = NativeServerResult::Response {
        status: 200,
        body: "{}".into(),
    };
    let call = home.state.native_provider_server_for_client(&owner, ask);
    let reply = home
        .rig
        .answer(|_| RelayPeerResponse::LeasedNativeProviderServer {
            result: answer.clone(),
        });
    let (result, request) = tokio::join!(call, reply);
    assert_eq!(
        result.unwrap(),
        LocalDaemonResponse::NativeProviderServer {
            result: answer.clone()
        }
    );
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        serde_json::json!({
            "kind": "leased_native_provider_server", "leased_agent_id": LEASED_AGENT,
            "operation": serde_json::to_value(&operation).unwrap(),
        })
    );

    // Neither kernel needs to remember the window. A home kernel that restarted passes on a
    // stream it has never seen, and a worker that restarted says that the stream has ended.
    let read = NativeProviderServerRequest {
        session_id: home.session_id.clone(),
        agent_id: home.agent_id.clone(),
        operation: NativeServerOperation::ReadEvents {
            stream_id: "from-before".into(),
            after: 7,
            wait_ms: 4_000,
        },
    };
    let ended = NativeServerResult::Events {
        events: Vec::new(),
        next: 7,
        ended: true,
    };
    let call = home.state.native_provider_server_for_client(&owner, read);
    let reply = home
        .rig
        .answer(|_| RelayPeerResponse::LeasedNativeProviderServer {
            result: ended.clone(),
        });
    let (result, _) = tokio::join!(call, reply);
    assert_eq!(
        result.unwrap(),
        LocalDaemonResponse::NativeProviderServer {
            result: ended.clone()
        }
    );
}

// MP-08 / MP-11: whether the worker still knows the agent without a run, or came back without its
// leases, the window reads the one code on which it has the run started again.
#[tokio::test]
async fn a_worker_without_the_run_or_the_lease_lets_the_window_start_it_again() {
    use crate::local::{NativeProviderServerRequest, NativeServerOperation};

    for refusal in [
        DaemonError::MachineRequest {
            code: "native_provider_not_running".into(),
            message: "no run".into(),
        },
        DaemonError::LeasedAgentNotFound {
            leased_agent_id: LEASED_AGENT.into(),
        },
    ] {
        // A refusal makes the home forget the worker's key, so each case has its own worker.
        let mut home = leased_home("leased-route-window-restart").await;
        let owner = home
            .state
            .owned
            .agent_store
            .get_agent(&home.agent_id)
            .unwrap()
            .owner_user_id()
            .to_string();
        let ask = NativeProviderServerRequest {
            session_id: home.session_id.clone(),
            agent_id: home.agent_id.clone(),
            operation: NativeServerOperation::OpenEvents,
        };
        let call = home.state.native_provider_server_for_client(&owner, ask);
        let reply = home.rig.serve(|_| async { Err(refusal) });
        let (result, ()) = tokio::join!(call, reply);
        assert!(
            matches!(&result, Err(DaemonError::MachineRequest { code, .. }) if code == "native_provider_not_running"),
            "{result:?}"
        );
    }
}
