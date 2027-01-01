use super::*;

fn run_agent_message_test_with_large_stack<F, Fut>(name: &'static str, test: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .expect("agent message test runtime should build")
                .block_on(test());
        })
        .expect("agent message test thread should spawn")
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

fn start_agent_message_sender_turn(
    app: &mut DaemonApp,
    session_id: &str,
    sender_id: &str,
) -> String {
    let attachment = crate::app::KernelSessionService::new(app)
        .attach(crate::attachment::AttachRequest::new(
            session_id,
            format!("sender-turn-{sender_id}"),
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("sender should attach");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        sender_id,
        "sender task",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session_id, prompt, false)
        .expect("sender turn should start")
    else {
        panic!("sender turn must start");
    };
    prompt.id().to_string()
}

#[test]
fn runtime_mcp_agents_can_message_and_steer_each_other_by_unique_alias() {
    run_agent_message_test_with_large_stack("agent-message-alias", || {
        runtime_mcp_agents_can_message_and_steer_each_other_by_unique_alias_inner()
    });
}

async fn runtime_mcp_agents_can_message_and_steer_each_other_by_unique_alias_inner() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-agent-messaging",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let _attachment_cleanup = crate::test_support::TestTempPath::in_shared_directory(
        crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_root(
            session.id(),
            "placeholder",
        )
        .parent()
        .expect("attachment root has session dir")
        .to_path_buf(),
    );
    let sender = app
        .agents_mut()
        .alias_agent(sender.id(), Some("router".to_string()))
        .expect("sender alias should update");
    let reviewer = spawn_test_agent(&mut app, session.id(), "reviewer", "dev-stub");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    let reviewer_run = launch_test_provider(
        &mut app,
        session.id(),
        reviewer.id(),
        "dev-stub",
        "dev-stub",
        "reviewer-model",
    );
    let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
    let sender_token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender run should expose runtime MCP auth")
        .to_string();
    let reviewer_token = reviewer_run
        .runtime_mcp_auth_token()
        .expect("reviewer run should expose runtime MCP auth")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let specs = router
        .runtime_state
        .runtime_tool_specs_for_auth_token(&sender_token);
    assert!(
        specs
            .iter()
            .any(|spec| { spec.name == crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL }),
        "regular agents should receive the agent messaging tool"
    );
    assert!(specs
        .iter()
        .any(|spec| { spec.name == crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL }));
    assert!(specs
        .iter()
        .any(|spec| { spec.name == crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL }));

    let listed = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &sender_token,
            "mcp__chariox__list_session_agents",
            serde_json::json!({}),
        )
        .await
        .expect("session agent discovery should dispatch");
    assert!(listed.ok, "{:?}", listed.payload);
    assert_eq!(
        listed.payload["agents"]
            .as_array()
            .expect("agents should be an array")
            .len(),
        2
    );
    let listed_reviewer = listed.payload["agents"]
        .as_array()
        .expect("agents should be an array")
        .iter()
        .find(|agent| agent["alias"] == "reviewer")
        .expect("reviewer should be discoverable");
    assert_eq!(listed_reviewer["provider"], "dev-stub");
    assert_eq!(listed_reviewer["model"], "reviewer-model");
    // The listing row is compact: where an agent runs, its address and whether it is the caller
    // come from its detail.
    let reviewer_id = listed_reviewer["id"]
        .as_str()
        .expect("the row names the agent");
    let detail = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &sender_token,
            "mcp__chariox__get_session_agent",
            serde_json::json!({"agent": reviewer_id}),
        )
        .await
        .expect("session agent detail should dispatch");
    assert!(detail.ok, "{:?}", detail.payload);
    let detail = &detail.payload["agent"];
    assert_eq!(detail["address"], "@reviewer");
    assert_eq!(detail["provider"], "dev-stub");
    assert_eq!(detail["model"], "reviewer-model");
    assert_eq!(detail["location"]["kind"], "local");
    assert_eq!(detail["is_self"], false);

    let first = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &sender_token,
            "mcp__chariox__send_agent_message",
            serde_json::json!({
                "agent": "@REVIEWER",
                "message": "Inspect package.json and report the package name.",
                "origin_prompt_id": sender_prompt_id,
                "attachments": [{
                    "url": "data:image/png;base64,aGVsbG8=",
                    "mime": "image/png",
                    "filename": "diagram.png",
                    "contents_base64": "aGVsbG8="
                }],
                "idempotency_key": "review-package-name"
            }),
        )
        .await
        .expect("agent message should dispatch");
    assert!(first.ok, "{:?}", first.payload);
    assert_eq!(first.payload["status"], "started");
    assert_eq!(first.payload["target_agent_id"], reviewer.id());
    assert_eq!(first.payload["attachment_count"], 1);
    let reviewer_prompt_id = {
        let guard = app.lock().await;
        let session = guard.sessions().get_session(session.id()).unwrap();
        guard
            .prompt_state_owner()
            .active_prompt_for_agent(&session, reviewer.id())
            .expect("reviewer message should be active")
            .id()
            .to_string()
    };

    let retried = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &sender_token,
            "mcp__chariox__send_agent_message",
            serde_json::json!({
                "agent": "@REVIEWER",
                "message": "Inspect package.json and report the package name.",
                "origin_prompt_id": sender_prompt_id,
                "attachments": [{
                    "url": "data:image/png;base64,aGVsbG8=",
                    "mime": "image/png",
                    "filename": "diagram.png",
                    "contents_base64": "aGVsbG8="
                }],
                "idempotency_key": "review-package-name"
            }),
        )
        .await
        .expect("idempotent agent message retry should replay");
    assert!(retried.ok, "{:?}", retried.payload);
    assert_eq!(retried.payload["prompt_id"], first.payload["prompt_id"]);

    let second = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &sender_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": reviewer.agent_ref(),
                "message": "Then report whether the package is private.",
                "origin_prompt_id": sender_prompt_id,
            }),
        )
        .await
        .expect("busy target message should steer into the active turn");
    assert!(second.ok, "{:?}", second.payload);
    assert_eq!(second.payload["status"], "steered");

    let inspected = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &sender_token,
            crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
            serde_json::json!({ "agent": "@REVIEWER" }),
        )
        .await
        .expect("session agent inspection should dispatch");
    assert!(inspected.ok, "{:?}", inspected.payload);
    assert_eq!(inspected.payload["agent"]["id"], reviewer.id());
    assert_eq!(inspected.payload["agent"]["has_active_prompt"], true);
    assert_eq!(inspected.payload["agent"]["queued_prompt_count"], 0);
    assert_eq!(
        inspected.payload["agent"]["extensions"]["mcps"],
        serde_json::json!([])
    );
    assert!(inspected.payload["agent"]
        .get("provider_resume_state")
        .is_none());
    assert!(inspected.payload["agent"].get("relay_token").is_none());

    app.lock()
        .await
        .prompt_owner_complete_active_prompt_only(session.id(), sender.id())
        .expect("sender turn should finish before the reviewer replies");

    let reply = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &reviewer_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": "router",
                "message": "The review has started.",
                "origin_prompt_id": reviewer_prompt_id,
            }),
        )
        .await
        .expect("reviewer should be able to message the original sender");
    assert!(reply.ok, "{:?}", reply.payload);
    assert_eq!(reply.payload["status"], "started");
    assert_eq!(reply.payload["target_agent_id"], sender.id());

    let snapshot = router
        .runtime_state
        .session_snapshot(session.id())
        .await
        .expect("session should remain readable");
    let reviewer_prompt = snapshot
        .active_prompt_for_agent(reviewer.id())
        .expect("reviewer should have an active agent message");
    assert_eq!(
        reviewer_prompt.prompt(),
        "agent router message:\n\nInspect package.json and report the package name."
    );
    assert_eq!(reviewer_prompt.attachments().len(), 1);
    assert_eq!(reviewer_prompt.attachments()[0].mime(), "image/png");
    assert_eq!(
        reviewer_prompt.attachments()[0].filename(),
        Some("diagram.png")
    );
    let diagram_path = crate::provider::prompt_attachments::resolve_local_attachment_path(
        reviewer_prompt.attachments()[0].url(),
    )
    .expect("inline image attachment should materialize to a local file");
    assert_eq!(
        std::fs::read(&diagram_path).expect("materialized diagram should exist on disk"),
        b"hello"
    );
    assert!(reviewer_prompt
        .hidden_system_context()
        .contains("chariox.send_agent_message"));
    assert_eq!(
        snapshot
            .queued_prompts_for_agent(reviewer.id())
            .expect("reviewer queue should exist")
            .front()
            .map(|prompt| prompt.prompt()),
        None
    );
    assert_eq!(
        snapshot
            .queued_prompts_for_agent(reviewer.id())
            .map(|prompts| prompts.len()),
        Some(0),
        "the idempotent retry must not append a duplicate prompt"
    );
    assert_eq!(
        snapshot
            .active_prompt_for_agent(sender.id())
            .map(|prompt| prompt.prompt()),
        Some("agent reviewer message:\n\nThe review has started.")
    );
}

#[test]
fn agent_message_can_start_a_human_stopped_target() {
    run_agent_message_test_with_large_stack("agent-message-stopped-target", || async {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-stopped",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("session should create");
        let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
        let sender_run = launch_test_provider(
            &mut app,
            session.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        launch_test_provider(
            &mut app,
            session.id(),
            target.id(),
            "dev-stub",
            "dev-stub",
            "target-model",
        );
        let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "human-stopped-target",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("human should attach");
        let active = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            target.id(),
            "original task",
            crate::session::PromptStatus::Queued,
        );
        assert!(matches!(
            app.prompt_owner_submit_prepared_prompt(session.id(), active, false)
                .expect("target should start"),
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));
        app.prompt_owner_cancel_active_prompt_only(session.id(), target.id())
            .expect("human stop should cancel the target");
        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender needs runtime MCP auth")
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let result = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "resume automatically",
                    "origin_prompt_id": sender_prompt_id,
                }),
            )
            .await
            .expect("stopped target should accept a legitimate message");
        assert!(result.ok);
        assert_eq!(result.payload["status"], "started");
        let snapshot = router
            .runtime_state
            .session_snapshot(session.id())
            .await
            .expect("session should remain readable");
        assert!(snapshot.active_prompt_for_agent(target.id()).is_some());
        assert_eq!(
            snapshot
                .queued_prompts_for_agent(target.id())
                .map(|queue| queue.len())
                .unwrap_or(0),
            0,
        );
    });
}

// AO-PEER-LIFECYCLE: a message to a peer the person stopped waits for the person's next prompt;
// the sender is told so in the tool result instead of seeing a bare "durable".
#[test]
fn durable_message_to_an_owner_stopped_peer_tells_the_sender_it_is_held() {
    run_agent_message_test_with_large_stack("agent-message-owner-stopped-held", || async {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-owner-stopped",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("session should create");
        let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
        let sender_run = launch_test_provider(
            &mut app,
            session.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        launch_test_provider(
            &mut app,
            session.id(),
            target.id(),
            "dev-stub",
            "dev-stub",
            "target-model",
        );
        let sender_prompt_id = app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(sender.id())
            .expect("the room fixture turn is running")
            .id()
            .to_string();
        // The fixture runs a turn for the target too; the person stops it.
        let target_prompt_id = app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(target.id())
            .expect("the room fixture turn is running")
            .id()
            .to_string();
        app.prompt_owner_cancel_active_prompt_only(session.id(), target.id())
            .expect("the person's stop should cancel the target");
        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender needs runtime MCP auth")
            .to_string();
        let store = app.durable_state_store();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let crate::durable_state::agent_lifecycle::Outcome::Task(task) = store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session.id().into(),
                agent: target.id().into(),
                prompt: target_prompt_id,
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .expect("the target's turn should be recorded")
        else {
            panic!("begin returns the task");
        };
        store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::CancelTask {
                    task: task.task_id,
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    revision: task.revision,
                },
            )
            .expect("the person's stop should be recorded");
        // The agent is told of the stop only when the person next prompts it.
        store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Expire {
                room: session.id().into(),
                agent: target.id().into(),
                sequence: 1,
            })
            .expect("the stop notice should retire");
        let result = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "status please",
                    "origin_prompt_id": sender_prompt_id,
                }),
            )
            .await
            .expect("the message should be accepted");
        assert!(result.ok);
        assert_eq!(result.payload["status"], "queued");
        assert_eq!(result.payload["held"], true, "{}", result.payload);
        assert!(
            result.payload["note"].as_str().is_some_and(|note| note
                .contains("stopped by its owner")
                && note.contains("next prompt")),
            "{}",
            result.payload
        );
    });
}

