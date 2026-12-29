// `chariox.agents.run`: the workers' answers come back in the one call, and the caller is
// left with nothing to settle: no inbox event, no obligation, no wake turn.
use super::subtree::{world, World};
use super::*;

const AGENTS_RUN: &str = crate::transport::runtime_tools::AGENTS_RUN_TOOL;

async fn running_turn_of(world: &World, agent: &str) -> String {
    world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.room)
        .unwrap()
        .active_prompt_for_agent(agent)
        .expect("the caller's turn is running")
        .id()
        .to_string()
}

/// The workers the call started, once every one of them has its brief as a running turn.
async fn started_workers(world: &World, names: &[&str]) -> Vec<(String, String)> {
    let mut waited = 0;
    loop {
        let session = world
            .router
            .runtime_state
            .session_snapshot(&world.room)
            .await
            .unwrap();
        let agents = world.router.runtime_state.session_agents(&world.room);
        let started = names
            .iter()
            .filter_map(|name| {
                let agent = agents.iter().find(|a| a.alias() == Some(*name))?;
                let prompt = session.active_prompt_for_agent(agent.id())?;
                // Admission is visible before the durable history anchor is written.
                // A provider cannot answer its brief until the dispatch after that write.
                if !world.router.runtime_state.worker_brief_recorded_for_test(
                    &world.room,
                    agent.id(),
                    prompt.id(),
                ) {
                    return None;
                }
                Some((name.to_string(), agent.id().to_string()))
            })
            .collect::<Vec<_>>();
        if started.len() == names.len() {
            return started;
        }
        waited += 1;
        assert!(
            waited < 500,
            "workers never started: {:?}",
            agents
                .iter()
                .map(|a| (
                    a.alias().map(str::to_owned),
                    session
                        .active_prompt_for_agent(a.id())
                        .map(|p| p.id().to_string()),
                    session.queued_prompts_for_agent(a.id()).map(|q| q.len()),
                ))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[test]
fn an_agents_run_call_answers_in_place_and_leaves_the_caller_nothing_to_settle() {
    run_large_stack_async_test("agents-run-answers", answers_in_place);
}

async fn answers_in_place() {
    let world = world("agents-run-answers").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let call = world.router.dispatch_authenticated_runtime_tool_call(
        &world.tokens["a"],
        AGENTS_RUN,
        serde_json::json!({
            "workers": [
                {"name": "w1", "brief": "summarise module one"},
                {"name": "w2", "brief": "summarise module two"},
            ],
            "origin_prompt_id": prompt,
        }),
    );
    let drive = async {
        let workers = started_workers(&world, &["w1", "w2"]).await;
        for (name, agent) in &workers {
            world
                .router
                .runtime_state
                .end_agent_turn_for_test(&world.room, agent, &format!("answer of {name}"))
                .await
                .unwrap();
        }
        workers
            .into_iter()
            .map(|(_, agent)| agent)
            .collect::<Vec<_>>()
    };
    let (result, worker_agents) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(call, drive)
    })
    .await
    .expect("the call returns once both workers ended");
    let result = result.unwrap();
    assert!(result.ok, "{:?}", result.payload);
    let workers = result.payload["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2, "{:?}", result.payload);
    for (worker, name) in workers.iter().zip(["w1", "w2"]) {
        assert_eq!(worker["name"], name, "{worker}");
        assert_eq!(worker["status"], "done", "{worker}");
        assert_eq!(worker["answer"], format!("answer of {name}"), "{worker}");
    }
    assert!(result.payload.get("next_action").is_none());

    // The caller has nothing left to settle: no event for the answers the call returned, no open
    // obligation for the workers it answered and no new turn.
    let app = world.app.lock().await;
    let store = app.durable_state_store();
    let inbox = store.agent_inbox(&world.room, &caller, 0).unwrap();
    assert!(
        inbox.iter().all(|event| event.kind != "child_finished"),
        "{inbox:?}"
    );
    assert!(
        store.agent_undelivered_delegate_ends().unwrap().is_empty(),
        "a worker returned in place must not be announced on the next start"
    );
    let task = store
        .agent_tasks(Some(&world.room), Some(&caller))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == prompt)
        .expect("the caller's turn has a task");
    let open = task
        .obligations
        .iter()
        .filter(|obligation| {
            obligation.requires_resolution()
                && obligation
                    .resource_id
                    .as_ref()
                    .is_some_and(|resource| worker_agents.contains(resource))
        })
        .collect::<Vec<_>>();
    assert!(open.is_empty(), "{open:?}");
    let session = app.sessions().get_session(&world.room).unwrap();
    assert_eq!(
        session
            .active_prompt_for_agent(&caller)
            .map(|prompt| prompt.id().to_string()),
        Some(prompt),
        "no turn replaced the caller's"
    );
    assert_eq!(
        session
            .queued_prompts_for_agent(&caller)
            .map(|queue| queue.len())
            .unwrap_or(0),
        0,
        "no wake prompt was queued for the caller"
    );
}

#[test]
fn a_worker_that_outlives_the_wait_is_handed_to_the_event_path() {
    run_large_stack_async_test("agents-run-timeout", outlives_the_wait);
}

async fn outlives_the_wait() {
    let world = world("agents-run-timeout").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let call = world.router.dispatch_agents_run_within(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [
                {"name": "fast", "brief": "answer now"},
                {"name": "slow", "brief": "take your time"},
            ],
            "origin_prompt_id": prompt,
        }),
        std::time::Duration::from_millis(1500),
    );
    let drive = async {
        let workers = started_workers(&world, &["fast", "slow"]).await;
        world
            .router
            .runtime_state
            .end_agent_turn_for_test(&world.room, &workers[0].1, "fast answer")
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(call, drive);
    let result = result.unwrap();
    let workers = result.payload["workers"].as_array().unwrap();
    assert_eq!(workers[0]["status"], "done", "{:?}", result.payload);
    assert_eq!(workers[0]["answer"], "fast answer");
    assert_eq!(workers[1]["status"], "running", "{:?}", result.payload);
    let registration = workers[1]["registration_id"].as_str().expect("a follow");
    assert!(
        result.payload["next_action"]
            .as_str()
            .is_some_and(|text| text.contains(registration)),
        "{:?}",
        result.payload
    );

    // The slow worker ends after the call stopped waiting: its answer reaches the caller once,
    // as an event; the answered worker produced none.
    let slow = workers[1]["agent"].as_str().unwrap().to_string();
    world
        .router
        .runtime_state
        .end_agent_turn_for_test(&world.room, &slow, "slow answer")
        .await
        .unwrap();
    let app = world.app.lock().await;
    let inbox = app
        .durable_state_store()
        .agent_inbox(&world.room, &caller, 0)
        .unwrap();
    let finished = inbox
        .iter()
        .filter(|event| event.kind == "child_finished")
        .collect::<Vec<_>>();
    assert_eq!(finished.len(), 1, "{inbox:?}");
    assert!(
        format!("{:?}", finished[0]).contains("slow answer"),
        "{finished:?}"
    );
}

