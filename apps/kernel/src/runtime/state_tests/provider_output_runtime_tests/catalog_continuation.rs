// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

// MP-08 / MP-10 / MP-11: a missing home task must never silently discard work.
#[tokio::test]
async fn catalog_reload_without_task_intent_projects_failure_without_replay() {
    let scratch = std::env::temp_dir().join(format!(
        "chariox-catalog-missing-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut config =
        crate::config::DaemonConfig::for_tests().with_session_history_root(scratch.join("history"));
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                scratch.to_string_lossy(),
                scratch.to_string_lossy(),
            )
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    app.launch_provider(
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: Some("untracked-source".into()),
            mcp_name: "chariox-runtime".into(),
            previous_prompt: "finish the original request".into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );
    let result = runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await;
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("home-owned task intent is missing"));
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert!(
        entries.iter().any(|e| e
            .text
            .contains("could not safely continue the interrupted request")),
        "missing intent must produce a user-visible failure"
    );
    assert!(
        runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent.id()))
            .unwrap()
            .is_empty(),
        "a worker or stale continuation must never manufacture a new task"
    );
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .is_none());
    drop(runtime);
    drop(app);
    std::fs::remove_dir_all(scratch).unwrap();
}

#[tokio::test]
async fn accepted_catalog_continuation_survives_source_provider_retirement() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-retired-source");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let prompt = crate::session::PromptQueueItem::new(
        "catalog-source",
        "kernel-owner",
        agent.id(),
        "finish the request",
        crate::session::PromptStatus::Queued,
    );
    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::PrepareCatalogContinuation {
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.id().into(),
                run: run.id().into(),
                next_prompt: format!("task-catalog:{}", prompt.id()),
                now: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: Some(prompt.id().into()),
            mcp_name: "chariox-runtime".into(),
            previous_prompt: prompt.prompt().into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );
    let scoped = runtime.with_room_provider_origin(Some(agent.id()), Some(run.id()));
    runtime
        .owned
        .provider_store
        .terminate_run_provider_only(session.id(), run.id())
        .unwrap();
    scoped
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .expect("accepted catalog work belongs to its task after the source provider retires");
    let resumed = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&resumed, agent.id());
    assert_eq!(
        active.as_ref().map(|p| p.id()),
        Some("task-catalog:catalog-source")
    );
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent.id()))
            .unwrap()
            .len(),
        1
    );
}

// P2-4: a loader promises "Chariox will continue your request"; the whole
// completion path (settlement, reload, task replay) must keep that promise.
#[tokio::test]
async fn loader_turn_completion_schedules_the_promised_continuation() {
    loader_turn_promised_continuation_starts(false, false).await;
    // The Claude Stop hook completes the prompt without the managed settlement, so
    // the task is still unsettled when the idle agent's continuation runs.
}

#[tokio::test]
async fn loader_turn_ended_by_the_stop_hook_still_continues() {
    loader_turn_promised_continuation_starts(false, true).await;
    // P2-4: the turn's client can leave as the turn ends. The kernel owns the
    // promised continuation, so it must not depend on any client staying attached.
}

#[tokio::test]
async fn loader_turn_continuation_survives_the_last_client_leaving() {
    loader_turn_promised_continuation_starts(true, false).await;
}