// MP-08/MP-09/MP-10/MP-11 A12-S04: a message to a peer whose selected account cannot start work is
// refused to the sender at the tool boundary, never left durable and pending behind its goal.
#[test]
fn durable_message_to_unauthenticated_peer_is_refused_to_the_sender() {
    run_agent_message_test_with_large_stack("agent-message-unauthenticated-peer", || async {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-unauthenticated",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("session should create");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Unavailable",
            )
            .expect("unavailable account should register");
        app.provider_account_profile_registry()
            .mark_logged_out(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
            )
            .expect("account should log out");
        let target = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "codex")
                    .with_alias("target")
                    .with_account_profile(profile.profile_id.clone()),
            )
            .expect("target should spawn");
        let sender_run = launch_test_provider(
            &mut app,
            session.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        let sender_prompt_id = app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(sender.id())
            .expect("the room fixture turn is running")
            .id()
            .to_string();
        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender needs runtime MCP auth")
            .to_string();
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
        let refusal = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "read the README",
                    "origin_prompt_id": sender_prompt_id,
                    "reply_requested": true,
                }),
            )
            .await
            .expect_err("a peer that cannot start work must refuse the message");
        assert!(
            refusal.to_string().contains("not authenticated"),
            "{refusal}"
        );
        assert!(
            app.lock()
                .await
                .durable_state_store()
                .agent_inbox(session.id(), target.id(), 0)
                .unwrap()
                .is_empty(),
            "no durable event may wait behind the sender's goal"
        );
    });
}

// MP-08/MP-09/MP-10/MP-11 A12-S04: a refused message to a delegate that cannot start must also close
// the sender's delegate obligation, or the turn ends twice with an open obligation and blocks.
#[test]
fn refused_message_to_unstartable_delegate_closes_its_obligation_and_the_turn_ends() {
    run_agent_message_test_with_large_stack("agent-message-refused-delegate", || async {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-refused-delegate",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("session should create");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Unavailable",
            )
            .expect("unavailable account should register");
        app.provider_account_profile_registry()
            .mark_logged_out(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
            )
            .expect("account should log out");
        let sender_run = launch_test_provider(
            &mut app,
            session.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        let sender_prompt_id = app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(sender.id())
            .expect("the room fixture turn is running")
            .id()
            .to_string();
        let delegate = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "codex")
                    .with_alias("delegate")
                    .with_account_profile(profile.profile_id.clone())
                    .with_parent_agent_id(sender.id()),
            )
            .expect("delegate should spawn");
        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender needs runtime MCP auth")
            .to_string();
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
        let refusal = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": delegate.id(),
                    "message": "read the README",
                    "origin_prompt_id": sender_prompt_id,
                    "reply_requested": true,
                }),
            )
            .await
            .expect_err("a delegate that cannot start work must refuse the message");
        assert!(
            refusal.to_string().contains("not authenticated"),
            "{refusal}"
        );
        let guard = app.lock().await;
        let store = guard.durable_state_store();
        let task = store
            .agent_tasks(Some(session.id()), Some(sender.id()))
            .unwrap()
            .pop()
            .expect("the sender's turn has a task");
        let delegate_obligation = task
            .obligations
            .iter()
            .find(|o| o.kind == "delegate")
            .expect("the spawn registered a delegate obligation");
        assert_eq!(
            delegate_obligation.status, "failed",
            "a definite refusal must close the delegate obligation as failed: {:?}",
            task.obligations
        );
        let lost = store
            .agent_inbox(session.id(), sender.id(), 0)
            .unwrap()
            .into_iter()
            .find(|e| e.kind == "source_lost")
            .expect("the sender is told that its delegate is gone");
        assert_eq!(lost.payload["public_answer"]["reason"], "failed_start");
        store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Ack {
                room: session.id().into(),
                agent: sender.id().into(),
                sequence: lost.sequence,
                handled: true,
                now: crate::session::unix_epoch_ms(),
                reader: None,
            })
            .expect("the sender handles the loss");
        let settle = |has_answer| {
            store.agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
                room: session.id().into(),
                agent: sender.id().into(),
                prompt: sender_prompt_id.clone(),
                run: sender_run.id().into(),
                has_answer,
                cancelled: false,
                now: crate::session::unix_epoch_ms(),
            })
        };
        let crate::durable_state::agent_lifecycle::Outcome::Settled { task, correction } =
            settle(true).unwrap()
        else {
            panic!("settlement outcome")
        };
        assert!(!correction, "no correction turn is needed: {}", task.reason);
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Done,
            "{}",
            task.reason
        );
    });
}

#[test]
fn settled_sender_cannot_start_a_new_agent_turn_with_old_tool_credentials() {
    run_agent_message_test_with_large_stack("agent-message-settled-sender", || async {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-settled-sender",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("session should create");
        let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
        let sender_run = launch_test_provider(
            &mut app,
            session.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        launch_test_provider(
            &mut app,
            session.id(),
            target.id(),
            "dev-stub",
            "dev-stub",
            "target-model",
        );
        let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
        app.prompt_owner_complete_active_prompt_only(session.id(), sender.id())
            .expect("sender turn should finish");
        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender needs runtime MCP auth")
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let result = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "late tool call",
                    "origin_prompt_id": sender_prompt_id,
                }),
            )
            .await
            .expect("late call should return a clear rejection");
        assert!(!result.ok);
        // Row 30: the refusal names the next step, not only the failure.
        assert_eq!(
            result.payload["error"].as_str(),
            Some("sender has no running turn. Send the message from a running turn using the origin_prompt_id supplied for that turn."),
            "{}",
            result.payload
        );
        let snapshot = router
            .runtime_state
            .session_snapshot(session.id())
            .await
            .expect("session should remain readable");
        assert!(snapshot.active_prompt_for_agent(target.id()).is_none());
        assert_eq!(
            snapshot
                .queued_prompts_for_agent(target.id())
                .map(|queue| queue.len())
                .unwrap_or(0),
            0,
        );
    });
}

#[test]
fn message_from_previous_turn_cannot_start_a_target_during_successor_turn() {
    run_agent_message_test_with_large_stack("agent-message-previous-turn", || async {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-previous-turn",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("session should create");
        let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
        let sender_run = launch_test_provider(
            &mut app,
            session.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        launch_test_provider(
            &mut app,
            session.id(),
            target.id(),
            "dev-stub",
            "dev-stub",
            "target-model",
        );
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "message-previous-turn-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("client should attach");
        let first = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            sender.id(),
            "first turn",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt: first } = app
            .prompt_owner_submit_prepared_prompt(session.id(), first, false)
            .expect("first turn should start")
        else {
            panic!("first turn must start");
        };
        let first_id = first.id().to_string();
        app.prompt_owner_complete_active_prompt_only(session.id(), sender.id())
            .expect("first turn should finish");
        let second = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            sender.id(),
            "second turn",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt: second } = app
            .prompt_owner_submit_prepared_prompt(session.id(), second, false)
            .expect("second turn should start")
        else {
            panic!("second turn must start");
        };
        let second_id = second.id().to_string();
        let target_prompt = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            target.id(),
            "target work",
            crate::session::PromptStatus::Queued,
        );
        assert!(matches!(
            app.prompt_owner_submit_prepared_prompt(session.id(), target_prompt, false)
                .expect("target should start"),
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));
        app.prompt_owner_cancel_active_prompt_only(session.id(), target.id())
            .expect("human should stop target");
        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender needs runtime MCP auth")
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let stale = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "old turn must not restart target",
                    "origin_prompt_id": first_id,
                }),
            )
            .await
            .expect("late T1 call should return a rejection");
        assert!(
            !stale.ok,
            "late T1 call started target: {:?}",
            stale.payload
        );
        // Row 30: a stale sender is told the current turn and how to retry.
        assert_eq!(
            stale.payload["error"].as_str().map(str::to_owned),
            Some(format!("stale sender turn. The current turn is `{second_id}`. Retry send_agent_message with origin_prompt_id set to `{second_id}`.")),
            "{}",
            stale.payload
        );
        let snapshot = router
            .runtime_state
            .session_snapshot(session.id())
            .await
            .expect("session should remain");
        assert!(snapshot.active_prompt_for_agent(target.id()).is_none());

        let current = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "current turn may restart target",
                    "origin_prompt_id": second_id,
                }),
            )
            .await
            .expect("current T2 call should dispatch");
        assert!(current.ok, "{:?}", current.payload);
        assert_eq!(current.payload["status"], "started");
    });
}

#[test]
fn agent_message_to_busy_provider_does_not_queue_a_user_prompt() {
    run_agent_message_test_with_large_stack("agent-message-busy", || {
        agent_message_to_busy_provider_does_not_queue_a_user_prompt_inner()
    });
}

async fn agent_message_to_busy_provider_does_not_queue_a_user_prompt_inner() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "message-direct",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    launch_test_provider(
        &mut app,
        session.id(),
        target.id(),
        "dev-stub",
        "dev-stub",
        "target-model",
    );
    let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-message-direct",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("test client should attach");
    let active = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        target.id(),
        "active task",
        crate::session::PromptStatus::Queued,
    );
    assert!(matches!(
        app.prompt_owner_submit_prepared_prompt(session.id(), active, false)
            .expect("target should start a prompt"),
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender needs runtime MCP auth");
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": target.id(),
                "message": "new information",
                "origin_prompt_id": sender_prompt_id,
            }),
        )
        .await
        .expect("agent message should dispatch");
    assert!(result.ok, "{:?}", result.payload);
    assert_eq!(result.payload["status"], "steered");
    let snapshot = router
        .runtime_state
        .session_snapshot(session.id())
        .await
        .expect("session should remain readable");
    assert_eq!(
        snapshot
            .queued_prompts_for_agent(target.id())
            .map(|queue| queue.len()),
        Some(0),
        "agent messages must never become queued user prompts"
    );
    let mut delivered = false;
    for _ in 0..40 {
        delivered = app
            .lock()
            .await
            .terminal()
            .input_records()
            .iter()
            .any(|record| String::from_utf8_lossy(&record.bytes).contains("new information"));
        if delivered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(delivered, "active provider must receive the agent message");
}

#[tokio::test]
async fn agent_message_during_provider_startup_does_not_enter_the_user_queue() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "message-provider-startup",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-message-provider-startup",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("test client should attach");
    let active = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        target.id(),
        "starting task",
        crate::session::PromptStatus::Queued,
    );
    assert!(matches!(
        app.prompt_owner_submit_prepared_prompt(session.id(), active, false)
            .expect("target should start a prompt"),
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender needs runtime MCP auth");
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": target.id(),
                "message": "new information",
                "origin_prompt_id": sender_prompt_id,
            }),
        )
        .await;
    let snapshot = router
        .runtime_state
        .session_snapshot(session.id())
        .await
        .expect("session should remain readable");
    assert_eq!(
        snapshot
            .queued_prompts_for_agent(target.id())
            .map(|queue| queue.len()),
        Some(0),
        "agent messages must never become queued user prompts"
    );
    assert!(result.is_err(), "provider startup must not claim delivery");
}

