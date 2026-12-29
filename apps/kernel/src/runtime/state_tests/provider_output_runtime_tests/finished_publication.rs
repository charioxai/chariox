// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 816: the finished-task publisher. A parent that does not take its child's end holds only that
//! child's publication; the outcomes of other agents are recorded at once.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, Operation, Outcome};

/// Ends `agent`'s running turn in the ledger and clears its prompt, without the turn-end
/// publication: the task waits for the publisher.
fn end_turn_unpublished(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
    prompt: &str,
    run: &str,
) -> AgentTaskExecution {
    let task = end_ledger_turn(runtime, room, agent, prompt, run);
    runtime
        .owned
        .complete_local_prompt_without_advance(room, agent, Some(run))
        .unwrap();
    task
}

/// Begins and ends the turn `prompt` of `agent` in the ledger only.
fn end_ledger_turn(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
    prompt: &str,
    run: &str,
) -> AgentTaskExecution {
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.into(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(run.into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: room.into(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: run.into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("settled")
    };
    task
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parent_that_does_not_take_a_childs_end_holds_no_other_rooms_outcome() {
    let worktree_a = crate::test_support::TestWorktree::new("publish-stall-a");
    let worktree_b = crate::test_support::TestWorktree::new("publish-stall-b");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    // Room A: a running parent and its child, whose turn runs.
    let (room_a, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree_a.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room_a.id(), parent.id());
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room_a.id(), "dev-stub")
                .with_alias("child".to_owned())
                .with_parent_agent_id(parent.id())
                .with_spawn_key("spawn-publish-stall".to_owned()),
        )
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room_a.id(), child.id());
    // Room B: one agent with a running turn and no parent.
    let (room_b, solo) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree_b.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room_b.id(), solo.id());
    let turn = |app: &DaemonApp, room: &str, agent: &str| {
        let prompt = app
            .sessions()
            .get_session(room)
            .unwrap()
            .active_prompt_for_agent(agent)
            .unwrap()
            .id()
            .to_owned();
        let run = app
            .providers()
            .get_run_for_agent(room, agent)
            .unwrap()
            .id()
            .to_owned();
        (prompt, run)
    };
    let (parent_prompt, parent_run) = turn(&app, room_a.id(), parent.id());
    let (child_prompt, child_run) = turn(&app, room_a.id(), child.id());
    let (solo_prompt, solo_run) = turn(&app, room_b.id(), solo.id());
    // The parent's turn runs in a provider: telling it about its child steers that turn.
    spawn_inert_pty_for_run(&mut app, &parent_run);
    let app = Arc::new(Mutex::new(app));
    let _pty = InertPtyCleanup {
        app: app.clone(),
        provider_run_id: parent_run.clone(),
    };
    let runtime = owned_runtime_state(&app).await;
    let (room_a, room_b) = (room_a.id().to_owned(), room_b.id().to_owned());
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room_a.clone(),
            agent: parent.id().into(),
            prompt: parent_prompt,
            run: Some(parent_run.clone()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    // The child's turn ends first, so its publication is read before the other Room's.
    let child_task = end_turn_unpublished(&runtime, &room_a, child.id(), &child_prompt, &child_run);
    let solo_task = end_turn_unpublished(&runtime, &room_b, solo.id(), &solo_prompt, &solo_run);

    // The parent's provider does not answer: its lane stays taken.
    let lane = runtime.provider_runtime_lanes.acquire(&parent_run).await;
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let store = &runtime.owned.durable_state_store;
    // Within half the time a steer waits for a parent's lane: an outcome that waited behind
    // the parent's delivery would only come after that wait.
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !store.agent_task_terminal_recorded(&solo_task).unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    drop(lane);
    publisher.abort();
    runtime.task_work_settled().await;
    assert!(
        recorded.is_ok(),
        "another Room's outcome is recorded while one parent does not take its child's end"
    );
    assert!(store.agent_task_terminal_recorded(&child_task).unwrap());
}