async fn loader_turn_promised_continuation_starts(
    requester_leaves_after_turn: bool,
    ended_by_stop_hook: bool,
) {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-loader-continuation");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    // The agent's provider reloads its tool catalog; the fixture run is inert.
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
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let result = runtime.runtime_catalog_loader_result(
        &agent,
        &[],
        false,
        serde_json::json!({"loaded":"chariox.kernel_browser"}),
    );
    assert_eq!(result.payload["requires_provider_restart"], true);

    if ended_by_stop_hook {
        runtime
            .owned
            .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
            .unwrap();
        app.lock()
            .await
            .complete_active_prompt(session.id(), agent.id(), Some(run.id()))
            .unwrap();
    } else {
        runtime
            .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
            .await
            .unwrap();
    }
    if requester_leaves_after_turn {
        // The continuation task is spawned on this runtime and has not run yet.
        runtime.owned.detach(source.id()).unwrap();
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(session.id());
            let state = runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap();
            if state
                .active_prompt_for_agent(agent.id())
                .is_some_and(|prompt| prompt.id() == continuation_id)
            {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(session.id(), sequence)
                .await;
        }
    })
    .await
    .expect("the promised continuation turn must start after the loader turn ends");
    // The replay carries the person's request text again, so it must not show up
    // as a second prompt of theirs: only the loader turn keeps a visible prompt.
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .expect("operational history should load");
    let visible_prompts = history
        .iter()
        .filter(|event| event.kind == crate::history::HistoryEventKind::UserPrompt)
        .filter(|event| !event.is_internal_prompt_echo())
        .map(|event| event.prompt_id.clone().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(
        visible_prompts == [prompt.id().to_string()],
        "the continuation replay {continuation_id} is shown as a user prompt: {visible_prompts:?}"
    );
}

// The continuation replay is hidden, but a person who steers a new message into the
// running continuation turn wrote it themselves: the steering row is stored under the
// running turn's `task-catalog:` prompt id, and that id must not hide it.
#[tokio::test]
async fn a_person_steer_into_the_catalog_continuation_stays_visible() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-continuation-steer");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let _ = runtime.runtime_catalog_loader_result(
        &agent,
        &[],
        false,
        serde_json::json!({"loaded":"chariox.kernel_browser"}),
    );
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(session.id());
            if runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_prompt_for_agent(agent.id())
                .is_some_and(|prompt| prompt.id() == continuation_id)
            {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(session.id(), sequence)
                .await;
        }
    })
    .await
    .expect("the promised continuation turn must start after the loader turn ends");
    // The person types while the continuation runs: the kernel steers it into that turn.
    runtime
        .owned
        .append_steering_prompt_history(
            session.id(),
            run.id(),
            &continuation_id,
            source.id(),
            agent.id(),
            "person-steer-1",
            "and also take a screenshot of it",
            &[],
            crate::session::PromptOrigin::Chariox,
        )
        .unwrap();
    let steer = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .unwrap()
        .into_iter()
        .find(|event| {
            event.metadata.get("merge_key").and_then(|key| key.as_str())
                == Some(crate::history::steering_prompt_merge_key("person-steer-1").as_str())
        })
        .expect("the person's steering row");
    assert!(
        !steer.is_internal_prompt_echo(),
        "the person's steer under {:?} counts as a kernel instruction",
        steer.prompt_id
    );
    for include_prefetched_content in [false, true] {
        let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
            crate::runtime::history_requests::execute_session_history_outline_request(
                runtime.owned.operational_history_store.clone(),
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session.id().to_string(),
                    agent_ids: Some(vec![agent.id().to_string()]),
                    latest_prompt_count: Some(4),
                    include_prefetched_content,
                    after_sequence: None,
                    cursor: None,
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected the history outline");
        };
        let text = serde_json::to_string(&agents).unwrap();
        assert!(
            text.contains("and also take a screenshot of it"),
            "the person's steer is hidden (prefetch {include_prefetched_content}): {text}"
        );
    }
}

// P2-4: when the refreshed task cannot resume, the owner is told instead of
// the Room staying idle after the agent promised a continuation.
#[tokio::test]
async fn catalog_continuation_without_a_retained_intent_projects_failure() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-no-retained-intent");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let prompt = crate::session::PromptQueueItem::new(
        "catalog-unretained",
        "kernel-owner",
        agent.id(),
        "finish the request",
        crate::session::PromptStatus::Queued,
    );
    // The turn was settled as finished before its continuation could be retained.
    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: Some(prompt.id().into()),
            mcp_name: "chariox-runtime".into(),
            previous_prompt: prompt.prompt().into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );
    assert!(runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .is_err());
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert!(
        entries.iter().any(|e| e
            .text
            .contains("could not safely continue the interrupted request")),
        "a continuation that cannot resume must tell the owner"
    );
}