#[test]
fn a_worker_that_cannot_start_fails_alone() {
    run_large_stack_async_test("agents-run-refusal", refused_worker_fails_alone);
}

async fn refused_worker_fails_alone() {
    let world = world("agents-run-refusal").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    // "peer" is an alias this room already uses, so spawning it is refused.
    let call = world.router.dispatch_authenticated_runtime_tool_call(
        &world.tokens["a"],
        AGENTS_RUN,
        serde_json::json!({
            "workers": [
                {"name": "peer", "brief": "taken name"},
                {"name": "w1", "brief": "fine"},
            ],
            "origin_prompt_id": prompt,
        }),
    );
    let drive = async {
        let workers = started_workers(&world, &["w1"]).await;
        world
            .router
            .runtime_state
            .end_agent_turn_for_test(&world.room, &workers[0].1, "w1 answer")
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(call, drive);
    let result = result.unwrap();
    let workers = result.payload["workers"].as_array().unwrap();
    assert_eq!(workers[0]["status"], "failed", "{:?}", result.payload);
    assert!(workers[0]["reason"].as_str().is_some_and(|r| !r.is_empty()));
    assert_eq!(workers[1]["status"], "done", "{:?}", result.payload);
    assert_eq!(workers[1]["answer"], "w1 answer");
}

#[test]
fn a_call_dropped_before_its_answer_gives_the_finished_workers_back_to_the_event_path() {
    run_large_stack_async_test("agents-run-cancelled", cancelled_call_restores_ends);
}

async fn cancelled_call_restores_ends() {
    let world = world("agents-run-cancelled").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let call = world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [
                {"name": "fast", "brief": "answer now"},
                {"name": "slow", "brief": "take your time"},
            ],
            "origin_prompt_id": prompt,
        }),
    );
    let mut call = Box::pin(call);
    let drive = async {
        let workers = started_workers(&world, &["fast", "slow"]).await;
        world
            .router
            .runtime_state
            .end_agent_turn_for_test(&world.room, &workers[0].1, "fast answer")
            .await
            .unwrap();
        // The call has taken the fast end and still waits for the slow worker.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        workers
    };
    let workers = tokio::select! {
        outcome = &mut call => panic!("the call returned while a worker ran: {outcome:?}"),
        workers = drive => workers,
    };
    // The caller's turn is cancelled: the call is dropped before it returns its answer.
    drop(call);

    let store = world.app.lock().await.durable_state_store();
    let mut finished = 0;
    let mut inbox = Vec::new();
    for _ in 0..100 {
        inbox = store.agent_inbox(&world.room, &caller, 0).unwrap();
        finished = inbox
            .iter()
            .filter(|event| {
                event.kind == "child_finished" && format!("{event:?}").contains("fast answer")
            })
            .count();
        if finished > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        finished, 1,
        "the finished worker is announced once: {inbox:?}"
    );

    // The slow worker's end reaches the caller the same way: the dropped call no longer waits.
    world
        .router
        .runtime_state
        .end_agent_turn_for_test(&world.room, &workers[1].1, "slow answer")
        .await
        .unwrap();
    let inbox = store.agent_inbox(&world.room, &caller, 0).unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|event| event.kind == "child_finished")
            .count(),
        2,
        "{inbox:?}"
    );
}