/// Row 816 review: a publication turned away while every place of the work runs starts when a
/// place frees up, with no further ledger step to ask for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publication_turned_away_by_full_work_starts_when_a_place_frees() {
    let worktree = crate::test_support::TestWorktree::new("publish-full-work");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), agent.id());
    let prompt = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .unwrap()
        .id()
        .to_owned();
    let run = app
        .providers()
        .get_run_for_agent(room.id(), agent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Every place of the work runs something that waits.
    let (release, held) = tokio::sync::watch::channel(false);
    for place in 0..super::super::task_work_flight::WORK_AT_ONCE {
        let mut held = held.clone();
        runtime.spawn_child_task_work(format!("hold:{place}"), move |_| async move {
            let _ = held.wait_for(|released| *released).await;
            Ok(())
        });
    }
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let task = end_turn_unpublished(&runtime, room.id(), agent.id(), &prompt, &run);
    let store = &runtime.owned.durable_state_store;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !store.agent_task_terminal_recorded(&task).unwrap(),
        "no place was free for the publication"
    );
    // The places free up; nothing writes to the ledger.
    release.send(true).unwrap();
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !store.agent_task_terminal_recorded(&task).unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    runtime.task_work_settled().await;
    assert!(
        recorded.is_ok(),
        "the turned-away publication starts when a place frees up"
    );
}

/// Row 2554: when a task settles in the ledger while its agent still has an active prompt, the
/// publisher's ledger-commit pass skips it because the agent is not yet between turns. Clearing
/// that active prompt must wake the publisher even with no further ledger commit, both when child
/// work places are free and when they are full until a place frees up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_task_committed_during_an_active_turn_publishes_when_the_prompt_clears() {
    let worktree = crate::test_support::TestWorktree::new("publish-prompt-clear");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), agent.id());
    let prompt = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .unwrap()
        .id()
        .to_owned();
    let run = app
        .providers()
        .get_run_for_agent(room.id(), agent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Commit Done in the ledger BEFORE the prompt clears, then let the publisher drain that
    // commit while the prompt is still active.
    let task = end_ledger_turn(&runtime, room.id(), agent.id(), &prompt, &run);
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let store = &runtime.owned.durable_state_store;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !store.agent_task_terminal_recorded(&task).unwrap(),
        "the task waits while the agent's prompt is still active"
    );
    // Clearing the prompt with no further ledger commit wakes the publisher.
    runtime
        .owned
        .complete_local_prompt_without_advance(room.id(), agent.id(), Some(&run))
        .unwrap();
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !store.agent_task_terminal_recorded(&task).unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    runtime.task_work_settled().await;
    assert!(
        recorded.is_ok(),
        "clearing the active prompt wakes the publisher to record the finished task"
    );
}

/// Row 2554: deterministic form of the full-work race. When the publisher consumes the ledger
/// commit before the active prompt clears, clearing the prompt must wake it so the task joins
/// `children_waiting` behind the full child pool and publishes once a place frees up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_task_cleared_behind_full_work_starts_when_a_place_frees() {
    let worktree = crate::test_support::TestWorktree::new("publish-full-after-clear");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), agent.id());
    let prompt = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .unwrap()
        .id()
        .to_owned();
    let run = app
        .providers()
        .get_run_for_agent(room.id(), agent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let (release, held) = tokio::sync::watch::channel(false);
    for place in 0..super::super::task_work_flight::WORK_AT_ONCE {
        let mut held = held.clone();
        runtime.spawn_child_task_work(format!("hold:{place}"), move |_| async move {
            let _ = held.wait_for(|released| *released).await;
            Ok(())
        });
    }
    let task = end_ledger_turn(&runtime, room.id(), agent.id(), &prompt, &run);
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let store = &runtime.owned.durable_state_store;
    // Let the publisher observe Done while the prompt is still active and go back to sleep.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    runtime
        .owned
        .complete_local_prompt_without_advance(room.id(), agent.id(), Some(&run))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !store.agent_task_terminal_recorded(&task).unwrap(),
        "no place was free for the publication"
    );
    release.send(true).unwrap();
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !store.agent_task_terminal_recorded(&task).unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    runtime.task_work_settled().await;
    assert!(
        recorded.is_ok(),
        "the turned-away publication starts when a place frees up even if the prompt cleared after the ledger commit"
    );
}