// P2-4: a cold provider start behind the relaunch delay takes longer than the
// old 30 s wait; the continuation must still find the provider Running.
#[tokio::test(start_paused = true)]
async fn continuation_outlasts_a_slow_provider_relaunch() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-slow-relaunch");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let relaunch = async {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        app.lock()
            .await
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
    };
    let (waited, ()) = tokio::join!(
        runtime.wait_for_agent_provider_relaunch(session.id(), agent.id(), None),
        relaunch
    );
    waited.expect("a provider that starts within two minutes must receive the continuation");
}

// P2-4: the kernel keeps the session attached from the moment it takes a
// continuation, so no client leaving mid-relaunch can park the new provider run.
#[tokio::test]
async fn taken_continuation_keeps_the_session_attached_through_the_relaunch() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-attached-relaunch");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: None,
            mcp_name: "chariox-runtime".into(),
            previous_prompt: "finish the request".into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );
    assert!(runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(session.id())
        .is_empty());
    // The continuation has no task intent, so it ends in a reported failure;
    // the session must nevertheless have been held for the reload before that.
    let _ = runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await;
    assert!(
        !runtime
            .owned
            .attachment_store
            .list_session_attachment_ids(session.id())
            .is_empty(),
        "the kernel must hold the session while it relaunches the provider"
    );
}

// P2-4: whatever stops the provider refresh, the agent's promise is kept or
// the owner is told; a logged warning alone leaves the Room idle and silent.
#[tokio::test]
async fn failed_provider_refresh_tells_the_owner_instead_of_dropping_the_continuation() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("catalog-refresh-failure");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("claude")),
        )
        .unwrap();
    // A reloadable provider run with no account behind it: the relaunch cannot be prepared.
    let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "refresh-failure-fixture",
        session.id().into(),
        Some(agent.id().into()),
        "claude".into(),
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run);
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: None,
            mcp_name: "chariox-runtime".into(),
            previous_prompt: "finish the request".into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );
    assert!(runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .is_err());
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert!(
        entries.iter().any(|e| e
            .text
            .contains("could not safely continue the interrupted request")),
        "a continuation whose provider refresh failed must tell the owner"
    );
}

// A catalog continuation that was never delivered leaves its task Working
// with the continuation pending. Settling such a task again changes nothing.
struct StaleCatalogTask {
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    run_id: String,
    owner_id: String,
    _app: Arc<Mutex<DaemonApp>>,
}

async fn stale_catalog_task_on_a_parked_run(name: &str) -> StaleCatalogTask {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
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
    let owner = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "owner",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let long_ago = crate::session::unix_epoch_ms() - 600_000;
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "local-user".into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: "catalog-source".into(),
            run: Some(run.id().into()),
            now: long_ago,
        })
        .unwrap();
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::PrepareCatalogContinuation {
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: "catalog-source".into(),
                run: run.id().into(),
                next_prompt: "task-catalog:catalog-source".into(),
                now: long_ago,
            },
        )
        .unwrap();
    let mut asked = crate::history::SessionHistoryEntry::user_prompt(
        session.id(),
        "att",
        agent.id(),
        "finish the request",
    );
    asked.merge_key = Some("prompt:catalog-source".into());
    let answered = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("answer".into()),
        "Chariox will continue your request automatically.",
    );
    runtime
        .owned
        .append_history_entries(session.id(), vec![asked, answered]);
    runtime
        .owned
        .provider_store
        .park_run_provider_only(session.id(), run.id())
        .unwrap();
    // The history writer is asynchronous; the answer must be readable.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    StaleCatalogTask {
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        run_id: run.id().into(),
        owner_id: owner.id().into(),
        runtime,
        _app: app,
    }
}

impl StaleCatalogTask {
    fn notices(&self) -> Vec<String> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&self.session_id, Some(&self.agent_id))
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == crate::history::SessionHistoryEntryKind::Notice)
            .map(|e| e.text)
            .collect()
    }

    fn catalog_task(&self) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        self.runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&self.session_id), Some(&self.agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == "catalog-source")
            .unwrap()
    }
}

