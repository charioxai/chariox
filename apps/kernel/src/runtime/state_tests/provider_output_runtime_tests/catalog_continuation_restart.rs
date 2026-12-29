// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 664: an agent's browser tools and the request it loaded them for outlast a kernel restart.
use super::*;

struct LoaderTurn {
    session_id: String,
    agent_id: String,
    prompt_id: String,
    _worktree: crate::test_support::TestWorktree,
}

/// How far the loader turn got before the kernel stopped.
#[derive(Clone, Copy, PartialEq)]
enum StoppedAt {
    /// The turn still runs.
    TurnRunning,
    /// Settlement bound the task to its continuation; the prompt is still active.
    TaskBound,
    /// The turn ended as a real settlement leaves it: prompt complete, task bound.
    TurnEnded,
    /// A recovery admitted the continuation to the task (`BeginContinuation`) and stopped
    /// before the Room recorded the continuation prompt.
    ContinuationAdmitted,
    /// Restart recovery retiring the bound loader prompt admitted the continuation to the task
    /// and stopped before it marked the loader prompt.
    RetirementAdmitted,
    /// As `RetirementAdmitted`, and the loader prompt was written `Cancelling`; the kernel
    /// stopped before it removed the prompt.
    RetirementCancelling,
    /// The owner cancelled the bound loader turn (its prompt is `Cancelling`) and the kernel
    /// stopped before the cancellation ended.
    OwnerCancelling,
}

/// The agent loads the kernel browser through its runtime tool in a running turn, which ends
/// as far as `stopped_at` says. The kernel then stops before the continuation runs, and what
/// it held in memory is gone.
async fn loader_turn_before_a_restart(
    name: &str,
    config: &crate::config::DaemonConfig,
    stopped_at: StoppedAt,
) -> LoaderTurn {
    loader_turn_with_a_queue_before_a_restart(name, config, stopped_at, 0).await
}

/// As [`loader_turn_before_a_restart`], with `queued` of the person's prompts waiting behind the
/// loader turn when the kernel stops.
async fn loader_turn_with_a_queue_before_a_restart(
    name: &str,
    config: &crate::config::DaemonConfig,
    stopped_at: StoppedAt,
    queued: usize,
) -> LoaderTurn {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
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
        .unwrap();
    // The agent's provider caches its tool list, as Claude and Codex do, so loading tools
    // promises a continuation. The fixture run stays inert.
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "claude",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "loader-requester",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "open example.com in my browser",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("the loader turn must start");
    };
    for index in 0..queued {
        let outcome = app
            .submit_prompt(
                session.id(),
                source.id(),
                Some(agent.id()),
                &format!("queued request {index}"),
                Vec::new(),
            )
            .unwrap();
        assert!(
            matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Queued { .. }
            ),
            "the request waits behind the loader turn"
        );
    }
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    stop_after_the_loader_call(router, &run, &prompt, stopped_at).await;
    LoaderTurn {
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        prompt_id: prompt.id().into(),
        _worktree: worktree,
    }
}

/// The agent's turn calls the loader, ends as far as `stopped_at` says, and the kernel stops.
async fn stop_after_the_loader_call(
    router: crate::runtime::router::CommandRouter,
    run: &crate::provider::RuntimeProviderRun,
    prompt: &crate::session::PromptQueueItem,
    stopped_at: StoppedAt,
) {
    let runtime = router.runtime_state();
    let (session_id, agent_id) = (run.session_id(), prompt.target_agent_id());
    // The stopped kernel never got to run the continuation.
    let stopped_before_continuation = runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(agent_id)
        .expect("no continuation runs for this agent yet");
    let loaded = router
        .dispatch_authenticated_runtime_tool_call(
            run.runtime_mcp_auth_token().unwrap(),
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("the agent loads the kernel browser");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    if stopped_at != StoppedAt::TurnRunning {
        runtime
            .owned
            .settle_agent_task_answered_by(session_id, agent_id, prompt, run.id(), run.id(), false)
            .unwrap();
        let task = runtime
            .owned
            .durable_state_store
            .agent_turn_task(session_id, agent_id, prompt.id())
            .unwrap()
            .expect("the loader turn has a task");
        let continuation = format!("task-catalog:{}", prompt.id());
        assert_eq!(
            task.pending_prompt_id.as_deref(),
            Some(continuation.as_str()),
            "the task names the continuation it was promised: {task:?}"
        );
        if matches!(
            stopped_at,
            StoppedAt::TurnEnded | StoppedAt::ContinuationAdmitted
        ) {
            runtime
                .with_app_side_effect(|app| {
                    app.complete_active_prompt(session_id, agent_id, Some(run.id()))
                })
                .await
                .unwrap();
        }
        if matches!(
            stopped_at,
            StoppedAt::ContinuationAdmitted
                | StoppedAt::RetirementAdmitted
                | StoppedAt::RetirementCancelling
        ) {
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::BeginContinuation {
                        task: task.task_id.clone(),
                        room: session_id.into(),
                        agent: agent_id.into(),
                        prompt: continuation.clone(),
                        run: None,
                        now: crate::session::unix_epoch_ms(),
                    },
                )
                .unwrap();
            let admitted = runtime
                .owned
                .durable_state_store
                .agent_task(&task.task_id)
                .unwrap()
                .unwrap();
            assert_eq!(admitted.prompt_id, continuation, "{admitted:?}");
            assert_eq!(admitted.pending_prompt_id, None, "{admitted:?}");
        }
        if matches!(
            stopped_at,
            StoppedAt::RetirementCancelling | StoppedAt::OwnerCancelling
        ) {
            // The first write of a cancellation: the prompt is marked `Cancelling`, durably.
            let session = runtime.owned.session_store.get_session(session_id).unwrap();
            runtime
                .owned
                .prompt_state_owner
                .begin_cancelling_prompt_if_matches(&session, agent_id, Some(prompt.id()))
                .expect("the loader prompt is still active");
            runtime
                .owned
                .mirror_prompt_owner_agent_state(session_id, agent_id)
                .unwrap();
        }
    }
    runtime
        .owned
        .pending_mcp_continuations
        .write()
        .remove(agent_id);
    drop(stopped_before_continuation);
    runtime.shutdown_cleanup().await.unwrap();
    drop(runtime);
    drop(router);
}

/// The restarted kernel, with the provider it starts for the agent.
async fn restarted_kernel(
    config: &crate::config::DaemonConfig,
    turn: &LoaderTurn,
) -> (crate::runtime::router::CommandRouter, String) {
    restarted_kernel_with_a_queue(config, turn, 0).await
}

/// As [`restarted_kernel`], with `queued` of the person's prompts waiting behind the loader turn
/// before restart recovery runs.
async fn restarted_kernel_with_a_queue(
    config: &crate::config::DaemonConfig,
    turn: &LoaderTurn,
    queued: usize,
) -> (crate::runtime::router::CommandRouter, String) {
    let mut app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &turn.session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(&turn.agent_id),
        )
        .unwrap();
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let requester = (queued > 0).then(|| {
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &turn.session_id,
                "queued-requester",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap()
    });
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    for index in 0..queued {
        let outcome = runtime
            .owned
            .submit_local_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: turn.session_id.clone(),
                prompt: crate::session::PromptQueueItem::new(
                    format!("row664-queued-{index}"),
                    requester.as_ref().unwrap().id(),
                    &turn.agent_id,
                    format!("queued request {index}"),
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .unwrap()
            .unwrap()
            .outcome;
        assert!(
            matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Queued { .. }
            ),
            "the request waits behind the loader turn"
        );
    }
    drop(runtime);
    (router, token)
}

/// The restarted kernel, whose provider for the agent is still starting when restart recovery
/// runs. The caller completes the launch.
async fn restarted_kernel_with_a_starting_provider(
    config: &crate::config::DaemonConfig,
    turn: &LoaderTurn,
) -> (
    crate::runtime::router::CommandRouter,
    crate::app::StartedProviderLaunch,
) {
    let mut app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    let started = app
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                &turn.session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(&turn.agent_id),
        )
        .unwrap();
    assert_eq!(
        started.run.state(),
        crate::provider::ProviderRunState::Starting
    );
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    (router, started)
}

fn room_agent_tools() -> crate::config::DaemonConfig {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config
}