/// Row 816 review: publications turned away while every place runs, then published by their
/// agent's turn end, hold no place back from a task still due once the places free up, with no
/// further ledger step after the last place frees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publications_a_turn_end_made_hold_no_place_from_a_task_still_due() {
    use super::super::task_work_flight::WORK_AT_ONCE;
    let worktree = crate::test_support::TestWorktree::new("publish-obsolete-turns");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), agent.id());
    let prompt = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .unwrap()
        .id()
        .to_owned();
    let run = app
        .providers()
        .get_run_for_agent(room.id(), agent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let (release, held) = tokio::sync::watch::channel(false);
    for place in 0..WORK_AT_ONCE {
        let mut held = held.clone();
        runtime.spawn_child_task_work(format!("hold:{place}"), move |_| async move {
            let _ = held.wait_for(|released| *released).await;
            Ok(())
        });
    }
    // One more finished task than there are places, the newest last.
    let mut tasks = vec![end_turn_unpublished(
        &runtime,
        room.id(),
        agent.id(),
        &prompt,
        &run,
    )];
    for turn in 1..=WORK_AT_ONCE {
        tasks.push(end_ledger_turn(
            &runtime,
            room.id(),
            agent.id(),
            &format!("finished-turn-{turn}"),
            &run,
        ));
    }
    let store = &runtime.owned.durable_state_store;
    // Every publication is turned away and takes its turn.
    runtime.publish_due_finished_tasks();
    let still_due = tasks.pop().unwrap();
    let session = runtime.owned.session_store.get_session(room.id()).unwrap();
    for task in &tasks {
        // The turn end publishes them, not the publisher.
        assert!(runtime.publish_finished_task(task, &session).await.unwrap());
    }
    assert!(!store.agent_task_terminal_recorded(&still_due).unwrap());
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // The places free up; nothing writes to the ledger.
    release.send(true).unwrap();
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !store.agent_task_terminal_recorded(&still_due).unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    runtime.task_work_settled().await;
    assert!(
        recorded.is_ok(),
        "the task still due publishes once the places free up"
    );
}