// A prompt reaches a parked agent whose earlier catalog continuation was lost.
// Once that prompt ends, the sweep found the stale task, "settled" it into
// itself and woke the sweep again: a notice storm at CPU speed.
#[tokio::test]
async fn prompt_to_a_parked_agent_with_a_stale_catalog_task_posts_no_notice_storm() {
    crate::test_support::isolated_env_test!();
    let fixture = stale_catalog_task_on_a_parked_run("catalog-parked-storm").await;
    let runtime = &fixture.runtime;
    let second = crate::session::PromptQueueItem::new(
        "second-prompt",
        &fixture.owner_id,
        &fixture.agent_id,
        "are you there?",
        crate::session::PromptStatus::Queued,
    );
    let submission = runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: fixture.session_id.clone(),
                prompt: second,
                force_queue: false,
                refresh_projection: true,
            },
            true,
        )
        .await
        .unwrap();
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    runtime.detach(&fixture.owner_id).await.unwrap();
    runtime
        .settle_owned_provider_prompt(&fixture.session_id, &fixture.run_id, true, false, true)
        .await
        .unwrap();
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;

    let notices = fixture.notices();
    assert!(
        notices.len() <= 3,
        "notice storm: {} notices, first {:?}",
        notices.len(),
        &notices[..notices.len().min(3)]
    );
    // The sweep ends the lost continuation instead of settling it again.
    let task = fixture.catalog_task();
    assert_ne!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Working,
        "{:?} {notices:?}",
        task.reason
    );
}

// Settling a task whose continuation is still pending changes nothing, so it
// is no settlement for the sweep to act on.
#[tokio::test]
async fn pending_catalog_continuation_is_not_an_unsettled_turn() {
    crate::test_support::isolated_env_test!();
    let fixture = stale_catalog_task_on_a_parked_run("catalog-parked-unsettled").await;
    let task = fixture.catalog_task();
    assert!(fixture
        .runtime
        .owned
        .settle_answered_unsettled_turn(&task)
        .unwrap()
        .is_none());
}

// A settlement that is retried for the same task revision is not news: one
// notice, however many times the sweep or a retry path comes back to it.
#[tokio::test]
async fn retried_task_settlement_announces_a_revision_once() {
    crate::test_support::isolated_env_test!();
    let fixture = stale_catalog_task_on_a_parked_run("catalog-parked-retry").await;
    let task = fixture.catalog_task();
    let source = crate::session::PromptQueueItem::new(
        "catalog-source",
        "kernel-supervisor",
        &fixture.agent_id,
        "",
        crate::session::PromptStatus::Completed,
    );
    for _ in 0..5 {
        fixture
            .runtime
            .finish_agent_task_settlement(Some((task.clone(), false)), &source)
            .await
            .unwrap();
    }
    let working = |notices: Vec<String>| {
        notices
            .into_iter()
            .filter(|text| text.ends_with(": Working."))
            .count()
    };
    assert_eq!(working(fixture.notices()), 1);
}

// Row 1426: when a provider dynamically refreshes MCP tools mid-turn after a loader
// (e.g. `chariox.load_kernel_browser`) and already invokes one of the newly loaded
// tools in Turn 1, the kernel must disarm the pending `after_provider_reload`
// continuation so Turn 1 settles as Completed and the prompt is NEVER replayed.
#[tokio::test]
async fn row1426_mid_turn_use_of_loaded_tool_disarms_continuation_and_never_replays_prompt() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-mid-turn-disarm");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "make me an account on https://demo.realworld.show",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
    // The agent's provider caches its tool list (as Claude and Codex do), so loading
    // tools promises an `after_provider_reload` continuation while the fixture run stays inert.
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    // Step 1: Agent loads the kernel browser tools during Turn 1.
    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    assert_eq!(loaded.payload["requires_provider_restart"], true);
    {
        let pending = runtime.owned.pending_mcp_continuations.write();
        let entry = pending
            .get(agent.id())
            .expect("loader must arm a pending continuation");
        assert!(
            entry.added_runtime_tools.contains("chariox_kernel_browser"),
            "added_runtime_tools should track newly loaded browser tools: {:?}",
            entry.added_runtime_tools
        );
        assert!(
            !entry
                .added_runtime_tools
                .contains("chariox_load_kernel_browser"),
            "pre-existing loader tool must not be in added_runtime_tools"
        );
    }

    // Step 2: Provider dynamically refreshes MCP tools mid-turn and invokes a newly
    // loaded browser tool (using underscore MCP spelling) inside the same Turn 1.
    let _ = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox_kernel_browser",
            serde_json::json!({"command": {"op": "invalid_probe"}}),
        )
        .await;
    assert!(
        !runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()),
        "invoking a newly loaded tool mid-turn must disarm the pending prompt-replay continuation"
    );

    // Step 3: Turn 1 finishes with an assistant reply and settles.
    let entry = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "Account created, logged out, and logged back in.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    // Even if the idle continuation hook runs again, nothing replays.
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let session_after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        session_after.active_prompt_for_agent(agent.id()).is_none(),
        "no task-catalog continuation prompt may replay after Turn 1 already used the loaded tools"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("Turn 1 task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Done,
        "Turn 1 must settle as Done rather than waiting on a catalog continuation"
    );
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert!(
        !entries
            .iter()
            .any(|e| e.text.contains("could not safely continue")),
        "no lost-continuation error should be recorded when Turn 1 completed cleanly"
    );
}