/// Cardcheck 11-26 item 8: after a cold restart the agent's provider must list the browser tools
/// it loaded before, or Claude is told they are gone and stops its browser task.
#[tokio::test]
async fn row664_a_restarted_kernel_lists_the_browser_tools_an_agent_loaded() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-listing", &config, StoppedAt::TurnRunning).await;
    let (router, token) = restarted_kernel(&config, &turn).await;
    let listing = router.runtime_state().runtime_catalog_listing(&token);
    assert!(
        listing
            .iter()
            .any(|(name, _, _)| name == "chariox.kernel_browser"),
        "the resumed agent lists its browser tools: {:?}",
        listing.iter().map(|tool| &tool.0).collect::<Vec<_>>()
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

/// Restart recovery runs; the promised continuation becomes the agent's turn and the task goes
/// on under it. Returns the continuation prompt and the recovery summary.
async fn recover_and_await_the_continuation(
    runtime: &KernelRuntimeState,
    turn: &LoaderTurn,
) -> (
    crate::session::PromptQueueItem,
    super::super::restart_recovery_runtime::DurableRestartRecoverySummary,
) {
    let summary = runtime.recover_durable_runtime_after_restart().await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let continuation = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(&turn.session_id);
            let session = runtime
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            if let Some(prompt) = session
                .active_prompt_for_agent(&turn.agent_id)
                .filter(|prompt| prompt.id() == continuation_id)
            {
                break prompt.clone();
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(&turn.session_id, sequence)
                .await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
            .unwrap();
        panic!(
            "the promised continuation must start after the restart; {summary:?}; tasks: {tasks:?}"
        )
    });
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == turn.prompt_id || task.prompt_id == continuation_id)
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Working,
        "the request goes on under its continuation: {task:?}"
    );
    assert_eq!(task.prompt_id, continuation_id);
    (continuation, summary)
}

/// The loader told the agent to end its turn because the kernel would refresh its tools and
/// continue the request. A kernel that restarts before that continuation ran keeps the
/// promise: the continuation turn starts, and the task is not ended as interrupted.
#[tokio::test]
async fn row664_a_promised_continuation_starts_after_a_restart() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-continuation", &config, StoppedAt::TurnEnded).await;
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    recover_and_await_the_continuation(&runtime, &turn).await;
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 P1 (:114): settlement bound the task to its continuation, and the kernel stopped
/// before the loader prompt was recorded complete. The binding proves that turn ended: recovery
/// retires the loader prompt without resuming it on the provider, and the continuation runs.
#[tokio::test]
async fn row664_a_restart_after_the_bind_retires_the_loader_turn_and_continues() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart("row664-bound", &config, StoppedAt::TaskBound).await;
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    let (_, summary) = recover_and_await_the_continuation(&runtime, &turn).await;
    assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
    assert_eq!(
        summary.accepted_local_redispatched
            + summary.uncertain_original_redispatched
            + summary.provider_continuations_dispatched,
        0,
        "the ended loader turn is not resumed on the provider: {summary:?}"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 P1 (:152): a recovery admitted the continuation to the task and the kernel
/// stopped again before the Room recorded the continuation prompt. The next restart still
/// starts it.
#[tokio::test]
async fn row664_a_second_restart_after_the_continuation_was_admitted_still_starts_it() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-admitted", &config, StoppedAt::ContinuationAdmitted)
            .await;
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    recover_and_await_the_continuation(&runtime, &turn).await;
    runtime.shutdown_cleanup().await.unwrap();
}

/// Waits until the promised continuation is a prompt of the Room, running or queued.
async fn await_the_continuation_in_the_room(runtime: &KernelRuntimeState, turn: &LoaderTurn) {
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let in_room = |session: &crate::session::RuntimeSession| {
        session
            .active_prompt_for_agent(&turn.agent_id)
            .is_some_and(|prompt| prompt.id() == continuation_id)
            || session
                .queued_prompts_for_agent(&turn.agent_id)
                .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id))
    };
    let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(&turn.session_id);
            let session = runtime
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            if in_room(&session) {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(&turn.session_id, sequence)
                .await;
        }
    })
    .await;
    if found.is_err() {
        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
            .unwrap();
        panic!("the promised continuation must reach the Room after the restart; tasks: {tasks:?}");
    }
}

/// Review 1882 r2 P1 (:92): the person's queue behind the loader turn is full when restart
/// recovery runs. The continuation still reaches the Room: it takes the place its loader turn
/// left.
#[tokio::test]
async fn row664_a_full_queue_at_restart_still_gets_the_continuation_once_the_loader_retires() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-full-queue", &config, StoppedAt::TaskBound).await;
    let (router, _token) = restarted_kernel_with_a_queue(
        &config,
        &turn,
        crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT,
    )
    .await;
    let runtime = router.runtime_state();
    let summary = runtime.recover_durable_runtime_after_restart().await;
    assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
    await_the_continuation_in_the_room(&runtime, &turn).await;
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r2 P1 (:230): Claude's Stop hook ends the loader turn, and the bridge pass that
/// reads it completes the turn's prompt. The kernel stops right after that pass, before anything
/// else ran: the promise to continue the request must already be durable.
#[tokio::test]
async fn row664_a_restart_right_after_claudes_stop_ended_the_loader_turn_still_continues() {
    use std::io::Write as _;
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let worktree = crate::test_support::TestWorktree::new("row664-native-stop");
    let mut app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "claude",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();
    let context = worktree.path().join("context.txt");
    let events = worktree.path().join("events.jsonl");
    std::fs::write(&context, "").unwrap();
    std::fs::write(&events, "").unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude-headless",
        "default",
        "haiku",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "row664-native-stop-run".to_string(),
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "row664-native-stop".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::from([
                (
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT".into(),
                    context.display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_NATIVE_EVENTS".into(),
                    events.display().to_string(),
                ),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let token = "row664-native-stop-token";
    run.set_runtime_mcp_auth_token(Some(token.into()));
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run.clone());
    spawn_inert_pty_for_run(&mut app, run.id());
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "loader-requester",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "open example.com in my browser",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("the loader turn must start");
    };
    let app = Arc::new(Mutex::new(app));
    let cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().into(),
    };
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .unwrap();
    // The output pump is on the turn.
    runtime
        .pump_owned_provider_output(session.id(), run.id(), vec![], true)
        .await
        .unwrap();
    // The stopped kernel never got to run the continuation.
    let stopped_before_continuation = runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(agent.id())
        .expect("no continuation runs for this agent yet");
    let loaded = router
        .dispatch_authenticated_runtime_tool_call(
            token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("the agent loads the kernel browser");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    // Claude's Stop hook ends the turn; bridge passes read it, as the output pump runs them,
    // until the one that completes the turn's prompt.
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(&events)
            .unwrap(),
        "{}",
        serde_json::json!({"hook_event_name": "Stop"})
    )
    .unwrap();
    let mut passes = 0;
    loop {
        runtime
            .with_app_side_effect(|app| {
                app.process_claude_native_bridge_with_handoff_for_runtime(
                    session.id(),
                    run.id(),
                    &run,
                    &runtime.owned,
                )
            })
            .await
            .unwrap();
        let ended = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none();
        if ended {
            break;
        }
        passes += 1;
        assert!(passes < 10, "the Stop hook completes the turn's prompt");
        // The bridge completes the prompt once the Stop's transcript flush window passed.
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    }
    // The kernel stops here, and what it held in memory is gone.
    runtime
        .owned
        .pending_mcp_continuations
        .write()
        .remove(agent.id());
    drop(stopped_before_continuation);
    runtime.shutdown_cleanup().await.unwrap();
    drop(runtime);
    drop(router);
    drop(cleanup);
    drop(app);
    let turn = LoaderTurn {
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        prompt_id: prompt.id().into(),
        _worktree: worktree,
    };
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    recover_and_await_the_continuation(&runtime, &turn).await;
    runtime.shutdown_cleanup().await.unwrap();
}

const NODE_INSTRUCTIONS: &str = "Row664 node instructions: report the page title only.";