/// Row 816 review: in the gap after a blocking worker's prompt clears, the publisher and the
/// turn's own settlement both reach its finished task. Whichever publishes first tells the
/// parent: the `chariox.agents.run` call takes the end once, and the parent's inbox gets no
/// `child_finished` for a result the call already returned.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocking_worker_result_the_publisher_and_its_turn_end_both_reach_is_delivered_once() {
    let worktree = crate::test_support::TestWorktree::new("publish-worker-once");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), parent.id());
    let worker = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                .with_alias("worker".to_owned())
                .with_parent_agent_id(parent.id())
                .with_spawn_key("spawn-publish-worker-once".to_owned()),
        )
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), worker.id());
    let prompt = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(worker.id())
        .unwrap()
        .id()
        .to_owned();
    let run = app
        .providers()
        .get_run_for_agent(room.id(), worker.id())
        .unwrap()
        .id()
        .to_owned();
    let parent_run = app
        .providers()
        .get_run_for_agent(room.id(), parent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // The parent waits in its blocking call for the worker's end.
    runtime
        .owned
        .complete_local_prompt_without_advance(room.id(), parent.id(), Some(&parent_run))
        .unwrap();
    let call = runtime.wait_for_worker(parent.id(), worker.id(), "worker");
    let task = end_turn_unpublished(&runtime, room.id(), worker.id(), &prompt, &run);

    // The publisher reaches the task first, then the turn's own settlement runs.
    let session = runtime.owned.session_store.get_session(room.id()).unwrap();
    assert!(runtime
        .publish_finished_task(&task, &session)
        .await
        .unwrap());
    let source = crate::session::PromptQueueItem::new(
        prompt,
        "kernel-supervisor",
        worker.id(),
        "",
        crate::session::PromptStatus::Completed,
    );
    runtime
        .finish_agent_task_settlement(Some((task.clone(), false)), &source)
        .await
        .unwrap();
    runtime.task_work_settled().await;

    let end = tokio::time::timeout(std::time::Duration::from_secs(5), call)
        .await
        .expect("the call takes the worker's end")
        .unwrap();
    assert_eq!(end.task.task_id, task.task_id);
    let inbox: Vec<_> = runtime
        .owned
        .durable_state_store
        .agent_inbox(room.id(), parent.id(), 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_finished")
        .collect();
    assert!(
        inbox.is_empty(),
        "the call returned the result; the parent's inbox gets no second end: {inbox:?}"
    );
}

/// Row 816 review: more blocking calls than places of the work each hold their worker's end
/// while they wait for a slow sibling. The publisher leaves those claims to their calls without
/// taking a place (a place it took and gave back would ask it for another read at once), and
/// every end is told once the calls let go of them.
#[tokio::test]
async fn ends_their_blocking_calls_hold_take_no_place_and_are_told_when_the_calls_end() {
    use super::super::task_work_flight::WORK_AT_ONCE;
    let worktree = crate::test_support::TestWorktree::new("publish-held-ends");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), parent.id());
    let mut workers = Vec::new();
    for n in 0..=WORK_AT_ONCE {
        let worker = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                    .with_alias(format!("worker-{n}"))
                    .with_parent_agent_id(parent.id())
                    .with_spawn_key(format!("spawn-held-end-{n}")),
            )
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, room.id(), worker.id());
        let prompt = app
            .sessions()
            .get_session(room.id())
            .unwrap()
            .active_prompt_for_agent(worker.id())
            .unwrap()
            .id()
            .to_owned();
        let run = app
            .providers()
            .get_run_for_agent(room.id(), worker.id())
            .unwrap()
            .id()
            .to_owned();
        workers.push((worker.id().to_owned(), prompt, run));
    }
    let parent_run = app
        .providers()
        .get_run_for_agent(room.id(), parent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.durable_state_store.clone();
    runtime
        .owned
        .complete_local_prompt_without_advance(room.id(), parent.id(), Some(&parent_run))
        .unwrap();
    let session = runtime.owned.session_store.get_session(room.id()).unwrap();
    let mut ends = Vec::new();
    for (worker, prompt, run) in &workers {
        let call = runtime.wait_for_worker(parent.id(), worker, worker);
        let task = end_turn_unpublished(&runtime, room.id(), worker, prompt, run);
        assert!(runtime
            .publish_finished_task(&task, &session)
            .await
            .unwrap());
        // The call took its worker's end and waits for a slow sibling.
        ends.push(
            tokio::time::timeout(std::time::Duration::from_secs(5), call)
                .await
                .expect("the call takes its worker's end")
                .unwrap(),
        );
    }
    let settled = std::time::Duration::from_secs(30);
    tokio::time::timeout(settled, runtime.task_work_settled())
        .await
        .expect("the task work settles");
    assert_eq!(
        store.agent_undelivered_publications().unwrap().len(),
        ends.len(),
        "every end is pending until its call returns it"
    );

    // One read of the publisher, before any work it started could run.
    runtime.publish_due_finished_tasks();
    assert!(
        runtime.task_work.is_idle(),
        "the publisher takes no place for an end its call holds"
    );

    // Half the calls return their aggregate; the others end without returning it.
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let announced = ends.split_off(ends.len() / 2);
    runtime
        .settle_returned_workers(room.id(), parent.id(), &ends)
        .unwrap();
    let returned = ends
        .iter()
        .map(|end| end.task.task_id.clone())
        .collect::<Vec<_>>();
    drop(ends);
    let announced_tasks = announced
        .iter()
        .map(|end| end.task.task_id.clone())
        .collect::<Vec<_>>();
    for end in announced {
        runtime.announce_undelivered_worker(end);
    }
    let told = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !store.agent_undelivered_publications().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    tokio::time::timeout(settled, runtime.task_work_settled())
        .await
        .expect("the task work settles");
    assert!(told.is_ok(), "every end is told once its call let go of it");
    let inbox = store.agent_inbox(room.id(), parent.id(), 0).unwrap();
    let told_of = |task: &str| {
        inbox
            .iter()
            .filter(|event| {
                event.kind == "child_finished" && event.payload["child_task_id"] == task
            })
            .count()
    };
    for task in &announced_tasks {
        assert_eq!(told_of(task), 1, "an end no call returned is told once");
    }
    for task in &returned {
        assert_eq!(
            told_of(task),
            0,
            "an end its call returned is not told again"
        );
    }
}

