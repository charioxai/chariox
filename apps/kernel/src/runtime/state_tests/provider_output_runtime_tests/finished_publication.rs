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
