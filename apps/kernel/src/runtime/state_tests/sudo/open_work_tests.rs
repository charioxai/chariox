//! An agent may always end its turn, also with a watched process still running: the task ends
//! Done with no correction and no "Agent needs your action" card, the process stays supervised and
//! its end wakes the agent.
use super::tests::{fixture_with_run_profile, running, Fixture};
use super::watched_process_grant_tests::begin_task;
use super::KernelSudoTurn;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
use crate::local::{CancelActivePromptRequest, LocalDaemonRequest, LocalDaemonResponse};
use crate::provider::AgentPermissionLevel;
use std::time::Duration;

#[tokio::test]
async fn a_turn_that_ends_with_a_running_process_is_done_and_the_processs_end_wakes_the_agent() {
    let f = fixture_with_run_profile(None, true, "claude", "claude");
    let turn = running(&f);
    let task = begin_task(&f, &turn, false, AgentPermissionLevel::Yolo).await;
    let started = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox.events.process",
            serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id,
                "label":"build", "argv":["/bin/sh","-c","sleep 2"]}),
        )
        .await
        .expect("the watched process starts");
    let wake_id = started.payload["wake_id"].as_str().unwrap().to_owned();

    let (settled, correction) = end_turn_with_an_answer(&f, &turn).await;

    assert!(!correction, "ending the turn is never corrected");
    assert_eq!(settled.state, ExecutionState::Done);
    let cards: Vec<_> = f
        .state
        .owned
        .session_snapshot(&turn.session_id)
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect();
    assert!(
        cards.iter().all(|id| !id.starts_with("work-blocked-")),
        "no Agent needs your action card: {cards:?}"
    );
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store.agent_wake(&wake_id).unwrap().unwrap().state,
        "running"
    );

    // The process ends: the agent is woken in a new turn.
    let woken = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let session = f
                .state
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            let prompts = session
                .active_prompt_for_agent(&turn.agent_id)
                .into_iter()
                .chain(
                    session
                        .queued_prompts_for_agent(&turn.agent_id)
                        .into_iter()
                        .flatten(),
                )
                .map(|p| p.id().to_owned())
                .collect::<Vec<_>>();
            if let Some(id) = prompts
                .into_iter()
                .find(|id| id.starts_with("agent-event-"))
            {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(woken.is_ok(), "the process end must wake the agent");
    f.state.owned.agent_wakes.processes.shutdown();
}

/// Stop reaches work a Done task retains: the process is killed and the obligation is cancelled,
/// while the task stays the Done turn it was.
#[tokio::test]
async fn stop_after_a_turn_ended_with_a_running_process_kills_the_process() {
    let f = fixture_with_run_profile(None, true, "claude", "claude");
    let turn = running(&f);
    let task = begin_task(&f, &turn, false, AgentPermissionLevel::Yolo).await;
    let started = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox.events.process",
            serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id,
                "label":"long", "argv":["/bin/sh","-c","sleep 600"]}),
        )
        .await
        .expect("the watched process starts");
    let wake_id = started.payload["wake_id"].as_str().unwrap().to_owned();
    let (settled, _) = end_turn_with_an_answer(&f, &turn).await;
    assert_eq!(settled.state, ExecutionState::Done);
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store.agent_wake(&wake_id).unwrap().unwrap().state,
        "running"
    );

    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: None,
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-done-with-process",
        None,
        None,
        &request,
    );
    let response = f.router.dispatch(command, request).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task: stopped, .. } = response else {
        panic!("expected the stopped task")
    };
    assert_eq!(stopped.task_id, settled.task_id);
    assert_eq!(
        stopped.state,
        ExecutionState::Done,
        "the finished turn stays done"
    );

    let ended = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let wake = store.agent_wake(&wake_id).unwrap().unwrap();
            if !matches!(wake.state.as_str(), "running" | "cancelling" | "starting") {
                break wake.state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "Stop must kill the process the done task retained"
    );
    let after = store.agent_task(&settled.task_id).unwrap().unwrap();
    assert_eq!(after.state, ExecutionState::Done);
    assert!(
        after.obligations.iter().all(|o| o.status != "open"),
        "no open obligation remains: {:?}",
        after.obligations
    );
    f.state.owned.agent_wakes.processes.shutdown();
}

/// Stop reaches work a Done delegate retains: the parent and its child both ended their turns,
/// and the child still has a process running.
#[tokio::test]
async fn stop_after_the_turns_ended_kills_the_process_a_done_delegate_retains() {
    stop_reaches_the_work_a_done_delegate_retains(false).await;
}