fn history_row(
    room: &str,
    agent: &str,
    kind: &str,
    key: Option<String>,
    run: Option<&str>,
    text: String,
) -> crate::history::SessionHistoryEntry {
    serde_json::from_value(
        serde_json::json!({"session_id":room,"agent_id":agent,"kind":kind,
        "merge_key":key,"provider_run_id":run,"text":text,"timestamp_ms":1,
        "source_attachment_id":(kind == "user_prompt").then_some("attachment")}),
    )
    .unwrap()
}

fn append_history(
    store: &crate::history::OperationalHistoryStore,
    rows: &[crate::history::SessionHistoryEntry],
) {
    for rows in rows.chunks(200) {
        let rows = rows
            .iter()
            .map(|row| {
                let context = crate::history::HistoryEventTurnContext {
                    session_id: Some(row.session_id.clone()),
                    agent_id: row.agent_id.clone(),
                    provider_run_id: row.provider_run_id.clone(),
                    ..Default::default()
                };
                (row, context)
            })
            .collect();
        store.append_transcripts(rows).unwrap();
    }
}

/// How many history rows the publisher reads for a finished turn behind `older` other turns.
async fn rows_a_publication_reads(older: usize) -> u64 {
    let worktree = crate::test_support::TestWorktree::new("publish-reads-one-turn");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let turn_rows = |turn: &str, run: &str| {
        ["user_prompt", "provider_tool", "provider_output"].map(|kind| {
            let (key, run) = match kind {
                "user_prompt" => (format!("prompt:{turn}"), None),
                kind => (format!("{kind}:{turn}"), Some(run)),
            };
            history_row(room.id(), agent.id(), kind, Some(key), run, turn.into())
        })
    };
    let older_turns = (0..older)
        .flat_map(|turn| turn_rows(&format!("older-{turn}"), "older-run"))
        .collect::<Vec<_>>();
    append_history(&app.operational_history_store(), &older_turns);
    // Submitting the turn writes its prompt row, behind the older turns.
    crate::test_support::admit_room_test_turn(&mut app, room.id(), agent.id());
    let run = app
        .providers()
        .get_run_for_agent(room.id(), agent.id())
        .unwrap()
        .id()
        .to_owned();
    let prompt = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(agent.id())
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let history = &runtime.owned.operational_history_store;
    append_history(history, &turn_rows(&prompt, &run)[1..]);
    let task = end_turn_unpublished(&runtime, room.id(), agent.id(), &prompt, &run);
    let before = history.rows_decoded();
    runtime.publish_due_finished_tasks();
    runtime.task_work_settled().await;
    let read = history.rows_decoded() - before;
    assert!(runtime
        .owned
        .durable_state_store
        .agent_task_terminal_recorded(&task)
        .unwrap());
    let answer = runtime.owned.public_agent_task_answer(&task).unwrap();
    assert!(answer.unwrap().to_string().contains(&prompt));
    read
}

/// Row 2649: the publisher reads the finished turn, not the agent's whole conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publication_reads_the_same_few_rows_behind_any_number_of_older_turns() {
    let few = rows_a_publication_reads(5).await;
    let many = rows_a_publication_reads(300).await;
    assert!(few > 0, "the publication reads its turn");
    assert_eq!(many, few, "older turns add no reads");
}