/// What a client reads of `agent`'s waits: the room's own agent in its pane (the session state),
/// a sub-agent on its node in the tree below the room's agent. The labels it lists and what it
/// names first.
async fn read_waits(
    world: &World,
    agent: &str,
) -> (
    Vec<String>,
    Option<crate::runtime::projection::AgentWaitingOn>,
) {
    let liveness = if agent == world.ids["a"] {
        let request = LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
            session_id: world.room.clone(),
        });
        let LocalDaemonResponse::SessionState { agent_activity, .. } = world
            .router
            .dispatch(
                KernelCommand::from_local_request("agents-run-pane", None, None, &request),
                request,
            )
            .await
            .unwrap()
        else {
            panic!("session state")
        };
        Some(agent_activity[agent].liveness.clone())
    } else {
        let request = LocalDaemonRequest::ListDescendants(crate::local::ListDescendantsRequest {
            session_id: world.room.clone(),
            agent_id: world.ids["a"].clone(),
        });
        let LocalDaemonResponse::AgentTree { tree } = world
            .router
            .dispatch(
                KernelCommand::from_local_request("agents-run-tree", None, None, &request),
                request,
            )
            .await
            .unwrap()
        else {
            panic!("agent tree")
        };
        tree.nodes
            .into_iter()
            .find(|node| node.agent_id == agent)
            .expect("the caller is a node of the tree")
            .liveness
    }
    .unwrap_or_default();
    (
        liveness
            .waiting_events
            .iter()
            .map(|event| event.label.clone())
            .collect(),
        liveness.waiting_on,
    )
}

/// Row 566: an agent blocked in `chariox.agents.run` waits on its workers, not on its provider:
/// the room's agent in its pane, a sub-agent on its tree node. Each worker still running is named,
/// and none once the call returned.
#[test]
fn a_room_agent_blocked_on_its_workers_waits_on_each_one_still_running() {
    run_large_stack_async_test("agents-run-pane-waits", || {
        blocked_caller_waits_on_workers("agents-run-pane-waits", "a")
    });
}

#[test]
fn a_sub_agent_blocked_on_its_workers_waits_on_each_one_still_running() {
    run_large_stack_async_test("agents-run-node-waits", || {
        blocked_caller_waits_on_workers("agents-run-node-waits", "b")
    });
}

