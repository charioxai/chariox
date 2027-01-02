// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3310: a workflow step whose agent loads tools requiring a provider catalog
//! reload (kernel browser or extension) stays open across the reload, preserves its
//! missing-output follow-up budget, hides any second prompt from the person, respects
//! Stop/Pause and kernel restart, fails clearly if relaunch fails or loops repeatedly,
//! and leaves non-owed workflow steps and ordinary Room agents unchanged.

use super::*;

struct WorkflowLoaderFixture {
    _worktree: crate::test_support::TestWorktree,
    app: Arc<Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    workflow_run_id: String,
    node_run_id: String,
    prompt_id: String,
    provider_run_id: String,
    auth_token: String,
    config: crate::config::DaemonConfig,
}

async fn setup_workflow_loader_fixture(name: &str) -> WorkflowLoaderFixture {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.room_agent_tools = true;
    config.provider_runtime_init_delay_ms = 0;

    let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
        .expect("test app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    let run = app
        .providers_mut()
        .enable_workflow_tools(run.id())
        .expect("workflow tools should be enabled on initial provider run");
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should have runtime MCP auth token")
        .to_string();
    app.update_provider_run_projection(run.clone());
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "opencode",
            None,
            None,
            None,
            Default::default(),
        )
        .expect("agent runtime profile should update to opencode");

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("row3310-qa".to_string()))
        .expect("workflow should be created");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .expect("node should be added");
    app.sessions_mut()
        .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
        .expect("node should be allowed to complete the run");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let queued_invocation = app
        .sessions_mut()
        .prepare_workflow_prompt_with_publication_invocation(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("Inspect the local page and report.".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
            None,
        )
        .expect("workflow invocation should prepare");
    let workflow_run = app
        .sessions_mut()
        .invoke_queued_workflow_endpoint(session.id(), &queued_invocation)
        .expect("workflow run should be created");
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    let run = app
        .providers_mut()
        .mark_workflow_fresh_context(run.id(), &node_run_id)
        .expect("fresh context node run should mark");
    app.update_provider_run_projection(run.clone());
    let rendered_prompt = format!(
        "<endpoint-prompt>\nInspect the local page and report.\n</endpoint-prompt>\n<delivery-token>workflow-ack:{node_run_id}</delivery-token>"
    );
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            rendered_prompt.clone(),
            None,
            None,
        )
        .expect("workflow turn should be prepared");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_id)
        .expect("workflow node run should start");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent.id(),
        rendered_prompt,
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &node_run_id);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("workflow prompt should start")
    else {
        panic!("workflow prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("workflow prompt should be marked delivered");
    app.operational_history_store()
        .append_transcript(
            &crate::history::SessionHistoryEntry::user_prompt(
                session.id(),
                prompt.source_attachment_id(),
                agent.id(),
                prompt.prompt(),
            ),
            crate::history::HistoryEventTurnContext {
                session_id: Some(session.id().to_string()),
                agent_id: Some(agent.id().to_string()),
                turn_id: Some(prompt.id().to_string()),
                prompt_id: Some(prompt.id().to_string()),
                provider_run_id: Some(run.id().to_string()),
                ..crate::history::HistoryEventTurnContext::default()
            },
        )
        .expect("workflow prompt history entry should record");
    app.durable_state_store()
        .persist_workflow_runtime_transition_with_invocation(
            &app.sessions().get_session(session.id()).unwrap(),
            "test_workflow_started",
            Some(
                crate::durable_state::workflow_invocation_provenance::WorkflowUserInvocation {
                    queue_item_id: queued_invocation.id().to_string(),
                    user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                },
            ),
        )
        .expect("workflow state should persist");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .expect("agent task should be ensured");

    WorkflowLoaderFixture {
        _worktree: worktree,
        app,
        runtime,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        workflow_run_id: workflow_run.id().to_string(),
        node_run_id,
        prompt_id: prompt.id().to_string(),
        provider_run_id: run.id().to_string(),
        auth_token,
        config,
    }
}

async fn set_agent_provider(app: &Arc<Mutex<DaemonApp>>, agent_id: &str, provider: &str) {
    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent_id,
            provider,
            None,
            None,
            None,
            Default::default(),
        )
        .expect("agent runtime profile should update");
}

async fn settle_turn(
    runtime: &KernelRuntimeState,
    session_id: &str,
    provider_run_id: &str,
) -> crate::app::ProviderRunExitSessionSummary {
    let _ = runtime
        .settle_owned_provider_prompt(session_id, provider_run_id, true, false, false)
        .await
        .expect("initial settlement signal should succeed");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    runtime
        .settle_owned_provider_prompt(session_id, provider_run_id, false, false, false)
        .await
        .expect("quiet-drain settlement should succeed")
}

async fn wait_for_active_prompt_id(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    expected_id: &str,
) -> crate::session::PromptQueueItem {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(session_id)
                .expect("session should exist");
            if let Some(prompt) = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
            {
                if prompt.id() == expected_id && !prompt.delivery_pending() {
                    break prompt;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let session = runtime.owned.session_store.get_session(session_id).unwrap();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id);
        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))
            .unwrap();
        panic!(
            "timed out waiting for active prompt `{expected_id}`; active={active:?}; tasks={tasks:?}"
        )
    })
}

fn resolve_workflow_run_any(
    runtime: &KernelRuntimeState,
    session_id: &str,
    workflow_run_id: &str,
) -> crate::session::WorkflowRun {
    let session = runtime
        .owned
        .session_store
        .get_session(session_id)
        .expect("session should exist");
    runtime
        .owned
        .agent_workflow_source(&session, workflow_run_id)
        .expect("workflow run lookup should succeed")
        .expect("workflow run should exist in hot or archived store")
}