/// Row 2649: reading one turn gives the answer that reading everything gave, over random
/// conversations with every kind of row a turn can hold.
#[test]
fn one_turns_rows_give_the_answer_the_whole_history_gives() {
    use chariox_kernel_state::runtime::state::agent_task_projection as projection;
    const TURNS: usize = 1500;
    let worktree = crate::test_support::TestWorktree::new("turn-rows-answer");
    let store = crate::history::OperationalHistoryStore::open(
        worktree.path().join("turn-rows-answer.sqlite"),
    )
    .unwrap();
    let mut seed = 0x2649_u64;
    let mut pick = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let runs = ["run-1", "run-2", "leased:lease:run-1"];
    let row = |kind: &str, key: Option<String>, run: Option<&str>, text: String| {
        history_row("room", "agent", kind, key, run, text)
    };
    let imported = |mut entry: crate::history::SessionHistoryEntry| {
        entry.source = Some(crate::history::SessionHistoryEntrySource::ExternalProviderObserved);
        entry.external_provider = Some("codex".into());
        entry.external_provider_session_id = Some("native".into());
        entry.external_provider_turn_id = Some("item".into());
        entry
    };
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeMap::<&str, usize>::new();
    for turn in 0..TURNS {
        let run = runs[pick(3) as usize];
        let start = match pick(20) {
            0 => {
                *seen.entry("no boundary").or_default() += 1;
                None
            }
            1 | 2 => {
                *seen.entry("steered into the turn before").or_default() += 1;
                Some(crate::history::steering_prompt_merge_key(&format!(
                    "p{turn}"
                )))
            }
            _ => Some(format!("prompt:p{turn}")),
        };
        if let Some(key) = start {
            rows.push(row("user_prompt", Some(key), None, format!("ask {turn}")));
        }
        for part in 0..pick(9) {
            let key = |name: &str| Some(format!("{name}:{turn}:{}", part / 2));
            let text = format!("{turn}.{part} é界 ").repeat(1 + pick(40) as usize);
            let (name, entry) = match pick(16) {
                0..=3 => (
                    "piece",
                    row("provider_output", key("message"), Some(run), text),
                ),
                4 => (
                    "piece without id",
                    row("provider_output", None, Some(run), text),
                ),
                5 => (
                    "empty piece",
                    row(
                        "provider_output",
                        key("message"),
                        Some(run),
                        " \n".repeat(pick(3) as usize),
                    ),
                ),
                6 | 7 => ("tool", row("provider_tool", key("tool"), Some(run), text)),
                8 => ("notice", row("notice", None, None, text)),
                9 => (
                    "steering",
                    row(
                        "user_prompt",
                        Some(crate::history::steering_prompt_merge_key(&format!(
                            "s{turn}.{part}"
                        ))),
                        None,
                        text,
                    ),
                ),
                10 => {
                    let earlier = turn.saturating_sub(pick(4) as usize);
                    (
                        "resumed after a restart",
                        row(
                            "user_prompt",
                            Some(crate::history::resumed_prompt_merge_key(&format!(
                                "p{earlier}"
                            ))),
                            None,
                            text,
                        ),
                    )
                }
                11 => (
                    "recovery echo",
                    imported(row(
                        "user_prompt",
                        Some("external:codex:native:echo".into()),
                        None,
                        "<turn_aborted> continue".into(),
                    )),
                ),
                12 | 13 => {
                    // A replay names a message of a turn before, after or in this one, or none.
                    let other = (turn + pick(5) as usize).saturating_sub(2);
                    (
                        "import",
                        imported(row(
                            "provider_output",
                            Some(crate::history::external_provider_observed_merge_key(
                                "codex",
                                "native",
                                &format!("message:{other}:{}", pick(3)),
                            )),
                            Some(run),
                            text,
                        )),
                    )
                }
                14 => (
                    "import state",
                    imported(row(
                        "user_prompt",
                        Some(crate::history::external_provider_observed_state_merge_key(
                            "codex", "native", "updated", "x",
                        )),
                        None,
                        text,
                    )),
                ),
                _ => (
                    "another agent",
                    history_row(
                        "room",
                        "other-agent",
                        "user_prompt",
                        Some(format!("prompt:p{turn}")),
                        None,
                        text,
                    ),
                ),
            };
            *seen.entry(name).or_default() += 1;
            rows.push(entry);
        }
    }
    append_history(&store, &rows);
    assert!(
        seen.len() == 13 && seen.values().all(|count| *count > 30),
        "{seen:?}"
    );

    let whole = store
        .load_session_history_entries("room", Some("agent"))
        .unwrap();
    let (mut answered, mut empty, mut several) = (0, 0, 0);
    let mut most = 0;
    for turn in 0..TURNS {
        let prompt = format!("p{turn}");
        let before = store.rows_decoded();
        let scoped = store
            .load_prompt_turn_history_entries("room", "agent", &prompt)
            .unwrap();
        most = most.max(store.rows_decoded() - before);
        for run in [
            None,
            Some("run-1"),
            Some("run-2"),
            Some("leased:lease:run-1"),
        ] {
            let run = projection::task_answer_history_run(run);
            let expected = projection::final_answer(&whole, &prompt, run);
            assert!(
                projection::final_answer(&scoped, &prompt, run) == expected,
                "turn {turn} run {run:?}: the answer differs"
            );
            let pieces = projection::task_public_outputs(&whole, &prompt, run);
            assert!(
                projection::task_public_outputs(&scoped, &prompt, run) == pieces,
                "turn {turn} run {run:?}: the pieces differ"
            );
            if run.is_some() {
                answered += usize::from(!expected.last.is_empty());
                empty += usize::from(expected.last.is_empty());
                several += usize::from(pieces.len() > 1);
            }
        }
    }
    eprintln!("{TURNS} turns, {} rows: {answered} answers, {empty} empty, {several} in pieces, at most {most} rows for a turn; {seen:?}", rows.len());
    assert!(answered > 500 && empty > 500 && several > 300);
    assert!(most < 120, "a turn read {most} rows");

    for plan in store.prompt_turn_query_plans() {
        assert!(
            plan.contains("USING INDEX idx_history_events_") && !plan.contains("SCAN"),
            "{plan}"
        );
    }
}