/// Reviewer P1 (row 30): the sender's turn T1 ends and T2 starts while its send waits for the
/// target's provider lane. The send is refused at the final check, naming T2 and the retry.
#[test]
fn a_send_whose_sender_turn_changed_while_it_waited_names_the_successor() {
    run_agent_message_test_with_large_stack("agent-message-successor-turn", || {
        a_send_whose_sender_turn_changed_while_it_waited_names_the_successor_inner()
    });
}

async fn a_send_whose_sender_turn_changed_while_it_waited_names_the_successor_inner() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "message-successor-turn",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    let target_run = launch_test_provider(
        &mut app,
        session.id(),
        target.id(),
        "dev-stub",
        "dev-stub",
        "target-model",
    );
    let first_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-message-successor-turn",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("test client should attach");
    let target_work = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        target.id(),
        "target work",
        crate::session::PromptStatus::Queued,
    );
    assert!(matches!(
        app.prompt_owner_submit_prepared_prompt(session.id(), target_work, false)
            .expect("target should start"),
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let sender_token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender needs runtime MCP auth")
        .to_string();
    let session_id = session.id().to_string();
    let sender_id = sender.id().to_string();
    let attachment_id = attachment.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let lane = router.provider_runtime_lanes.acquire(target_run.id()).await;
    let acquire_probe = router
        .provider_runtime_lanes
        .notify_on_next_acquire_for_tests(target_run.id());
    let runtime = router.runtime_state.clone();
    let send = tokio::spawn(async move {
        runtime
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": target.id(),
                    "message": "SUCCESSOR_TURN_PROOF",
                    "origin_prompt_id": first_id,
                }),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), acquire_probe.notified())
        .await
        .expect("the send should wait for the target's provider lane");
    let second_id = {
        let mut app = app.lock().await;
        app.prompt_owner_complete_active_prompt_only(&session_id, &sender_id)
            .expect("T1 should end while the send waits");
        let second = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            &attachment_id,
            &sender_id,
            "second turn",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(&session_id, second, false)
            .expect("T2 should start")
        else {
            panic!("T2 must start");
        };
        prompt.id().to_string()
    };
    drop(lane);
    let refused = send
        .await
        .expect("send task should join")
        .expect("the stale send returns a refusal");
    assert!(!refused.ok, "{}", refused.payload);
    assert_eq!(
        refused.payload["error"].as_str().map(str::to_owned),
        Some(format!("stale sender turn. The current turn is `{second_id}`. Retry send_agent_message with origin_prompt_id set to `{second_id}`.")),
        "{}",
        refused.payload
    );
    let delivered = router
        .operational_history_store
        .load_session_events(&session_id, None)
        .expect("history should remain readable")
        .into_iter()
        .filter(|event| {
            event
                .content
                .as_deref()
                .is_some_and(|content| content.contains("SUCCESSOR_TURN_PROOF"))
        })
        .count();
    assert_eq!(delivered, 0, "the stale send reached the target");
}

#[test]
fn failed_local_agent_message_delivery_can_retry_the_same_idempotency_key() {
    run_agent_message_test_with_large_stack("agent-message-retry", || {
        failed_local_agent_message_delivery_can_retry_the_same_idempotency_key_inner()
    });
}

async fn failed_local_agent_message_delivery_can_retry_the_same_idempotency_key_inner() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "message-retry",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    let target_run = launch_test_provider(
        &mut app,
        session.id(),
        target.id(),
        "dev-stub",
        "dev-stub",
        "target-model",
    );
    let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-message-retry",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("test client should attach");
    let first_active = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        target.id(),
        "first task",
        crate::session::PromptStatus::Queued,
    );
    assert!(matches!(
        app.prompt_owner_submit_prepared_prompt(session.id(), first_active, false)
            .expect("first task should start"),
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let sender_token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender needs runtime MCP auth")
        .to_string();
    let session_id = session.id().to_string();
    let target_id = target.id().to_string();
    let attachment_id = attachment.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let lane = router.provider_runtime_lanes.acquire(target_run.id()).await;
    let acquire_probe = router
        .provider_runtime_lanes
        .notify_on_next_acquire_for_tests(target_run.id());
    let args = serde_json::json!({
        "agent": target_id,
        "message": "MESSAGE_RETRY_PROOF",
        "origin_prompt_id": sender_prompt_id,
        "idempotency_key": "retry-after-superseded-turn",
    });
    let runtime = router.runtime_state.clone();
    let first_args = args.clone();
    let first_send = tokio::spawn(async move {
        runtime
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                first_args,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), acquire_probe.notified())
        .await
        .expect("sender should reach the provider lane before the turn settles");
    assert!(
        !first_send.is_finished(),
        "sender must not receive success before provider delivery"
    );
    let completed = app
        .lock()
        .await
        .prompt_owner_complete_active_prompt_only(&session_id, &target_id)
        .expect("first turn should settle while the provider lane is held");
    assert_eq!(completed.prompt(), "first task");
    {
        let guard = app.lock().await;
        let session = guard.sessions().get_session(&session_id).unwrap();
        assert!(guard
            .prompt_state_owner()
            .active_prompt_for_agent(&session, &target_id)
            .is_none());
    }
    drop(lane);
    let first_result = first_send.await.expect("send task should join");
    assert!(
        first_result.is_err(),
        "superseded delivery must fail: {first_result:?}"
    );
    let failed_message_events = router
        .operational_history_store
        .load_session_events(&session_id, Some(&target_id))
        .expect("recipient history should remain readable")
        .into_iter()
        .filter(|event| {
            event.kind == crate::history::HistoryEventKind::UserPrompt
                && event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("MESSAGE_RETRY_PROOF"))
        })
        .count();
    assert_eq!(
        failed_message_events, 0,
        "undelivered agent messages must not appear as user prompts"
    );
    assert_eq!(
        app.lock()
            .await
            .terminal()
            .output_records()
            .iter()
            .filter(|record| {
                record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                    && String::from_utf8_lossy(&record.bytes).contains("MESSAGE_RETRY_PROOF")
            })
            .count(),
        0,
        "undelivered agent messages must not be echoed to terminals"
    );

    let second_active = crate::session::PromptQueueItem::new(
        app.lock().await.sessions_mut().reserve_prompt_id(),
        &attachment_id,
        &target_id,
        "second task",
        crate::session::PromptStatus::Queued,
    );
    assert!(matches!(
        app.lock()
            .await
            .prompt_owner_submit_prepared_prompt(&session_id, second_active, false)
            .expect("second task should start"),
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let token = app
        .lock()
        .await
        .providers()
        .get_run(sender_run.id())
        .expect("sender provider should remain")
        .runtime_mcp_auth_token()
        .expect("sender runtime auth should remain")
        .to_string();
    let retried = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            args,
        )
        .await
        .expect("same idempotency key should retry after failure");
    assert!(retried.ok, "{:?}", retried.payload);
    assert_eq!(retried.payload["status"], "steered");
    let delivered_message_events = router
        .operational_history_store
        .load_session_events(&session_id, Some(&target_id))
        .expect("recipient history should remain readable")
        .into_iter()
        .filter(|event| {
            event.kind == crate::history::HistoryEventKind::UserPrompt
                && event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("MESSAGE_RETRY_PROOF"))
        })
        .count();
    assert_eq!(
        delivered_message_events, 1,
        "only the delivered retry should appear as a prompt"
    );
    assert_eq!(
        app.lock()
            .await
            .terminal()
            .output_records()
            .iter()
            .filter(|record| {
                record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                    && String::from_utf8_lossy(&record.bytes).contains("MESSAGE_RETRY_PROOF")
            })
            .count(),
        1,
        "only the delivered retry should be echoed to terminals"
    );
    assert_eq!(
        app.lock()
            .await
            .terminal()
            .input_records()
            .iter()
            .filter(|record| String::from_utf8_lossy(&record.bytes).contains("MESSAGE_RETRY_PROOF"))
            .count(),
        1,
        "the provider should receive the retried message exactly once"
    );
}

#[tokio::test]
async fn runtime_mcp_agent_message_rejects_reused_idempotency_key_for_different_message() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-agent-message-idempotency",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let target = spawn_test_agent(&mut app, session.id(), "target", "dev-stub");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    launch_test_provider(
        &mut app,
        session.id(),
        target.id(),
        "dev-stub",
        "dev-stub",
        "target-model",
    );
    let sender_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), sender.id());
    let auth_token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender run should expose runtime MCP auth")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let first = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": "target",
                "message": "First message.",
                "origin_prompt_id": sender_prompt_id,
                "idempotency_key": "shared-send"
            }),
        )
        .await
        .expect("first message should dispatch");
    assert!(first.ok, "{:?}", first.payload);

    let conflict = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": "target",
                "message": "Different message.",
                "origin_prompt_id": sender_prompt_id,
                "idempotency_key": "shared-send"
            }),
        )
        .await
        .expect("a reused key with another message should return a structured failure");
    assert!(!conflict.ok, "{:?}", conflict.payload);
    assert!(conflict.payload["error"]
        .as_str()
        .is_some_and(|error| error.contains("already used")));
}

#[tokio::test]
async fn runtime_mcp_agent_message_rejects_unknown_and_self_targets_without_prompt_state() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-agent-message-errors",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let sender_run = launch_test_provider(
        &mut app,
        session.id(),
        sender.id(),
        "dev-stub",
        "dev-stub",
        "sender-model",
    );
    let auth_token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender run should expose runtime MCP auth")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    for agent in ["missing", sender.id()] {
        let result = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &auth_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": agent,
                    "message": "Do not dispatch this.",
                    "origin_prompt_id": "prompt-without-a-running-turn",
                }),
            )
            .await
            .expect("invalid target should return a structured tool failure");
        assert!(!result.ok, "{:?}", result.payload);
    }
    let missing = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
            serde_json::json!({ "agent": "missing" }),
        )
        .await
        .expect("unknown discovery target should return a structured failure");
    assert!(!missing.ok, "{:?}", missing.payload);
    assert!(missing.payload["error"]
        .as_str()
        .is_some_and(|error| error.contains("available agents")));
    let snapshot = router
        .runtime_state
        .session_snapshot(session.id())
        .await
        .expect("session should remain readable");
    assert!(snapshot.active_prompt_for_agent(sender.id()).is_none());
    assert!(snapshot
        .queued_prompts_for_agent(sender.id())
        .into_iter()
        .flatten()
        .next()
        .is_none());
}

#[tokio::test]
async fn runtime_mcp_metaagent_can_message_an_existing_session_agent() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, metaagent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-metaagent-messaging",
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should be created");
    let metaagent = app
        .agents_mut()
        .activate_agent_meta_mode(metaagent.id(), None)
        .expect("agent should enter Meta mode");
    let worker = spawn_test_agent(&mut app, session.id(), "worker", "dev-stub");
    let meta_run = launch_test_provider(
        &mut app,
        session.id(),
        metaagent.id(),
        "dev-stub",
        "dev-stub",
        "meta-model",
    );
    launch_test_provider(
        &mut app,
        session.id(),
        worker.id(),
        "dev-stub",
        "dev-stub",
        "worker-model",
    );
    let meta_prompt_id = start_agent_message_sender_turn(&mut app, session.id(), metaagent.id());
    let auth_token = meta_run
        .runtime_mcp_auth_token()
        .expect("meta run should expose runtime MCP auth")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    assert!(router
        .runtime_state
        .runtime_tool_specs_for_auth_token(&auth_token)
        .iter()
        .any(|spec| { spec.name == crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL }));
    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            serde_json::json!({
                "agent": "worker",
                "message": "Perform the delegated check.",
                "origin_prompt_id": meta_prompt_id,
            }),
        )
        .await
        .expect("Meta agent message should dispatch");
    assert!(result.ok, "{:?}", result.payload);
    assert_eq!(result.payload["status"], "started");
}

