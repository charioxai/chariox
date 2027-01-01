//! Row 2774: a borrow asks Cloud where the other machine is. While Cloud is slow or silent that
//! takes minutes, and nothing else in the Room may wait for it.
use super::*;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::Notify;

#[derive(Clone, Copy)]
enum Cloud {
    /// Takes every question and answers none.
    Silent,
    /// Answers every question with an error.
    Failing,
}

struct Home {
    state: KernelRuntimeState,
    runtime: SessionRuntime,
    messages: crate::runtime::agent_actor::AgentRuntime,
    lead: String,
    session_projection: SessionStateProjectionStore,
    room: String,
    /// Cloud was asked.
    asked: Arc<Notify>,
    /// Cloud, gone with every open question once it is aborted.
    cloud: tokio::task::JoinHandle<()>,
    worktree: crate::test_support::TestWorktree,
}

async fn home(label: &str, cloud: Cloud) -> Home {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Notify::new());
    let cloud = {
        let asked = Arc::clone(&asked);
        tokio::spawn(async move {
            let mut unanswered = Vec::new();
            while let Ok((mut question, _)) = listener.accept().await {
                asked.notify_one();
                if matches!(cloud, Cloud::Failing) {
                    let _ = question
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                }
                unanswered.push(question);
            }
        })
    };
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = false;
    // The pause after a failed relay is kept by address: each test has one of its own.
    let relay_url = format!("wss://{label}.relay.example.test");
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("synthetic-relay-token".into());
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url,
        relay_url,
        account_id: "account-fixture".into(),
        user_id: "user-fixture".into(),
        realm_id: "realm-fixture".into(),
        machine_id: Some("machine-fixture".into()),
        kernel_credential: Some("synthetic-kernel-credential".into()),
        kernel_public_key_thumbprint: Some("synthetic-kernel-key".into()),
        ..Default::default()
    });
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config).expect("daemon should boot"),
    ));
    let (room, lead, terminal_stream, session_projection) = {
        let mut app = app.lock().await;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let provider = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "slow-structured",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("the local agent has a provider");
        app.update_provider_run_projection(provider);
        let snapshot = crate::app::KernelSessionReadService::new(&app)
            .session_snapshot(session.id())
            .expect("the local agent is visible");
        app.session_state_projection_store()
            .update(snapshot.clone());
        app.agent_runtime_projection_store()
            .update_session(&snapshot);
        (
            session.id().to_string(),
            agent.id().to_owned(),
            app.terminal_stream_store(),
            app.session_state_projection_store(),
        )
    };
    let state = owned_runtime_state(&app).await;
    let focus = FocusedAgentProjection::default();
    let agents = app.lock().await.agent_runtime_projection_store();
    let messages = crate::runtime::agent_actor::AgentRuntime::new(
        state.clone(),
        crate::provider::ProviderRunOperationLanes::default(),
        focus.clone(),
        session_projection.clone(),
        agents.clone(),
        app.lock().await.prompt_state_owner(),
        crate::session::PromptIdAllocator::default(),
    );
    let runtime = SessionRuntime::with_queue_limit_and_focus_projection(
        state.clone(),
        4,
        focus,
        session_projection.clone(),
        agents,
        terminal_stream,
    );
    Home {
        state,
        runtime,
        messages,
        lead,
        session_projection,
        room,
        asked,
        cloud,
        worktree,
    }
}

type Answer = Result<LocalDaemonResponse, DaemonError>;

impl Home {
    fn send(&self, name: &str, request: LocalDaemonRequest) -> tokio::task::JoinHandle<Answer> {
        let runtime = self.runtime.clone();
        let command = KernelCommand::from_local_request(name, None, None, &request);
        tokio::spawn(async move { runtime.dispatch_session_command(command, request).await })
    }

