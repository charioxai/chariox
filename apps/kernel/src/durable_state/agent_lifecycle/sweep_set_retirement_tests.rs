//! Row 690: a task whose obligations all ended leaves the supervision sweep's set. Only a task with
//! an obligation that still requires resolution (`AgentObligation::requires_resolution`), or one of
//! the other unfinished or unrecorded states, is swept; the settled history is not read, decoded or
//! visited on every pass.
use super::*;
use tests::Fixture;

fn obligation(id: &str, kind: &str, status: &str, dispatch_state: &str) -> AgentObligation {
    AgentObligation {
        id: id.into(),
        kind: kind.into(),
        resource_id: Some(format!("source-{id}")),
        completion_task_id: None,
        status: status.into(),
        dispatch_state: dispatch_state.into(),
    }
}

fn insert(
    db: &Connection,
    base: &AgentTaskExecution,
    id: &str,
    state: ExecutionState,
    obligations: Vec<AgentObligation>,
) {
    let mut task = base.clone();
    task.task_id = id.into();
    task.prompt_id = format!("prompt-{id}");
    task.state = state;
    task.obligations = obligations;
    // The terminal outcome of a finished task is recorded; only the obligations are under test.
    let recorded = i32::from(matches!(
        task.state,
        ExecutionState::Done | ExecutionState::Cancelled
    ));
    db.execute(
        "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,?2,?3,?4,?5,?6)",
        params![task.task_id, task.room_id, task.agent_id, task.prompt_id, serde_json::to_string(&task).unwrap(), recorded],
    )
    .unwrap();
}

fn swept(f: &Fixture) -> Vec<String> {
    let mut ids = f
        .store
        .agent_tasks_to_sweep()
        .unwrap()
        .into_iter()
        .map(|task| task.task_id)
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

/// Cell 1: 2,000 settled tasks (a satisfied reply, a cancelled delegate, a failed delegate whose
/// dispatch was rejected) are not in the set; each task that still owes something is.
#[test]
fn settled_obligations_leave_the_sweep_set_and_open_ones_stay() {
    let f = Fixture::new();
    f.begin("current");
    let base = f.task();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute_batch("BEGIN").unwrap();
    for n in 0..2_000 {
        let settled = match n % 3 {
            0 => obligation(&format!("r{n}"), "reply", "satisfied", "accepted"),
            1 => obligation(&format!("d{n}"), "delegate", "cancelled", "accepted"),
            _ => obligation(&format!("f{n}"), "delegate", "failed", "rejected"),
        };
        insert(
            &db,
            &base,
            &format!("settled-{n}"),
            ExecutionState::Done,
            vec![settled],
        );
    }
    insert(
        &db,
        &base,
        "owes-open",
        ExecutionState::Done,
        vec![
            obligation("a", "reply", "satisfied", "accepted"),
            obligation("b", "delegate", "open", "accepted"),
        ],
    );
    insert(
        &db,
        &base,
        "owes-settling",
        ExecutionState::Done,
        vec![obligation("c", "timer", "settling", "accepted")],
    );
    insert(
        &db,
        &base,
        "owes-failed-dispatch-accepted",
        ExecutionState::Done,
        vec![obligation("d", "delegate", "failed", "accepted")],
    );
    insert(
        &db,
        &base,
        "owes-open-cancelled",
        ExecutionState::Cancelled,
        vec![obligation("e", "delegate", "open", "accepted")],
    );
    db.execute_batch("COMMIT").unwrap();

    assert_eq!(
        swept(&f),
        [
            "owes-failed-dispatch-accepted",
            "owes-open",
            "owes-open-cancelled",
            "owes-settling",
            base.task_id.as_str(),
        ]
        .map(String::from)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>(),
        "the 2,000 settled tasks must not be read by the sweep"
    );
}

/// The sweep's read costs what is open, not the ledger: with 2,000 settled tasks that each carried
/// an obligation, one read steps through a handful of index rows, never every obligated payload.
#[test]
fn the_sweep_read_does_not_scan_settled_obligations() {
    let f = Fixture::new();
    f.begin("current");
    let base = f.task();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute_batch("BEGIN").unwrap();
    for n in 0..2_000 {
        insert(
            &db,
            &base,
            &format!("settled-{n}"),
            ExecutionState::Done,
            vec![obligation(
                &format!("r{n}"),
                "reply",
                "satisfied",
                "accepted",
            )],
        );
    }
    insert(
        &db,
        &base,
        "owes-open",
        ExecutionState::Done,
        vec![obligation("b", "delegate", "open", "accepted")],
    );
    db.execute_batch("COMMIT").unwrap();
    assert_eq!(swept(&f).len(), 2);
    let steps = TASK_QUERY_STEPS.with(|n| n.get());
    assert!(
        steps < 1_000,
        "the sweep read took {steps} VM steps over 2,000 settled tasks"
    );
}

/// An obligation that is added to a settled task, or reopened, puts the task back in the set.
#[test]
fn a_task_that_takes_a_new_open_obligation_is_swept_again() {
    let f = Fixture::new();
    f.begin("current");
    let base = f.task();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    insert(
        &db,
        &base,
        "history",
        ExecutionState::Done,
        vec![obligation("r", "reply", "satisfied", "accepted")],
    );
    assert!(!swept(&f).contains(&"history".to_string()));
    let mut task = f
        .store
        .agent_tasks(Some("room"), Some("parent"))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == "history")
        .unwrap();
    task.obligations
        .push(obligation("again", "delegate", "open", "accepted"));
    db.execute(
        "UPDATE agent_tasks SET payload=?1 WHERE task_id='history'",
        params![encode(&task).unwrap()],
    )
    .unwrap();
    assert!(swept(&f).contains(&"history".to_string()));
}