/// A workflow node's turn loads the kernel browser and ends; the kernel stops before the
/// continuation runs.
async fn workflow_loader_turn_before_a_restart(
    name: &str,
    config: &crate::config::DaemonConfig,
    stopped_at: StoppedAt,
) -> LoaderTurn {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("row664-workflow".into()))
        .unwrap();
    app.sessions_mut()
        .apply_workflow_design_op(
            session.id(),
            crate::local::WorkflowDesignOp::SchemaAdd {
                workflow_id: workflow.id().into(),
                schema: crate::session::WorkflowSchemaDefinition::new(
                    "row664-title",
                    None,
                    None,
                    serde_json::json!({
                        "type": "object",
                        "required": ["row664_title"],
                        "properties": {"row664_title": {"type": "string"}},
                    }),
                ),
            },
            crate::session::DEFAULT_LOCAL_USER_ID.into(),
        )
        .unwrap();
    app.sessions_mut()
        .set_workflow_run_output_schema_ref(
            session.id(),
            workflow.id(),
            Some("row664-title".into()),
        )
        .unwrap();
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .unwrap();
    app.sessions_mut()
        .update_workflow_node_instructions(
            session.id(),
            workflow.id(),
            node.id(),
            Some(NODE_INSTRUCTIONS.into()),
        )
        .unwrap();
    app.sessions_mut()
        .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
        .unwrap();
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(session.id(), workflow.id(), node.id(), Some("entry".into()))
        .unwrap();
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("open example.com in my browser".into()),
        )
        .unwrap();
    // The node's turn launches an inert provider.
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    runtime
        .owned
        .workflow_schedule_entry_node(session.id(), &workflow_run)
        .unwrap();
    // The node's turn waits for its provider; this fixture's provider stays inert.
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), agent.id())
        .expect("the node's turn has a provider run");
    let run = runtime
        .owned
        .provider_store
        .mark_run_running(run.id())
        .unwrap();
    runtime
        .owned
        .advance_next_queued_prompt_dispatch(session.id(), agent.id(), run.id())
        .unwrap()
        .expect("the node's turn starts");
    // As in the plain fixture: a provider that caches its tool list, so loading tools
    // promises a continuation.
    runtime
        .with_app_side_effect(|app| {
            app.agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    "claude",
                    None,
                    None,
                    None,
                    Default::default(),
                )
        })
        .await
        .unwrap();
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap(),
            agent.id(),
        )
        .expect("the node's turn is the agent's turn");
    assert_eq!(prompt.workflow_run_id(), Some(workflow_run.id()));
    assert!(prompt.hidden_system_context().contains(NODE_INSTRUCTIONS));
    drop(runtime);
    stop_after_the_loader_call(router, &run, &prompt, stopped_at).await;
    LoaderTurn {
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        prompt_id: prompt.id().into(),
        _worktree: worktree,
    }
}

/// Review 1882 P1 (:125): the Room history keeps only the visible part of a workflow node's
/// turn. A restarted catalog continuation of that turn still carries the node's instructions
/// and the run's output contract, as the turn was launched with.
#[tokio::test]
async fn row664_a_restarted_workflow_continuation_keeps_its_node_instructions_and_output_contract()
{
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        workflow_loader_turn_before_a_restart("row664-workflow", &config, StoppedAt::TurnEnded)
            .await;
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    let (continuation, _) = recover_and_await_the_continuation(&runtime, &turn).await;
    let delivered = format!(
        "{}\n{}",
        continuation.prompt(),
        continuation.hidden_system_context()
    );
    assert!(
        delivered.contains(NODE_INSTRUCTIONS),
        "the node instructions: {delivered}"
    );
    assert!(
        delivered.contains("row664-title") && delivered.contains("row664_title"),
        "the run's output contract: {delivered}"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r3 P1 (:477): the person's full queue was persisted behind the loader turn, and the
/// restarted kernel's provider for the agent is still starting when recovery retires the loader
/// prompt, so no queued prompt has left the queue yet. The continuation still reaches the Room,
/// and the provider's readiness later starts the queue as usual.
#[tokio::test]
async fn row664_a_full_queue_behind_a_starting_provider_still_gets_the_continuation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_with_a_queue_before_a_restart(
        "row664-starting-provider",
        &config,
        StoppedAt::TaskBound,
        crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT,
    )
    .await;
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    let summary = runtime.recover_durable_runtime_after_restart().await;
    assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
    runtime.finish_provider_launch(&started, None).await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r3 P1 (:450): recovery retiring the bound loader prompt admitted the continuation,
/// wrote the loader prompt `Cancelling`, and the kernel stopped before removing it, with the
/// person's queue full. The next recovery finishes that retirement: the loader prompt is not
/// taken for an owner's cancellation, and the continuation goes on.
#[tokio::test]
async fn row664_a_second_restart_inside_the_loader_retirement_still_continues() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_with_a_queue_before_a_restart(
        "row664-retiring",
        &config,
        StoppedAt::RetirementCancelling,
        crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT,
    )
    .await;
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    let summary = runtime.recover_durable_runtime_after_restart().await;
    assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
    assert_eq!(
        summary.cancelled_local_prompts_finalized, 0,
        "the retiring loader prompt is not an owner's cancellation: {summary:?}"
    );
    runtime.finish_provider_launch(&started, None).await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    assert_the_task_goes_on_under_the_continuation(&runtime, &turn);
    runtime.shutdown_cleanup().await.unwrap();
}

/// The retirement admitted the continuation to the task and the kernel stopped before it marked
/// the loader prompt. Recovery retires the prompt without resuming it, and the continuation runs.
#[tokio::test]
async fn row664_a_restart_after_the_retirement_admitted_the_continuation_still_continues() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(
        "row664-retirement-admitted",
        &config,
        StoppedAt::RetirementAdmitted,
    )
    .await;
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    let (_, summary) = recover_and_await_the_continuation(&runtime, &turn).await;
    assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
    assert_eq!(
        summary.accepted_local_redispatched
            + summary.uncertain_original_redispatched
            + summary.provider_continuations_dispatched
            + summary.cancelled_local_prompts_finalized,
        0,
        "the ended loader turn is neither resumed nor cancelled: {summary:?}"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// A full queue and a provider still starting at the first restart, then a second restart before
/// that provider was ready: the continuation the first recovery owed still reaches the Room once.
#[tokio::test]
async fn row664_a_second_restart_before_the_queue_moved_still_gets_the_continuation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_with_a_queue_before_a_restart(
        "row664-second-restart",
        &config,
        StoppedAt::TaskBound,
        crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT,
    )
    .await;
    {
        let (router, _started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
        let runtime = router.runtime_state();
        runtime.recover_durable_runtime_after_restart().await;
        runtime.shutdown_cleanup().await.unwrap();
    }
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    runtime.finish_provider_launch(&started, None).await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let copies = session
        .active_prompt_for_agent(&turn.agent_id)
        .into_iter()
        .chain(
            session
                .queued_prompts_for_agent(&turn.agent_id)
                .into_iter()
                .flatten(),
        )
        .filter(|prompt| prompt.id() == continuation_id)
        .count();
    assert_eq!(copies, 1, "one continuation");
    assert_the_task_goes_on_under_the_continuation(&runtime, &turn);
    runtime.shutdown_cleanup().await.unwrap();
}

/// The owner cancelled the loader turn after it was bound to its continuation; the kernel stopped
/// before the cancellation ended. Recovery ends it as the owner asked: no continuation runs.
#[tokio::test]
async fn row664_an_owner_cancellation_of_a_bound_loader_turn_stays_a_cancellation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-owner-cancel", &config, StoppedAt::OwnerCancelling)
            .await;
    let (router, _token) = restarted_kernel(&config, &turn).await;
    let runtime = router.runtime_state();
    let summary = runtime.recover_durable_runtime_after_restart().await;
    assert_eq!(summary.cancelled_local_prompts_finalized, 1, "{summary:?}");
    assert_eq!(summary.handed_off_local_prompts_ended, 0, "{summary:?}");
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        session
            .active_prompt_for_agent(&turn.agent_id)
            .is_none_or(|prompt| prompt.id() != continuation_id)
            && !session
                .queued_prompts_for_agent(&turn.agent_id)
                .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "a cancelled request does not continue"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == turn.prompt_id)
        .expect("the loader turn's task");
    assert_ne!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Working,
        "{task:?}"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r4 P1 (:261): the continuation waits in the person's full queue behind a provider
/// still starting, and the owner cancels that queued entry. The request ends with it: its task is
/// not left Working, and the next restart does not take the cancelled continuation for one the
/// Room never recorded and submit it again.
#[tokio::test]
async fn row664_an_owner_cancellation_of_the_queued_continuation_outlasts_a_restart() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_with_a_queue_before_a_restart(
        "row664-queued-cancel",
        &config,
        StoppedAt::TaskBound,
        crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    {
        let (router, _started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
        let runtime = router.runtime_state();
        runtime.recover_durable_runtime_after_restart().await;
        await_the_continuation_in_the_room(&runtime, &turn).await;
        let session = runtime
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap();
        let queued = session
            .queued_prompts_for_agent(&turn.agent_id)
            .and_then(|queued| queued.iter().find(|prompt| prompt.id() == continuation_id))
            .expect("the continuation waits in the queue")
            .clone();
        runtime
            .cancel_queued_prompt(
                &turn.session_id,
                &turn.agent_id,
                queued.source_attachment_id(),
                &continuation_id,
            )
            .await
            .expect("the owner cancels the queued continuation");
        runtime.shutdown_cleanup().await.unwrap();
    }
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    runtime.finish_provider_launch(&started, None).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let copies = session
        .active_prompt_for_agent(&turn.agent_id)
        .into_iter()
        .chain(
            session
                .queued_prompts_for_agent(&turn.agent_id)
                .into_iter()
                .flatten(),
        )
        .filter(|prompt| prompt.id() == continuation_id)
        .count();
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == turn.prompt_id)
        .expect("the loader turn's task");
    assert_eq!(
        copies, 0,
        "the cancelled continuation does not come back: {task:?}"
    );
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "the request ends with its cancelled continuation: {task:?}"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r5 P2 (:2063): the owner cancels the queued continuation and the kernel stops after
/// the cancellation ended the task and before the Room's queue lost the entry. The restarted
/// kernel's queue still holds it when the provider gets ready: the entry leaves as cancelled
/// without starting, so the Room records no start of the request the owner stopped and no failed
/// dispatch of it.
#[tokio::test]
async fn row664_a_restart_inside_the_queued_continuation_cancellation_never_starts_it() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-queued-cancel-stop", &config, StoppedAt::TaskBound)
            .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    {
        let (router, _started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
        let runtime = router.runtime_state();
        runtime.recover_durable_runtime_after_restart().await;
        await_the_continuation_in_the_room(&runtime, &turn).await;
        let session = runtime
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap();
        assert!(
            session
                .queued_prompts_for_agent(&turn.agent_id)
                .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
            "the continuation waits for the starting provider"
        );
        // The cancellation's task write, and the kernel stops before its queue write.
        runtime
            .owned
            .withdraw_queued_catalog_continuation(
                &turn.session_id,
                &turn.agent_id,
                &continuation_id,
            )
            .unwrap();
        runtime.shutdown_cleanup().await.unwrap();
    }
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    runtime.finish_provider_launch(&started, None).await;
    let left = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(&turn.session_id);
            let session = runtime
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            let in_room = session
                .active_prompt_for_agent(&turn.agent_id)
                .is_some_and(|prompt| prompt.id() == continuation_id)
                || session
                    .queued_prompts_for_agent(&turn.agent_id)
                    .is_some_and(|queued| {
                        queued.iter().any(|prompt| prompt.id() == continuation_id)
                    });
            if !in_room {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(&turn.session_id, sequence)
                .await;
        }
    })
    .await;
    assert!(left.is_ok(), "the cancelled continuation leaves the queue");
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(&turn.session_id, None)
        .unwrap();
    let of_the_continuation = history
        .iter()
        .filter(|event| {
            event.prompt_id.as_deref() == Some(continuation_id.as_str())
                || event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("dispatch failed"))
        })
        .map(|event| format!("{:?}: {:?}", event.kind, event.content))
        .collect::<Vec<_>>();
    assert!(
        of_the_continuation.is_empty(),
        "the cancelled continuation never starts or fails in the Room: {of_the_continuation:?}"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == turn.prompt_id)
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{task:?}"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// How the owner's ordinary turn ahead of the cancelled continuation ends.
#[derive(Clone, Copy)]
enum AheadTurnEnds {
    Completed,
    Cancelled,
}