async fn blocked_caller_waits_on_workers(label: &'static str, who: &'static str) {
    use crate::runtime::projection::AgentWaitKind;
    let world = world(label).await;
    let caller = world.ids[who].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let call = world.router.dispatch_authenticated_runtime_tool_call(
        &world.tokens[who],
        AGENTS_RUN,
        serde_json::json!({
            "workers": [
                {"name": "w1", "brief": "summarise module one"},
                {"name": "w2", "brief": "summarise module two"},
            ],
            "origin_prompt_id": prompt,
        }),
    );
    let mut call = Box::pin(call);
    let drive = async {
        let workers = started_workers(&world, &["w1", "w2"]).await;
        let (labels, waiting_on) = read_waits(&world, &caller).await;
        assert_eq!(labels, vec!["sub-agent w1", "sub-agent w2"]);
        let waiting_on = waiting_on.expect("the caller waits on something");
        assert_eq!(waiting_on.kind, AgentWaitKind::SubAgent, "{waiting_on:?}");
        assert_eq!(waiting_on.detail, "sub-agent w1");

        world
            .router
            .runtime_state
            .end_agent_turn_for_test(&world.room, &workers[0].1, "answer of w1")
            .await
            .unwrap();
        let (labels, _) = read_waits(&world, &caller).await;
        assert_eq!(labels, vec!["sub-agent w2"], "an ended worker is no wait");
        workers
    };
    let workers = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::select! {
            outcome = &mut call => panic!("the call returned while a worker ran: {outcome:?}"),
            workers = drive => workers,
        }
    })
    .await
    .expect("the workers started");
    world
        .router
        .runtime_state
        .end_agent_turn_for_test(&world.room, &workers[1].1, "answer of w2")
        .await
        .unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), call)
        .await
        .expect("the call returns once both workers ended")
        .unwrap();
    assert!(result.ok, "{:?}", result.payload);
    let (labels, _) = read_waits(&world, &caller).await;
    assert!(labels.is_empty(), "{labels:?}");
}

#[tokio::test]
async fn meta_controllers_and_regular_agents_both_discover_agents_run() {
    let env = TestMetaRuntimeEnv::new("agents-run-discovery");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, regular) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let controller = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("meta"))
        .expect("controller should spawn");
    let controller = activate_test_agent_meta_mode(&mut app, controller);
    let mut token_of = |agent: &str| {
        launch_test_provider(
            &mut app,
            session.id(),
            agent,
            "dev-stub",
            "dev-stub",
            "model",
        )
        .runtime_mcp_auth_token()
        .expect("run exposes a runtime MCP token")
        .to_string()
    };
    let regular_token = token_of(regular.id());
    let controller_token = token_of(controller.id());
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    for (who, token) in [
        ("regular agent", regular_token),
        ("controller", controller_token),
    ] {
        let specs = router.runtime_tool_specs_for_auth_token(&token);
        assert!(
            specs.iter().any(|spec| spec.name == AGENTS_RUN),
            "the {who} must discover {AGENTS_RUN}"
        );
    }
}

#[test]
fn a_call_dropped_while_a_worker_end_is_in_flight_still_hears_of_it() {
    run_large_stack_async_test("agents-run-in-flight", dropped_during_claim);
}

async fn dropped_during_claim() {
    let world = world("agents-run-in-flight").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let mut call = Box::pin(world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [{"name": "only", "brief": "answer now"}],
            "origin_prompt_id": prompt,
        }),
    ));
    let workers = tokio::select! {
        outcome = &mut call => panic!("the call returned before its worker ended: {outcome:?}"),
        workers = started_workers(&world, &["only"]) => workers,
    };
    // The worker's end has left the waiter map and is not sent yet when the call is dropped; the
    // drop lets it send right after the call drained its channel.
    let reached = world.router.runtime_state.pause_next_worker_claim();
    let state = world.router.runtime_state.clone();
    let (room, worker) = (world.room.clone(), workers[0].1.clone());
    let ending = tokio::spawn(async move {
        state
            .end_agent_turn_for_test(&room, &worker, "only answer")
            .await
    });
    tokio::select! {
        outcome = &mut call => panic!("the call returned before its end was sent: {outcome:?}"),
        reached = reached => reached.unwrap(),
    }
    drop(call);
    ending.await.unwrap().unwrap();

    // Neither the call's answer nor the event path may lose the end.
    let store = world.app.lock().await.durable_state_store();
    let mut inbox = Vec::new();
    for _ in 0..100 {
        inbox = store.agent_inbox(&world.room, &caller, 0).unwrap();
        if inbox.iter().any(|event| event.kind == "child_finished") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let finished = inbox
        .iter()
        .filter(|event| {
            event.kind == "child_finished" && format!("{event:?}").contains("only answer")
        })
        .count();
    assert_eq!(
        finished, 1,
        "the in-flight end is announced once: {inbox:?}"
    );
}