#[test]
fn deadline_refuses_later_messages_and_settles_the_queued_message_once() {
    use crate::durable_state::agent_lifecycle::Operation;

    run_agent_message_test_with_large_stack("agent-message-deadline", || async {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (room, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "message-deadline",
                std::env::temp_dir().to_string_lossy(),
            ))
            .unwrap();
        let target = spawn_test_agent(&mut app, room.id(), "deadline-target", "dev-stub");
        let run = launch_test_provider(
            &mut app,
            room.id(),
            sender.id(),
            "dev-stub",
            "dev-stub",
            "sender-model",
        );
        let sender_prompt = app
            .sessions()
            .get_session(room.id())
            .unwrap()
            .active_prompt_for_agent(sender.id())
            .map(|prompt| prompt.id().to_owned())
            .unwrap_or_else(|| start_agent_message_sender_turn(&mut app, room.id(), sender.id()));
        let token = run.runtime_mcp_auth_token().unwrap().to_owned();
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
        let deadline = crate::session::unix_epoch_ms() + 60_000;
        app.lock()
            .await
            .durable_state_store()
            .agent_lifecycle(Operation::SetDeadline {
                room: room.id().into(),
                agent: target.id().into(),
                deadline: Some(deadline),
            })
            .unwrap();

        let send = |message, urgent, reply_requested| {
            router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                    serde_json::json!({
                        "agent": target.id(),
                        "origin_prompt_id": sender_prompt,
                        "message": message,
                        "urgent": urgent,
                        "reply_requested": reply_requested,
                    }),
                )
        };
        let queued = send("Read the deployment notes", false, true)
            .await
            .unwrap();
        assert!(queued.ok);
        let sequence = queued.payload["sequence"].as_u64().unwrap();
        {
            let app = app.lock().await;
            for stopped in [false, true, true] {
                app.durable_state_store()
                    .agent_lifecycle(Operation::ReachDeadline {
                        room: room.id().into(),
                        agent: target.id().into(),
                        now: deadline,
                        stopped,
                    })
                    .unwrap();
            }
        }
        let time = chrono::DateTime::from_timestamp_millis(deadline as i64)
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S UTC");
        for urgent in [false, true] {
            let refused = send("Do not deliver after the deadline", urgent, false)
                .await
                .unwrap();
            assert!(!refused.ok);
            assert_eq!(refused.payload["code"], "agent_deadline_reached");
            // TL5: the refusal says when the limit ended, who can change it and with what.
            let error = refused.payload["error"].as_str().unwrap();
            assert!(
                error.starts_with(&format!("This agent’s time limit ended at {time}."))
                    && error.contains("The owner, or its parent")
                    && error.contains("`agent deadline <agent> <duration|none>`")
                    && error.contains("prompt it again"),
                "{error}"
            );
        }
        let app = app.lock().await;
        let store = app.durable_state_store();
        let (message, _) = store.agent_inbox_event(sequence).unwrap().unwrap();
        assert_eq!(message.state, "failed");
        assert_eq!(message.payload["message"], "Read the deployment notes");
        let target_events = store.agent_inbox(room.id(), target.id(), 0).unwrap();
        assert_eq!(
            target_events
                .iter()
                .filter(|event| event.kind == "message")
                .count(),
            1
        );
        let lost: Vec<_> = store
            .agent_inbox(room.id(), sender.id(), 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "source_lost")
            .collect();
        assert_eq!(lost.len(), 1);
        assert_eq!(
            lost[0].payload["public_answer"]["reason"],
            "agent_deadline_reached"
        );
        // The sender's own turn continues and has no deadline-ended card of its own, so the
        // kernel must record the refusal as an Error notice for the sender's pane to show it.
        let deadline_notices: Vec<_> = router
            .operational_history_store
            .load_session_events(room.id(), Some(sender.id()))
            .expect("sender history should remain readable")
            .into_iter()
            .filter_map(|event| event.to_session_history_entry())
            .filter(|entry| {
                entry.kind == crate::history::SessionHistoryEntryKind::Notice
                    && entry.notice_reason
                        == Some(crate::history::SessionHistoryNoticeReason::AgentDeadlineReached)
            })
            .collect();
        assert_eq!(deadline_notices.len(), 2);
        let expected_person_notice = format!("deadline-target’s time limit ended at {time}.");
        for notice in &deadline_notices {
            assert_eq!(
                notice.notice_kind,
                Some(crate::history::RuntimeNoticeKind::Error),
                "sender deadline refusal must be visible as an error notice: {notice:?}"
            );
            assert_eq!(
                notice.text, expected_person_notice,
                "Row 3016: person conversation notice must be one short sentence with target name and time, without agent commands"
            );
            assert!(
                !notice.text.contains("agent deadline")
                    && !notice.text.contains('`')
                    && !notice.text.contains("chariox."),
                "Row 3016: person notice leaked agent command text: {}",
                notice.text
            );
        }
    });
}

#[test]
fn row3016_sub_agent_messaging_stopped_parent_keeps_receiver_line_for_agent_only() {
    use crate::durable_state::agent_lifecycle::Operation;

    run_agent_message_test_with_large_stack("row-3016-stopped-parent-notice", || async {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (room, lead) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "row-3016-stopped-parent",
                std::env::temp_dir().to_string_lossy(),
            ))
            .unwrap();
        let lead = app
            .agents_mut()
            .alias_agent(lead.id(), Some("lead".into()))
            .unwrap();
        let _lead_run = launch_test_provider(
            &mut app,
            room.id(),
            lead.id(),
            "dev-stub",
            "dev-stub",
            "lead-model",
        );
        let parent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(room.id(), "dev-stub")
                    .with_alias("coordinator")
                    .with_parent_agent_id(lead.id()),
            )
            .unwrap();
        let _parent_run = launch_test_provider(
            &mut app,
            room.id(),
            parent.id(),
            "dev-stub",
            "dev-stub",
            "parent-model",
        );
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(room.id(), "dev-stub")
                    .with_alias("worker")
                    .with_parent_agent_id(parent.id()),
            )
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            room.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "child-model",
        );
        let child_prompt = app
            .sessions()
            .get_session(room.id())
            .unwrap()
            .active_prompt_for_agent(child.id())
            .map(|prompt| prompt.id().to_owned())
            .unwrap_or_else(|| start_agent_message_sender_turn(&mut app, room.id(), child.id()));
        let token = run.runtime_mcp_auth_token().unwrap().to_owned();
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
        let deadline = crate::session::unix_epoch_ms() + 60_000;
        {
            let app = app.lock().await;
            app.durable_state_store()
                .agent_lifecycle(Operation::SetDeadline {
                    room: room.id().into(),
                    agent: parent.id().into(),
                    deadline: Some(deadline),
                })
                .unwrap();
            app.durable_state_store()
                .agent_lifecycle(Operation::ReachDeadline {
                    room: room.id().into(),
                    agent: parent.id().into(),
                    now: deadline,
                    stopped: true,
                })
                .unwrap();
        }
        let time = chrono::DateTime::from_timestamp_millis(deadline as i64)
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S UTC");
        let refused = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": parent.id(),
                    "origin_prompt_id": child_prompt,
                    "message": "Finished step 1",
                    "urgent": false,
                    "reply_requested": false,
                }),
            )
            .await
            .unwrap();
        assert!(!refused.ok);
        assert_eq!(refused.payload["code"], "agent_deadline_reached");
        let agent_error = refused.payload["error"].as_str().unwrap();
        assert!(
            agent_error.contains("`agent deadline <agent> <duration|none>`")
                && agent_error
                    .contains("Send your results and questions to lead with chariox.send_agent_message."),
            "agent tool answer must keep exact instruction and living-ancestor receiver line: {agent_error}"
        );
        let notices: Vec<_> = router
            .operational_history_store
            .load_session_events(room.id(), Some(child.id()))
            .unwrap()
            .into_iter()
            .filter_map(|event| event.to_session_history_entry())
            .filter(|entry| {
                entry.kind == crate::history::SessionHistoryEntryKind::Notice
                    && entry.notice_reason
                        == Some(crate::history::SessionHistoryNoticeReason::AgentDeadlineReached)
            })
            .collect();
        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices[0].text,
            format!("coordinator’s time limit ended at {time}.")
        );
        assert!(
            !notices[0].text.contains("agent deadline")
                && !notices[0].text.contains("chariox.send_agent_message")
                && !notices[0].text.contains('`'),
            "person notice must not carry agent commands: {}",
            notices[0].text
        );
    });
}