/// An obligation entry that is not a readable obligation keeps its task in the set: reading it fails
/// to decode the task and the row lands in the existing quarantine handling, exactly as before the
/// retire rule. `json_each` hands a string element back as plain text, which the rule must not
/// mistake for a closed obligation.
#[test]
fn a_malformed_obligation_entry_is_still_quarantined_not_retired() {
    let f = Fixture::new();
    f.begin("current");
    let base = f.task();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let well_formed = serde_json::to_value(&base).unwrap();
    for (id, entry) in [
        ("string-entry", serde_json::json!("satisfied")),
        ("number-entry", serde_json::json!(7)),
        ("null-entry", serde_json::Value::Null),
        (
            "no-dispatch-state",
            serde_json::json!({"id":"x","kind":"job","status":"satisfied"}),
        ),
        (
            "status-not-text",
            serde_json::json!({"id":"x","kind":"job","status":5,"dispatch_state":"accepted"}),
        ),
        (
            "resource-not-text",
            serde_json::json!({"id":"x","kind":"job","resource_id":7,"status":"satisfied","dispatch_state":"accepted"}),
        ),
        (
            "completion-task-not-text",
            serde_json::json!({"id":"x","kind":"delegate","completion_task_id":{"task":"t"},"status":"satisfied","dispatch_state":"accepted"}),
        ),
    ] {
        let mut payload = well_formed.clone();
        payload["task_id"] = id.into();
        payload["prompt_id"] = format!("prompt-{id}").into();
        payload["state"] = "done".into();
        payload["obligations"] = serde_json::json!([entry]);
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,?2,?3,?4,?5,1)",
            params![id, base.room_id, base.agent_id, format!("prompt-{id}"), payload.to_string()],
        )
        .unwrap();
    }
    let selected = f.store.agent_tasks_to_sweep().unwrap();
    for id in [
        "string-entry",
        "number-entry",
        "null-entry",
        "no-dispatch-state",
        "status-not-text",
        "resource-not-text",
        "completion-task-not-text",
    ] {
        let task = selected
            .iter()
            .find(|task| task.task_id == id)
            .unwrap_or_else(|| {
                panic!("{id}: a malformed obligation entry was retired from the sweep")
            });
        assert_eq!(task.state, ExecutionState::Blocked, "{id}: quarantined");
        assert!(task.reason.contains("quarantined"), "{id}: {}", task.reason);
    }
}

/// Row 816 review: a finished task whose obligation entry is not an object (`json_each` hands a
/// string back as bare text) is not due for publication, and it does not stop the read: an
/// unrelated finished task of another agent is still due.
#[test]
fn a_malformed_obligation_entry_leaves_other_finished_tasks_publishable() {
    let f = Fixture::new();
    f.begin("current");
    let base = f.task();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let well_formed = serde_json::to_value(&base).unwrap();
    for (id, agent, obligations) in [
        (
            "malformed",
            base.agent_id.clone(),
            serde_json::json!(["satisfied"]),
        ),
        ("valid", "another-agent".to_string(), serde_json::json!([])),
    ] {
        let mut payload = well_formed.clone();
        payload["task_id"] = id.into();
        payload["agent_id"] = agent.clone().into();
        payload["prompt_id"] = format!("prompt-{id}").into();
        payload["state"] = "done".into();
        payload["obligations"] = obligations;
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,?2,?3,?4,?5,0)",
            params![id, base.room_id, agent, format!("prompt-{id}"), payload.to_string()],
        )
        .unwrap();
    }
    let due: Vec<String> = f
        .store
        .agent_finished_tasks_due()
        .expect("one unreadable obligation must not stop the read")
        .into_iter()
        .map(|task| task.task_id)
        .collect();
    assert_eq!(due, vec!["valid".to_string()]);
}

/// Row 777: cancelled tasks whose wakes and obligations have settled are immediately due for
/// the finished-task publisher, rather than waiting for the periodic supervision sweep or its
/// 300 s ask backoff.
#[test]
fn row777_settled_cancelled_tasks_are_due_for_finished_task_publisher() {
    let f = Fixture::new();
    f.begin("current");
    let base = f.task();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let well_formed = serde_json::to_value(&base).unwrap();
    for (id, state, obligations) in [
        ("cancelled-settled", "cancelled", serde_json::json!([])),
        (
            "cancelled-open-obligation",
            "cancelled",
            serde_json::json!([{
                "id": "ob-1",
                "kind": "delegate",
                "resource_id": "child-1",
                "completion_task_id": null,
                "status": "open",
                "dispatch_state": "cancel_requested"
            }]),
        ),
        ("done-settled", "done", serde_json::json!([])),
    ] {
        let mut payload = well_formed.clone();
        payload["task_id"] = id.into();
        payload["prompt_id"] = format!("prompt-{id}").into();
        payload["state"] = state.into();
        payload["obligations"] = obligations;
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,?2,?3,?4,?5,0)",
            params![id, base.room_id, base.agent_id, format!("prompt-{id}"), payload.to_string()],
        )
        .unwrap();
    }
    let mut due: Vec<String> = f
        .store
        .agent_finished_tasks_due()
        .expect("settled cancelled and done tasks are both due")
        .into_iter()
        .map(|task| task.task_id)
        .collect();
    due.sort();
    assert_eq!(
        due,
        vec!["cancelled-settled".to_string(), "done-settled".to_string()]
    );
}