#[test]
fn cold_restart_recovers_a_worker_end_committed_before_the_call_received_it() {
    run_large_stack_async_test("agents-run-restart", recovers_committed_worker_end);
}

async fn recovers_committed_worker_end() {
    let world = world("agents-run-restart").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let mut call = Box::pin(world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [{"name": "only", "brief": "answer now"}],
            "origin_prompt_id": prompt,
        }),
    ));
    let workers = tokio::select! {
        outcome = &mut call => panic!("the call returned before its worker ended: {outcome:?}"),
        workers = started_workers(&world, &["only"]) => workers,
    };
    let worker = &workers[0].1;
    let worker_prompt = running_turn_of(&world, worker).await;
    let runtime = &world.router.runtime_state;
    let reached = runtime.pause_next_worker_claim();
    let mut ending =
        Box::pin(runtime.end_agent_turn_for_test(&world.room, worker, "original answer"));
    tokio::select! {
        outcome = &mut ending => panic!("handoff was not paused: {outcome:?}"),
        reached = reached => reached.unwrap(),
    }
    drop(ending);
    runtime.discard_paused_worker_claim();
    drop(call);

    let config = {
        let app = world.app.lock().await;
        let store = app.durable_state_store();
        let task = store.agent_task(&worker_prompt).unwrap().unwrap();
        assert!(store.agent_task_terminal_recorded(&task).unwrap());
        assert!(store
            .agent_inbox(&world.room, &caller, 0)
            .unwrap()
            .iter()
            .all(|event| event.kind != "child_finished"));
        app.config().clone()
    };
    let World {
        room,
        app,
        router,
        _env,
        ..
    } = world;
    drop(router);
    drop(app);
    let app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let runtime = &router.runtime_state;
    runtime.recover_durable_runtime_after_restart().await;
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();

    let store = app.lock().await.durable_state_store();
    let inbox = store.agent_inbox(&room, &caller, 0).unwrap();
    let ends = inbox
        .iter()
        .filter(|event| {
            event.kind == "child_finished" && event.payload["child_task_id"] == worker_prompt
        })
        .collect::<Vec<_>>();
    assert_eq!(ends.len(), 1, "{inbox:?}");
    assert_eq!(
        ends[0].payload["public_answer"]["excerpt"],
        "original answer"
    );
    assert_eq!(ends[0].payload["success"], true);
}

#[test]
fn cold_restart_tells_a_worker_end_its_call_took_and_never_returned() {
    run_large_stack_async_test("agents-run-stop-after-handoff", recovers_taken_worker_end);
}

/// Row 816 review: the kernel stops after the first worker's end was sent to the blocking call
/// and before the call returned its aggregate (the second worker still runs). The restarted
/// kernel tells the caller of the first worker's end once.
async fn recovers_taken_worker_end() {
    let world = world("agents-run-stop-after-handoff").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let mut call = Box::pin(world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [
                {"name": "first", "brief": "answer now"},
                {"name": "second", "brief": "answer later"},
            ],
            "origin_prompt_id": prompt,
        }),
    ));
    let workers = tokio::select! {
        outcome = &mut call => panic!("the call returned before its workers ended: {outcome:?}"),
        workers = started_workers(&world, &["first", "second"]) => workers,
    };
    let worker = &workers[0].1;
    let worker_prompt = running_turn_of(&world, worker).await;
    let runtime = &world.router.runtime_state;
    // The first end is sent to the call, which waits for the second worker: it never returns
    // the first.
    tokio::select! {
        outcome = &mut call => panic!("the call returned before its second worker ended: {outcome:?}"),
        ended = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            runtime.end_agent_turn_for_test(&world.room, worker, "original answer"),
        ) => ended.expect("the first worker's turn ends").unwrap(),
    }
    tokio::select! {
        outcome = &mut call => panic!("the call returned before its second worker ended: {outcome:?}"),
        () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
    }
    runtime.stop_with_worker_calls_for_test();
    drop(call);

    let config = world.app.lock().await.config().clone();
    let World {
        room,
        app,
        router,
        _env,
        ..
    } = world;
    drop(router);
    drop(app);
    let app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let runtime = &router.runtime_state;
    runtime.recover_durable_runtime_after_restart().await;
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();

    let store = app.lock().await.durable_state_store();
    let inbox = store.agent_inbox(&room, &caller, 0).unwrap();
    let ends = inbox
        .iter()
        .filter(|event| {
            event.kind == "child_finished" && event.payload["child_task_id"] == worker_prompt
        })
        .collect::<Vec<_>>();
    assert_eq!(
        ends.len(),
        1,
        "the caller is told once of the end its call never returned: {inbox:?}"
    );
    assert_eq!(
        ends[0].payload["public_answer"]["excerpt"],
        "original answer"
    );
}