#[tokio::test]
async fn row3310_workflow_browser_loader_keeps_step_open_without_follow_up() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-browser-loader").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    // 1. Workflow step agent calls chariox.load_kernel_browser.
    let loaded = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    assert_eq!(loaded.payload["requires_provider_restart"], true);

    // Keep the inert dev-stub fixture run reusable when the continuation dispatches.
    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

    // 2. Agent obeys and ends its turn without submitting workflow output.
    let settled = settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;
    assert!(settled.had_active_prompt);

    // 3. Continuation starts automatically on the same workflow step.
    let expected_continuation_id = format!("task-catalog:{}", f.prompt_id);
    let continued = wait_for_active_prompt_id(
        &f.runtime,
        &f.session_id,
        &f.agent_id,
        &expected_continuation_id,
    )
    .await;
    assert_eq!(
        continued.workflow_run_id(),
        Some(f.workflow_run_id.as_str())
    );
    assert_eq!(
        continued.workflow_node_run_id(),
        Some(f.node_run_id.as_str())
    );
    assert!(
        crate::session::is_internal_prompt_echo_id(continued.id()),
        "continuation prompt must stay hidden from the person"
    );

    // No second user-visible prompt may appear in history.
    let user_prompts: Vec<_> = f
        .runtime
        .owned
        .operational_history_store
        .load_session_events(&f.session_id, Some(&f.agent_id))
        .expect("history should load")
        .into_iter()
        .filter(|event| {
            event.kind == crate::history::HistoryEventKind::UserPrompt
                && !event
                    .prompt_id
                    .as_deref()
                    .is_some_and(crate::session::is_internal_prompt_echo_id)
        })
        .collect();
    assert_eq!(
        user_prompts.len(),
        1,
        "catalog continuation must not add a second user-visible prompt: {user_prompts:?}"
    );

    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(run.status(), crate::session::WorkflowRunStatus::Running);
    assert_eq!(
        run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Running
    );
    assert!(run.failure_events().is_empty());

    // 4. Prove the missing-output reminder budget was NOT consumed by the reload:
    // ending the continuation turn without output now triggers the one follow-up reminder.
    let settled_after_reload = settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;
    assert!(settled_after_reload.had_active_prompt);
    let session = f
        .runtime
        .owned
        .session_store
        .get_session(&f.session_id)
        .expect("session should exist");
    let follow_up = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent_id)
        .expect("the single missing-output follow-up reminder must still be available");
    assert_eq!(
        follow_up.id(),
        format!(
            "{}{}",
            crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX,
            expected_continuation_id
        )
    );

    // 5. Verify spawn_provider_relaunch preserves workflow_tools_enabled & fresh context node id.
    let terminated = f
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&f.session_id, &f.provider_run_id)
        .expect("old run should terminate")
        .into_run();
    let reload_req = crate::provider::LaunchProviderRequest::new(
        &f.session_id,
        "dev-stub",
        "dev-stub",
        "default",
        "default",
    )
    .with_agent_id(&f.agent_id)
    .with_working_directory(f._worktree.path().to_path_buf());
    f.runtime
        .spawn_provider_relaunch(reload_req, 0, Some(terminated.id().to_string()), 0);
    let relaunched = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(run) = f
                .runtime
                .owned
                .provider_store
                .get_run_for_agent(&f.session_id, &f.agent_id)
            {
                if run.id() != terminated.id()
                    && run.state() == crate::provider::ProviderRunState::Running
                {
                    break run;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("replacement provider should relaunch");
    assert!(
        relaunched.workflow_tools_enabled(),
        "reloaded workflow provider run must preserve workflow_tools_enabled"
    );
    assert_eq!(
        relaunched.workflow_fresh_context_node_run_id(),
        Some(f.node_run_id.as_str()),
        "reloaded workflow provider run must preserve workflow_fresh_context_node_run_id"
    );
}

#[tokio::test]
async fn row3310_workflow_request_extension_keeps_step_open_and_continues() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-request-extension").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    let mcp_name = "row3310-test-mcp";
    register_test_mcp(&f.runtime, &f.auth_token, mcp_name).await;

    let grant = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({
                "kind": "mcp",
                "name": mcp_name,
            }),
        )
        .await
        .expect("request_extension should succeed");
    assert!(grant.ok, "request_extension payload={:?}", grant.payload);
    assert_eq!(grant.payload["effective"], "after_provider_reload");
    assert_eq!(grant.payload["requires_provider_restart"], true);

    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;
    settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;

    let expected_continuation_id = format!("task-catalog:{}", f.prompt_id);
    let continued = wait_for_active_prompt_id(
        &f.runtime,
        &f.session_id,
        &f.agent_id,
        &expected_continuation_id,
    )
    .await;
    assert_eq!(
        continued.workflow_run_id(),
        Some(f.workflow_run_id.as_str())
    );
    assert_eq!(
        continued.workflow_node_run_id(),
        Some(f.node_run_id.as_str())
    );
    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(run.status(), crate::session::WorkflowRunStatus::Running);
    assert!(run.failure_events().is_empty());
}