    fn agent(&self, alias: &str, machine: Option<&str>) -> crate::local::SpawnAgentRequest {
        crate::local::SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: self.room.clone(),
            alias: Some(alias.to_string()),
            provider: Some("dev-stub".to_string()),
            model: Some("default".to_string()),
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: Some(self.worktree.path().display().to_string()),
            kernel_ref: machine.map(str::to_owned),
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }
    }

    /// A borrow that now waits for Cloud.
    async fn borrow_that_waits(&self) -> tokio::task::JoinHandle<Answer> {
        let borrow = self.send(
            "borrow",
            LocalDaemonRequest::SpawnAgent(self.agent("borrowed", Some("other-machine"))),
        );
        self.cloud_is_asked().await;
        borrow
    }

    async fn cloud_is_asked(&self) {
        timeout(Duration::from_secs(10), self.asked.notified())
            .await
            .expect("the borrow asks Cloud for the machine");
    }

    /// What a client does first to send a message.
    fn attach(&self) -> LocalDaemonRequest {
        LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: self.room.clone(),
            client_id: "person".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        })
    }

    async fn message(&self) {
        let response = self.send("attach", self.attach()).await.unwrap().unwrap();
        let LocalDaemonResponse::SessionAttached { attachment } = response else {
            panic!("expected an attachment");
        };
        let request = crate::local::SubmitPromptRequest {
            session_id: self.room.clone(),
            attachment_id: attachment.id().to_owned(),
            target_agent_id: Some(self.lead.clone()),
            prompt: "continue here".to_owned(),
            attachments: vec![],
        };
        let command = KernelCommand::from_local_request(
            "message",
            None,
            None,
            &LocalDaemonRequest::SubmitPrompt(request.clone()),
        );
        let answer = self
            .messages
            .dispatch_prompt_submit(&command, request)
            .await
            .unwrap();
        assert!(matches!(
            answer,
            LocalDaemonResponse::PromptSubmitted { .. }
        ));
    }

    fn aliases(&self) -> Vec<String> {
        self.session_projection
            .get(&self.room)
            .expect("the Room is shown")
            .agents()
            .iter()
            .filter_map(|agent| agent.alias().map(str::to_owned))
            .collect()
    }
}

/// One question to Cloud waits up to 20 seconds, and a borrow asks several times.
const AT_ONCE: Duration = Duration::from_secs(5);

async fn at_once(what: &str, answer: tokio::task::JoinHandle<Answer>) -> LocalDaemonResponse {
    timeout(AT_ONCE, answer)
        .await
        .unwrap_or_else(|_| panic!("{what} waits for somebody else's borrow"))
        .unwrap()
        .unwrap_or_else(|error| panic!("{what}: {error}"))
}

#[tokio::test]
async fn row2774_a_message_and_a_local_agent_do_not_wait_for_a_borrow() {
    let home = home("borrow-silent-cloud", Cloud::Silent).await;
    let borrow = home.borrow_that_waits().await;

    // Measure both steps a person waits for, and always unblock the lookup on failure.
    let start = std::time::Instant::now();
    let message = home.message();
    tokio::pin!(message);
    let waited = timeout(AT_ONCE, &mut message).await.is_err();
    if waited {
        home.cloud.abort();
        timeout(Duration::from_secs(30), &mut message)
            .await
            .expect("message after Cloud went away");
    }
    eprintln!(
        "attach and submit took {:?}, waited for Cloud: {waited}",
        start.elapsed()
    );
    assert!(!waited, "a message waited for another agent's borrow");
    let local = LocalDaemonRequest::SpawnAgent(home.agent("local", None));
    at_once("a local agent", home.send("local", local)).await;
    assert!(!borrow.is_finished(), "Cloud has not answered yet");

    // Cloud is gone: the borrow ends with an error, and the Room has no half-made agent.
    home.cloud.abort();
    let refused = timeout(Duration::from_secs(30), borrow)
        .await
        .expect("the borrow ends")
        .unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert!(home.aliases().contains(&"local".to_string()));
    assert!(!home.aliases().contains(&"borrowed".to_string()));
}