#[test]
fn row2855_load_prompt_turn_history_keeps_managed_answer_after_mid_turn_external_echo() {
    use chariox_kernel_state::runtime::state::agent_task_projection as projection;
    let worktree = crate::test_support::TestWorktree::new("row2855-mid-turn-external-echo");
    let store = crate::history::OperationalHistoryStore::open(
        worktree
            .path()
            .join("row2855-mid-turn-external-echo.sqlite"),
    )
    .unwrap();
    let mut external_prompt = history_row(
        "room",
        "agent",
        "user_prompt",
        Some("external:antigravity:conv-1:step-2158".into()),
        None,
        "imported echo".into(),
    );
    external_prompt.source =
        Some(crate::history::SessionHistoryEntrySource::ExternalProviderObserved);
    external_prompt.external_provider = Some("antigravity".into());
    external_prompt.external_provider_session_id = Some("conv-1".into());
    external_prompt.external_provider_turn_id = Some("step-2158".into());
    let rows = vec![
        history_row(
            "room",
            "agent",
            "user_prompt",
            Some("prompt:825445".into()),
            None,
            "original task".into(),
        ),
        external_prompt,
        history_row(
            "room",
            "agent",
            "provider_output",
            Some("antigravity:run-1:msg-1".into()),
            Some("run-1"),
            "Full answer stored at 04:33:33Z.".into(),
        ),
        history_row(
            "room",
            "agent",
            "user_prompt",
            Some("prompt:825601".into()),
            None,
            "next managed task".into(),
        ),
    ];
    append_history(&store, &rows);

    let scoped = store
        .load_prompt_turn_history_entries("room", "agent", "825445")
        .unwrap();
    let whole = store
        .load_session_history_entries("room", Some("agent"))
        .unwrap();
    assert_eq!(
        projection::final_answer(&scoped, "825445", Some("run-1")),
        projection::final_answer(&whole, "825445", Some("run-1"))
    );
    assert_eq!(
        projection::final_answer(&scoped, "825445", Some("run-1")).last,
        "Full answer stored at 04:33:33Z."
    );
}