#[tokio::test]
async fn row3310_workflow_catalog_continuation_survives_kernel_restart() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-restart").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    let loaded = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;
    settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;
    // Simulate the kernel stopping right after settlement committed the durable bound task
    // and before the spawned in-memory continuation runs.
    f.runtime
        .owned
        .pending_mcp_continuations
        .write()
        .remove(&f.agent_id);

    let expected_continuation_id = format!("task-catalog:{}", f.prompt_id);
    let bound_tasks = f
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&f.session_id), Some(&f.agent_id))
        .expect("tasks should load");
    assert!(
        bound_tasks.iter().any(|t| {
            t.prompt_id == f.prompt_id
                && t.pending_prompt_id.as_deref() == Some(expected_continuation_id.as_str())
        }),
        "durable task must be bound before restart: {bound_tasks:?}"
    );

    let session_id = f.session_id.clone();
    let agent_id = f.agent_id.clone();
    let workflow_run_id = f.workflow_run_id.clone();
    let node_run_id = f.node_run_id.clone();
    let config = f.config.clone();
    let worktree = f._worktree;
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(_hold_poller);
    drop(f.runtime);
    drop(f.app);

    // Boot a fresh kernel against the same durable store; all in-memory state is gone.
    let app2 = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let router2 = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app2)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime2 = router2.runtime_state();
    let _summary = runtime2.recover_durable_runtime_after_restart().await;

    let resumed =
        wait_for_active_prompt_id(&runtime2, &session_id, &agent_id, &expected_continuation_id)
            .await;
    assert_eq!(resumed.workflow_run_id(), Some(workflow_run_id.as_str()));
    assert_eq!(resumed.workflow_node_run_id(), Some(node_run_id.as_str()));
    assert!(
        resumed
            .hidden_system_context()
            .contains("Inspect the local page and report."),
        "restarted workflow continuation must retain node turn context: {}",
        resumed.hidden_system_context()
    );
    let resumed_workflow_run = resolve_workflow_run_any(&runtime2, &session_id, &workflow_run_id);
    assert_eq!(
        resumed_workflow_run.status(),
        crate::session::WorkflowRunStatus::Running,
        "restarted workflow run with an owed catalog continuation must stay Running, not be stopped as orphaned: {:?}",
        resumed_workflow_run.failure_events()
    );
    assert!(resumed_workflow_run.failure_events().is_empty());
    let resumed_run = runtime2
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("restarted workflow step must have a launched provider run");
    assert!(
        resumed_run.workflow_tools_enabled(),
        "restarted workflow provider run must enable workflow tools"
    );
    let token2 = resumed_run
        .runtime_mcp_auth_token()
        .expect("restarted run should have runtime MCP auth token");
    let listing = runtime2.runtime_catalog_listing(token2);
    assert!(
        listing
            .iter()
            .any(|(name, _, _)| name == "chariox.kernel_browser"),
        "restarted workflow agent must still list loaded browser tools"
    );
    runtime2.shutdown_cleanup().await.unwrap();
    drop(worktree);
}

#[tokio::test]
async fn row3310_workflow_turn_ended_just_before_restart_continues_without_in_memory_state() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();

    // Case A: turn called load_kernel_browser and finished just before the kernel went down
    // (before settlement ran). After restart, all in-memory continuation state is gone; when
    // recovery sees the finished turn and calls complete_local_prompt_of_run, the step MUST
    // continue under task-catalog:<prompt> instead of failing or standing still.
    let f = setup_workflow_loader_fixture("row3310-ended-before-restart").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);
    let loaded = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

    let session_id = f.session_id.clone();
    let agent_id = f.agent_id.clone();
    let workflow_run_id = f.workflow_run_id.clone();
    let node_run_id = f.node_run_id.clone();
    let prompt_id = f.prompt_id.clone();
    let provider_run_id = f.provider_run_id.clone();
    let config = f.config.clone();
    let worktree = f._worktree;
    // Kernel stops WITHOUT calling settle_owned_provider_prompt: only durable state remains.
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(_hold_poller);
    drop(f.runtime);
    drop(f.app);

    let app2 = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let router2 = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app2)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime2 = router2.runtime_state();
    assert!(
        runtime2.owned.pending_mcp_continuations.write().is_empty(),
        "restarted kernel starts with empty in-memory continuation state"
    );

    // Recovery finds the provider turn already ended before shutdown and completes it.
    runtime2
        .complete_local_prompt_of_run(
            &session_id,
            &agent_id,
            Some(&provider_run_id),
            Some(&prompt_id),
        )
        .await
        .expect("finished loader turn completion after restart should succeed");

    let expected_continuation_id = format!("task-catalog:{prompt_id}");
    let resumed =
        wait_for_active_prompt_id(&runtime2, &session_id, &agent_id, &expected_continuation_id)
            .await;
    assert_eq!(resumed.workflow_run_id(), Some(workflow_run_id.as_str()));
    assert_eq!(resumed.workflow_node_run_id(), Some(node_run_id.as_str()));
    let run = resolve_workflow_run_any(&runtime2, &session_id, &workflow_run_id);
    assert_eq!(
        run.status(),
        crate::session::WorkflowRunStatus::Running,
        "workflow step whose turn ended just before restart must stay Running, not fail"
    );
    assert!(run.failure_events().is_empty());
    let resumed_run = runtime2
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("restarted workflow step must have a running provider");
    let token2 = resumed_run
        .runtime_mcp_auth_token()
        .expect("restarted run should have runtime MCP auth token");
    assert!(
        runtime2
            .runtime_catalog_listing(token2)
            .iter()
            .any(|(name, _, _)| name == "chariox.kernel_browser"),
        "restarted workflow agent must list loaded browser tools"
    );
    runtime2.shutdown_cleanup().await.unwrap();
    drop(worktree);

    // Case B: settle_owned_provider_prompt itself runs when in-memory pending_mcp_continuations
    // was cleared (e.g. handed-over provider turn settling right after restart). Durable
    // armed_catalog_continuations must still recognize the owed start and launch the continuation.
    let f2 = setup_workflow_loader_fixture("row3310-settle-after-memory-loss").await;
    let _hold_poller2 = f2
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f2.agent_id);
    f2.runtime
        .dispatch_authenticated_runtime_tool_call(
            &f2.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    // Drop ALL in-memory continuation state before settlement runs.
    f2.runtime.owned.pending_mcp_continuations.write().clear();
    set_agent_provider(&f2.app, &f2.agent_id, "dev-stub").await;

    settle_turn(&f2.runtime, &f2.session_id, &f2.provider_run_id).await;

    let expected2 = format!("task-catalog:{}", f2.prompt_id);
    let continued2 =
        wait_for_active_prompt_id(&f2.runtime, &f2.session_id, &f2.agent_id, &expected2).await;
    assert_eq!(
        continued2.workflow_run_id(),
        Some(f2.workflow_run_id.as_str())
    );
    let run2 = resolve_workflow_run_any(&f2.runtime, &f2.session_id, &f2.workflow_run_id);
    assert_eq!(run2.status(), crate::session::WorkflowRunStatus::Running);
    assert!(run2.failure_events().is_empty());
}