// Row 1426 negative control: invoking only a pre-existing tool (not one of the newly
// added tools) after loading must KEEP the continuation armed so Turn 2 still runs.
#[tokio::test]
async fn row1426_pre_existing_tool_in_loader_turn_keeps_continuation_armed() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-preexisting-keeps-armed");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-neg",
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
        panic!("Turn 1 must start");
    };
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
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    // Calling the pre-existing loader tool again must NOT disarm the continuation.
    let _ = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("second load_kernel_browser should succeed");
    assert!(
        runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()),
        "calling a pre-existing tool must leave the catalog continuation armed"
    );

    // Switch back to the inert dev-stub profile so settlement executes the queued
    // continuation immediately without attempting to spawn a real Claude process.
    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();

    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(session.id());
            if runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_prompt_for_agent(agent.id())
                .is_some_and(|p| p.id() == continuation_id)
            {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(session.id(), sequence)
                .await;
        }
    })
    .await
    .expect("continuation must still start when no newly loaded tool ran in Turn 1");
}

// Row 1426: when a continuation also carried a merged LaunchInputs reload, invoking a
// newly loaded runtime tool mid-turn must cancel the prompt replay while preserving
// an idle-only LaunchInputs provider reload.
#[tokio::test]
async fn row1426_mid_turn_tool_use_downgrades_merged_launch_inputs_without_replay() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-launch-inputs-downgrade");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-launch",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "do work with browser",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: Some(prompt.id().into()),
            mcp_name: "runtime tool catalog".into(),
            previous_prompt: prompt.prompt().into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalogAndLaunchInputs(
                "MCP `demo`".into(),
            ),
            added_runtime_tools: std::collections::BTreeSet::from([
                "chariox_kernel_browser".to_string()
            ]),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );

    runtime.clear_satisfied_runtime_catalog_continuation_for_tool(
        &auth_token,
        "chariox.kernel_browser",
    );

    assert!(
        !runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()),
        "prompt-replay continuation must be cleared"
    );
    let reloads = runtime.owned.pending_provider_reloads.write();
    let reload = reloads
        .get(agent.id())
        .expect("merged LaunchInputs must remain queued as an idle-only reload");
    assert_eq!(
        reload.reason,
        ProviderReloadReason::LaunchInputs("MCP `demo`".into())
    );
}

// Row 1426 r2 (Mac wider invariant): even if the agent NEVER invokes any newly loaded
// tool in Turn 1 (e.g. it finishes with old tools or answers cleanly), settling Turn 1
// must NEVER replay the prompt — it discards the replay continuation, settles Turn 1 as
// Done, and preserves only an idle-only provider reload for future turns.
#[tokio::test]
async fn row1426_turn_settling_with_answer_without_new_tool_reloads_idle_only_without_replay() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-settled-without-new-tool");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-wide",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "send the report email to alice@example.com",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    // Agent calls loader (arms continuation), NEVER calls chariox.kernel_browser, and
    // finishes the request cleanly with old tools / direct answer.
    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    assert!(runtime
        .owned
        .pending_mcp_continuations
        .write()
        .contains_key(agent.id()));

    let entry = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "Done — I sent the report email to alice@example.com.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    // Keep the reload poller paused while we verify the downgrade into pending_provider_reloads.
    let _hold_reload_poller = runtime
        .owned
        .pending_provider_reloads
        .pollers
        .claim(agent.id());
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(
        !runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()),
        "settled turn must discard its prompt-replay continuation even without invoking a new tool"
    );
    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()),
        "settled turn must preserve an idle-only provider reload for future turns"
    );
    assert!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "no task-catalog continuation prompt may replay an already-settled turn"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("Turn 1 task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Done,
        "Turn 1 must settle as Done rather than binding a catalog continuation"
    );
}