#[test]
fn running_turn_and_crash_continue_report_working_in_list_agents_and_session_agent_tools() {
    run_agent_message_test_with_large_stack("row-103-working-state", || async {
        let worktree = crate::test_support::TestWorktree::new("row-103-working-state");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, observer) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-row-103",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("client should attach");
        let observer = app
            .agents_mut()
            .alias_agent(observer.id(), Some("observer".to_string()))
            .expect("observer alias should update");
        let worker = spawn_test_agent(&mut app, session.id(), "oc-54", "dev-stub");
        let observer_run = launch_test_provider(
            &mut app,
            session.id(),
            observer.id(),
            "dev-stub",
            "dev-stub",
            "observer-model",
        );
        let worker_run = launch_test_provider(
            &mut app,
            session.id(),
            worker.id(),
            "dev-stub",
            "dev-stub",
            "worker-model",
        );
        let observer_token = observer_run
            .runtime_mcp_auth_token()
            .expect("observer run should expose runtime MCP auth")
            .to_string();
        let session_id = session.id().to_string();
        let worker_id = worker.id().to_string();
        let first_run_id = worker_run.id().to_string();
        let attachment_id = attachment.id().to_string();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

        let submit_worker_prompt = |cmd_id: &str, text: &str| {
            let router = router.clone();
            let session_id = session_id.clone();
            let attachment_id = attachment_id.clone();
            let worker_id = worker_id.clone();
            let cmd_id = cmd_id.to_string();
            let text = text.to_string();
            async move {
                let request = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    notify: None,
                    session_id,
                    attachment_id,
                    target_agent_id: Some(worker_id),
                    prompt: text,
                    attachments: Vec::new(),
                });
                let command = KernelCommand::from_local_request(cmd_id, None, None, &request);
                router
                    .dispatch(command, request)
                    .await
                    .expect("prompt submission should succeed")
            }
        };

        let list_worker = |cmd_id: &str| {
            let router = router.clone();
            let session_id = session_id.clone();
            let worker_id = worker_id.clone();
            let cmd_id = cmd_id.to_string();
            async move {
                let request = LocalDaemonRequest::ListAgents(ListAgentsRequest { session_id });
                let command = KernelCommand::from_local_request(cmd_id, None, None, &request);
                match router
                    .dispatch(command, request)
                    .await
                    .expect("ListAgents should succeed")
                {
                    LocalDaemonResponse::AgentsListed { agents } => agents
                        .into_iter()
                        .find(|agent| agent.id() == worker_id)
                        .expect("worker should be listed"),
                    other => panic!("unexpected ListAgents response: {other:?}"),
                }
            }
        };

        let get_worker_tool = || {
            let router = router.clone();
            let token = observer_token.clone();
            async move {
                let result = router
                    .runtime_state
                    .dispatch_authenticated_runtime_tool_call(
                        &token,
                        crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                        serde_json::json!({ "agent": "@oc-54" }),
                    )
                    .await
                    .expect("get_session_agent should dispatch");
                assert!(result.ok, "{:?}", result.payload);
                result.payload["agent"].clone()
            }
        };

        let list_worker_tool = || {
            let router = router.clone();
            let token = observer_token.clone();
            let worker_id = worker_id.clone();
            async move {
                let result = router
                    .runtime_state
                    .dispatch_authenticated_runtime_tool_call(
                        &token,
                        crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL,
                        serde_json::json!({}),
                    )
                    .await
                    .expect("list_session_agents should dispatch");
                assert!(result.ok, "{:?}", result.payload);
                result.payload["agents"]
                    .as_array()
                    .expect("agents array")
                    .iter()
                    .find(|row| row["id"] == worker_id)
                    .cloned()
                    .expect("worker row should be listed")
            }
        };

        // 1. Control case: a normal, never-crashed running turn must report Working / is_processing: true.
        submit_worker_prompt("cmd-row103-start-1", "sleep 70\n").await;

        let listed_fast = list_worker("cmd-row103-list-1").await;
        assert_eq!(
            listed_fast.state(),
            crate::agent::AgentState::Working,
            "ListAgents fast path must report Working while a normal turn runs"
        );
        assert!(
            listed_fast.is_processing(),
            "ListAgents fast path must report is_processing=true while a normal turn runs"
        );
        let LocalDaemonResponse::AgentsListed { agents } = router
            .runtime_state
            .list_agents_response(ListAgentsRequest {
                session_id: session_id.clone(),
            })
        else {
            panic!("expected AgentsListed");
        };
        let listed_fallback = agents
            .into_iter()
            .find(|agent| agent.id() == worker_id)
            .expect("worker in fallback ListAgents");
        assert_eq!(listed_fallback.state(), crate::agent::AgentState::Working);
        assert!(listed_fallback.is_processing());

        let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        });
        let state_command =
            KernelCommand::from_local_request("cmd-row103-state-1", None, None, &state_request);
        match router
            .dispatch(state_command, state_request)
            .await
            .expect("GetSessionState should succeed")
        {
            LocalDaemonResponse::SessionState {
                session,
                agent_activity,
                ..
            } => {
                let state_worker = session
                    .agents()
                    .iter()
                    .find(|agent| agent.id() == worker_id)
                    .expect("worker in SessionState");
                assert_eq!(state_worker.state(), crate::agent::AgentState::Working);
                assert!(state_worker.is_processing());
                let activity = agent_activity
                    .get(&worker_id)
                    .expect("worker activity in SessionState");
                assert_eq!(
                    activity.status,
                    crate::runtime::projection::AgentRuntimeStatus::Working
                );
                assert!(activity.busy);
            }
            other => panic!("unexpected GetSessionState response: {other:?}"),
        }

        let inspected = get_worker_tool().await;
        assert_eq!(inspected["has_active_prompt"], true);
        assert_eq!(
            inspected["state"], "working",
            "get_session_agent must report working while a normal turn runs: {inspected}"
        );
        assert_eq!(
            inspected["is_processing"], true,
            "get_session_agent must report is_processing=true while a normal turn runs: {inspected}"
        );
        let listed_row = list_worker_tool().await;
        assert_eq!(listed_row["state"], "working", "{listed_row}");
        assert_eq!(listed_row["has_active_prompt"], true);

        // 2. Crash the provider run (kill -9 -> status 137 -> provider_crashed).
        {
            let guard = app.lock().await;
            let ended = guard
                .providers_mut()
                .mark_run_ended_provider_only(&session_id, &first_run_id)
                .expect("provider run should end")
                .into_run();
            guard.update_provider_run_projection(ended);
        }
        let outcome = router
            .runtime_state
            .settle_unexpected_provider_run_exit(
                &session_id,
                &first_run_id,
                &worker_id,
                crate::provider::ProviderRunTermination::process_exit(137, 999),
            )
            .await
            .expect("unexpected provider exit should settle");
        assert!(outcome.had_active_prompt);

        let crashed_listed = list_worker("cmd-row103-list-crashed").await;
        assert_eq!(crashed_listed.state(), crate::agent::AgentState::Error);
        assert!(!crashed_listed.is_processing());
        let crashed_inspected = get_worker_tool().await;
        assert_eq!(crashed_inspected["state"], "error", "{crashed_inspected}");
        assert_eq!(crashed_inspected["is_processing"], false);
        assert_eq!(crashed_inspected["has_active_prompt"], false);
        assert_eq!(
            crashed_inspected["failure"]["outcome"]["kind"],
            "provider_crashed"
        );

        // 3. Continue after provider_crashed: starts a replacement run and active turn.
        {
            let mut guard = app.lock().await;
            launch_test_provider(
                &mut guard,
                &session_id,
                &worker_id,
                "dev-stub",
                "dev-stub",
                "worker-model",
            );
        }
        submit_worker_prompt("cmd-row103-continue", "Continue\n").await;

        let resumed_listed = list_worker("cmd-row103-list-resumed").await;
        assert_eq!(
            resumed_listed.state(),
            crate::agent::AgentState::Working,
            "ListAgents must report Working while a continued turn runs"
        );
        assert!(
            resumed_listed.is_processing(),
            "ListAgents must report is_processing=true while a continued turn runs"
        );
        let resumed_inspected = get_worker_tool().await;
        assert_eq!(resumed_inspected["has_active_prompt"], true);
        assert_eq!(
            resumed_inspected["state"], "working",
            "get_session_agent must report working after Continue: {resumed_inspected}"
        );
        assert_eq!(
            resumed_inspected["is_processing"], true,
            "get_session_agent must report is_processing=true after Continue: {resumed_inspected}"
        );
        assert!(
            resumed_inspected["failure"].is_null(),
            "prior provider_crashed failure must not show while continued turn runs: {resumed_inspected}"
        );
        let resumed_row = list_worker_tool().await;
        assert_eq!(resumed_row["state"], "working", "{resumed_row}");

        // 4. Turn finishes cleanly: state returns to Idle/Focused and is_processing returns to false.
        router
            .runtime_state
            .end_agent_turn_for_test(&session_id, &worker_id, "done")
            .await
            .expect("continued turn should finish");

        let finished_listed = list_worker("cmd-row103-list-finished").await;
        assert_ne!(finished_listed.state(), crate::agent::AgentState::Working);
        assert_ne!(finished_listed.state(), crate::agent::AgentState::Error);
        assert!(!finished_listed.is_processing());
        let finished_inspected = get_worker_tool().await;
        assert_ne!(finished_inspected["state"], "working");
        assert_ne!(finished_inspected["state"], "error");
        assert_eq!(finished_inspected["is_processing"], false);
        assert_eq!(finished_inspected["has_active_prompt"], false);
    });
}

#[test]
fn fallback_get_session_state_does_not_pollute_projection_store_or_bump_change_sequence() {
    run_agent_message_test_with_large_stack("row-103-fallback-projection", || async {
        let worktree = crate::test_support::TestWorktree::new("row-103-fallback-projection");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, worker) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let session_id = session.id().to_string();
        let worker_id = worker.id().to_string();
        start_agent_message_sender_turn(&mut app, &session_id, &worker_id);
        let starting_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "starting-fallback-run",
            session_id.clone(),
            Some(worker_id.clone()),
            "dev-stub".to_string(),
        );
        app.sessions_mut()
            .set_active_provider_run(&session_id, Some(starting_run.id().to_string()))
            .expect("active provider run should update");

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        router.provider_run_projection.update(starting_run);

        // Warm raw projection snapshot (worker is Focused and !is_processing in agent_store).
        router
            .runtime_state
            .session_for_state_read(&session_id)
            .expect("session snapshot should warm projection");
        let cached_before = router
            .session_projection
            .get(&session_id)
            .expect("projection should hold session");
        let cached_worker_before = cached_before
            .agents()
            .iter()
            .find(|agent| agent.id() == worker_id)
            .expect("worker in projection");
        assert_eq!(
            cached_worker_before.state(),
            crate::agent::AgentState::Focused,
            "raw cached worker should remain Focused"
        );
        assert!(!cached_worker_before.is_processing());
        let stored_last_activity = cached_worker_before.last_activity_at_ms();
        let seq_before = router.session_projection.change_sequence();

        // Force fallback GetSessionState path via unsettled Starting launch and advance wall clock.
        router
            .provider_launch_pending
            .insert_for_tests(session_id.clone())
            .await;
        assert!(
            router
                .provider_launch_pending
                .has_unsettled_launch(
                    &session_id,
                    &router.session_projection,
                    &router.provider_run_projection,
                )
                .await,
            "fallback GetSessionState must see an unsettled Starting launch"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;

        let state_req = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        });
        let state_cmd =
            KernelCommand::from_local_request("cmd-fallback-state", None, None, &state_req);
        let LocalDaemonResponse::SessionState {
            session: resp_session,
            agent_activity_revision,
            ..
        } = router
            .dispatch(state_cmd, state_req)
            .await
            .expect("fallback GetSessionState should succeed")
        else {
            panic!("expected SessionState");
        };
        let resp_worker = resp_session
            .agents()
            .iter()
            .find(|agent| agent.id() == worker_id)
            .expect("worker in fallback response");
        assert_eq!(resp_worker.state(), crate::agent::AgentState::Working);
        assert!(resp_worker.is_processing());
        assert_eq!(
            resp_worker.last_activity_at_ms(),
            stored_last_activity,
            "read-only GetSessionState must not clobber last_activity_at_ms"
        );
        assert_eq!(
            router.session_projection.change_sequence(),
            seq_before,
            "fallback GetSessionState must not bump session_projection change_sequence"
        );
        assert_eq!(agent_activity_revision, seq_before);
        let cached_after = router
            .session_projection
            .get(&session_id)
            .expect("projection should still hold session");
        let cached_worker_after = cached_after
            .agents()
            .iter()
            .find(|agent| agent.id() == worker_id)
            .expect("worker in projection after read");
        assert_eq!(
            cached_worker_after.state(),
            crate::agent::AgentState::Focused,
            "fallback GetSessionState must not overwrite cached AgentState::Focused"
        );
        assert!(!cached_worker_after.is_processing());
    });
}

#[test]
fn meta_and_room_session_overview_project_running_worker_state() {
    run_agent_message_test_with_large_stack("row-103-overview-projection", || async {
        for room_agent_tools in [false, true] {
            let worktree = crate::test_support::TestWorktree::new(if room_agent_tools {
                "row-103-overview-room"
            } else {
                "row-103-overview-meta"
            });
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = room_agent_tools;
            let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
            let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(worktree.session_request())
                .expect("session should be created");
            let attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    session.id(),
                    "client-overview-proj",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .expect("client should attach");
            let worker = spawn_test_agent(&mut app, session.id(), "worker-103", "dev-stub");
            let meta = spawn_test_agent(&mut app, session.id(), "meta-103", "dev-stub");
            let meta = app
                .agents_mut()
                .activate_agent_meta_mode(meta.id(), None)
                .expect("meta mode should activate");
            if !room_agent_tools {
                app.agents_mut()
                    .set_parent_agent(worker.id(), Some(crate::agent::AgentRef::local(meta.id())))
                    .expect("worker parent should update");
            }
            let meta_run = launch_test_provider(
                &mut app,
                session.id(),
                meta.id(),
                "dev-stub",
                "dev-stub",
                "meta-model",
            );
            let _worker_run = launch_test_provider(
                &mut app,
                session.id(),
                worker.id(),
                "dev-stub",
                "dev-stub",
                "worker-model",
            );
            let meta_token = meta_run
                .runtime_mcp_auth_token()
                .expect("meta auth token")
                .to_string();
            let session_id = session.id().to_string();
            let worker_id = worker.id().to_string();
            let attachment_id = attachment.id().to_string();

            let app = Arc::new(Mutex::new(app));
            let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
            let submit_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                notify: None,
                session_id: session_id.clone(),
                attachment_id,
                target_agent_id: Some(worker_id.clone()),
                prompt: "running worker task\n".to_string(),
                attachments: Vec::new(),
            });
            let submit_cmd =
                KernelCommand::from_local_request("cmd-overview-submit", None, None, &submit_req);
            router
                .dispatch(submit_cmd, submit_req)
                .await
                .expect("worker prompt should start");

            let overview = router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &meta_token,
                    "chariox_meta_session_overview",
                    serde_json::json!({
                        "include_workflows": false,
                        "include_events": false
                    }),
                )
                .await
                .expect("session overview should dispatch");
            assert!(overview.ok, "{:?}", overview.payload);

            if room_agent_tools {
                let worker_row = overview
                    .payload
                    .pointer("/agents")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|rows| rows.iter().find(|row| row["id"] == worker_id))
                    .expect("worker in room_session_overview agents");
                assert_eq!(
                    worker_row["state"], "Working",
                    "room_session_overview must project Working state for running worker: {worker_row}"
                );
            } else {
                let owned_row = overview
                    .payload
                    .pointer("/agents/owned")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|rows| rows.iter().find(|row| row["id"] == worker_id))
                    .expect("worker in meta_session_overview owned agents");
                assert_eq!(
                    owned_row["state"], "Working",
                    "meta_session_overview owned_agent_refs must project Working state: {owned_row}"
                );
                let active_row = overview
                    .payload
                    .pointer("/completion_recommendation/active_owned_workers")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|rows| rows.iter().find(|row| row["id"] == worker_id))
                    .expect("worker in completion_recommendation.active_owned_workers");
                assert_eq!(
                    active_row["state"], "Working",
                    "meta_completion_recommendation active_owned_workers must project Working state: {active_row}"
                );
            }
        }
    });
}