#[tokio::test]
async fn row3310_workflow_stop_withdraws_pending_catalog_continuation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-stop").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    f.runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

    settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;

    // User clicks Stop in the window between turn end and new start (before the spawned
    // continuation task begins).
    let (cancel_result, _) = f
        .runtime
        .execute_workflow_cancel_run_request(crate::local::CancelWorkflowRunRequest {
            session_id: f.session_id.clone(),
            workflow_run_ref: f.workflow_run_id.clone(),
        })
        .await;
    cancel_result.expect("Stop workflow run should succeed");
    // Let any spawned post-settlement continuation task run; it must now be a no-op.
    tokio::task::yield_now().await;

    assert!(
        !f.runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(&f.agent_id),
        "Stop must withdraw pending in-memory catalog continuation"
    );
    f.runtime
        .run_pending_mcp_continuation_after_completion(&f.session_id, &f.agent_id)
        .await
        .expect("continuation runner after Stop must be a no-op");
    f.runtime.continue_catalog_tasks_after_restart().await;

    let session = f
        .runtime
        .owned
        .session_store
        .get_session(&f.session_id)
        .expect("session should exist");
    assert!(
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent_id)
            .is_none(),
        "stopped workflow must never resume from a catalog continuation"
    );
    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(run.status(), crate::session::WorkflowRunStatus::Stopped);
}

#[tokio::test]
async fn row3310_workflow_pause_withdraws_pending_catalog_continuation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-pause").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    f.runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

    settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;

    // User clicks Pause in the window between turn end and new start (before the spawned
    // continuation task begins).
    let (pause_result, _) = f
        .runtime
        .execute_workflow_pause_run_request(crate::local::PauseWorkflowRunRequest {
            session_id: f.session_id.clone(),
            workflow_run_ref: f.workflow_run_id.clone(),
        })
        .await;
    pause_result.expect("Pause workflow run should succeed");
    // Let any spawned post-settlement continuation task run; it must now be a no-op.
    tokio::task::yield_now().await;

    assert!(
        !f.runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(&f.agent_id),
        "Pause must withdraw pending in-memory catalog continuation"
    );
    f.runtime
        .run_pending_mcp_continuation_after_completion(&f.session_id, &f.agent_id)
        .await
        .expect("continuation runner after Pause must be a no-op");
    f.runtime.continue_catalog_tasks_after_restart().await;

    let session = f
        .runtime
        .owned
        .session_store
        .get_session(&f.session_id)
        .expect("session should exist");
    assert!(
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent_id)
            .is_none(),
        "paused workflow must never resume from a catalog continuation"
    );
    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(run.status(), crate::session::WorkflowRunStatus::Paused);

    // Now the person presses Resume: the same step must start ONCE on a refreshed
    // provider run that has the loaded Browser tools, and end Completed with its result.
    let (resume_result, _) = f
        .runtime
        .execute_workflow_resume_run_request(crate::local::ResumeWorkflowRunRequest {
            session_id: f.session_id.clone(),
            workflow_run_ref: f.workflow_run_id.clone(),
        })
        .await;
    resume_result.expect("Resume workflow run should succeed");

    let resumed_prompt = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = f
                .runtime
                .owned
                .session_store
                .get_session(&f.session_id)
                .expect("session should exist");
            if let Some(prompt) = f
                .runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &f.agent_id)
            {
                if prompt.workflow_run_id() == Some(f.workflow_run_id.as_str())
                    && prompt.workflow_node_run_id() == Some(f.node_run_id.as_str())
                    && !prompt.delivery_pending()
                {
                    break prompt;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("resumed workflow step prompt must start and deliver");
    assert_ne!(resumed_prompt.id(), f.prompt_id);
    assert!(
        !resumed_prompt.id().starts_with("task-catalog:"),
        "Resume must start a fresh step prompt, not the old withdrawn catalog continuation: {}",
        resumed_prompt.id()
    );
    let resumed_prompt_id = resumed_prompt.id().to_string();

    // Old withdrawn continuation must never start a second prompt behind Resume.
    f.runtime
        .run_pending_mcp_continuation_after_completion(&f.session_id, &f.agent_id)
        .await
        .expect("post-resume continuation runner must be a no-op");
    f.runtime.continue_catalog_tasks_after_restart().await;
    let session_after_resume = f
        .runtime
        .owned
        .session_store
        .get_session(&f.session_id)
        .expect("session should exist");
    assert_eq!(
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_after_resume, &f.agent_id)
            .map(|prompt| prompt.id().to_string()),
        Some(resumed_prompt_id),
        "resumed step must remain the single active prompt"
    );
    assert!(
        f.runtime
            .owned
            .prompt_state_owner
            .state_parts(&session_after_resume, &f.agent_id)
            .1
            .is_empty(),
        "Pause -> Resume must never enqueue a duplicate continuation for the same step"
    );

    // The provider run serving the resumed step MUST be a fresh replacement run
    // (not the stale pre-Browser run), with workflow tools and Browser listed.
    let resumed_provider_run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.session_id, &f.agent_id)
        .expect("resumed step must have an active provider run");
    assert_ne!(
        resumed_provider_run.id(),
        f.provider_run_id,
        "Pause -> Resume must replace the stale pre-Browser provider run so the Browser is available"
    );
    assert!(
        resumed_provider_run.workflow_tools_enabled(),
        "resumed provider run must keep workflow tools enabled"
    );
    let resumed_token = resumed_provider_run
        .runtime_mcp_auth_token()
        .expect("resumed provider run must have runtime MCP auth token")
        .to_string();
    assert!(
        f.runtime
            .runtime_catalog_listing(&resumed_token)
            .iter()
            .any(|(name, _, _)| name == "chariox.kernel_browser"),
        "resumed workflow provider run must list the loaded Browser tool"
    );

    // Submit the step's final workflow output and settle the turn: the run ends Completed.
    let submitted = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &resumed_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "workflow_output_json": "{\"summary\":\"browser check passed\",\"ok\":true}",
                "delivery_token": format!("workflow-ack:{}", f.node_run_id),
            }),
        )
        .await
        .expect("workflow output submission should succeed");
    assert!(
        submitted.ok,
        "submit output payload={:?}",
        submitted.payload
    );

    settle_turn(&f.runtime, &f.session_id, resumed_provider_run.id()).await;
    let completed = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(
        completed.status(),
        crate::session::WorkflowRunStatus::Completed,
        "resumed step must finish Completed with its result: {:?}",
        completed.failure_events()
    );
    assert!(
        completed
            .final_output()
            .is_some_and(|out| out.message().contains("browser check passed")),
        "completed run must hold the submitted result: {:?}",
        completed.final_output()
    );
}