#[test]
fn startup_recovery_leaves_a_worker_end_in_flight_to_its_call() {
    run_large_stack_async_test("agents-run-recovery-race", recovery_beside_a_live_end);
}

/// Row 816 review: the worker answer recovery of a kernel that just started reads a worker end
/// whose handoff to the blocking call is still in flight. The call gets the end, and the
/// caller's inbox gets no second one.
async fn recovery_beside_a_live_end() {
    let world = world("agents-run-recovery-race").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let mut call = Box::pin(world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [{"name": "only", "brief": "answer now"}],
            "origin_prompt_id": prompt,
        }),
    ));
    let workers = tokio::select! {
        outcome = &mut call => panic!("the call returned before its worker ended: {outcome:?}"),
        workers = started_workers(&world, &["only"]) => workers,
    };
    let runtime = world.router.runtime_state.clone();
    // The worker's end has left the waiter map and is not sent yet.
    let reached = runtime.pause_next_worker_claim();
    let ending = {
        let (state, room, worker) = (runtime.clone(), world.room.clone(), workers[0].1.clone());
        tokio::spawn(async move {
            state
                .end_agent_turn_for_test(&room, &worker, "only answer")
                .await
        })
    };
    tokio::select! {
        outcome = &mut call => panic!("the call returned before its end was sent: {outcome:?}"),
        reached = reached => reached.unwrap(),
    }
    runtime.recover_worker_answers_for_test().await.unwrap();
    // The paused handoff goes on and sends the end to the call.
    runtime.discard_paused_worker_claim();
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), &mut call)
        .await
        .expect("the call returns with its worker's end")
        .unwrap();
    ending.await.unwrap().unwrap();
    assert!(result.ok, "{:?}", result.payload);
    assert_eq!(
        result.payload["workers"][0]["answer"], "only answer",
        "{:?}",
        result.payload
    );
    let store = world.app.lock().await.durable_state_store();
    let inbox = store.agent_inbox(&world.room, &caller, 0).unwrap();
    assert!(
        inbox.iter().all(|event| event.kind != "child_finished"),
        "the call took the end; the inbox gets no second one: {inbox:?}"
    );
}

#[test]
fn cold_restart_envelope_keeps_the_workers_answer_in_its_task() {
    run_large_stack_async_test(
        "agents-run-recovery-envelope",
        answers_after_recovery_envelope,
    );
}

async fn answers_after_recovery_envelope() {
    let world = world("agents-run-recovery-envelope").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let call = world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [{"name": "only", "brief": "answer now"}],
            "origin_prompt_id": prompt,
        }),
    );
    let drive = async {
        let workers = started_workers(&world, &["only"]).await;
        let worker = &workers[0].1;
        let prompt = running_turn_of(&world, worker).await;
        let runtime = &world.router.runtime_state;
        runtime.record_observed_recovery_envelope_for_test(&world.room, worker, &prompt);
        runtime
            .end_agent_turn_for_test(&world.room, worker, "resumed answer")
            .await
            .unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(call, drive)
    })
    .await
    .expect("the worker's answer should return");
    let result = result.unwrap();
    assert_eq!(result.payload["workers"][0]["answer"], "resumed answer");
}