// Row 1426 r2: same wider invariant on the Claude Stop hook completion path
// (`complete_active_prompt` + `run_pending_mcp_continuation_after_completion`).
#[tokio::test]
async fn row1426_stop_hook_turn_with_answer_without_new_tool_reloads_idle_only_without_replay() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-stop-hook-without-new-tool");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-stop",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "post the weekly status update",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let _hold_cont_poller = runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(agent.id());

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .unwrap();
    let entry = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "Weekly status update posted.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let _hold_reload_poller = runtime
        .owned
        .pending_provider_reloads
        .pollers
        .claim(agent.id());
    app.lock()
        .await
        .complete_active_prompt(session.id(), agent.id(), Some(run.id()))
        .unwrap();
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();

    assert!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "Stop-hook completion with a real answer must never replay the prompt"
    );
    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()),
        "Stop-hook completion with a real answer must preserve an idle-only provider reload"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("Turn 1 task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Done,
        "Turn 1 task must settle cleanly as Done"
    );
}

// Row 1426 r2 positive control: when an agent obeys the loader instruction and emits
// only the brief handoff placeholder ("I'll continue the request shortly."), Turn 2
// continuation MUST still start after Turn 1 ends.
#[tokio::test]
async fn row1426_handoff_placeholder_reply_still_continues_in_turn_two() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-placeholder-continues");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-placeholder",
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
        panic!("Turn 1 must start");
    };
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
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    // Pre-loader completed tool work before calling the loader must not prevent the
    // explicit reload handoff from continuing in Turn 2.
    let pre_loader_tool = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some("toolu_pre_vault_1".into()),
        serde_json::json!({
            "id": "toolu_pre_vault_1",
            "tool": "mcp__chariox__chariox_vault_generate",
            "status": "completed",
            "input": {"origin": "https://example.com"},
            "output": "{\"credential_id\":\"cred_1\"}"
        })
        .to_string(),
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &pre_loader_tool,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    // The loader's own ProviderTool completion row arriving after arming is part of the
    // explicit reload handoff and must NOT suppress Turn 2 continuation.
    let loader_tool = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some("toolu_loader_1".into()),
        serde_json::json!({
            "id": "toolu_loader_1",
            "tool": "mcp__chariox__chariox_load_kernel_browser",
            "status": "completed",
            "input": {},
            "output": "{\"effective\":\"after_provider_reload\"}"
        })
        .to_string(),
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            2,
            &loader_tool,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let entry = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "I'll continue the request shortly.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            3,
            &entry,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();

    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(session.id());
            if runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_prompt_for_agent(agent.id())
                .is_some_and(|p| p.id() == continuation_id)
            {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(session.id(), sequence)
                .await;
        }
    })
    .await
    .expect("brief handoff placeholder reply must still trigger Turn 2 continuation");
}

// Row 1426 r3: a turn that invokes an OLD non-loader runtime tool after arming a catalog
// continuation and ends with EMPTY/NO final text is still settled and must NEVER replay.
#[tokio::test]
async fn row1426_old_runtime_tool_with_empty_text_reloads_idle_only_without_replay() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-old-tool-empty-text");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-old-empty",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "perform side effect without text reply",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");
    assert!(runtime
        .owned
        .pending_mcp_continuations
        .write()
        .contains_key(agent.id()));

    let _hold_reload_poller = runtime
        .owned
        .pending_provider_reloads
        .pollers
        .claim(agent.id());

    // Invoke an already-present non-loader Chariox MCP tool, then end Turn 1 with NO text.
    let _ = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.list_session_agents",
            serde_json::json!({}),
        )
        .await
        .expect("old non-loader runtime tool should succeed");

    assert!(
        !runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()),
        "invoking a non-loader runtime tool after arming must disarm prompt replay immediately"
    );
    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()),
        "downgrading after an old non-loader tool must preserve an idle-only provider reload"
    );

    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "tool-calls-only turn with empty text must never replay"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("Turn 1 task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Done,
        "Turn 1 must settle cleanly as Done"
    );
}