#[test]
fn row262_room_command_agent_status_matches_get_session_agent() {
    run_agent_message_test_with_large_stack("row262-agent-status-room-command", || async {
        let worktree = crate::test_support::TestWorktree::new("row262-agent-status");
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should bootstrap");
        let (session, caller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let worker = spawn_test_agent(&mut app, session.id(), "status-worker", "dev-stub");
        let caller_run = launch_test_provider(
            &mut app,
            session.id(),
            caller.id(),
            "dev-stub",
            "dev-stub",
            "mock-model",
        );
        let caller_token = caller_run
            .runtime_mcp_auth_token()
            .expect("caller run should have runtime MCP auth token")
            .to_string();
        let worker_run = launch_test_provider(
            &mut app,
            session.id(),
            worker.id(),
            "dev-stub",
            "dev-stub",
            "mock-model",
        );
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "row262-cli",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let submit_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(worker.id().to_string()),
            prompt: "stay active for status check".to_string(),
            attachments: Vec::new(),
        });
        let submit_cmd =
            KernelCommand::from_local_request("cmd-row262-worker", None, None, &submit_req);
        router
            .dispatch(submit_cmd, submit_req)
            .await
            .expect("worker prompt should start");
        assert!(worker_run.id().starts_with("provider-run-"));

        // 1. Lookup by alias must match chariox.get_session_agent payload exactly.
        let direct_alias = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &caller_token,
                crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                serde_json::json!({ "agent": "status-worker" }),
            )
            .await
            .expect("get_session_agent by alias should dispatch");
        assert!(direct_alias.ok, "{:?}", direct_alias.payload);

        let via_alias = router
            .dispatch_meta_run_command(
                &caller_token,
                serde_json::json!({ "command": "agent status status-worker" }),
            )
            .await
            .expect("agent status by alias should dispatch");
        assert!(via_alias.ok, "{:?}", via_alias.payload);
        assert_eq!(via_alias.payload["response"], direct_alias.payload);
        assert_eq!(via_alias.payload["response"]["agent"]["id"], worker.id());
        assert_eq!(via_alias.payload["response"]["agent"]["state"], "working");
        assert_eq!(
            via_alias.payload["response"]["agent"]["is_processing"],
            true
        );

        // 2. Lookup by agent id must match chariox.get_session_agent payload exactly.
        let direct_id = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &caller_token,
                crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                serde_json::json!({ "agent": worker.id() }),
            )
            .await
            .expect("get_session_agent by id should dispatch");
        assert!(direct_id.ok, "{:?}", direct_id.payload);

        let via_id = router
            .dispatch_meta_run_command(
                &caller_token,
                serde_json::json!({ "command": format!("agent status {}", worker.id()) }),
            )
            .await
            .expect("agent status by id should dispatch");
        assert!(via_id.ok, "{:?}", via_id.payload);
        assert_eq!(via_id.payload["response"], direct_id.payload);

        // 3. Unknown alias returns a plain not-found error matching get_session_agent.
        let direct_unknown = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &caller_token,
                crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                serde_json::json!({ "agent": "no-such-agent" }),
            )
            .await
            .expect("get_session_agent for unknown should dispatch");
        assert!(!direct_unknown.ok, "{:?}", direct_unknown.payload);

        let via_unknown = router
            .dispatch_meta_run_command(
                &caller_token,
                serde_json::json!({ "command": "agent status no-such-agent" }),
            )
            .await
            .expect("agent status for unknown should dispatch");
        assert!(!via_unknown.ok, "{:?}", via_unknown.payload);
        assert_eq!(
            via_unknown.payload["error"],
            direct_unknown.payload["error"]
        );
        assert!(
            via_unknown.payload["error"]
                .as_str()
                .is_some_and(|text| text.contains("does not exist in this session")),
            "{:?}",
            via_unknown.payload
        );
    });
}

#[test]
fn send_agent_message_materializes_inline_file_attachments_to_disk() {
    run_agent_message_test_with_large_stack("agent-message-inline-attachments", || async {
        use base64::Engine as _;

        let temp = crate::test_support::TestTempDir::new("agent-msg-attachments");
        let existing_path = temp.path().join("existing.txt");
        std::fs::write(&existing_path, "already on disk\n").expect("existing file should write");
        let existing_url = format!("file://{}", existing_path.display());
        let report_text = "# Report\nAll clear.\n";
        let steer_text = "steered note body\n";

        for room_agent_tools in [true, false] {
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = room_agent_tools;
            let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
            let (session, sender) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    "workspace-agent-attachments",
                    temp.path().to_string_lossy(),
                ))
                .expect("session should be created");
            let _cleanup = crate::test_support::TestTempPath::in_shared_directory(
                crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_root(
                    session.id(),
                    "placeholder",
                )
                .parent()
                .expect("attachment root has session dir")
                .to_path_buf(),
            );
            let sender = app
                .agents_mut()
                .alias_agent(sender.id(), Some("sender".to_string()))
                .expect("sender alias");
            let reviewer = spawn_test_agent(&mut app, session.id(), "reviewer", "dev-stub");
            let sender_run = launch_test_provider(
                &mut app,
                session.id(),
                sender.id(),
                "dev-stub",
                "dev-stub",
                "sender-model",
            );
            let _reviewer_run = launch_test_provider(
                &mut app,
                session.id(),
                reviewer.id(),
                "dev-stub",
                "dev-stub",
                "reviewer-model",
            );
            let sender_prompt_id = if room_agent_tools {
                let id = app
                    .sessions()
                    .get_session(session.id())
                    .unwrap()
                    .active_prompt_for_agent(sender.id())
                    .expect("room fixture turn is running for sender")
                    .id()
                    .to_string();
                if app
                    .sessions()
                    .get_session(session.id())
                    .unwrap()
                    .active_prompt_for_agent(reviewer.id())
                    .is_some()
                {
                    app.prompt_owner_complete_active_prompt_only(session.id(), reviewer.id())
                        .expect("clear fixture turn so reviewer starts idle");
                }
                id
            } else {
                start_agent_message_sender_turn(&mut app, session.id(), sender.id())
            };
            let sender_token = sender_run
                .runtime_mcp_auth_token()
                .expect("sender token")
                .to_string();
            let app = Arc::new(Mutex::new(app));
            let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
            if room_agent_tools {
                router
                    .runtime_state
                    .owned
                    .durable_state_store
                    .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                        owner: session.owner_user_id().into(),
                        room: session.id().into(),
                        agent: sender.id().into(),
                        prompt: sender_prompt_id.clone(),
                        run: Some(sender_run.id().into()),
                        now: crate::session::unix_epoch_ms(),
                    })
                    .expect("sender lifecycle begin");
            }

            let first = router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &sender_token,
                    crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                    serde_json::json!({
                        "agent": "@reviewer",
                        "message": "Read the attached report.",
                        "urgent": true,
                        "origin_prompt_id": sender_prompt_id,
                        "attachments": [
                            {
                                "url": "report.md",
                                "mime": "text/markdown",
                                "filename": "report.md",
                                "contents_base64": base64::engine::general_purpose::STANDARD.encode(report_text),
                            },
                            {
                                "url": "data:image/png;base64,aGVsbG8=",
                                "mime": "image/png",
                                "filename": "shot.png",
                                "contents_base64": "aGVsbG8=",
                            },
                            {
                                "url": existing_url,
                                "mime": "text/plain",
                                "filename": "existing.txt",
                            },
                        ],
                    }),
                )
                .await
                .expect("first send_agent_message should dispatch");
            assert!(
                first.ok,
                "room_agent_tools={room_agent_tools} first send failed: {:?}",
                first.payload
            );

            let snapshot = router
                .runtime_state
                .session_snapshot(session.id())
                .await
                .expect("session snapshot");
            let active = snapshot
                .active_prompt_for_agent(reviewer.id())
                .expect("reviewer should have active prompt");
            assert_eq!(active.attachments().len(), 3);

            let report_att = &active.attachments()[0];
            let report_ref =
                crate::provider::prompt_attachments::format_file_attachment_reference(report_att);
            let report_path =
                crate::provider::prompt_attachments::resolve_local_attachment_path(report_att.url())
                    .unwrap_or_else(|| {
                        panic!(
                            "room_agent_tools={room_agent_tools}: expected local file path for report.md, got url={} ref={report_ref}",
                            report_att.url()
                        )
                    });
            assert!(
                report_ref.contains(&report_path),
                "prompt reference must name the materialized path: {report_ref}"
            );
            assert_eq!(
                std::fs::read_to_string(&report_path)
                    .expect("materialized report.md must exist on disk"),
                report_text
            );

            let pic_att = &active.attachments()[1];
            assert!(crate::provider::prompt_attachments::is_picture_attachment(
                pic_att
            ));
            let pic_path =
                crate::provider::prompt_attachments::resolve_local_attachment_path(pic_att.url())
                    .expect("materialized picture should have local path");
            assert_eq!(
                std::fs::read(&pic_path).expect("materialized picture should exist on disk"),
                b"hello"
            );

            let existing_att = &active.attachments()[2];
            assert_eq!(
                crate::provider::prompt_attachments::resolve_local_attachment_path(
                    existing_att.url()
                )
                .as_deref(),
                Some(existing_path.to_string_lossy().as_ref())
            );
            assert_eq!(
                std::fs::read_to_string(&existing_path).expect("real file path stays intact"),
                "already on disk\n"
            );

            let second = router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &sender_token,
                    crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                    serde_json::json!({
                        "agent": "@reviewer",
                        "message": "Also check the steered note.",
                        "urgent": true,
                        "origin_prompt_id": sender_prompt_id,
                        "attachments": [
                            {
                                "url": "steer.md",
                                "mime": "text/markdown",
                                "filename": "steer.md",
                                "contents_base64": base64::engine::general_purpose::STANDARD.encode(steer_text),
                            }
                        ],
                    }),
                )
                .await
                .expect("steer send_agent_message should dispatch");
            assert!(
                second.ok,
                "room_agent_tools={room_agent_tools} steer send failed: {:?}",
                second.payload
            );

            let history = router
                .runtime_state
                .owned
                .operational_history_store
                .load_session_history_entries(session.id(), Some(reviewer.id()))
                .expect("history entries");
            let steered_att = history
                .iter()
                .flat_map(|entry| entry.attachments.iter())
                .find(|att| att.filename.as_deref() == Some("steer.md"))
                .expect("steered attachment should be recorded in history");
            let steer_path =
                crate::provider::prompt_attachments::resolve_local_attachment_path(&steered_att.url)
                    .unwrap_or_else(|| {
                        panic!(
                            "room_agent_tools={room_agent_tools}: expected local file path for steered steer.md, got url={}",
                            steered_att.url
                        )
                    });
            assert_eq!(
                std::fs::read_to_string(&steer_path)
                    .expect("materialized steer.md must exist on disk"),
                steer_text
            );
        }
    });
}