/// Review 1882 r8 P2 (prompt_queue_owned_state.rs:794): the owner cancels the queued
/// continuation while an ordinary turn of theirs runs ahead of it, and the kernel stops between
/// the cancellation's task write and its queue write. Restart recovery drops the entry before the
/// ordinary turn goes on; when that turn ends, the entry never starts, echoes or fails a dispatch
/// in the Room, and the request queued after it runs.
async fn a_cancelled_continuation_behind_an_active_turn_never_starts(
    name: &str,
    ends: AheadTurnEnds,
) {
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(name, &config, StoppedAt::TaskBound).await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    {
        let (router, _started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
        let runtime = router.runtime_state();
        runtime.recover_durable_runtime_after_restart().await;
        await_the_continuation_in_the_room(&runtime, &turn).await;
        // The cancellation's task write, and the kernel stops before its queue write.
        runtime
            .owned
            .withdraw_queued_catalog_continuation(
                &turn.session_id,
                &turn.agent_id,
                &continuation_id,
            )
            .unwrap();
        runtime.shutdown_cleanup().await.unwrap();
    }
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        !session
            .queued_prompts_for_agent(&turn.agent_id)
            .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "restart recovery drops the cancelled continuation"
    );
    let requester = runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &turn.session_id,
            "row664-owner",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    // The owner's ordinary turn runs ahead of the entry, and another request waits behind it.
    runtime
        .owned
        .prompt_state_owner
        .activate_prompt(
            &session,
            crate::session::PromptQueueItem::new(
                "row664-ahead",
                &requester,
                &turn.agent_id,
                "an ordinary request",
                crate::session::PromptStatus::Running,
            ),
        )
        .unwrap();
    let outcome = runtime
        .owned
        .submit_local_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
            session_id: turn.session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row664-after",
                &requester,
                &turn.agent_id,
                "the request after it",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: true,
            refresh_projection: true,
        })
        .unwrap()
        .unwrap()
        .outcome;
    let crate::session::PromptSubmissionOutcome::Queued { prompt: after } = outcome else {
        panic!("the request waits behind the ordinary turn");
    };
    let after_id = after.id().to_string();
    runtime.finish_provider_launch(&started, None).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert_eq!(
        session
            .active_prompt_for_agent(&turn.agent_id)
            .map(|prompt| prompt.id().to_string())
            .as_deref(),
        Some("row664-ahead"),
        "the ordinary turn still runs"
    );
    match ends {
        AheadTurnEnds::Completed => {
            let head = runtime
                .owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &turn.agent_id)
                .expect("the queue behind the ordinary turn");
            runtime
                .complete_agent_prompt_with_external_authority(
                    &turn.session_id,
                    &turn.agent_id,
                    Some(&head),
                    None,
                )
                .await
                .expect("the ordinary turn completes");
        }
        AheadTurnEnds::Cancelled => {
            runtime
                .cancel_agent_prompt_with_external_authority(
                    &turn.session_id,
                    &turn.agent_id,
                    &requester,
                    None,
                )
                .await
                .expect("the owner cancels the ordinary turn");
            // The provider acknowledges the abort.
            runtime
                .owned
                .finalize_local_prompt_cancellation_with_queued_advance(
                    &turn.session_id,
                    &turn.agent_id,
                    "row664-ahead",
                    Some(started.run.id()),
                )
                .expect("the ordinary turn ends cancelled");
        }
    }
    let next_ran = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(&turn.session_id);
            let session = runtime
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            if session
                .active_prompt_for_agent(&turn.agent_id)
                .is_some_and(|prompt| prompt.id() == after_id)
            {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(&turn.session_id, sequence)
                .await;
        }
    })
    .await;
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(&turn.session_id, None)
        .unwrap();
    let of_the_continuation = history
        .iter()
        .filter(|event| {
            event.prompt_id.as_deref() == Some(continuation_id.as_str())
                || event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("dispatch failed"))
        })
        .map(|event| format!("{:?}: {:?}", event.kind, event.content))
        .collect::<Vec<_>>();
    assert!(
        of_the_continuation.is_empty(),
        "the cancelled continuation never starts or fails in the Room: {of_the_continuation:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        next_ran.is_ok(),
        "the request after the cancelled continuation runs: active {:?}, queued {:?}",
        session
            .active_prompt_for_agent(&turn.agent_id)
            .map(|prompt| prompt.id().to_string()),
        session
            .queued_prompts_for_agent(&turn.agent_id)
            .map(|queued| queued
                .iter()
                .map(|prompt| prompt.id().to_string())
                .collect::<Vec<_>>()),
    );
    assert!(
        !session
            .queued_prompts_for_agent(&turn.agent_id)
            .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "the cancelled continuation left the queue"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row664_a_cancelled_continuation_behind_a_completed_turn_never_starts() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    a_cancelled_continuation_behind_an_active_turn_never_starts(
        "row664-cancelled-behind-completed",
        AheadTurnEnds::Completed,
    )
    .await;
}