/// Row 777: the same while the child works on a later task, which that Stop does not touch.
#[tokio::test]
async fn stop_after_the_turns_ended_names_a_child_that_works_again() {
    stop_reaches_the_work_a_done_delegate_retains(true).await;
}

async fn stop_reaches_the_work_a_done_delegate_retains(child_works_again: bool) {
    let f = fixture_with_run_profile(None, true, "claude", "claude");
    let session_id = f.request.session_id.clone();
    let parent = f.request.target_agent_id.clone().unwrap();
    let owner = f
        .state
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let (child, parent_prompt) = {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &session_id, &parent);
        let prompt = app
            .sessions()
            .get_session(&session_id)
            .unwrap()
            .active_prompt_for_agent(&parent)
            .unwrap()
            .id()
            .to_owned();
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                    .with_parent_agent_id(&parent),
            )
            .unwrap();
        (child, prompt)
    };
    let store = &f.state.owned.durable_state_store;
    let parent_task = store
        .agent_tasks(Some(&session_id), Some(&parent))
        .unwrap()
        .into_iter()
        .find(|t| t.prompt_id == parent_prompt)
        .expect("spawning registered the delegate on the parent's turn");
    let Outcome::Task(child_task) = store
        .agent_lifecycle(Operation::Begin {
            owner,
            room: session_id.clone(),
            agent: child.id().into(),
            prompt: "child-turn".into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("child task missing")
    };
    store
        .agent_lifecycle(Operation::BindDelegate {
            parent_task: parent_task.task_id.clone(),
            child_task: child_task.task_id.clone(),
        })
        .unwrap();
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &child_task,
        "process",
        "child sleep".into(),
        crate::session::unix_epoch_ms(),
    );
    wake.command = vec!["/bin/sh".into(), "-c".into(), "sleep 600".into()];
    let wake_id = wake.id.clone();
    let cwd = crate::runtime::state::agent_process_watch::workspace_cwd(&f.run, None).unwrap();
    let argv = wake.command.clone();
    f.state
        .start_agent_process(
            wake,
            argv,
            cwd,
            &child_task.task_id,
            &child_task.prompt_id,
            &f.run,
        )
        .await
        .expect("the child's watched process starts");
    let Outcome::Settled {
        task: child_done, ..
    } = store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: child.id().into(),
            prompt: "child-turn".into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("child settle missing")
    };
    assert_eq!(child_done.state, ExecutionState::Done);
    f.state
        .owned
        .complete_local_prompt_without_advance(&session_id, &parent, Some(f.run.id()))
        .unwrap();
    let Outcome::Settled {
        task: parent_done, ..
    } = store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: parent.clone(),
            prompt: parent_prompt.clone(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("parent settle missing")
    };
    assert_eq!(parent_done.state, ExecutionState::Done);
    assert_eq!(
        store.agent_wake(&wake_id).unwrap().unwrap().state,
        "running"
    );
    // Row 777: the parent hears of the child's finish while the process runs, and Stop still
    // reaches the process.
    let source = crate::session::PromptQueueItem::new(
        "child-turn",
        "kernel-supervisor",
        child.id(),
        "",
        crate::session::PromptStatus::Completed,
    );
    f.state
        .finish_agent_task_settlement(Some((child_done.clone(), false)), &source)
        .await
        .unwrap();
    let told: Vec<_> = store
        .agent_inbox(&session_id, &parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_finished")
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].payload["background_work_still_running"],
        serde_json::json!(["child sleep"])
    );

    // A lifecycle sweep before Stop must not take the Done child for finished work.
    f.state.sweep_agent_lifecycle().await.unwrap();
    let parent_after_sweep = store.agent_task(&parent_done.task_id).unwrap().unwrap();
    assert!(
        parent_after_sweep
            .obligations
            .iter()
            .any(|o| o.kind == "delegate" && o.status == "open"),
        "the parent's delegate stays open while the child's process runs: {:?}",
        parent_after_sweep.obligations
    );

    let later = child_works_again.then(|| {
        let Outcome::Task(later) = store
            .agent_lifecycle(Operation::Begin {
                owner: child.owner_user_id().into(),
                room: session_id.clone(),
                agent: child.id().into(),
                prompt: "child-later-turn".into(),
                run: Some(f.run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("later task missing")
        };
        later
    });
    let agents = f
        .state
        .owned
        .agent_store
        .get_session_sub_agents(&session_id);
    let listed = crate::runtime::projection::stop_ends(
        &parent,
        &crate::runtime::projection::YieldedSources::of_room(store, &session_id, &agents),
        &crate::runtime::projection::SourceLabels::default(),
        |_| true,
    );
    assert_eq!(
        listed.len(),
        1,
        "Stop names the child that left work running: {listed:?}"
    );

    // The notice may have started the parent's next turn. The person's Stop shows what it ends and
    // sends that list back, as the screen does, whether or not a turn runs.
    let (mut expected_prompt_id, mut expected_stop_ends) = (None, Some(Vec::new()));
    let mut stopped = false;
    for _ in 0..10 {
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: f.request.session_id.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: None,
            expected_prompt_id: expected_prompt_id.take(),
            expected_stop_ends: expected_stop_ends.take(),
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-done-delegate",
            None,
            None,
            &request,
        );
        match f.router.dispatch(command, request).await.unwrap() {
            LocalDaemonResponse::StopScopeChanged {
                stop_ends,
                active_prompt_id,
                ..
            } => {
                assert!(
                    !stop_ends.is_empty(),
                    "Stop names the child that left work running"
                );
                (expected_prompt_id, expected_stop_ends) = (active_prompt_id, Some(stop_ends));
            }
            _ => {
                stopped = true;
                break;
            }
        }
    }
    assert!(stopped, "Stop goes through once its list is current");

    let ended = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let wake = store.agent_wake(&wake_id).unwrap().unwrap();
            if !matches!(wake.state.as_str(), "running" | "cancelling" | "starting") {
                break wake.state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "Stop must kill the process the done child retained"
    );
    let child_after = store.agent_task(&child_done.task_id).unwrap().unwrap();
    assert_eq!(child_after.state, ExecutionState::Done);
    if let Some(later) = later {
        let later = store.agent_task(&later.task_id).unwrap().unwrap();
        assert_eq!(later.state, ExecutionState::Working, "its new task goes on");
    }
    f.state.owned.agent_wakes.processes.shutdown();
}