/// Row 816 review: a call whose workers `first` and `second` both ended, where the write that
/// records the return of `second`'s end fails, so the aggregate never reaches the caller. With
/// `stop`, the kernel stops there: nothing the call held goes anywhere. Returns the world, the
/// caller, the workers' task ids and the fault directory.
async fn aggregate_receipt_failing_at_the_second_worker(
    label: &str,
    stop: bool,
) -> (
    World,
    String,
    Vec<String>,
    crate::test_temp_dir::TestTempDir,
) {
    use crate::durable_state::agent_lifecycle::faults::TestFaultDir;
    let faults = crate::test_temp_dir::TestTempDir::new(label);
    let guard = TestFaultDir::set(&faults);
    let world = world(label).await;
    drop(guard);
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;
    let mut call = Box::pin(world.router.dispatch_agents_run(
        &world.tokens["a"],
        serde_json::json!({
            "workers": [
                {"name": "first", "brief": "answer one"},
                {"name": "second", "brief": "answer two"},
            ],
            "origin_prompt_id": prompt,
        }),
    ));
    let workers = tokio::select! {
        outcome = &mut call => panic!("the call returned before its workers ended: {outcome:?}"),
        workers = started_workers(&world, &["first", "second"]) => workers,
    };
    let mut tasks = Vec::new();
    for (_, agent) in &workers {
        tasks.push(running_turn_of(&world, agent).await);
    }
    std::fs::write(faults.join("worker-receipt-fail"), &tasks[1]).unwrap();
    let runtime = &world.router.runtime_state;
    if stop {
        runtime.stop_with_worker_calls_for_test();
    }
    let drive = async {
        for (name, agent) in &workers {
            runtime
                .end_agent_turn_for_test(&world.room, agent, &format!("answer of {name}"))
                .await
                .unwrap();
        }
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(call, drive)
    })
    .await
    .expect("the call ends once both workers ended");
    assert!(
        result.is_err(),
        "an aggregate whose receipt failed is not returned: {result:?}"
    );
    (world, caller, tasks, faults)
}

/// How many `child_finished` events `caller` got for each of `tasks`.
fn told_of(
    store: &crate::durable_state::DurableKernelStateStore,
    room: &str,
    caller: &str,
    tasks: &[String],
) -> Vec<usize> {
    let inbox = store.agent_inbox(room, caller, 0).unwrap();
    tasks
        .iter()
        .map(|task| {
            inbox
                .iter()
                .filter(|event| {
                    event.kind == "child_finished" && event.payload["child_task_id"] == **task
                })
                .count()
        })
        .collect()
}

#[test]
fn a_failed_receipt_of_one_worker_leaves_no_answer_of_the_call_lost() {
    run_large_stack_async_test("agents-run-receipt-fails", receipt_failure_loses_no_end);
}

/// Row 816 review: the second worker's receipt fails after the first worker's answer was taken.
/// The call returns no aggregate, so the caller is told of both answers once, in its inbox.
async fn receipt_failure_loses_no_end() {
    let (world, caller, tasks, _faults) =
        aggregate_receipt_failing_at_the_second_worker("agents-run-receipt-fails", false).await;
    let store = world.app.lock().await.durable_state_store();
    let told = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let told = told_of(&store, &world.room, &caller, &tasks);
            if told.iter().all(|count| *count > 0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        told.is_ok(),
        "the caller is told of every answer its failed aggregate carried: {:?}",
        told_of(&store, &world.room, &caller, &tasks)
    );
    world
        .router
        .runtime_state
        .sweep_agent_lifecycle_for_test()
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        world.router.runtime_state.task_work_settled(),
    )
    .await
    .expect("the task work settles");
    assert_eq!(told_of(&store, &world.room, &caller, &tasks), vec![1, 1]);
}

#[test]
fn a_kernel_stop_at_the_aggregate_receipt_tells_every_answer_once_after_restart() {
    run_large_stack_async_test(
        "agents-run-stop-at-receipt",
        stop_at_receipt_tells_every_end,
    );
}

/// Row 816 review: the kernel stops where the call records that it returned its aggregate, after
/// the first worker's receipt would have committed. The restarted kernel tells the caller of
/// each worker's answer once.
async fn stop_at_receipt_tells_every_end() {
    let (world, caller, tasks, _faults) =
        aggregate_receipt_failing_at_the_second_worker("agents-run-stop-at-receipt", true).await;
    let config = world.app.lock().await.config().clone();
    let World {
        room,
        app,
        router,
        _env,
        ..
    } = world;
    drop(router);
    drop(app);
    let app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let runtime = &router.runtime_state;
    runtime.recover_durable_runtime_after_restart().await;
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        runtime.task_work_settled(),
    )
    .await
    .expect("the task work settles");

    let store = app.lock().await.durable_state_store();
    assert_eq!(
        told_of(&store, &room, &caller, &tasks),
        vec![1, 1],
        "the caller is told once of each answer its call never returned"
    );
}