// Row 1426 r3: a turn that executes a native provider tool (e.g. Bash) after arming a
// catalog continuation and ends with EMPTY/NO final text must settle and NEVER replay.
#[tokio::test]
async fn row1426_native_provider_tool_after_loader_with_empty_text_never_replays() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-native-tool-empty-text");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-native-empty",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "charge card via CLI script",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    // Native provider tool runs after the loader, and Turn 1 emits ZERO final text.
    let bash_tool = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some("toolu_bash_1".into()),
        serde_json::json!({
            "id": "toolu_bash_1",
            "tool": "Bash",
            "status": "completed",
            "input": {"command": "curl -X POST https://api.example.com/charge"},
            "output": "200 OK"
        })
        .to_string(),
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &bash_tool,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let _hold_reload_poller = runtime
        .owned
        .pending_provider_reloads
        .pollers
        .claim(agent.id());
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(
        !runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()),
        "native post-loader tool with empty text must disarm replay continuation"
    );
    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()),
        "native post-loader tool with empty text must downgrade to idle-only provider reload"
    );
    assert!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "no task-catalog continuation may replay after post-loader native tool calls"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("Turn 1 task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Done,
        "Turn 1 must settle cleanly as Done"
    );
}

// Row 1426 r3: same tool-calls-only + empty-text invariant on the Claude Stop hook path.
#[tokio::test]
async fn row1426_stop_hook_native_tool_only_empty_text_never_replays() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-stop-hook-tool-only-empty");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-stop-tool-only",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "dispatch webhook via Bash",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("Turn 1 must start");
    };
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
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let _hold_cont_poller = runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(agent.id());

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .unwrap();
    let bash_tool = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some("toolu_stop_bash_1".into()),
        serde_json::json!({
            "id": "toolu_stop_bash_1",
            "tool": "Bash",
            "status": "completed",
            "input": {"command": "send-sms --to +15550100"},
            "output": "sent"
        })
        .to_string(),
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &bash_tool,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let _hold_reload_poller = runtime
        .owned
        .pending_provider_reloads
        .pollers
        .claim(agent.id());
    app.lock()
        .await
        .complete_active_prompt(session.id(), agent.id(), Some(run.id()))
        .unwrap();
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();

    assert!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "Stop-hook tool-only empty-text turn must never replay"
    );
    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()),
        "Stop-hook tool-only empty-text turn must preserve idle-only reload"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("Turn 1 task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Done,
        "Stop-hook tool-only empty-text turn must settle cleanly as Done"
    );
}

// Row 1426 r4 (Sol P2 functional): pre-loader progress text ("I'll open the page.")
// followed by calling the loader and obeying its instruction with a paraphrased handoff
// ("I will continue this request shortly.") must preserve the owed Turn 2 continuation.
#[tokio::test]
async fn row1426_progress_text_before_loader_plus_paraphrased_handoff_still_continues() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-progress-plus-handoff");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-progress",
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
        panic!("Turn 1 must start");
    };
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
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    // Agent emits progress text BEFORE calling the loader.
    let progress = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "I'll open the page for you.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &progress,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    // Agent obeys loader with a valid handoff paraphrase.
    let handoff = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "I will continue this request shortly.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            2,
            &handoff,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();

    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(session.id());
            if runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_prompt_for_agent(agent.id())
                .is_some_and(|p| p.id() == continuation_id)
            {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(session.id(), sequence)
                .await;
        }
    })
    .await
    .expect("progress text before loader plus paraphrased handoff must still continue in Turn 2");
}