#[tokio::test]
async fn row664_a_cancelled_continuation_behind_a_cancelled_turn_never_starts() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    a_cancelled_continuation_behind_an_active_turn_never_starts(
        "row664-cancelled-behind-cancelled",
        AheadTurnEnds::Cancelled,
    )
    .await;
}

/// Review 1882 r9 P1 (prompt.rs:446): as above, with a workflow node's turn queued behind the
/// cancelled continuation. When the owner's ordinary turn ends, the node's turn starts on a
/// workflow-scoped provider run, not on the ordinary run that never listed the workflow tools.
#[tokio::test]
async fn row664_a_workflow_turn_behind_a_cancelled_continuation_starts_on_a_workflow_run() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(
        "row664-workflow-behind-cancelled",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    {
        let (router, _started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
        let runtime = router.runtime_state();
        runtime.recover_durable_runtime_after_restart().await;
        await_the_continuation_in_the_room(&runtime, &turn).await;
        // The cancellation's task write, and the kernel stops before its queue write.
        runtime
            .owned
            .withdraw_queued_catalog_continuation(
                &turn.session_id,
                &turn.agent_id,
                &continuation_id,
            )
            .unwrap();
        runtime.shutdown_cleanup().await.unwrap();
    }
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    // The node's turn launches an inert provider.
    runtime
        .with_app_side_effect(|app| {
            app.agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    &turn.agent_id,
                    "dev-stub",
                    None,
                    None,
                    None,
                    Default::default(),
                )
        })
        .await
        .unwrap();
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let requester = runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &turn.session_id,
            "row664-owner",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    runtime
        .owned
        .prompt_state_owner
        .activate_prompt(
            &session,
            crate::session::PromptQueueItem::new(
                "row664-ahead",
                &requester,
                &turn.agent_id,
                "an ordinary request",
                crate::session::PromptStatus::Running,
            ),
        )
        .unwrap();
    let workflow_run = runtime
        .with_app_side_effect(|app| {
            let mut sessions = app.sessions_mut();
            let workflow =
                sessions.create_workflow(&turn.session_id, Some("row664-behind".into()))?;
            let node =
                sessions.add_workflow_node(&turn.session_id, workflow.id(), &turn.agent_id)?;
            let endpoint = sessions.create_workflow_endpoint(
                &turn.session_id,
                workflow.id(),
                node.id(),
                Some("entry".into()),
            )?;
            sessions.invoke_workflow_endpoint(
                &turn.session_id,
                workflow.id(),
                endpoint.id(),
                Some("the node's request".into()),
            )
        })
        .await
        .unwrap();
    runtime
        .owned
        .workflow_schedule_entry_node(&turn.session_id, &workflow_run)
        .unwrap();
    runtime.finish_provider_launch(&started, None).await;
    let settlement = runtime
        .settle_owned_provider_prompt(&turn.session_id, started.run.id(), true, false, true)
        .await
        .expect("the ordinary turn settles");
    assert!(settlement.had_active_prompt);
    let node_turn = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(&turn.session_id);
            let session = runtime
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            if let Some(active) = session
                .active_prompt_for_agent(&turn.agent_id)
                .filter(|prompt| prompt.workflow_run_id() == Some(workflow_run.id()))
            {
                break active.clone();
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(&turn.session_id, sequence)
                .await;
        }
    })
    .await
    .expect("the node's turn starts");
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&turn.session_id, &turn.agent_id)
        .expect("the node's turn has a provider run");
    assert!(
        run.id() != started.run.id() && run.workflow_tools_enabled(),
        "the node's turn {} starts on a workflow-scoped run, not the ordinary run {}: got {} (workflow tools {})",
        node_turn.id(),
        started.run.id(),
        run.id(),
        run.workflow_tools_enabled(),
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r9 P2 (prompt_queue_owned_state.rs:763): a workflow node's catalog continuation
/// waits in the queue while the restarted kernel's provider starts, and the owner's Stop ends the
/// parked task. The Stop removes that task's own queue entry although it is a workflow prompt, so
/// the provider's readiness never starts, echoes or fails it in the Room, and the Stop succeeds.
/// Review r9d P1: the Stop also stops the workflow node, once, and releases its workspace claim,
/// as the cancellation of an active turn does.
#[tokio::test]
async fn row664_a_stop_of_a_queued_workflow_continuation_removes_it_before_the_provider_is_ready() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = workflow_loader_turn_before_a_restart(
        "row664-workflow-stop",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let queued = session
        .queued_prompts_for_agent(&turn.agent_id)
        .and_then(|queued| queued.iter().find(|prompt| prompt.id() == continuation_id))
        .expect("the workflow continuation waits for the starting provider")
        .clone();
    assert!(queued.workflow_run_id().is_some(), "{queued:?}");
    assert_the_workflow_run_goes_on(&runtime, &turn, &queued);
    // On a kernel that stayed up the node holds its workspace claim while its turn waits.
    runtime
        .owned
        .ensure_workflow_prompt_workspace_claim(&session, &queued)
        .unwrap();
    let request = crate::local::CancelActivePromptRequest {
        session_id: turn.session_id.clone(),
        attachment_id: runtime
            .owned
            .attachment_store
            .list_session_attachment_ids(&turn.session_id)
            .remove(0),
        target_agent_id: Some(turn.agent_id.clone()),
        expected_prompt_id: None,
        expected_stop_ends: None,
    };
    let stopped = runtime
        .cancel_parked_agent_task(&request, &turn.agent_id)
        .await;
    runtime.finish_provider_launch(&started, None).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let copies = session
        .active_prompt_for_agent(&turn.agent_id)
        .into_iter()
        .chain(
            session
                .queued_prompts_for_agent(&turn.agent_id)
                .into_iter()
                .flatten(),
        )
        .filter(|prompt| prompt.id() == continuation_id)
        .count();
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(&turn.session_id, None)
        .unwrap();
    let of_the_continuation = history
        .iter()
        .filter(|event| {
            event.prompt_id.as_deref() == Some(continuation_id.as_str())
                || event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("dispatch failed"))
        })
        .map(|event| format!("{:?}: {:?}", event.kind, event.content))
        .collect::<Vec<_>>();
    assert!(
        of_the_continuation.is_empty(),
        "the stopped continuation never starts or fails in the Room: {of_the_continuation:?}"
    );
    assert_eq!(
        copies, 0,
        "the Stop removed the continuation from the queue"
    );
    stopped
        .expect("the Stop succeeds")
        .expect("the Stop ends the parked task");
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == turn.prompt_id)
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{task:?}"
    );
    assert_the_workflow_node_was_stopped_once(&runtime, &turn, &queued);
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r9d P2 (agent_task_cancellation.rs:214): the provider becomes ready after Stop
/// cancelled the parked task and before it removed the task's queued workflow continuation.
/// The continuation never starts: no start in the Room, no echo; the Stop removes it and stops
/// the workflow node once.
#[tokio::test]
async fn row664_readiness_inside_a_stop_never_starts_the_cancelled_workflow_continuation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = workflow_loader_turn_before_a_restart(
        "row664-workflow-stop-ready",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let queued = session
        .queued_prompts_for_agent(&turn.agent_id)
        .and_then(|queued| queued.iter().find(|prompt| prompt.id() == continuation_id))
        .expect("the workflow continuation waits for the starting provider")
        .clone();
    assert_the_workflow_run_goes_on(&runtime, &turn, &queued);
    let attachment_id = runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(&turn.session_id)
        .remove(0);
    let _ = runtime
        .owned
        .terminal_stream
        .drain_output_records(&turn.session_id, &attachment_id);
    // The node's turn launches an inert provider, which becomes ready on its own.
    runtime
        .with_app_side_effect(|app| {
            app.agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    &turn.agent_id,
                    "dev-stub",
                    None,
                    None,
                    None,
                    Default::default(),
                )
        })
        .await
        .unwrap();
    // Stop's first write: the parked task is Cancelled.
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_or_continuation_task(&turn.session_id, &turn.agent_id, &continuation_id)
        .unwrap()
        .expect("the continuation's task");
    let crate::durable_state::agent_lifecycle::Outcome::Task(cancelled) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(runtime.owned.cancel_initiator(&attachment_id).cancel_task(
            task.task_id,
            session.owner_user_id().into(),
            task.revision,
        ))
        .unwrap()
    else {
        unreachable!()
    };
    // The restarted provider becomes ready; the node's turn needs a fresh workflow provider,
    // whose readiness promotes the queue again.
    runtime.finish_provider_launch(&started, None).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !runtime
            .owned
            .provider_store
            .get_run_for_agent(&turn.session_id, &turn.agent_id)
            .is_some_and(|run| {
                run.workflow_tools_enabled()
                    && run.state() == crate::provider::ProviderRunState::Running
            })
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the node's workflow provider becomes ready");
    runtime
        .advance_project_queued_prompt_after_settlement(&turn.session_id, &turn.agent_id)
        .await;
    // Stop goes on with the task's resources.
    runtime
        .cancel_agent_task_resources(&cancelled)
        .await
        .expect("the Stop ends the task's queued continuation");
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(&turn.session_id, None)
        .unwrap();
    let started_in_room = history
        .iter()
        .filter(|event| event.prompt_id.as_deref() == Some(continuation_id.as_str()))
        .map(|event| format!("{:?}: {:?}", event.kind, event.content))
        .collect::<Vec<_>>();
    assert!(
        started_in_room.is_empty(),
        "the cancelled continuation never starts in the Room: {started_in_room:?}"
    );
    let echoes = runtime
        .owned
        .terminal_stream
        .drain_output_records(&turn.session_id, &attachment_id)
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::PromptEcho)
        .count();
    assert_eq!(echoes, 0, "the cancelled continuation is never echoed");
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let copies = session
        .active_prompt_for_agent(&turn.agent_id)
        .into_iter()
        .chain(
            session
                .queued_prompts_for_agent(&turn.agent_id)
                .into_iter()
                .flatten(),
        )
        .filter(|prompt| prompt.id() == continuation_id)
        .count();
    assert_eq!(copies, 0, "the Stop removed the continuation");
    assert_the_workflow_node_was_stopped_once(&runtime, &turn, &queued);
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r9e P2 (prompt_queue_owned_state.rs:862): the owner's Stop found the agent's work
/// parked, and then the restarted provider's readiness read the continuation's task as Working
/// while it decided to activate the continuation. The Stop's cancellation waits for that
/// decision instead of committing between the read and the activation: the turn that readiness
/// starts is the Stop's to cancel as an active turn, and a Stop that commits first leaves the
/// turn queued for itself to end.
#[tokio::test]
async fn row664_a_stop_racing_readiness_commits_after_the_activation_decision() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn =
        loader_turn_before_a_restart("row664-stop-races-readiness", &config, StoppedAt::TaskBound)
            .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    // The provider is ready; its queue promotion has not run yet.
    runtime
        .owned
        .finish_provider_launch_success(&started, None)
        .unwrap();
    let race = Arc::new(std::sync::Mutex::new(None));
    let hook_race = Arc::clone(&race);
    let racer = ReadinessRacer::of(&runtime, &turn, &started);
    super::super::agent_task_cancellation::AFTER_PARKED_STOP_CHECK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            *hook_race.lock().unwrap() = Some(racer.pause_after_the_task_read());
        }));
    });
    let stopped = runtime
        .cancel_parked_agent_task(&owner_stop(&runtime, &turn), &turn.agent_id)
        .await;
    let (readiness, watcher) = race
        .lock()
        .unwrap()
        .take()
        .expect("the Stop found the work parked");
    let cancelled_inside_the_decision = watcher.join().unwrap();
    let activated = readiness.join().unwrap().expect("readiness ends");
    assert!(
        !cancelled_inside_the_decision,
        "the Stop's cancellation never commits between readiness reading the task and activating its turn"
    );
    assert!(
        activated,
        "readiness, which read the task Working, starts the continuation"
    );
    stopped
        .expect("the Stop succeeds")
        .expect("the Stop ends the parked task");
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&turn.prompt_id)
        .unwrap()
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{task:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        !session
            .queued_prompts_for_agent(&turn.agent_id)
            .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "the continuation is not left queued"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r9e P2 (prompt_queue_owned_state.rs:2106): the Stop stopped the workflow node of
/// the task's queued continuation, and the provider's readiness then dropped that turn, whose
/// workflow no longer runs, before the Stop removed it. The turn the Stop ends is gone either
/// way: the Stop succeeds and the node is stopped once.
#[tokio::test]
async fn row664_a_stop_whose_queued_turn_readiness_dropped_first_succeeds() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = workflow_loader_turn_before_a_restart(
        "row664-workflow-stop-dropped",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    let queued = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap()
        .queued_prompts_for_agent(&turn.agent_id)
        .and_then(|queued| queued.iter().find(|prompt| prompt.id() == continuation_id))
        .expect("the workflow continuation waits for the starting provider")
        .clone();
    assert_the_workflow_run_goes_on(&runtime, &turn, &queued);
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    runtime
        .owned
        .ensure_workflow_prompt_workspace_claim(&session, &queued)
        .unwrap();
    let left_after_readiness = std::rc::Rc::new(std::cell::Cell::new(None));
    let hook_left = std::rc::Rc::clone(&left_after_readiness);
    let hook_runtime = runtime.clone();
    let (session_id, agent_id, run_id, head_id) = (
        turn.session_id.clone(),
        turn.agent_id.clone(),
        started.run.id().to_string(),
        continuation_id.clone(),
    );
    super::super::prompt_queue_owned_state::AFTER_TASK_QUEUED_WORKFLOW_STOP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            let dispatch = hook_runtime
                .owned
                .advance_queued_prompt_dispatch_for_head(&session_id, &agent_id, &run_id, None)
                .unwrap();
            assert!(
                dispatch.is_none(),
                "readiness starts no turn of a stopped workflow"
            );
            let left = hook_runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .queued_prompts_for_agent(&agent_id)
                .map_or(0, |queued| {
                    queued
                        .iter()
                        .filter(|prompt| prompt.id() == head_id)
                        .count()
                });
            hook_left.set(Some(left));
        }));
    });
    let stopped = runtime
        .cancel_parked_agent_task(&owner_stop(&runtime, &turn), &turn.agent_id)
        .await;
    assert_eq!(
        left_after_readiness.get(),
        Some(0),
        "readiness dropped the stopped workflow's turn inside the Stop"
    );
    stopped
        .expect("the Stop succeeds")
        .expect("the Stop ends the parked task");
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&turn.prompt_id)
        .unwrap()
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{task:?}"
    );
    assert_the_workflow_node_was_stopped_once(&runtime, &turn, &queued);
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r9f P2 (prompt_queue_owned_state.rs:2104): the owner cancels the queued
/// continuation from the Room's queue while the restarted provider's readiness, which read the
/// continuation's task as Working, is about to activate it. Both decide under the prompt owner
/// whether the exact entry is still queued: the readiness that read the task first starts the
/// turn, and the owner's cancellation, finding no queued entry, leaves the task to that turn.
#[tokio::test]
async fn row664_a_manual_queue_cancellation_racing_readiness_decides_with_the_activation() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(
        "row664-manual-cancel-races-readiness",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    runtime
        .owned
        .finish_provider_launch_success(&started, None)
        .unwrap();
    let source_attachment_id = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap()
        .queued_prompts_for_agent(&turn.agent_id)
        .and_then(|queued| queued.iter().find(|prompt| prompt.id() == continuation_id))
        .expect("the continuation waits in the queue")
        .source_attachment_id()
        .to_owned();
    let race = Arc::new(std::sync::Mutex::new(None));
    let hook_race = Arc::clone(&race);
    let racer = ReadinessRacer::of(&runtime, &turn, &started);
    super::super::prompt_queue_owned_state::AFTER_MANUAL_QUEUE_CANCEL_CHECK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            *hook_race.lock().unwrap() = Some(racer.pause_after_the_task_read());
        }));
    });
    let cancellation = runtime
        .cancel_queued_prompt(
            &turn.session_id,
            &turn.agent_id,
            &source_attachment_id,
            &continuation_id,
        )
        .await;
    let (readiness, watcher) = race
        .lock()
        .unwrap()
        .take()
        .expect("the cancellation found the entry queued");
    let cancelled_inside_the_decision = watcher.join().unwrap();
    let activated = readiness.join().unwrap().expect("readiness ends");
    assert!(
        !cancelled_inside_the_decision,
        "the owner's cancellation never commits between readiness reading the task and activating its turn"
    );
    assert!(
        activated,
        "readiness, which read the task Working, starts the continuation"
    );
    let Err(error) = cancellation else {
        panic!("the continuation that started is no queued entry to cancel");
    };
    assert!(error.to_string().contains("was not found"), "{error}");
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&turn.prompt_id)
        .unwrap()
        .expect("the loader turn's task");
    assert_ne!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "the started continuation's task is not cancelled under it: {task:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert_eq!(
        session
            .active_prompt_for_agent(&turn.agent_id)
            .map(|prompt| prompt.id().to_owned()),
        Some(continuation_id),
        "the continuation runs"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Review 1882 r9f (the other cancellers of a task): the owner cancels the continuation's task