/// Every question to Cloud is one for the whole kernel, so a second borrow that needs an answer
/// waits for the same one. These two need none: the slice they name does not exist.
#[tokio::test]
async fn row2774_a_borrow_of_another_machine_and_a_batch_do_not_wait_for_a_borrow() {
    let home = home("borrow-second-machine", Cloud::Silent).await;
    let borrow = home.borrow_that_waits().await;
    let elsewhere = |alias: &str| crate::local::SpawnAgentRequest {
        slice_ref: Some("no-such-slice".to_string()),
        ..home.agent(alias, None)
    };
    let second = home.send(
        "second",
        LocalDaemonRequest::SpawnAgent(elsewhere("second")),
    );
    let refused = timeout(AT_ONCE, second)
        .await
        .expect("a borrow of another machine waits for the first one")
        .unwrap();
    assert!(refused.is_err(), "{refused:?}");

    let item = elsewhere("in-a-batch");
    let batch = LocalDaemonRequest::SpawnAgents(crate::local::SpawnAgentsRequest {
        no_subscribe: false,
        session_id: home.room.clone(),
        agents: vec![crate::local::SpawnAgentsRequestItem {
            instructions: None,
            max_context_tokens: None,
            account_profile: None,
            alias: item.alias,
            provider: item.provider,
            model: item.model,
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: item.worktree_id,
            kernel_ref: None,
            slice_ref: item.slice_ref,
            worktree_placement: None,
            metaagent: false,
        }],
    });
    let refused = timeout(AT_ONCE, home.send("batch", batch))
        .await
        .expect("a batch waits for somebody else's borrow")
        .unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert!(!borrow.is_finished(), "Cloud has not answered yet");
    home.cloud.abort();
}

/// The Room does not wait for the borrow to be deleted, and the borrow does not bring it back.
#[tokio::test]
async fn row2774_a_room_deleted_during_a_borrow_stays_deleted() {
    let home = home("borrow-room-deleted", Cloud::Silent).await;
    let borrow = home.borrow_that_waits().await;
    let delete = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: home.room.clone(),
        workspace_id: None,
    });
    at_once("deleting the Room", home.send("delete", delete)).await;
    home.cloud.abort();
    let refused = timeout(Duration::from_secs(30), borrow)
        .await
        .expect("the borrow ends")
        .unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert!(home.session_projection.get(&home.room).is_none());
}

#[tokio::test]
async fn row2774_a_borrow_that_cloud_fails_leaves_the_room_usable() {
    let home = home("borrow-failing-cloud", Cloud::Failing).await;
    let borrow = home.borrow_that_waits().await;
    at_once("a message", home.send("attach", home.attach())).await;
    let refused = timeout(Duration::from_secs(30), borrow)
        .await
        .expect("the borrow ends")
        .unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert!(!home.aliases().contains(&"borrowed".to_string()));
}