#[test]
fn send_agent_message_validates_inline_base64_and_recovers_from_unreadable_stored_attachment() {
    run_agent_message_test_with_large_stack("agent-message-base64-validation", || async {
        let temp = crate::test_support::TestTempDir::new("agent-msg-base64-validation");

        for room_agent_tools in [true, false] {
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = room_agent_tools;
            let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
            let (session, sender) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    "workspace-agent-base64",
                    temp.path().to_string_lossy(),
                ))
                .expect("session should be created");
            let _cleanup = crate::test_support::TestTempPath::in_shared_directory(
                crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_root(
                    session.id(),
                    "placeholder",
                )
                .parent()
                .expect("attachment root has session dir")
                .to_path_buf(),
            );
            let sender = app
                .agents_mut()
                .alias_agent(sender.id(), Some("sender".to_string()))
                .expect("sender alias");
            let reviewer = spawn_test_agent(&mut app, session.id(), "reviewer", "dev-stub");
            let sender_run = launch_test_provider(
                &mut app,
                session.id(),
                sender.id(),
                "dev-stub",
                "dev-stub",
                "sender-model",
            );
            let reviewer_run = launch_test_provider(
                &mut app,
                session.id(),
                reviewer.id(),
                "dev-stub",
                "dev-stub",
                "reviewer-model",
            );
            let sender_prompt_id = if room_agent_tools {
                let id = app
                    .sessions()
                    .get_session(session.id())
                    .unwrap()
                    .active_prompt_for_agent(sender.id())
                    .expect("room fixture turn is running for sender")
                    .id()
                    .to_string();
                if app
                    .sessions()
                    .get_session(session.id())
                    .unwrap()
                    .active_prompt_for_agent(reviewer.id())
                    .is_some()
                {
                    app.prompt_owner_complete_active_prompt_only(session.id(), reviewer.id())
                        .expect("clear fixture turn so reviewer starts idle");
                }
                id
            } else {
                start_agent_message_sender_turn(&mut app, session.id(), sender.id())
            };
            let sender_token = sender_run
                .runtime_mcp_auth_token()
                .expect("sender token")
                .to_string();
            let app = Arc::new(Mutex::new(app));
            let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
            if room_agent_tools {
                router
                    .runtime_state
                    .owned
                    .durable_state_store
                    .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                        owner: session.owner_user_id().into(),
                        room: session.id().into(),
                        agent: sender.id().into(),
                        prompt: sender_prompt_id.clone(),
                        run: Some(sender_run.id().into()),
                        now: crate::session::unix_epoch_ms(),
                    })
                    .expect("sender lifecycle begin");
            }

            // 1) Invalid base64 must be refused at send time with a sentence naming the file
            // and without storing anything in the receiver's inbox.
            let bad = router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &sender_token,
                    crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                    serde_json::json!({
                        "agent": "@reviewer",
                        "message": "Broken attachment check.",
                        "urgent": false,
                        "origin_prompt_id": sender_prompt_id,
                        "attachments": [
                            {
                                "url": "broken-notes.txt",
                                "mime": "text/plain",
                                "filename": "broken-notes.txt",
                                "contents_base64": "%%%not-valid-base64%%%",
                            }
                        ],
                    }),
                )
                .await
                .expect("bad send_agent_message should dispatch");
            assert!(
                !bad.ok,
                "room_agent_tools={room_agent_tools}: invalid base64 must be refused at send time, got {:?}",
                bad.payload
            );
            let bad_error = bad.payload["error"].as_str().unwrap_or_default();
            assert!(
                bad_error.contains("broken-notes.txt"),
                "room_agent_tools={room_agent_tools}: refusal must name the file, got {bad_error:?}"
            );
            if room_agent_tools {
                let pending = router
                    .runtime_state
                    .owned
                    .durable_state_store
                    .agent_inbox_recent(session.id(), reviewer.id(), 20)
                    .expect("inbox events");
                assert!(
                    pending.is_empty(),
                    "refused invalid base64 must not be stored in inbox: {pending:?}"
                );
            }

            // 2) Line-wrapped / whitespace-padded base64 (as `base64 file` produces) must succeed.
            let wrapped = router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &sender_token,
                    crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                    serde_json::json!({
                        "agent": "@reviewer",
                        "message": "Read the wrapped file.",
                        "urgent": true,
                        "origin_prompt_id": sender_prompt_id,
                        "attachments": [
                            {
                                "url": "wrapped.txt",
                                "mime": "text/plain",
                                "filename": "wrapped.txt",
                                "contents_base64": "SGVs\nbG8g\r\nd29y bGQh\n",
                            }
                        ],
                    }),
                )
                .await
                .expect("wrapped send_agent_message should dispatch");
            assert!(
                wrapped.ok,
                "room_agent_tools={room_agent_tools}: wrapped base64 must succeed, got {:?}",
                wrapped.payload
            );
            let snapshot = router
                .runtime_state
                .session_snapshot(session.id())
                .await
                .expect("session snapshot");
            let active = snapshot
                .active_prompt_for_agent(reviewer.id())
                .expect("reviewer should receive wrapped attachment turn");
            assert_eq!(active.attachments().len(), 1);
            let wrapped_path = crate::provider::prompt_attachments::resolve_local_attachment_path(
                active.attachments()[0].url(),
            )
            .expect("wrapped attachment must materialize to local file");
            assert_eq!(
                std::fs::read_to_string(&wrapped_path).expect("wrapped file on disk"),
                "Hello world!"
            );

            // 3) In durable inbox delivery, a pre-existing stored row with unreadable base64
            // must still deliver with a plain line naming the file and never block a normal
            // message queued behind it.
            if room_agent_tools {
                let settle_reviewer_turn = |prompt_id: &str| {
                    router
                        .runtime_state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
                            room: session.id().into(),
                            agent: reviewer.id().into(),
                            prompt: prompt_id.into(),
                            run: reviewer_run.id().into(),
                            has_answer: true,
                            cancelled: false,
                            now: crate::session::unix_epoch_ms(),
                        })
                        .expect("settle reviewer lifecycle task");
                };
                {
                    let prev_prompt_id = active.id().to_string();
                    let mut guard = app.lock().await;
                    guard
                        .prompt_owner_complete_active_prompt_only(session.id(), reviewer.id())
                        .expect("complete reviewer turn before stored-row check");
                    settle_reviewer_turn(&prev_prompt_id);
                }
                let sender_task = router
                    .runtime_state
                    .owned
                    .durable_state_store
                    .agent_turn_task(session.id(), sender.id(), &sender_prompt_id)
                    .expect("sender task lookup")
                    .expect("sender task exists");
                let mut corrupt_event = crate::durable_state::agent_lifecycle::occurrence(
                    session.id(),
                    reviewer.id(),
                    sender.id(),
                    &format!("{sender_prompt_id}:corrupt-stored"),
                    "message",
                    serde_json::json!({
                        "message": "First message with corrupt file.",
                        "sender_agent_id": sender.id(),
                        "sender_room_id": session.id(),
                        "sender_prompt_id": sender_prompt_id,
                        "no_reply": false,
                        "attachments": [
                            {
                                "url": "corrupt.txt",
                                "mime": "text/plain",
                                "filename": "corrupt.txt",
                                "contents_base64": "%%%broken%%%",
                            },
                            {
                                "url": "good.txt",
                                "mime": "text/plain",
                                "filename": "good.txt",
                                "contents_base64": "b2s=",
                            }
                        ],
                    }),
                );
                corrupt_event.urgent = true;
                corrupt_event.reply_requested = true;
                let crate::durable_state::agent_lifecycle::Outcome::Event(stored_corrupt) = router
                    .runtime_state
                    .owned
                    .durable_state_store
                    .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Send {
                        task: sender_task.task_id,
                        prompt: sender_prompt_id.clone(),
                        event: corrupt_event,
                    })
                    .expect("store corrupt inbox row")
                else {
                    unreachable!();
                };

                let normal_behind = router
                    .runtime_state
                    .dispatch_authenticated_runtime_tool_call(
                        &sender_token,
                        crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                        serde_json::json!({
                            "agent": "@reviewer",
                            "message": "Second normal message behind corrupt row.",
                            "urgent": true,
                            "origin_prompt_id": sender_prompt_id,
                            "attachments": [
                                {
                                    "url": "second.txt",
                                    "mime": "text/plain",
                                    "filename": "second.txt",
                                    "contents_base64": "c2Vjb25k",
                                }
                            ],
                        }),
                    )
                    .await
                    .expect("normal message behind corrupt row should dispatch");
                assert!(
                    normal_behind.ok,
                    "normal message send failed: {:?}",
                    normal_behind.payload
                );
                router
                    .runtime_state
                    .wait_for_inbox_deliveries_for_tests()
                    .await;
                if router
                    .runtime_state
                    .session_snapshot(session.id())
                    .await
                    .expect("pre-check snapshot")
                    .active_prompt_for_agent(reviewer.id())
                    .is_none()
                {
                    router
                        .runtime_state
                        .deliver_agent_inbox_for_test(session.id(), reviewer.id())
                        .await
                        .expect("delivering stored corrupt row must not fail or block queue");
                }

                let first_snapshot = router
                    .runtime_state
                    .session_snapshot(session.id())
                    .await
                    .expect("first snapshot");
                let first_prompt = first_snapshot
                    .active_prompt_for_agent(reviewer.id())
                    .expect("corrupt stored row must still deliver its turn");
                assert!(
                    first_prompt
                        .prompt()
                        .contains("First message with corrupt file."),
                    "first prompt body missing: {}",
                    first_prompt.prompt()
                );
                assert!(
                    first_prompt.prompt().contains("corrupt.txt"),
                    "first prompt must include a line naming the unreadable file: {}",
                    first_prompt.prompt()
                );
                assert_eq!(
                    first_prompt.attachments().len(),
                    1,
                    "valid sibling attachment should still be delivered: {:?}",
                    first_prompt.attachments()
                );
                let good_path = crate::provider::prompt_attachments::resolve_local_attachment_path(
                    first_prompt.attachments()[0].url(),
                )
                .expect("good sibling attachment materialized");
                assert_eq!(std::fs::read_to_string(&good_path).unwrap(), "ok");

                let stored_row = router
                    .runtime_state
                    .owned
                    .durable_state_store
                    .agent_inbox_event(stored_corrupt.sequence)
                    .expect("corrupt row lookup")
                    .expect("corrupt row exists")
                    .0;
                assert_ne!(
                    stored_row.state, "pending",
                    "corrupt row must not stay pending at queue front"
                );

                // Complete first turn and confirm the normal second message behind it arrives.
                {
                    let first_prompt_id = first_prompt.id().to_string();
                    let mut guard = app.lock().await;
                    guard
                        .prompt_owner_complete_active_prompt_only(session.id(), reviewer.id())
                        .expect("complete first turn");
                    settle_reviewer_turn(&first_prompt_id);
                }
                router
                    .runtime_state
                    .deliver_agent_inbox_for_test(session.id(), reviewer.id())
                    .await
                    .expect("deliver second normal message");

                let second_snapshot = router
                    .runtime_state
                    .session_snapshot(session.id())
                    .await
                    .expect("second snapshot");
                let second_prompt = second_snapshot
                    .active_prompt_for_agent(reviewer.id())
                    .expect("normal second message behind corrupt row must arrive");
                assert!(
                    second_prompt
                        .prompt()
                        .contains("Second normal message behind corrupt row."),
                    "second prompt body missing: {}",
                    second_prompt.prompt()
                );
                assert_eq!(second_prompt.attachments().len(), 1);
                let second_path =
                    crate::provider::prompt_attachments::resolve_local_attachment_path(
                        second_prompt.attachments()[0].url(),
                    )
                    .expect("second attachment materialized");
                assert_eq!(std::fs::read_to_string(&second_path).unwrap(), "second");
            }
        }
    });
}