/// from the agent's pane while the restarted provider's readiness, which read the task as
/// Working, is about to activate the continuation. The cancellation commits after the
/// activation decision: the turn readiness starts is cancelled as the task's active turn.
#[tokio::test]
async fn row664_an_owner_task_cancellation_racing_readiness_commits_after_the_activation_decision()
{
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(
        "row664-owner-cancel-races-readiness",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    runtime
        .owned
        .finish_provider_launch_success(&started, None)
        .unwrap();
    let race = Arc::new(std::sync::Mutex::new(None));
    let hook_race = Arc::clone(&race);
    let racer = ReadinessRacer::of(&runtime, &turn, &started);
    super::super::agent_owner_cancellation::AFTER_OWNER_TASK_CANCEL_READ.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            *hook_race.lock().unwrap() = Some(racer.pause_after_the_task_read());
        }));
    });
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let owner_terminal = runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &turn.session_id,
            "owner-terminal",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let request = crate::local::CancelAgentTaskRequest {
        session_id: turn.session_id.clone(),
        attachment_id: owner_terminal.id().to_owned(),
        task_id: turn.prompt_id.clone(),
        revision: runtime
            .owned
            .durable_state_store
            .agent_task(&turn.prompt_id)
            .unwrap()
            .expect("the loader turn's task")
            .revision,
    };
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "row664-owner-task-cancel",
        None,
        None,
        &crate::local::LocalDaemonRequest::CancelAgentTask(request.clone()),
    );
    command.caller.user_id = Some(session.owner_user_id().to_owned());
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    let cancellation = runtime.cancel_owner_agent_task(&command, request).await;
    let (readiness, watcher) = race
        .lock()
        .unwrap()
        .take()
        .unwrap_or_else(|| panic!("the cancellation read the task: {cancellation:?}"));
    let cancelled_inside_the_decision = watcher.join().unwrap();
    let activated = readiness.join().unwrap().expect("readiness ends");
    assert!(
        !cancelled_inside_the_decision,
        "the owner's cancellation never commits between readiness reading the task and activating its turn"
    );
    assert!(
        activated,
        "readiness, which read the task Working, starts the continuation"
    );
    cancellation.expect("the owner cancels the task");
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&turn.prompt_id)
        .unwrap()
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{task:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        !session
            .queued_prompts_for_agent(&turn.agent_id)
            .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "the continuation is not left queued"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Row 922: the owner cancels a parent task that delegated to a restarted loader child while the
/// child's provider readiness is deciding to activate its queued catalog continuation. The
/// delegate cascade must serialize under the prompt-owner activation lock so it never commits
/// between readiness reading the child task and activating its turn.
#[tokio::test]
async fn row922_delegate_cascade_cancellation_racing_readiness_commits_after_the_activation_decision(
) {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(
        "row922-delegate-cascade-races-readiness",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    runtime
        .owned
        .finish_provider_launch_success(&started, None)
        .unwrap();
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let store = &runtime.owned.durable_state_store;
    let parent = runtime
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            &turn.session_id,
            "dev-stub",
        ))
        .await
        .unwrap();
    let parent_id = parent.id().to_owned();
    runtime
        .owned
        .agent_store
        .set_parent_agent(
            &turn.agent_id,
            Some(crate::agent::AgentRef::local(&parent_id)),
        )
        .unwrap();
    let parent_task_id = "row922-parent-task";
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: owner.clone(),
            room: turn.session_id.clone(),
            agent: parent_id.clone(),
            prompt: parent_task_id.into(),
            run: None,
            now: 1,
        })
        .unwrap();
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                owner: owner.clone(),
                room: turn.session_id.clone(),
                agent: parent_id,
                prompt: parent_task_id.into(),
                run: None,
                id: "row922-delegate".into(),
                kind: "delegate".into(),
                resource: Some(turn.agent_id.clone()),
                now: 1,
            },
        )
        .unwrap();
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::DispatchReceipt {
                id: "row922-delegate".into(),
                accepted: true,
                resource: Some(turn.agent_id.clone()),
            },
        )
        .unwrap();
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::BindCrossRoomDelegate {
                parent_task: parent_task_id.into(),
                child_task: turn.prompt_id.clone(),
            },
        )
        .unwrap();

    let race = Arc::new(std::sync::Mutex::new(None));
    let hook_race = Arc::clone(&race);
    let racer = ReadinessRacer::of(&runtime, &turn, &started);
    super::super::agent_task_cancellation::AFTER_DELEGATE_CASCADE_TASK_READ.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            *hook_race.lock().unwrap() = Some(racer.pause_after_the_task_read());
        }));
    });
    let owner_terminal = runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &turn.session_id,
            "owner-terminal",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let request = crate::local::CancelAgentTaskRequest {
        session_id: turn.session_id.clone(),
        attachment_id: owner_terminal.id().to_owned(),
        task_id: parent_task_id.into(),
        revision: store
            .agent_task(parent_task_id)
            .unwrap()
            .expect("parent task")
            .revision,
    };
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "row922-parent-cancel",
        None,
        None,
        &crate::local::LocalDaemonRequest::CancelAgentTask(request.clone()),
    );
    command.caller.user_id = Some(owner);
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    let cancellation = runtime.cancel_owner_agent_task(&command, request).await;
    let (readiness, watcher) = race
        .lock()
        .unwrap()
        .take()
        .unwrap_or_else(|| panic!("delegate cascade read child task: {cancellation:?}"));
    let cancelled_inside_the_decision = watcher.join().unwrap();
    let activated = readiness.join().unwrap().expect("readiness ends");
    assert!(
        !cancelled_inside_the_decision,
        "delegate cascade cancellation never commits between readiness reading the child task and activating its turn"
    );
    assert!(
        activated,
        "readiness, which read the child task Working, starts the continuation"
    );
    cancellation.expect("parent cancellation succeeds");
    let child_task = store
        .agent_task(&turn.prompt_id)
        .unwrap()
        .expect("child task");
    assert_eq!(
        child_task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{child_task:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        !session
            .queued_prompts_for_agent(&turn.agent_id)
            .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "the child continuation is not left queued"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// Row 922: the deadline sweep's task cancellation (`cancel_deadline_agent_wakes`) must also
/// serialize under the prompt-owner activation lock so it never commits between readiness
/// reading the task as Working and activating the queued continuation.
#[tokio::test]
async fn row922_deadline_sweep_cancellation_racing_readiness_commits_after_the_activation_decision()
{
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = room_agent_tools();
    let turn = loader_turn_before_a_restart(
        "row922-deadline-sweep-races-readiness",
        &config,
        StoppedAt::TaskBound,
    )
    .await;
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let (router, started) = restarted_kernel_with_a_starting_provider(&config, &turn).await;
    let runtime = router.runtime_state();
    runtime.recover_durable_runtime_after_restart().await;
    await_the_continuation_in_the_room(&runtime, &turn).await;
    runtime
        .owned
        .finish_provider_launch_success(&started, None)
        .unwrap();
    let race = Arc::new(std::sync::Mutex::new(None));
    let hook_race = Arc::clone(&race);
    let racer = ReadinessRacer::of(&runtime, &turn, &started);
    super::super::agent_wake_cancellation::BEFORE_DEADLINE_TASK_CANCEL.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            *hook_race.lock().unwrap() = Some(racer.pause_after_the_task_read());
        }));
    });
    let cancellation = runtime
        .owned
        .cancel_deadline_agent_wakes(&turn.session_id, &turn.agent_id);
    let (readiness, watcher) = race
        .lock()
        .unwrap()
        .take()
        .unwrap_or_else(|| panic!("deadline cancellation reached hook: {cancellation:?}"));
    let cancelled_inside_the_decision = watcher.join().unwrap();
    let activated = readiness.join().unwrap().expect("readiness ends");
    assert!(
        !cancelled_inside_the_decision,
        "deadline cancellation never commits between readiness reading the task and activating its turn"
    );
    assert!(
        activated,
        "readiness, which read the task Working, starts the continuation"
    );
    cancellation.expect("deadline wake/task cancellation succeeds");
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&turn.prompt_id)
        .unwrap()
        .expect("the loader turn's task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "{task:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert!(
        !session
            .queued_prompts_for_agent(&turn.agent_id)
            .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id)),
        "the continuation is not left queued"
    );
    runtime.shutdown_cleanup().await.unwrap();
}

