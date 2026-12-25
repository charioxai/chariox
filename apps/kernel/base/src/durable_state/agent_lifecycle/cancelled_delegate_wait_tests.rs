//! Row 1256: the Room view's search for sub-agent waits the owner ended. It finds them in every
//! task that has obligations, and its cost does not grow with the finished turns that have none.
use super::*;
use tests::Fixture;

const ROOM: &str = "room";

fn obligation(id: &str, kind: &str, status: &str) -> AgentObligation {
    AgentObligation {
        id: id.into(),
        kind: kind.into(),
        resource_id: Some(format!("child-of-{id}")),
        completion_task_id: None,
        status: status.into(),
        dispatch_state: status.into(),
    }
}

/// Adds a copy of `like` as its own task, with these obligations and this reason.
fn add(
    f: &Fixture,
    like: &AgentTaskExecution,
    room: &str,
    id: &str,
    change: (&str, Vec<AgentObligation>),
) {
    let mut task = like.clone();
    task.task_id = id.into();
    task.prompt_id = id.into();
    task.room_id = room.into();
    task.state = ExecutionState::Done;
    if id.starts_with("waiting") {
        task.state = ExecutionState::Waiting;
        // A waiting task without a wait is refused as corrupt.
        task.wait = Some(AgentWait {
            registration_ids: vec!["registration".into()],
            deadline_ms: Some(2),
            started_at_ms: 1,
            inbox_cursor: 0,
            last_checked_at_ms: 1,
        });
    }
    (task.reason, task.obligations) = (change.0.into(), change.1);
    insert(f, &task, &serde_json::to_string(&task).unwrap());
}

fn insert(f: &Fixture, task: &AgentTaskExecution, payload: &str) {
    rusqlite::Connection::open(f.root.join("state.sqlite"))
        .unwrap()
        .execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) \
             VALUES(?1,?2,?3,?4,?5,1)",
            params![task.task_id, task.room_id, task.agent_id, task.prompt_id, payload],
        )
        .unwrap();
}

/// The ended waits these tasks hold, as the Room view reads them.
fn ended_waits(tasks: Vec<AgentTaskExecution>) -> Vec<String> {
    tasks
        .into_iter()
        .flat_map(|task| task.obligations)
        .filter(|o| o.kind == "delegate" && o.status == "cancelled")
        .map(|o| o.id)
        .collect()
}

fn found(f: &Fixture) -> Vec<String> {
    ended_waits(
        f.store
            .agent_tasks_with_cancelled_or_left_delegates(ROOM)
            .unwrap(),
    )
}

#[test]
fn ended_sub_agent_waits_are_found_in_every_task_that_has_one() {
    let f = Fixture::new();
    f.begin("p");
    let like = f.task();
    let ended = |id: &str| obligation(id, "delegate", "cancelled");
    add(&f, &like, ROOM, "waiting-1", ("", vec![ended("a")]));
    add(
        &f,
        &like,
        ROOM,
        "done-1",
        ("", vec![obligation("b", "delegate", "open"), ended("c")]),
    );
    add(
        &f,
        &like,
        ROOM,
        "done-2",
        ("", vec![obligation("d", "delegate", "done")]),
    );
    add(
        &f,
        &like,
        ROOM,
        "done-3",
        ("", vec![obligation("e", "message", "cancelled")]),
    );
    add(
        &f,
        &like,
        ROOM,
        "done-4",
        ("\"delegate\" was \"cancelled\"", vec![]),
    );
    add(&f, &like, "other-room", "done-5", ("", vec![ended("f")]));
    let mut unreadable = like.clone();
    (unreadable.task_id, unreadable.prompt_id) = ("unreadable".into(), "unreadable".into());
    insert(&f, &unreadable, "{\"delegate\" \"cancelled\"");

    assert_eq!(found(&f), ["a", "c"]);
    // The same as reading every task of the Room.
    assert_eq!(
        found(&f),
        ended_waits(f.store.agent_tasks(Some(ROOM), None).unwrap())
    );
}

#[test]
fn the_search_for_ended_waits_does_not_read_turns_without_obligations() {
    let f = Fixture::new();
    f.begin("p");
    let like = f.task();
    let ended = vec![obligation("a", "delegate", "cancelled")];
    add(&f, &like, ROOM, "done-1", ("", ended));
    assert_eq!(found(&f), ["a"]);
    let young = DurableKernelStateStore::last_task_query_steps_for_test();
    for turn in 0..500 {
        add(
            &f,
            &like,
            ROOM,
            &format!("turn-{turn}"),
            ("finished", vec![]),
        );
    }
    assert_eq!(found(&f), ["a"]);
    let aged = DurableKernelStateStore::last_task_query_steps_for_test();
    assert!(young > 0);
    assert!(
        aged <= young + 64,
        "took {young} SQLite steps in a young Room and {aged} after 500 finished turns"
    );
}