#[tokio::test]
async fn row3310_workflow_relaunch_failure_fails_step_with_exact_reason() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-relaunch-fail").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    f.runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");

    // Verify wait_for_agent_provider_relaunch surfaces a relaunch failure immediately
    // with its exact reason instead of hanging until PROVIDER_RELAUNCH_WAIT (120s).
    let exact_reason = "relaunch failed: missing provider binary";
    f.runtime
        .owned
        .pending_mcp_continuations
        .record_relaunch_failure(&f.agent_id, exact_reason.to_string());
    let wait_err = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        f.runtime.wait_for_agent_provider_relaunch(
            &f.session_id,
            &f.agent_id,
            Some(&f.provider_run_id),
        ),
    )
    .await
    .expect("relaunch failure must surface immediately without waiting 120s")
    .expect_err("relaunch wait must return an error");
    assert!(
        wait_err.to_string().contains(exact_reason),
        "wait error must carry exact relaunch failure reason: {wait_err}"
    );

    // Now test the full continuation failure path on a workflow step: leave the agent on
    // an unstartable provider profile ("opencode" without installed auth/binary) so the
    // replacement start during continuation fails. The step MUST transition to Failed
    // with that failure reason and never stand still.
    let saved_pending = f
        .runtime
        .owned
        .pending_mcp_continuations
        .write()
        .get(&f.agent_id)
        .cloned()
        .expect("pending continuation should exist");
    settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;
    f.runtime
        .owned
        .pending_mcp_continuations
        .write()
        .remove(&f.agent_id);
    tokio::task::yield_now().await;
    // Retire the old dev-stub run and point the agent at an unauthenticated managed account
    // so starting the replacement provider deterministically fails during continuation.
    let unavailable = f
        .app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "opencode",
            "Unavailable",
        )
        .expect("unavailable account should register");
    f.app
        .lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            &f.agent_id,
            "opencode",
            Some(unavailable.profile_id),
            None,
            None,
            Default::default(),
        )
        .expect("agent should point at unavailable account");
    let _ = f
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&f.session_id, &f.provider_run_id);
    f.runtime
        .owned
        .pending_mcp_continuations
        .write()
        .insert(f.agent_id.clone(), saved_pending);

    let err = f
        .runtime
        .run_pending_mcp_continuation_after_completion(&f.session_id, &f.agent_id)
        .await
        .expect_err("unstartable replacement provider must fail the continuation");
    let err_text = err.to_string();

    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(
        run.status(),
        crate::session::WorkflowRunStatus::Failed,
        "failed continuation start must end the workflow run as Failed, not leave it standing still"
    );
    assert_eq!(
        run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Failed
    );
    assert!(
        run.failure_events().iter().any(|event| {
            event.kind() == crate::session::WorkflowFailureKind::ProviderFailure
                && event.message().contains(&err_text)
        }),
        "workflow failure events must record the exact start failure `{err_text}`: {:?}",
        run.failure_events()
    );
    let tasks = f
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&f.session_id), Some(&f.agent_id))
        .expect("tasks should load");
    assert!(
        tasks
            .iter()
            .all(|t| { t.state != crate::durable_state::agent_lifecycle::ExecutionState::Working }),
        "durable task must not stay Working after failed continuation: {tasks:?}"
    );
}

async fn register_test_mcp(runtime: &KernelRuntimeState, auth_token: &str, name: &str) {
    let reg = runtime
        .dispatch_authenticated_runtime_tool_call(
            auth_token,
            crate::transport::runtime_tools::REGISTER_MCP_TOOL,
            serde_json::json!({
                "config": {
                    "name": name,
                    "transport": {
                        "type": "stdio",
                        "command": "/bin/echo",
                        "args": [name]
                    }
                }
            }),
        )
        .await
        .expect("register_mcp should succeed");
    assert!(reg.ok, "register_mcp `{name}` payload={:?}", reg.payload);
}

#[tokio::test]
async fn row3310_workflow_four_different_extensions_in_a_row_all_go_through() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-four-extensions").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    for name in ["row3310-mail", "row3310-todo", "row3310-contacts"] {
        register_test_mcp(&f.runtime, &f.auth_token, name).await;
    }

    let mut current_prompt_id = f.prompt_id.clone();
    let steps: Vec<(&str, serde_json::Value)> = vec![
        ("chariox.load_kernel_browser", serde_json::json!({})),
        (
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({"kind": "mcp", "name": "row3310-mail"}),
        ),
        (
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({"kind": "mcp", "name": "row3310-todo"}),
        ),
        (
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({"kind": "mcp", "name": "row3310-contacts"}),
        ),
    ];

    for (index, (tool, args)) in steps.into_iter().enumerate() {
        set_agent_provider(&f.app, &f.agent_id, "opencode").await;
        let res = f
            .runtime
            .dispatch_authenticated_runtime_tool_call(&f.auth_token, tool, args)
            .await
            .expect("extension load should succeed");
        assert!(res.ok, "step {index} tool={tool} payload={:?}", res.payload);
        assert_eq!(res.payload["effective"], "after_provider_reload");
        set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

        settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;

        let next_prompt_id = format!("task-catalog:{current_prompt_id}");
        let next =
            wait_for_active_prompt_id(&f.runtime, &f.session_id, &f.agent_id, &next_prompt_id)
                .await;
        assert_eq!(next.workflow_run_id(), Some(f.workflow_run_id.as_str()));
        assert_eq!(next.workflow_node_run_id(), Some(f.node_run_id.as_str()));
        current_prompt_id = next_prompt_id;
    }

    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(
        run.status(),
        crate::session::WorkflowRunStatus::Running,
        "four different extensions in a row must all go through without hitting a cap"
    );
    assert!(run.failure_events().is_empty());
}