/// The restarted provider's readiness to start `turn`'s queued continuation, raced against a
/// cancellation of the continuation's task.
struct ReadinessRacer {
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    run_id: String,
    task_id: String,
}

impl ReadinessRacer {
    fn of(
        runtime: &KernelRuntimeState,
        turn: &LoaderTurn,
        started: &crate::app::StartedProviderLaunch,
    ) -> Self {
        Self {
            runtime: runtime.clone(),
            session_id: turn.session_id.clone(),
            agent_id: turn.agent_id.clone(),
            run_id: started.run.id().to_string(),
            task_id: turn.prompt_id.clone(),
        }
    }

    /// Runs readiness on its own thread until it read whether the continuation's task was
    /// cancelled, and holds its activation for two seconds or until the task is Cancelled.
    /// Returns readiness, which says whether it started the continuation, and the watcher, which
    /// says whether the task was cancelled while readiness held.
    fn pause_after_the_task_read(
        self,
    ) -> (
        std::thread::JoinHandle<Result<bool, DaemonError>>,
        std::thread::JoinHandle<bool>,
    ) {
        let (read_tx, read_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let handle = tokio::runtime::Handle::current();
        let readiness_runtime = self.runtime.clone();
        let head_id = format!("task-catalog:{}", self.task_id);
        let readiness = std::thread::spawn(move || {
            let _runtime = handle.enter();
            super::super::prompt_queue_owned_state::AFTER_QUEUED_TURN_TASK_READ.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    read_tx.send(()).unwrap();
                    go_rx.recv().unwrap();
                }));
            });
            readiness_runtime
                .owned
                .advance_queued_prompt_dispatch_for_head(
                    &self.session_id,
                    &self.agent_id,
                    &self.run_id,
                    Some(&head_id),
                )
                .map(|dispatch| dispatch.is_some())
        });
        read_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("readiness reads the continuation's task while the cancellation runs");
        let runtime = self.runtime;
        let task_id = self.task_id;
        let watcher = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let mut cancelled = false;
            while !cancelled && std::time::Instant::now() < deadline {
                cancelled = runtime
                    .owned
                    .durable_state_store
                    .agent_task(&task_id)
                    .unwrap()
                    .is_some_and(|task| {
                        task.state
                            == crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                    });
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            go_tx.send(()).unwrap();
            cancelled
        });
        (readiness, watcher)
    }
}