/// The provider ends the turn with an answer without waiting on what it started.
async fn end_turn_with_an_answer(
    f: &Fixture,
    turn: &KernelSudoTurn,
) -> (
    crate::durable_state::agent_lifecycle::AgentTaskExecution,
    bool,
) {
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let prompt = f
        .state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &turn.agent_id)
        .unwrap();
    f.state
        .owned
        .complete_local_prompt_without_advance(&turn.session_id, &turn.agent_id, Some(f.run.id()))
        .unwrap();
    let Outcome::Settled {
        task: settled,
        correction,
    } = f
        .state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: turn.session_id.clone(),
            agent: turn.agent_id.clone(),
            prompt: turn.prompt_id.clone().unwrap(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("the turn did not settle")
    };
    f.state
        .finish_agent_task_settlement(Some((settled.clone(), correction)), &prompt)
        .await
        .unwrap();
    (settled, correction)
}

/// Row 816: the owner's Stop answers, and ends the turn within seconds, while the provider is
/// blocked inside a tool call that holds its run and never answers the interrupt. Stop again
/// answers too.
#[tokio::test]
async fn stop_ends_a_turn_whose_provider_is_blocked_in_a_tool_call() {
    let f = fixture_with_run_profile(None, true, "claude", "claude");
    let room = f.request.session_id.clone();
    let agent = f.request.target_agent_id.clone().unwrap();
    let turn = {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &room, &agent);
        app.sessions()
            .get_session(&room)
            .unwrap()
            .active_prompt_for_agent(&agent)
            .unwrap()
            .id()
            .to_owned()
    };
    f.state.owned.note_prompt_started(f.run.id());
    let tool = serde_json::json!({
        "id": "send-message", "tool": "chariox.send_agent_message", "status": "running"
    })
    .to_string();
    f.state
        .owned
        .note_prompt_tool_output(f.run.id(), Some("send-message"), tool.as_bytes());
    let _blocked_tool_call = f.state.provider_runtime_lanes.acquire(f.run.id()).await;
    for attempt in 1..=2 {
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: room.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: Some(agent.clone()),
            expected_prompt_id: None,
            expected_stop_ends: None,
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-blocked-tool-call",
            None,
            None,
            &request,
        );
        let response =
            tokio::time::timeout(Duration::from_secs(5), f.router.dispatch(command, request))
                .await
                .expect("Stop must answer while the provider is blocked in a tool call");
        assert!(
            matches!(response, Ok(LocalDaemonResponse::PromptCancelled { .. })),
            "Stop {attempt}: {response:?}"
        );
    }
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while f
            .state
            .owned
            .session_snapshot(&room)
            .unwrap()
            .active_prompt_for_agent(&agent)
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "Stop must end the turn although the provider never answers"
    );
    let task = f
        .state
        .owned
        .durable_state_store
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .into_iter()
        .find(|t| t.prompt_id == turn)
        .expect("the turn has its task");
    assert_eq!(task.state, ExecutionState::Cancelled);
}