#[tokio::test]
async fn row2774_only_a_message_to_the_pending_alias_waits_for_its_result() {
    let home = home("borrow-pending-name", Cloud::Silent).await;
    let borrow = home.borrow_that_waits().await;
    let target = home
        .messages
        .resolve_submit_agent_alias(&home.room, "Borrowed");
    tokio::pin!(target);
    assert!(
        futures_util::poll!(&mut target).is_pending(),
        "the name is still being placed"
    );
    assert!(matches!(
        home.messages
            .resolve_submit_agent_alias(&home.room, "absent")
            .await,
        Err(DaemonError::AgentNotFound { .. })
    ));
    home.cloud.abort();
    assert!(timeout(Duration::from_secs(30), borrow)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(timeout(AT_ONCE, target).await.unwrap().is_err());
}

#[tokio::test]
async fn row2774_outstanding_borrows_share_the_rooms_queue_limit() {
    let home = home("borrow-queue-bound", Cloud::Silent).await;
    let first = home.borrow_that_waits().await;
    let mut pending = Vec::new();
    for index in 0..4 {
        let name = format!("worker-{index}");
        let request = LocalDaemonRequest::SpawnAgent(home.agent(&name, Some(&name)));
        let command = KernelCommand::from_local_request(name, None, None, &request);
        let mut future = Box::pin(home.runtime.dispatch_session_command(command, request));
        assert!(futures_util::poll!(&mut future).is_pending());
        pending.push(future);
    }
    let next = LocalDaemonRequest::SpawnAgent(home.agent("another", Some("elsewhere")));
    let response = timeout(AT_ONCE, home.send("extra", next))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            response,
            Err(DaemonError::LocalTransport {
                operation: "enqueue session kernel command",
                ..
            })
        ),
        "{response:?}"
    );
    at_once("an attachment", home.send("still-free", home.attach())).await;
    home.cloud.abort();
    assert!(first.await.unwrap().is_err());
    for result in pending {
        assert!(result.await.is_err());
    }
}

#[tokio::test]
async fn row2774_a_visible_agent_is_still_pending_until_its_batch_finishes() {
    let home = home("pending-member", Cloud::Silent).await;
    let request = LocalDaemonRequest::SpawnAgent(home.agent("ready", Some("worker")));
    let pending = home
        .state
        .placements
        .begin(&home.room, &request, 4)
        .unwrap();
    // The local store already exposes the first member while its batch can still roll back.
    let local = LocalDaemonRequest::SpawnAgent(home.agent("ready", None));
    at_once("the first member", home.send("first", local)).await;
    let alias = home
        .messages
        .resolve_submit_agent_alias(&home.room, "ready");
    tokio::pin!(alias);
    assert!(futures_util::poll!(&mut alias).is_pending());
    drop(pending);
    assert!(alias.await.is_ok());
    home.cloud.abort();
}

#[tokio::test]
async fn row2774_a_named_list_waits_for_a_placement_too() {
    let home = home("pending-list", Cloud::Silent).await;
    let request = LocalDaemonRequest::SpawnAgent(home.agent("incoming", Some("worker")));
    let pending = home
        .state
        .placements
        .begin(&home.room, &request, 4)
        .unwrap();
    let (room, lead) = home
        .state
        .session_agent_snapshot(&home.room, &home.lead)
        .unwrap();
    let sending = home.state.handle_send_agent_message_runtime_tool(
        &room,
        &lead,
        serde_json::json!({"agents":["incoming"], "message":"hello", "origin_prompt_id":"list-turn"}),
    );
    tokio::pin!(sending);
    assert!(futures_util::poll!(&mut sending).is_pending());
    drop(pending);
    let _refused = timeout(AT_ONCE, sending).await.unwrap();
    home.cloud.abort();
}

#[tokio::test]
async fn row2774_a_cancelled_request_does_not_start_a_cloud_lookup() {
    use crate::runtime::session_actor::{placements::BorrowOrigin, store::SessionRuntimeStore};
    let home = home("withdrawn-before-lookup", Cloud::Silent).await;
    let mut state = home.state.clone();
    state.borrow_origin = Some(BorrowOrigin {
        focus_generation: 0,
        turn: None,
        caller: std::sync::Weak::new(),
    });
    let store = SessionRuntimeStore::new(state);
    let agent = home.agent("withdrawn", Some("other-machine"));
    let owner = home
        .state
        .owned
        .session_store
        .get_session(&home.room)
        .unwrap()
        .owner_user_id()
        .to_string();
    tokio::select! {
        (result,_) = store.spawn_agent(agent,owner,None,None,None) => {
            assert_eq!(result.unwrap_err().to_string(),crate::runtime::start_gate::cancelled().to_string());
        }
        _ = home.asked.notified() => panic!("a cancelled request asked Cloud for a worker"),
    }
    home.cloud.abort();
}