/// The owner's Stop of `turn`'s agent, from the Room's first attachment.
fn owner_stop(
    runtime: &KernelRuntimeState,
    turn: &LoaderTurn,
) -> crate::local::CancelActivePromptRequest {
    crate::local::CancelActivePromptRequest {
        session_id: turn.session_id.clone(),
        attachment_id: runtime
            .owned
            .attachment_store
            .list_session_attachment_ids(&turn.session_id)
            .remove(0),
        target_agent_id: Some(turn.agent_id.clone()),
        expected_prompt_id: None,
        expected_stop_ends: None,
    }
}

/// The workflow run `continuation` continues is still Running: the loader turn was active
/// when the kernel stopped, so the restart kept its run.
fn assert_the_workflow_run_goes_on(
    runtime: &KernelRuntimeState,
    turn: &LoaderTurn,
    continuation: &crate::session::PromptQueueItem,
) {
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let run = session
        .workflow_run(continuation.workflow_run_id().expect("a workflow turn"))
        .expect("the workflow run");
    assert_eq!(
        run.status(),
        crate::session::WorkflowRunStatus::Running,
        "{run:?}"
    );
}

/// The node `continuation` ran for is Stopped, as an active turn's cancellation leaves it, with
/// its run, once, and its workspace claim is released.
fn assert_the_workflow_node_was_stopped_once(
    runtime: &KernelRuntimeState,
    turn: &LoaderTurn,
    continuation: &crate::session::PromptQueueItem,
) {
    let run_id = continuation.workflow_run_id().expect("a workflow turn");
    let node_run_id = continuation
        .workflow_node_run_id()
        .expect("a workflow node turn");
    let session = runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let run = runtime
        .owned
        .durable_state_store
        .resolve_workflow_run(session.host_daemon_id(), &turn.session_id, run_id)
        .unwrap()
        .expect("the stopped workflow run was persisted");
    let updates = runtime
        .owned
        .terminal_stream
        .drain_workflow_run_updates(&turn.session_id, &owner_stop(runtime, turn).attachment_id);
    assert_eq!(
        updates
            .iter()
            .filter(|update| {
                update.id() == run_id
                    && update.status() == crate::session::WorkflowRunStatus::Stopped
            })
            .count(),
        1,
        "the last queued turn leaving publishes one Stopped update"
    );
    assert!(
        session.workflow_run(run_id).is_none(),
        "the settled workflow run left the hot session"
    );
    let node = run
        .node_runs()
        .iter()
        .find(|node| node.id() == node_run_id)
        .expect("the node run");
    assert_eq!(
        (run.status(), node.status()),
        (
            crate::session::WorkflowRunStatus::Stopped,
            crate::session::WorkflowNodeRunStatus::Stopped
        ),
        "{run:?}"
    );
    let owner = format!("{run_id}:{node_run_id}");
    assert!(
        !runtime.owned.prompt_workspace_claims.any_matching(|claim| {
            claim.session_id == turn.session_id
                && claim.attachment_id.as_deref() == Some(owner.as_str())
                && claim.operation == "workflow_node_dispatch"
        }),
        "the stopped node released its workspace claim"
    );
    let stopped_notices = runtime
        .owned
        .operational_history_store
        .load_session_events(&turn.session_id, None)
        .unwrap()
        .iter()
        .filter(|event| {
            event
                .content
                .as_deref()
                .is_some_and(|content| content == format!("Workflow run `{run_id}` was stopped."))
        })
        .count();
    assert_eq!(stopped_notices, 1, "the node is stopped once");
}

/// The loader turn's task is Working under its continuation prompt.
fn assert_the_task_goes_on_under_the_continuation(runtime: &KernelRuntimeState, turn: &LoaderTurn) {
    let continuation_id = format!("task-catalog:{}", turn.prompt_id);
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&turn.session_id), Some(&turn.agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == continuation_id)
        .expect("the task went on under its continuation");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Working,
        "{task:?}"
    );
}