#[tokio::test]
async fn row3310_workflow_repeated_same_extension_hits_bounded_limit_and_new_tool_resets_count() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-loop-cap").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    register_test_mcp(&f.runtime, &f.auth_token, "row3310-mail").await;
    register_test_mcp(&f.runtime, &f.auth_token, "row3310-todo").await;

    let mut current_prompt_id = f.prompt_id.clone();
    // Round 0: new MCP "row3310-mail" (count -> 0)
    // Rounds 1..=2: same MCP "row3310-mail" twice (no-new-tool count -> 1, 2)
    // Round 3: new MCP "row3310-todo" (resets no-new-tool count -> 0)
    // Rounds 4..=6: same MCP "row3310-todo" three times (no-new-tool count -> 1, 2, 3)
    // Round 7: same MCP "row3310-todo" 4th consecutive no-new-tool round -> LimitExceeded
    let sequence = [
        ("row3310-mail", false),
        ("row3310-mail", false),
        ("row3310-mail", false),
        ("row3310-todo", false),
        ("row3310-todo", false),
        ("row3310-todo", false),
        ("row3310-todo", false),
        ("row3310-todo", true),
    ];

    for (mcp_name, expect_limit_exceeded) in sequence {
        set_agent_provider(&f.app, &f.agent_id, "opencode").await;
        let grant = f
            .runtime
            .dispatch_authenticated_runtime_tool_call(
                &f.auth_token,
                crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
                serde_json::json!({
                    "kind": "mcp",
                    "name": mcp_name,
                }),
            )
            .await
            .expect("request_extension should succeed");
        assert!(grant.ok, "grant payload={:?}", grant.payload);
        set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

        settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;

        if !expect_limit_exceeded {
            let next_prompt_id = format!("task-catalog:{current_prompt_id}");
            let next =
                wait_for_active_prompt_id(&f.runtime, &f.session_id, &f.agent_id, &next_prompt_id)
                    .await;
            assert_eq!(next.workflow_run_id(), Some(f.workflow_run_id.as_str()));
            current_prompt_id = next_prompt_id;
        }
    }

    let run = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(
        run.status(),
        crate::session::WorkflowRunStatus::Failed,
        "repeated no-new-tool reloads must fail the step instead of looping forever"
    );
    assert!(
        run.failure_events().iter().any(|event| {
            event.kind() == crate::session::WorkflowFailureKind::ProviderFailure
                && event
                    .message()
                    .contains("consecutive tool reload continuations without new tools")
        }),
        "failure events must explain the no-new-tool reload limit: {:?}",
        run.failure_events()
    );
    assert!(
        !f.runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(&f.agent_id),
        "pending continuation must be cleared when limit is exceeded"
    );
}

#[tokio::test]
async fn row3310_ordinary_room_agent_catalog_continuation_behaves_as_before() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let worktree = crate::test_support::TestWorktree::new("row3310-ordinary-agent");
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.room_agent_tools = true;
    let mut app = crate::test_support::bootstrap_authenticated_app(config)
        .expect("test app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("auth token should exist")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "ordinary-user",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should succeed");
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "open example.com",
            Vec::new(),
        )
        .expect("ordinary prompt should start")
    else {
        panic!("ordinary prompt should start immediately");
    };
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "opencode",
            None,
            None,
            None,
            Default::default(),
        )
        .expect("agent profile should update");

    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let _hold_poller = runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(agent.id());
    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .expect("agent task should be ensured");

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    set_agent_provider(&app, agent.id(), "dev-stub").await;
    settle_turn(&runtime, session.id(), run.id()).await;

    let expected = format!("task-catalog:{}", prompt.id());
    let continued = wait_for_active_prompt_id(&runtime, session.id(), agent.id(), &expected).await;
    assert!(continued.workflow_run_id().is_none());
    assert!(crate::session::is_internal_prompt_echo_id(continued.id()));
}

#[tokio::test]
async fn row3310_workflow_missing_output_without_matching_owed_start_still_fails() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();

    // Case A: no loader called -> follow-up fires, then fails with MissingStructuredOutput.
    let f_plain = setup_workflow_loader_fixture("row3310-no-loader").await;
    set_agent_provider(&f_plain.app, &f_plain.agent_id, "dev-stub").await;
    settle_turn(
        &f_plain.runtime,
        &f_plain.session_id,
        &f_plain.provider_run_id,
    )
    .await;
    let expected_follow_up = format!(
        "{}{}",
        crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX,
        f_plain.prompt_id
    );
    let follow_up = wait_for_active_prompt_id(
        &f_plain.runtime,
        &f_plain.session_id,
        &f_plain.agent_id,
        &expected_follow_up,
    )
    .await;
    assert!(follow_up
        .id()
        .starts_with(crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX));

    settle_turn(
        &f_plain.runtime,
        &f_plain.session_id,
        &f_plain.provider_run_id,
    )
    .await;
    let failed_plain = resolve_workflow_run_any(
        &f_plain.runtime,
        &f_plain.session_id,
        &f_plain.workflow_run_id,
    );
    assert_eq!(
        failed_plain.status(),
        crate::session::WorkflowRunStatus::Failed
    );
    assert!(
        failed_plain.failure_events().iter().any(|event| {
            event.kind() == crate::session::WorkflowFailureKind::MissingStructuredOutput
        }),
        "missing output without owed continuation must still fail with MissingStructuredOutput: {:?}",
        failed_plain.failure_events()
    );

    // Case B: a pending continuation armed for a DIFFERENT provider run does NOT keep this turn open.
    let f_other = setup_workflow_loader_fixture("row3310-other-run").await;
    let _hold_poller = f_other
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f_other.agent_id);
    f_other
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f_other.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    // Re-bind the durable armed continuation to a different provider run id.
    let mut armed = f_other
        .runtime
        .owned
        .load_armed_catalog_continuation(&f_other.agent_id)
        .expect("durable armed continuation should exist");
    armed.provider_run_id = "different-provider-run".to_string();
    f_other.runtime.owned.save_armed_catalog_continuation(armed);
    set_agent_provider(&f_other.app, &f_other.agent_id, "dev-stub").await;

    settle_turn(
        &f_other.runtime,
        &f_other.session_id,
        &f_other.provider_run_id,
    )
    .await;
    let expected_follow_up_other = format!(
        "{}{}",
        crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX,
        f_other.prompt_id
    );
    let follow_up_other = wait_for_active_prompt_id(
        &f_other.runtime,
        &f_other.session_id,
        &f_other.agent_id,
        &expected_follow_up_other,
    )
    .await;
    assert!(follow_up_other
        .id()
        .starts_with(crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX));
}