fn run_large_stack_paused_async_test<Fut>(name: &str, test: fn() -> Fut)
where
    Fut: std::future::Future<Output = ()> + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime should build")
                .block_on(test());
        })
        .expect("test thread should spawn")
        .join()
        .expect("test thread should not panic");
}

#[test]
fn agents_run_returns_registration_id_before_claude_headless_mcp_background_cutoff() {
    run_large_stack_paused_async_test(
        "agents-run-claude-headless-cutoff",
        returns_registration_id_before_120s_cutoff,
    );
}

/// Row 1329: in `claude-headless` mode the Claude CLI moves an MCP tool call running past 120 s
/// into a background task, so the agent never receives a `registration_id` to yield on. The
/// default `chariox.agents.run` wait must hand over still-running workers before 120 s while
/// still returning fast workers' answers in place.
async fn returns_registration_id_before_120s_cutoff() {
    let world = world("agents-run-claude-headless-cutoff").await;
    let caller = world.ids["a"].clone();
    let prompt = running_turn_of(&world, &caller).await;

    tokio::time::pause();
    let call = world.router.dispatch_authenticated_runtime_tool_call(
        &world.tokens["a"],
        AGENTS_RUN,
        serde_json::json!({
            "workers": [
                {"name": "fast", "brief": "answer now"},
                {"name": "slow", "brief": "take your time"},
            ],
            "origin_prompt_id": prompt,
        }),
    );
    let drive = async {
        let workers = started_workers(&world, &["fast", "slow"]).await;
        world
            .router
            .runtime_state
            .end_agent_turn_for_test(&world.room, &workers[0].1, "fast answer")
            .await
            .unwrap();
    };
    // Claude CLI backgrounds an MCP call after 120 s; leave headroom below that wall.
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(110), async {
        tokio::join!(call, drive)
    })
    .await
    .expect(
        "chariox.agents.run must return running workers' registration_id before Claude CLI's 120 s backgrounding cutoff",
    );
    let result = result.unwrap();
    let workers = result.payload["workers"].as_array().unwrap();
    assert_eq!(workers[0]["status"], "done", "{:?}", result.payload);
    assert_eq!(workers[0]["answer"], "fast answer");
    assert_eq!(workers[1]["status"], "running", "{:?}", result.payload);
    let registration = workers[1]["registration_id"]
        .as_str()
        .expect("running worker must return a registration_id to yield on");
    assert!(
        result.payload["next_action"]
            .as_str()
            .is_some_and(|text| text.contains(registration)),
        "{:?}",
        result.payload
    );

    let spec = crate::transport::runtime_tools::agent_run_tool_specs()
        .into_iter()
        .find(|spec| spec.name == AGENTS_RUN)
        .expect("chariox.agents.run spec");
    assert!(
        crate::transport::runtime_tools::AGENTS_RUN_MAX_WAIT <= std::time::Duration::from_secs(100),
        "wait budget must stay well under Claude CLI's 120 s cutoff"
    );
    assert!(
        spec.description.contains(&format!(
            "After {} seconds",
            crate::transport::runtime_tools::AGENTS_RUN_MAX_WAIT.as_secs()
        )),
        "tool description must match AGENTS_RUN_MAX_WAIT: {}",
        spec.description
    );

    let slow = workers[1]["agent"].as_str().unwrap().to_string();
    world
        .router
        .runtime_state
        .end_agent_turn_for_test(&world.room, &slow, "slow answer")
        .await
        .unwrap();
    let app = world.app.lock().await;
    let inbox = app
        .durable_state_store()
        .agent_inbox(&world.room, &caller, 0)
        .unwrap();
    let finished = inbox
        .iter()
        .filter(|event| event.kind == "child_finished")
        .collect::<Vec<_>>();
    assert_eq!(finished.len(), 1, "{inbox:?}");
    assert!(
        format!("{:?}", finished[0]).contains("slow answer"),
        "{finished:?}"
    );
}