#[test]
fn durable_prompt_attachments_survive_kernel_restart_after_tmpdir_wipe_and_refuse_unwritable_dir() {
    run_agent_message_test_with_large_stack("durable-prompt-attachments", || async {
        use base64::Engine as _;

        struct RestoreCharioxHome(Option<std::ffi::OsString>);
        impl Drop for RestoreCharioxHome {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("CHARIOX_HOME", value),
                    None => std::env::remove_var("CHARIOX_HOME"),
                }
            }
        }

        let temp = crate::test_support::TestTempDir::new("durable-prompt-att");
        let chariox_home = temp.path().join("chariox-home");
        std::fs::create_dir_all(&chariox_home).expect("chariox home dir");
        let _restore_home = RestoreCharioxHome(std::env::var_os("CHARIOX_HOME"));
        std::env::set_var("CHARIOX_HOME", &chariox_home);

        let expected_durable_root = chariox_home.join(
            crate::boundary_helpers::prompt_attachment_materialization::INLINE_PROMPT_ATTACHMENT_DIR,
        );
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;

        let (session_id, agent_id, attachment_path_str, tmp_existing_path) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("boot kernel 1");
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    "workspace-durable-att",
                    temp.path().to_string_lossy(),
                ))
                .expect("create session");
            let _run = launch_test_provider(
                &mut app,
                session.id(),
                agent.id(),
                "dev-stub",
                "dev-stub",
                "durable-model",
            );
            let client_attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    session.id(),
                    "client-durable-att",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attach client");
            let app = Arc::new(Mutex::new(app));
            let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

            let old_tmp_file = temp.path().join("legacy-tmp-note.txt");
            std::fs::write(&old_tmp_file, "legacy temp note\n").expect("write legacy temp");
            let old_tmp_url = format!("file://{}", old_tmp_file.display());

            let queued_req =
                crate::local::LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
                    notify: None,
                    session_id: session.id().to_string(),
                    attachment_id: client_attachment.id().to_string(),
                    target_agent_id: Some(agent.id().to_string()),
                    prompt: "Read the queued durable file after restart.".to_string(),
                    attachments: vec![
                        crate::session::PromptAttachment::new(
                            "chariox-terminal://attachment/0",
                            "text/plain",
                            Some("queued-across-restart.txt".to_string()),
                        )
                        .with_contents_base64(
                            base64::engine::general_purpose::STANDARD
                                .encode("SURVIVES_RESTART_AND_TMP_WIPE\n"),
                        ),
                        crate::session::PromptAttachment::new(
                            old_tmp_url.clone(),
                            "text/plain",
                            Some("legacy-tmp-note.txt".to_string()),
                        ),
                    ],
                });
            let cmd = crate::runtime::command::KernelCommand::from_local_request(
                "cmd-queued-att",
                None,
                None,
                &queued_req,
            );
            router
                .dispatch(cmd, queued_req)
                .await
                .expect("queued prompt with inline attachment must succeed");

            let snapshot = router
                .runtime_state
                .session_snapshot(session.id())
                .await
                .expect("snapshot");
            let queued = snapshot
                .queued_prompts_for_agent(agent.id())
                .and_then(|q| q.back())
                .expect("prompt must be queued");
            let materialized_path =
                crate::provider::prompt_attachments::resolve_local_attachment_path(
                    queued.attachments()[0].url(),
                )
                .expect("queued attachment materialized");
            assert!(
                std::path::Path::new(&materialized_path).starts_with(&expected_durable_root),
                "attachment must be stored under durable root {}, got {materialized_path}",
                expected_durable_root.display()
            );
            assert_eq!(queued.attachments()[1].url(), old_tmp_url);

            let temp_session_dir = std::env::temp_dir()
                .join(crate::boundary_helpers::prompt_attachment_materialization::INLINE_PROMPT_ATTACHMENT_DIR)
                .join(session.id());
            let _ = std::fs::remove_dir_all(&temp_session_dir);

            (
                session.id().to_string(),
                agent.id().to_string(),
                materialized_path,
                old_tmp_file,
            )
        };

        // Restart a fresh kernel on the same durable state after temp wipe.
        let restarted = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
        let restored_session = restarted
            .sessions()
            .get_session(&session_id)
            .expect("session restored across restart");
        let restored_queued = restored_session
            .queued_prompts_for_agent(&agent_id)
            .and_then(|q| q.back())
            .expect("queued prompt restored across restart");
        assert_eq!(
            crate::provider::prompt_attachments::resolve_local_attachment_path(
                restored_queued.attachments()[0].url(),
            )
            .as_deref(),
            Some(attachment_path_str.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(&attachment_path_str)
                .expect("durable attachment must still exist on disk after restart and temp wipe"),
            "SURVIVES_RESTART_AND_TMP_WIPE\n"
        );
        assert_eq!(
            std::fs::read_to_string(&tmp_existing_path).expect("old temp file untouched"),
            "legacy temp note\n"
        );

        // Room deletion in this commit leaves durable attachment files intact (row 3198 owns purge).
        let restarted_router =
            CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
        restarted_router
            .runtime_state
            .delete_session_ref(&session_id, None)
            .await
            .expect("delete isolated test room");
        assert!(
            std::path::Path::new(&attachment_path_str).is_file(),
            "durable prompt attachment must remain on disk after Room deletion"
        );

        // Unwritable durable folder refuses cleanly without half-sending, and long/special
        // filenames deliver cleanly via send_agent_message while preserving full display names.
        let mut config2 = DaemonConfig::for_tests();
        config2.room_agent_tools = true;
        let mut app2 = DaemonApp::bootstrap(config2).expect("boot kernel 2");
        let (session2, sender2) = crate::app::KernelSessionService::new(&mut app2)
            .create_session(CreateSessionRequest::new(
                "workspace-durable-att-2",
                temp.path().to_string_lossy(),
            ))
            .expect("create session 2");
        let sender2 = app2
            .agents_mut()
            .alias_agent(sender2.id(), Some("sender2".to_string()))
            .expect("sender2 alias");
        let other_agent = spawn_test_agent(&mut app2, session2.id(), "blocked-agent", "dev-stub");
        let _other_run = launch_test_provider(
            &mut app2,
            session2.id(),
            other_agent.id(),
            "dev-stub",
            "dev-stub",
            "blocked-model",
        );
        let blocker_path = expected_durable_root
            .join(session2.id())
            .join(other_agent.id());
        std::fs::create_dir_all(blocker_path.parent().unwrap()).expect("session2 att dir");
        std::fs::write(&blocker_path, b"not a directory").expect("place blocking file");
        let client_attachment = crate::app::KernelSessionService::new(&mut app2)
            .attach(crate::attachment::AttachRequest::new(
                session2.id(),
                "client-durable-att-2",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attach client 2");
        let receiver = spawn_test_agent(&mut app2, session2.id(), "long-receiver", "dev-stub");
        let _receiver_run = launch_test_provider(
            &mut app2,
            session2.id(),
            receiver.id(),
            "dev-stub",
            "dev-stub",
            "long-receiver-model",
        );
        if app2
            .sessions()
            .get_session(session2.id())
            .unwrap()
            .active_prompt_for_agent(receiver.id())
            .is_some()
        {
            app2.prompt_owner_complete_active_prompt_only(session2.id(), receiver.id())
                .expect("clear fixture turn");
        }
        let sender_run = launch_test_provider(
            &mut app2,
            session2.id(),
            sender2.id(),
            "dev-stub",
            "dev-stub",
            "sender-2-model",
        );
        let sender_prompt_id = app2
            .sessions()
            .get_session(session2.id())
            .unwrap()
            .active_prompt_for_agent(sender2.id())
            .expect("sender2 active prompt")
            .id()
            .to_string();
        let owner_user_id = session2.owner_user_id().to_string();
        let session2_id = session2.id().to_string();
        let router2 = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app2)), 4);

        let unwritable_req =
            crate::local::LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
                notify: None,
                session_id: session2_id.clone(),
                attachment_id: client_attachment.id().to_string(),
                target_agent_id: Some(other_agent.id().to_string()),
                prompt: "Do not half-send this message.".to_string(),
                attachments: vec![crate::session::PromptAttachment::new(
                    "chariox-terminal://attachment/0",
                    "text/plain",
                    Some("unsent.txt".to_string()),
                )
                .with_contents_base64(
                    base64::engine::general_purpose::STANDARD.encode("unsent body"),
                )],
            });
        let unwritable_cmd = crate::runtime::command::KernelCommand::from_local_request(
            "cmd-unwritable-att",
            None,
            None,
            &unwritable_req,
        );
        let err = router2
            .dispatch(unwritable_cmd, unwritable_req)
            .await
            .expect_err("unwritable durable attachment folder must refuse submission");
        assert!(
            err.to_string().contains("your message was not sent"),
            "{err}"
        );
        let snap_after_refusal = router2
            .runtime_state
            .session_snapshot(&session2_id)
            .await
            .expect("snapshot after refusal");
        assert!(snap_after_refusal
            .queued_prompts_for_agent(other_agent.id())
            .is_none_or(|q| q.is_empty()));

        let sender_token = sender_run
            .runtime_mcp_auth_token()
            .expect("sender token")
            .to_string();
        router2
            .runtime_state
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner_user_id,
                room: session2_id.clone(),
                agent: sender2.id().to_string(),
                prompt: sender_prompt_id.clone(),
                run: Some(sender_run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .expect("sender begin");
        let long_ascii = format!("{}.txt", "a".repeat(246));
        let special_name = "50%20off #1?.txt";
        let send_long = router2
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": "@long-receiver",
                    "message": "Read the attached files.",
                    "urgent": true,
                    "origin_prompt_id": sender_prompt_id,
                    "attachments": [
                        {
                            "url": "long-ascii",
                            "mime": "text/plain",
                            "filename": long_ascii,
                            "contents_base64": base64::engine::general_purpose::STANDARD.encode("long-ascii-body"),
                        },
                        {
                            "url": "special-name",
                            "mime": "text/plain",
                            "filename": special_name,
                            "contents_base64": base64::engine::general_purpose::STANDARD.encode("special-name-body"),
                        },
                    ],
                }),
            )
            .await
            .expect("long-filename send should dispatch");
        assert!(send_long.ok, "send failed: {:?}", send_long.payload);
        router2
            .runtime_state
            .wait_for_inbox_deliveries_for_tests()
            .await;
        if router2
            .runtime_state
            .session_snapshot(&session2_id)
            .await
            .expect("pre-check snapshot")
            .active_prompt_for_agent(receiver.id())
            .is_none()
        {
            router2
                .runtime_state
                .deliver_agent_inbox_for_test(&session2_id, receiver.id())
                .await
                .expect("deliver long-filename message");
        }
        let long_snap = router2
            .runtime_state
            .session_snapshot(&session2_id)
            .await
            .expect("long snapshot");
        let long_active = long_snap
            .active_prompt_for_agent(receiver.id())
            .expect("long-filename message must arrive");
        assert_eq!(long_active.attachments().len(), 2);
        assert_eq!(
            long_active.attachments()[0].filename(),
            Some(long_ascii.as_str())
        );
        assert_eq!(long_active.attachments()[1].filename(), Some(special_name));
        let p0 = crate::provider::prompt_attachments::resolve_local_attachment_path(
            long_active.attachments()[0].url(),
        )
        .expect("long ascii path");
        let p1 = crate::provider::prompt_attachments::resolve_local_attachment_path(
            long_active.attachments()[1].url(),
        )
        .expect("special name path");
        assert!(std::path::Path::new(&p0).starts_with(&expected_durable_root));
        assert!(std::path::Path::new(&p1).starts_with(&expected_durable_root));
        assert_eq!(std::fs::read_to_string(&p0).unwrap(), "long-ascii-body");
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "special-name-body");
    });
}