#[tokio::test]
async fn row3310_workflow_prompt_in_reload_gap_keeps_conversation_and_instructions() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let f = setup_workflow_loader_fixture("row3310-gap-prompt").await;
    let _hold_poller = f
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f.agent_id);

    // Record step-specific instructions & output schema into the workflow node's prepared turn
    // (as real workflow dispatch does) so we verify the in-memory continuation carries them even
    // after an ordinary user prompt runs in the reload gap.
    let step_instructions = "NODE_STEP_RULE_3310: return JSON with row3310_verdict";
    let rendered_with_instructions = format!(
        "<node-instructions>\n{step_instructions}\n</node-instructions>\n<endpoint-prompt>\nInspect the local page and report.\n</endpoint-prompt>\n<delivery-token>workflow-ack:{}</delivery-token>",
        f.node_run_id
    );
    f.runtime
        .owned
        .session_store
        .write()
        .prepare_workflow_turn(
            &f.session_id,
            &f.workflow_run_id,
            &f.node_run_id,
            format!("workflow-ack:{}", f.node_run_id),
            rendered_with_instructions,
            None,
            None,
        )
        .expect("workflow turn envelope should update");

    f.runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    let saved_pending = f
        .runtime
        .owned
        .pending_mcp_continuations
        .write()
        .get(&f.agent_id)
        .cloned()
        .expect("pending continuation should be armed");
    set_agent_provider(&f.app, &f.agent_id, "dev-stub").await;

    settle_turn(&f.runtime, &f.session_id, &f.provider_run_id).await;

    // Hold the continuation while a person sends a prompt during the reload gap, which starts
    // an ordinary provider run (without workflow_tools_enabled or workflow_fresh_context_node_run_id).
    f.runtime
        .owned
        .pending_mcp_continuations
        .write()
        .remove(&f.agent_id);
    let _ = f
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&f.session_id, &f.provider_run_id);
    let ordinary_run = f
        .app
        .lock()
        .await
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &f.session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(&f.agent_id),
        )
        .expect("ordinary provider run should launch in the gap");
    assert!(
        !ordinary_run.workflow_tools_enabled()
            && ordinary_run.workflow_fresh_context_node_run_id().is_none(),
        "gap provider run must be an ordinary run without workflow marks"
    );
    f.runtime
        .owned
        .provider_run_projection
        .update(ordinary_run.clone());

    // A catalog continuation prompt must NEVER be classified as requiring a fresh context wipe,
    // even when flush_agent_context_before_run is true and the gap run lacks workflow marks.
    let expected_continuation_id = format!("task-catalog:{}", f.prompt_id);
    let probe_prompt = crate::session::PromptQueueItem::new(
        expected_continuation_id.clone(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&f.workflow_run_id),
        &f.agent_id,
        "Inspect the local page and report.",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(&f.workflow_run_id, &f.node_run_id);
    assert!(
        !f.runtime
            .owned
            .workflow_prompt_requires_fresh_provider_context(
                &f.session_id,
                &f.agent_id,
                &probe_prompt,
            )
            .expect("fresh-context check should succeed"),
        "catalog continuation must never count as a fresh context wipe after a gap turn"
    );

    // Restore the pending continuation and let the in-memory continuation path run.
    f.runtime
        .owned
        .pending_mcp_continuations
        .write()
        .insert(f.agent_id.clone(), saved_pending);
    f.runtime
        .run_pending_mcp_continuation_after_completion(&f.session_id, &f.agent_id)
        .await
        .expect("in-memory continuation after gap turn should succeed");

    let continued = wait_for_active_prompt_id(
        &f.runtime,
        &f.session_id,
        &f.agent_id,
        &expected_continuation_id,
    )
    .await;
    assert_eq!(
        continued.workflow_run_id(),
        Some(f.workflow_run_id.as_str())
    );
    assert_eq!(
        continued.workflow_node_run_id(),
        Some(f.node_run_id.as_str())
    );
    assert!(
        continued
            .hidden_system_context()
            .contains(step_instructions),
        "in-memory continuation must carry the recorded workflow step instructions and schema: {}",
        continued.hidden_system_context()
    );

    let workflow_run_after = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.session_id, &f.agent_id)
        .expect("continuation must run on an active provider run");
    assert!(
        workflow_run_after.workflow_tools_enabled(),
        "continuation after an ordinary gap run must run on a workflow-tools-enabled provider run"
    );
    let token = workflow_run_after
        .runtime_mcp_auth_token()
        .expect("workflow run must have runtime MCP token")
        .to_string();
    let submitted = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "workflow_output_json": "{\"row3310_verdict\":\"ok\"}",
                "delivery_token": format!("workflow-ack:{}", f.node_run_id),
            }),
        )
        .await
        .expect("output submission should succeed");
    assert!(
        submitted.ok,
        "submit output payload={:?}",
        submitted.payload
    );
    settle_turn(&f.runtime, &f.session_id, workflow_run_after.id()).await;

    let completed = resolve_workflow_run_any(&f.runtime, &f.session_id, &f.workflow_run_id);
    assert_eq!(
        completed.status(),
        crate::session::WorkflowRunStatus::Completed
    );
}

