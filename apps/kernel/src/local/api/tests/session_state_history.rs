//! MP-08 / MP-09 / MP-10 / MP-11 KR-06: a state read of a Room, and a turn of its agent, cost the
//! same after thousands of finished turns, in it and in other Rooms, as after a few.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState};
use crate::durable_state::DurableKernelStateStore;

/// Matches `VISIBLE_FINISHED_TASKS` so the young baseline already exercises the full visible window.
const BASELINE_FINISHED_TURNS: usize = 32;
/// Bounded O(log N) B-tree depth headroom across a 750x growth in `agent_tasks` rows.
const MAX_STEP_GROWTH: u64 = 256;
/// Two hours of finished turns added to the measured agent.
const ADDED_TURNS: usize = 2_400;

struct Room {
    session: String,
    agent: String,
    attachment: String,
}

#[derive(Clone, Copy, Debug)]
struct WorkSample {
    vm_steps: u64,
    largest_query: u64,
    decoded_tasks: u64,
    visible_tasks: usize,
}

fn kr06_harness() -> LocalRouterTestHarness {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    LocalRouterTestHarness::with_config(config)
}

fn state_read_work(harness: &LocalRouterTestHarness, room: &Room) -> WorkSample {
    let _ = DurableKernelStateStore::take_agent_task_work_for_test();
    let response = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: room.session.clone(),
            },
        ))
        .unwrap();
    let (vm_steps, largest_query, decoded_tasks) =
        DurableKernelStateStore::take_agent_task_work_for_test();
    let visible_tasks = match response {
        LocalDaemonResponse::SessionState { session, .. } => session.agent_tasks().len(),
        other => panic!("unexpected response: {other:?}"),
    };
    WorkSample {
        vm_steps,
        largest_query,
        decoded_tasks,
        visible_tasks,
    }
}

/// One turn as the KR-06 load drives it: the client submits a prompt and then completes it.
fn turn(harness: &LocalRouterTestHarness, room: &Room) -> (WorkSample, AgentTaskExecution) {
    let _ = DurableKernelStateStore::take_agent_task_work_for_test();
    let prompt = match harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: room.session.clone(),
            attachment_id: room.attachment.clone(),
            target_agent_id: Some(room.agent.clone()),
            prompt: "one turn".into(),
            attachments: vec![],
        }))
        .unwrap()
    {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { prompt },
            ..
        } => prompt,
        other => panic!("unexpected response: {other:?}"),
    };
    harness
        .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
            session_id: room.session.clone(),
        }))
        .unwrap();
    let (vm_steps, largest_query, decoded_tasks) =
        DurableKernelStateStore::take_agent_task_work_for_test();
    let task = harness
        .with_app(|app| {
            app.durable_state_store()
                .agent_turn_task(&room.session, &room.agent, prompt.id())
        })
        .unwrap()
        .expect("the finished turn keeps its task");
    assert_eq!(task.state, ExecutionState::Done);
    (
        WorkSample {
            vm_steps,
            largest_query,
            decoded_tasks,
            visible_tasks: 0,
        },
        task,
    )
}

fn room(harness: &LocalRouterTestHarness, label: &str) -> Room {
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness
                .fixture_session_request(label)
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        other => panic!("unexpected response: {other:?}"),
    };
    harness.launch_workflow_test_provider(session.id(), agent.id());
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().into(),
                client_id: label.into(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        other => panic!("unexpected response: {other:?}"),
    };
    Room {
        session: session.id().into(),
        agent: agent.id().into(),
        attachment: attachment.id().into(),
    }
}