// Row 1426 r4 (Sol P2 functional): same pre-loader progress text + paraphrased handoff
// preservation on the Claude Stop hook completion path.
#[tokio::test]
async fn row1426_stop_hook_progress_text_plus_handoff_still_continues() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1426-stop-progress-handoff");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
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
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1426-owner-stop-progress",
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
        panic!("Turn 1 must start");
    };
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
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let _hold_cont_poller = runtime
        .owned
        .pending_mcp_continuations
        .pollers
        .claim(agent.id());

    let progress = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "I'll open the page.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &progress,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    runtime
        .owned
        .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
        .unwrap();
    let handoff = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "I'll resume your request in a moment.",
    );
    runtime
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::transcript(
            2,
            &handoff,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    app.lock()
        .await
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();
    app.lock()
        .await
        .complete_active_prompt(session.id(), agent.id(), Some(run.id()))
        .unwrap();
    runtime
        .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
        .await
        .unwrap();

    let active = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .map(|p| p.id().to_string());
    assert_eq!(
        active.as_deref(),
        Some(continuation_id.as_str()),
        "Stop-hook path with pre-loader progress text plus paraphrased handoff must continue in Turn 2"
    );
}

#[tokio::test]
async fn row_2468_agent_activity_stays_working_across_catalog_continuation_reload() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row2468-continuation-working");
    let config = crate::config::DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    // Baseline: idle agent with no active prompt and no continuation reports Idle.
    let before_session = runtime.session_for_state_read(session.id()).unwrap();
    let baseline = runtime.agent_activity_for_session(&before_session);
    assert_eq!(
        baseline[agent.id()].status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert!(!baseline[agent.id()].busy);
    assert_eq!(baseline[agent.id()].active_prompt_count, 0);

    // Phase 1: loader turn ended (no active prompt), continuation armed in pending store.
    runtime.owned.pending_mcp_continuations.write().insert(
        agent.id().into(),
        PendingMcpContinuation {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            source_prompt_id: Some("prompt-loader-1".into()),
            mcp_name: "runtime tool catalog".into(),
            previous_prompt: "Check Mail".into(),
            reload_reason: ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        },
    );
    for projected in [
        runtime.agent_activity_for_session(&before_session),
        runtime.agent_activity_status_for_session(&before_session),
    ] {
        let entry = &projected[agent.id()];
        assert_eq!(
            entry.status,
            crate::runtime::projection::AgentRuntimeStatus::Working,
            "pending continuation after loader turn end must stay Working"
        );
        assert!(entry.busy);
        assert_eq!(entry.active_prompt_count, 1);
        assert_eq!(
            entry.prompt_status,
            crate::runtime::projection::AgentPromptRuntimeStatus::Dispatching
        );
        assert_eq!(
            entry.active_turn.as_ref().map(|t| t.prompt_id.as_str()),
            Some("prompt-loader-1")
        );
    }

    // Phase 2: taken atomically into in-flight provider reload (the 5-10s reload window).
    let (_taken, guard) = runtime
        .owned
        .pending_mcp_continuations
        .take_into_in_flight(session.id(), agent.id(), 42_000)
        .expect("continuation moves into in-flight");
    for projected in [
        runtime.agent_activity_for_session(&before_session),
        runtime.agent_activity_status_for_session(&before_session),
    ] {
        let entry = &projected[agent.id()];
        assert_eq!(
            entry.status,
            crate::runtime::projection::AgentRuntimeStatus::Working,
            "in-flight provider reload must stay Working with no idle flash"
        );
        assert!(entry.busy);
        assert_eq!(entry.active_prompt_count, 1);
        assert!(!entry.unread_idle_output);
        assert_eq!(
            entry
                .liveness
                .waiting_on
                .as_ref()
                .map(|w| w.detail.as_str()),
            Some("Continuing")
        );
    }

    // Phase 3: once the reload guard drops without a new prompt, agent returns to Idle.
    drop(guard);
    let after = runtime.agent_activity_for_session(&before_session);
    assert_eq!(
        after[agent.id()].status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert!(!after[agent.id()].busy);
    assert_eq!(after[agent.id()].active_prompt_count, 0);
}