#[tokio::test]
async fn row3310_durable_catalog_rows_cleared_on_completion_failure_and_room_purge() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();

    // Case A: normal step completion clears workflow_catalog_no_new_tool_rounds and armed row.
    let f_ok = setup_workflow_loader_fixture("row3310-cleanup-complete").await;
    let _hold_ok = f_ok
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f_ok.agent_id);
    f_ok.runtime
        .dispatch_authenticated_runtime_tool_call(
            &f_ok.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert!(f_ok
        .runtime
        .owned
        .load_armed_catalog_continuation(&f_ok.agent_id)
        .is_some());
    set_agent_provider(&f_ok.app, &f_ok.agent_id, "dev-stub").await;
    settle_turn(&f_ok.runtime, &f_ok.session_id, &f_ok.provider_run_id).await;
    let cont_id = format!("task-catalog:{}", f_ok.prompt_id);
    wait_for_active_prompt_id(&f_ok.runtime, &f_ok.session_id, &f_ok.agent_id, &cont_id).await;
    assert!(
        f_ok.runtime
            .owned
            .load_workflow_catalog_no_new_tool_rounds(&f_ok.node_run_id)
            .is_some(),
        "round count row should exist while step is active"
    );
    let submitted = f_ok
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f_ok.auth_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "workflow_output_json": "{\"summary\":\"done\"}",
                "delivery_token": format!("workflow-ack:{}", f_ok.node_run_id),
            }),
        )
        .await
        .expect("output submission should succeed");
    assert!(submitted.ok);
    settle_turn(&f_ok.runtime, &f_ok.session_id, &f_ok.provider_run_id).await;
    assert_eq!(
        f_ok.runtime
            .owned
            .load_workflow_catalog_no_new_tool_rounds(&f_ok.node_run_id),
        None,
        "workflow_catalog_no_new_tool_rounds must be cleared when step completes"
    );
    assert_eq!(
        f_ok.runtime
            .owned
            .load_armed_catalog_continuation(&f_ok.agent_id),
        None,
        "armed_catalog_continuations must be empty after step completes"
    );

    // Case B: failed turn clears both armed_catalog_continuations and workflow_catalog_no_new_tool_rounds.
    let f_fail = setup_workflow_loader_fixture("row3310-cleanup-fail").await;
    let _hold_fail = f_fail
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f_fail.agent_id);
    f_fail
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f_fail.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    f_fail.runtime.owned.record_workflow_catalog_round(
        &f_fail.session_id,
        &f_fail.node_run_id,
        &f_fail.prompt_id,
        false,
        super::provider_mcp_continuation_runtime::MAX_WORKFLOW_CATALOG_NO_NEW_TOOL_ROUNDS,
    );
    assert!(f_fail
        .runtime
        .owned
        .load_armed_catalog_continuation(&f_fail.agent_id)
        .is_some());
    assert!(f_fail
        .runtime
        .owned
        .load_workflow_catalog_no_new_tool_rounds(&f_fail.node_run_id)
        .is_some());
    f_fail
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &f_fail.session_id,
            &f_fail.provider_run_id,
            "provider crashed during loader turn",
            false,
            Some(&f_fail.prompt_id),
            None,
            None,
        )
        .await
        .expect("turn failure should settle");
    assert_eq!(
        f_fail
            .runtime
            .owned
            .load_armed_catalog_continuation(&f_fail.agent_id),
        None,
        "armed_catalog_continuations must be cleared when the turn fails"
    );
    assert_eq!(
        f_fail
            .runtime
            .owned
            .load_workflow_catalog_no_new_tool_rounds(&f_fail.node_run_id),
        None,
        "workflow_catalog_no_new_tool_rounds must be cleared when the step fails"
    );

    // Case C: Room purge removes both armed_catalog_continuations and workflow_catalog_no_new_tool_rounds.
    let f_purge = setup_workflow_loader_fixture("row3310-cleanup-purge").await;
    let _hold_purge = f_purge
        .runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(&f_purge.agent_id);
    f_purge
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f_purge.auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    f_purge.runtime.owned.record_workflow_catalog_round(
        &f_purge.session_id,
        &f_purge.node_run_id,
        &f_purge.prompt_id,
        false,
        super::provider_mcp_continuation_runtime::MAX_WORKFLOW_CATALOG_NO_NEW_TOOL_ROUNDS,
    );
    assert!(f_purge
        .runtime
        .owned
        .load_armed_catalog_continuation(&f_purge.agent_id)
        .is_some());
    assert!(f_purge
        .runtime
        .owned
        .load_workflow_catalog_no_new_tool_rounds(&f_purge.node_run_id)
        .is_some());
    let owner_id = f_purge
        .runtime
        .owned
        .session_store
        .get_session(&f_purge.session_id)
        .expect("session should exist")
        .host_daemon_id()
        .to_string();
    f_purge
        .runtime
        .owned
        .durable_state_store
        .purge_deleted_session_rows(&owner_id, &f_purge.session_id, &[f_purge.agent_id.clone()])
        .expect("session purge should succeed");
    assert_eq!(
        f_purge
            .runtime
            .owned
            .load_armed_catalog_continuation(&f_purge.agent_id),
        None,
        "Room purge must delete armed_catalog_continuations rows for the session"
    );
    assert_eq!(
        f_purge
            .runtime
            .owned
            .load_workflow_catalog_no_new_tool_rounds(&f_purge.node_run_id),
        None,
        "Room purge must delete workflow_catalog_no_new_tool_rounds rows for the session"
    );
}