/// Adds `count` finished turns like `task` to its agent, as a long-lived Room accumulates them:
/// each one's terminal outcome is recorded, as it is once a real turn has finished.
fn add_finished_turns(
    harness: &LocalRouterTestHarness,
    task: &AgentTaskExecution,
    prefix: &str,
    count: usize,
) {
    let path = harness.with_app(|app| app.durable_state_store().path().to_path_buf());
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    for turn in 0..count {
        let mut finished = task.clone();
        finished.task_id = format!("{}-{prefix}-{turn}", task.task_id);
        finished.prompt_id = format!("{}-{prefix}-{turn}", task.prompt_id);
        tx.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) \
             VALUES(?1,?2,?3,?4,?5,1)",
            rusqlite::params![
                finished.task_id,
                finished.room_id,
                finished.agent_id,
                finished.prompt_id,
                serde_json::to_string(&finished).unwrap()
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
}

fn assert_flat_work(what: &str, young: WorkSample, aged: WorkSample) {
    eprintln!("KR-06 {what} work: young {young:?}, after 24000 finished turns {aged:?}");
    assert!(young.vm_steps > 0, "{what} recorded no SQLite VM work");
    assert_eq!(
        aged.visible_tasks, young.visible_tasks,
        "{what} returned {} visible tasks young vs {} after 24000 finished turns",
        young.visible_tasks, aged.visible_tasks
    );
    assert!(
        aged.largest_query <= young.largest_query + MAX_STEP_GROWTH,
        "{what}: its largest query took {} SQLite VM steps in a young Room and {} after 24000 finished turns",
        young.largest_query,
        aged.largest_query
    );
    // How many reads of the visible window fall inside a sample varies: the kernel also reads the
    // Room in the background. A few more of those are far below one look at each added turn.
    let added = ADDED_TURNS as u64;
    assert!(
        aged.decoded_tasks < young.decoded_tasks + added / 4,
        "{what} decoded {} tasks young vs {} after 24000 finished turns",
        young.decoded_tasks,
        aged.decoded_tasks
    );
    assert!(
        aged.vm_steps < young.vm_steps + added * 4,
        "{what} took {} SQLite VM steps in a young Room and {} after 24000 finished turns",
        young.vm_steps,
        aged.vm_steps
    );
}

#[test]
fn kr06_session_state_read_does_not_grow_with_finished_turns() {
    let harness = kr06_harness();
    let probed = room(&harness, "kr06-probed-room");
    let other = room(&harness, "kr06-other-room");
    let (_, probed_task) = turn(&harness, &probed);
    let (_, other_task) = turn(&harness, &other);
    // Fill the visible finished-task window before measuring the young baseline so both
    // measurements return the same 32-task window and differ only in buried history size.
    add_finished_turns(&harness, &probed_task, "baseline", BASELINE_FINISHED_TURNS);
    let young = state_read_work(&harness, &probed);
    assert_eq!(young.visible_tasks, BASELINE_FINISHED_TURNS);

    // Two hours of the KR-06 load: a turn every three seconds in the probed Room, nine more busy Rooms.
    add_finished_turns(&harness, &probed_task, "history", ADDED_TURNS);
    add_finished_turns(&harness, &other_task, "history", 21_600);
    let aged = state_read_work(&harness, &probed);
    assert_flat_work("GetSessionState", young, aged);
}

#[test]
fn kr06_turn_does_not_grow_with_finished_turns() {
    let harness = kr06_harness();
    let busy = room(&harness, "kr06-busy-room");
    let other = room(&harness, "kr06-quiet-room");
    let (_, busy_task) = turn(&harness, &busy);
    let (_, other_task) = turn(&harness, &other);
    add_finished_turns(&harness, &busy_task, "baseline", BASELINE_FINISHED_TURNS);
    let (young, _) = turn(&harness, &busy);

    // Each turn holds the reader every state read waits for; it must not read the agent's history.
    add_finished_turns(&harness, &busy_task, "history", ADDED_TURNS);
    add_finished_turns(&harness, &other_task, "history", 21_600);
    let (aged, _) = turn(&harness, &busy);
    assert_flat_work("SubmitPrompt and CompletePrompt", young, aged);
}
