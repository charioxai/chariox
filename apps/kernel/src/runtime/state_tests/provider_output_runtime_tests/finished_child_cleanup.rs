//! Handling a child's `child_finished` receipt never ends the child: its units, wakes and uncollected
//! results are invisible to the receipt, so only the parent's explicit `agent delete` removes it.
use super::child_finished::{family_of, Family};
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

/// Calls a runtime tool as the parent's running turn.
async fn parent_tool(team: &Family, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
    let token = team
        .runtime
        .owned
        .provider_store
        .get_run(&team.parent_run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    team.runtime
        .dispatch_authenticated_runtime_tool_call(&token, tool, arguments)
        .await
        .unwrap()
        .payload
}

fn child_exists(team: &Family, child: &str) -> bool {
    team.runtime.owned.agent_store.get_agent(child).is_ok()
}

/// The parent subscribes to its one working child, yields on it with a long deadline and ends its turn;
/// the child then finishes. Returns the parent task id and the receipt's sequence.
async fn parent_waits_and_child_finishes(team: &Family) -> (String, u64) {
    let store = &team.runtime.owned.durable_state_store;
    let kid = &team.kids[0];
    let parent_task = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .remove(0);
    store
        .agent_lifecycle(Operation::BindDelegate {
            parent_task: parent_task.task_id.clone(),
            child_task: kid.task.task_id.clone(),
        })
        .unwrap();
    let registration = parent_tool(
        team,
        "chariox.events.subscribe",
        serde_json::json!({
            "work_id": parent_task.task_id,
            "origin_prompt_id": parent_task.prompt_id,
            "source_id": kid.child,
            "obligation_id": parent_task.obligations[0].id,
        }),
    )
    .await["registration_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // The child may take hours; an explicit deadline keeps the default timeout out of this cleanup drill.
    let deadline = crate::session::unix_epoch_ms() + 6 * 60 * 60_000;
    parent_tool(
        team,
        "chariox.events.yield",
        serde_json::json!({
            "work_id": parent_task.task_id,
            "origin_prompt_id": parent_task.prompt_id,
            "registration_ids": [registration],
            "inbox_cursor": 0,
            "reason": "waiting for the child",
            "deadline_ms": deadline,
        }),
    )
    .await;
    // Yield records intent; only the native turn boundary commits Waiting.
    store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: parent_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let waiting = store.agent_task(&parent_task.task_id).unwrap().unwrap();
    assert_eq!(waiting.wait.as_ref().unwrap().deadline_ms, Some(deadline));
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    store
        .agent_lifecycle(Operation::Sweep {
            now: crate::session::unix_epoch_ms(),
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    assert!(
        store
            .agent_inbox(&team.room, &team.parent, 0)
            .unwrap()
            .is_empty(),
        "nothing wakes the parent while the child runs"
    );
    let still_waiting = store.agent_task(&parent_task.task_id).unwrap().unwrap();
    assert_eq!(still_waiting.state, ExecutionState::Waiting);
    assert!(
        blocked_cards(team).is_empty(),
        "no owner card for a wait on a running child"
    );
    let crate::durable_state::agent_lifecycle::Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: kid.child_prompt.id().into(),
            run: kid.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 2,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &kid.child, Some(&kid.child_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((task, correction)), &kid.child_prompt)
        .await
        .unwrap();
    let receipt = store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "child_finished")
        .expect("the finish is the only wake of a wait without a deadline");
    assert!(
        receipt.prompt_id.is_some(),
        "the parent was woken: {receipt:?}"
    );
    (parent_task.task_id, receipt.sequence)
}

async fn ack(team: &Family, sequence: u64, handled: bool) {
    team.runtime
        .ack_agent_inbox(
            &team.room,
            &team.parent,
            None,
            &serde_json::json!({"sequence": sequence, "handled": handled}),
            crate::session::unix_epoch_ms(),
        )
        .await
        .unwrap();
}

// Drill: spawn one child, yield with an explicit long deadline, wake only on its child_finished, ack it handled:
// the child is still there, and the parent's explicit delete is what ends it.
#[tokio::test]
async fn a_handled_child_finished_receipt_keeps_the_spawned_child_until_the_parent_deletes_it() {
    let team = family_of("child-cleanup-handled", 1, None, true, true).await;
    let child = team.kids[0].child.clone();
    let (_, receipt) = parent_waits_and_child_finishes(&team).await;
    ack(&team, receipt, true).await;
    assert!(
        child_exists(&team, &child),
        "a handled receipt leaves the child to its parent"
    );
    team.runtime.destroy_subtree(&child, "local").await.unwrap();
    assert!(
        !child_exists(&team, &child),
        "the parent's delete ends the child"
    );
}

fn blocked_cards(team: &Family) -> Vec<String> {
    team.runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap()
        .active_interactions()
        .iter()
        .map(|interaction| interaction.id().to_owned())
        .filter(|id| id.starts_with("work-blocked-"))
        .collect()
}

// Pilot O: an interrupted child's blocked task stayed open for ever once the child was deleted.
// It is status and a `child_blocked` event for the parent, not a card.
#[tokio::test]
async fn deleting_a_blocked_child_clears_its_interrupted_task() {
    let team = family_of("child-cleanup-card", 1, None, true, true).await;
    let kid = &team.kids[0];
    let crate::durable_state::agent_lifecycle::Outcome::Task(blocked) = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Block {
            task: kid.task.task_id.clone(),
            prompt: kid.child_prompt.id().into(),
            reason: "interrupted by a kernel restart".into(),
        })
        .unwrap()
    else {
        panic!("blocked")
    };
    team.runtime
        .ensure_task_owner_interaction(blocked)
        .await
        .unwrap();
    assert!(blocked_cards(&team).is_empty(), "a blocked task is no card");
    assert!(
        team.runtime
            .owned
            .blocked_task_for_command(&team.room, &kid.child)
            .unwrap()
            .is_some(),
        "the owner can settle it with `agent resume`"
    );
    team.runtime
        .destroy_one_agent(&kid.child, "local", true)
        .await
        .unwrap();
    assert!(
        team.runtime
            .owned
            .blocked_task_for_command(&team.room, &kid.child)
            .unwrap()
            .is_none(),
        "nobody is left to resume it"
    );
}

/// The child finishes a newer, independent task `prompt`; its older task stays unfinished.
/// Returns the receipt of the newer task in the parent's inbox.
async fn child_finishes_a_newer_task(team: &Family, prompt: &str) -> u64 {
    let store = &team.runtime.owned.durable_state_store;
    let kid = &team.kids[0];
    let crate::durable_state::agent_lifecycle::Outcome::Task(_) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: prompt.into(),
            run: None,
            now: 3,
        })
        .unwrap()
    else {
        panic!("begun")
    };
    let crate::durable_state::agent_lifecycle::Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: prompt.into(),
            run: kid.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    assert_ne!(task.task_id, kid.task.task_id);
    team.runtime
        .finish_agent_task_settlement(Some((task, false)), &team.kids[0].child_prompt)
        .await
        .unwrap();
    store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .rfind(|event| event.kind == "child_finished")
        .expect("the newer task's finish reaches the parent")
        .sequence
}

// Review P1: a child with an older task still waiting is not finished by the newer task's receipt.
#[tokio::test]
async fn a_handled_receipt_never_ends_a_child_with_an_unfinished_older_task() {
    let team = family_of("child-cleanup-older-task", 1, None, true, true).await;
    let child = team.kids[0].child.clone();
    let newer = child_finishes_a_newer_task(&team, "newer-prompt").await;
    ack(&team, newer, true).await;
    assert!(
        child_exists(&team, &child),
        "the older task is still unfinished: the child stays"
    );
    // Even once the older task ends and its receipt is handled, the child stays for its parent.
    let store = &team.runtime.owned.durable_state_store;
    let crate::durable_state::agent_lifecycle::Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: child.clone(),
            prompt: team.kids[0].child_prompt.id().into(),
            run: team.kids[0].child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 5,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &child, Some(&team.kids[0].child_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((task, false)), &team.kids[0].child_prompt)
        .await
        .unwrap();
    let older = store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .rfind(|event| event.kind == "child_finished")
        .unwrap()
        .sequence;
    assert_ne!(older, newer);
    ack(&team, older, true).await;
    assert!(
        child_exists(&team, &child),
        "with nothing left unfinished, the child still waits for its parent's delete"
    );
}

#[tokio::test]
async fn kfinish_handled_child_receipt_finishes_the_original_parent_task() {
    let team = family_of("kfinish-parent-settlement", 1, None, true, true).await;
    let (parent_task, receipt) = parent_waits_and_child_finishes(&team).await;
    ack(&team, receipt, true).await;
    let task_now = || {
        team.runtime
            .owned
            .durable_state_store
            .agent_task(&parent_task)
            .unwrap()
            .unwrap()
    };
    // The receipt was handled by a separate event turn that is still working: the
    // agent is not done, so the original task is not either.
    let working = task_now();
    assert_eq!(working.state, ExecutionState::Waiting, "{working:?}");
    assert!(child_exists(&team, &team.kids[0].child));
    // Once that turn ends, completion of the original task must also reach its subscribers.
    let event_task = team
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id != parent_task && task.state == ExecutionState::Working)
        .expect("the receipt has its own event turn");
    let event_prompt = team
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &team
                .runtime
                .owned
                .session_store
                .get_session(&team.room)
                .unwrap(),
            &team.parent,
        )
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: event_settled,
        correction,
    } = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: event_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("event turn settled")
    };
    assert!(!correction);
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((event_settled, false)), &event_prompt)
        .await
        .unwrap();
    let task = task_now();
    assert_eq!(task.state, ExecutionState::Done, "{task:?}");
    assert!(task.wait.is_none());
    assert!(!task.reason.is_empty());
    assert!(
        team.runtime
            .owned
            .durable_state_store
            .agent_task_terminal_recorded(&task)
            .unwrap(),
        "the older wait must publish before this event turn can trigger agent cleanup"
    );
    let db = rusqlite::Connection::open(team.runtime.owned.durable_state_store.path()).unwrap();
    let sequence = |task: &str| {
        db.query_row(
        "SELECT sequence FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
        rusqlite::params![team.room, task, format!("task-terminal-{task}")],
        |row| row.get::<_,i64>(0),
    ).unwrap()
    };
    let old_sequence = sequence(&parent_task);
    assert!(old_sequence < sequence(&event_task.task_id));
    team.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert_eq!(
        sequence(&parent_task),
        old_sequence,
        "recovery does not republish the source"
    );
}

#[tokio::test]
async fn kfinish_a_handled_receipt_keeps_a_child_that_still_owes_a_terminal_outcome() {
    let team = family_of("kfinish-unpublished-completion", 1, None, true, true).await;
    let (_, receipt) = parent_waits_and_child_finishes(&team).await;
    let kid = &team.kids[0];
    let store = &team.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: "retained-finish".into(),
            run: Some(kid.child_run.clone()),
            now: 3,
        })
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: "retained-finish".into(),
            run: kid.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    assert!(!correction);
    assert_eq!(task.state, ExecutionState::Done);
    ack(&team, receipt, true).await;
    assert!(
        child_exists(&team, &kid.child),
        "a terminal outcome is still owed"
    );
    team.runtime
        .finish_agent_task_settlement(Some((task, false)), &kid.child_prompt)
        .await
        .unwrap();
    let last = store
        .agent_inbox(&team.room, &team.parent, receipt)
        .unwrap()
        .into_iter()
        .find(|event| {
            event.kind == "child_finished" && event.payload["child_task_id"] == "retained-finish"
        })
        .unwrap();
    ack(&team, last.sequence, true).await;
    assert!(child_exists(&team, &kid.child));
}

/// The end of an unrelated turn publishes the agent's older finished task at that moment (row
/// 816), with the answer of the older task's own history, never this turn's.
#[tokio::test]
async fn kfinish_an_unrelated_turn_publishes_an_older_task_with_its_own_answer() {
    let team = family_of("kfinish-unrelated-publication", 1, None, true, true).await;
    let kid = &team.kids[0];
    let store = &team.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: "unrelated-completed".into(),
            run: Some(kid.child_run.clone()),
            now: 3,
        })
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled { task: older, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: "unrelated-completed".into(),
            run: kid.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap()
    else {
        panic!("older task settled")
    };
    let crate::durable_state::agent_lifecycle::Outcome::Settled { task: current, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: kid.child.clone(),
            prompt: kid.child_prompt.id().into(),
            run: kid.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 5,
        })
        .unwrap()
    else {
        panic!("current task settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &kid.child, Some(&kid.child_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((current.clone(), false)), &kid.child_prompt)
        .await
        .unwrap();
    assert!(
        store.agent_task_terminal_recorded(&older).unwrap(),
        "the turn end publishes the older task, not a later sweep"
    );
    let db = rusqlite::Connection::open(store.path()).unwrap();
    let published = |task: &str| -> Option<String> {
        db.query_row(
            "SELECT public_answer FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
            rusqlite::params![team.room, task, format!("task-terminal-{task}")],
            |row| row.get(0),
        )
        .unwrap()
    };
    let current_answer = published(&current.task_id);
    assert!(
        current_answer.is_none() || published(&older.task_id) != current_answer,
        "an unrelated native turn cannot supply the older task's public answer"
    );
}

/// Row 816 review: the publisher may run after the receipt turn's prompt is cleared and before
/// that turn's settlement. The wait the receipt resolved still publishes the receipt turn's
/// answer, as the settlement would: the first recorded answer is the one kept.
#[tokio::test]
async fn kfinish_the_publisher_between_prompt_and_settlement_keeps_the_receipt_answer() {
    let team = family_of("kfinish-publisher-gap", 1, None, true, true).await;
    let (parent_task, receipt) = parent_waits_and_child_finishes(&team).await;
    ack(&team, receipt, true).await;
    let store = &team.runtime.owned.durable_state_store;
    let event_task = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id != parent_task && task.state == ExecutionState::Working)
        .expect("the receipt has its own event turn");
    let event_prompt = team
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &team
                .runtime
                .owned
                .session_store
                .get_session(&team.room)
                .unwrap(),
            &team.parent,
        )
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: event_settled,
        correction,
    } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: event_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("event turn settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    // The publisher runs in the gap and records the answer before the settlement can.
    let gap_answer = publish_in_the_gap(&team, &parent_task).await;
    assert_eq!(
        gap_answer["task_id"],
        event_task.task_id.as_str(),
        "{gap_answer}"
    );
    team.runtime
        .finish_agent_task_settlement(Some((event_settled, correction)), &event_prompt)
        .await
        .unwrap();
    let answer = published_answer(&team, &parent_task).expect("published");
    assert_eq!(
        answer["task_id"],
        event_task.task_id.as_str(),
        "the resolved wait keeps the receipt turn's answer: {answer}"
    );
}

/// Row 816 review: an earlier receipt of the wait was handled by a turn whose task row is newer
/// than the row of the turn that handles the closing receipt (a receipt can resume an older
/// retained task, whose row keeps its place). The wait still publishes the answer of the turn
/// that handled its newest outcome, whether the publisher or that turn's end records it first.
/// The earlier receipt turn's inbox row is written directly: a parent waiting on one child gets
/// a single receipt, and the kernel's delivery holds receipts of several children for one turn.
#[tokio::test]
async fn kfinish_the_turn_that_handled_the_newest_receipt_answers_the_wait() {
    let team = family_of("kfinish-newest-receipt", 1, None, true, true).await;
    let (parent_task, receipt) = parent_waits_and_child_finishes(&team).await;
    let store = &team.runtime.owned.durable_state_store;
    let event_task = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id != parent_task && task.state == ExecutionState::Working)
        .expect("the receipt has its own event turn");
    // The closing receipt is handled in the event turn. An earlier receipt of the wait was
    // handled by an earlier receipt turn, whose task row is newer.
    let earlier_prompt = "earlier-receipt-turn";
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: earlier_prompt.into(),
            run: Some(team.parent_run.clone()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: earlier_prompt.into(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    {
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute(
            "INSERT INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload) \
             SELECT room_id,agent_id,source_id,'earlier-receipt',json_set(payload,'$.state','handled',\
             '$.prompt_id',?2,'$.target_prompt_id',NULL,'$.occurrence_id','earlier-receipt') \
             FROM agent_inbox WHERE sequence=?1",
            rusqlite::params![receipt as i64, earlier_prompt],
        )
        .unwrap();
        let sequence = db.last_insert_rowid();
        db.execute(
            "UPDATE agent_inbox SET payload=json_set(payload,'$.sequence',sequence) WHERE sequence=?1",
            [sequence],
        )
        .unwrap();
    }
    ack(&team, receipt, true).await;
    let event_prompt = team
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &team
                .runtime
                .owned
                .session_store
                .get_session(&team.room)
                .unwrap(),
            &team.parent,
        )
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: event_settled,
        correction,
    } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: event_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("event turn settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    let gap_answer = publish_in_the_gap(&team, &parent_task).await;
    assert_eq!(
        gap_answer["task_id"],
        event_task.task_id.as_str(),
        "the publisher takes the answer of the turn that handled the newest receipt: {gap_answer}"
    );
    team.runtime
        .finish_agent_task_settlement(Some((event_settled, correction)), &event_prompt)
        .await
        .unwrap();
    let answer = published_answer(&team, &parent_task).expect("published");
    assert_eq!(answer["task_id"], event_task.task_id.as_str(), "{answer}");
}

/// Row 1854: the agent has other open work when a result it waited for is handled. The wait ends
/// with the turn that handled it, and publishes that turn's answer at that moment.
#[tokio::test]
async fn row1854_other_open_work_does_not_hold_a_handled_wait() {
    let team = family_of("row1854-other-work", 1, None, true, true).await;
    let (parent_task, receipt) = parent_waits_and_child_finishes(&team).await;
    let store = &team.runtime.owned.durable_state_store;
    let event_task = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id != parent_task && task.state == ExecutionState::Working)
        .expect("the receipt has its own event turn");
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: "sibling-work".into(),
            run: Some(team.parent_run.clone()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    ack(&team, receipt, true).await;
    assert_eq!(
        store.agent_task(&parent_task).unwrap().unwrap().state,
        ExecutionState::Waiting,
        "the turn is still handling the result"
    );
    let event_prompt = team
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &team
                .runtime
                .owned
                .session_store
                .get_session(&team.room)
                .unwrap(),
            &team.parent,
        )
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: event_settled,
        correction,
    } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: event_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("event turn settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((event_settled, correction)), &event_prompt)
        .await
        .unwrap();
    assert_eq!(
        store.agent_task(&parent_task).unwrap().unwrap().state,
        ExecutionState::Done
    );
    let answer = published_answer(&team, &parent_task).expect("published at the turn's end");
    assert_eq!(answer["task_id"], event_task.task_id.as_str(), "{answer}");
}

/// Row 1854: a goal's turn handled the result. The goal goes on in its next prompt, but the wait
/// ends with that turn and is told before the next prompt starts, with no publisher or sweep.
#[tokio::test]
async fn row1854_a_goals_turn_tells_the_wait_it_ended_before_the_goal_goes_on() {
    let team = family_of("row1854-goal-turn", 1, None, true, true).await;
    let (parent_task, receipt) = parent_waits_and_child_finishes(&team).await;
    let store = &team.runtime.owned.durable_state_store;
    let event_task = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id != parent_task && task.state == ExecutionState::Working)
        .expect("the receipt has its own event turn");
    store
        .agent_lifecycle(Operation::StartGoal {
            task: event_task.task_id.clone(),
            owner: "local".into(),
            objective: "Implement and verify real work".into(),
            minutes: 60,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    ack(&team, receipt, true).await;
    assert_eq!(
        store.agent_task(&parent_task).unwrap().unwrap().state,
        ExecutionState::Waiting,
        "the goal's turn is still handling the result"
    );
    let event_prompt = team
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &team
                .runtime
                .owned
                .session_store
                .get_session(&team.room)
                .unwrap(),
            &team.parent,
        )
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: goal,
        correction,
    } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: event_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("the goal's turn settled")
    };
    assert!(
        correction && goal.state == ExecutionState::Working,
        "{goal:?}"
    );
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((goal, correction)), &event_prompt)
        .await
        .unwrap();
    assert_eq!(
        store.agent_task(&parent_task).unwrap().unwrap().state,
        ExecutionState::Done
    );
    published_answer(&team, &parent_task).expect("told at the end of the goal's turn");
}

#[tokio::test]
async fn wait_closed_after_its_receipt_turn_answers_for_itself_cases() {
    // Row 816 review: a receipt its turn did not read is only handled after that turn ended. It cannot
    // answer for the wait, whether the late acknowledgement closes it or another turn's end does.
    eprintln!("case: a late acknowledgement closes the wait");
    wait_closed_after_its_receipt_turn_answers_for_itself("kfinish-late-ack-closes", false).await;
    eprintln!("case: another turn holds the wait and closes it as it ends");
    wait_closed_after_its_receipt_turn_answers_for_itself("kfinish-other-turn-closes", true).await;
}

async fn wait_closed_after_its_receipt_turn_answers_for_itself(room: &str, other_turn: bool) {
    let team = family_of(room, 1, None, true, true).await;
    let (parent_task, receipt) = parent_waits_and_child_finishes(&team).await;
    let store = &team.runtime.owned.durable_state_store;
    let event_task = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id != parent_task && task.state == ExecutionState::Working)
        .expect("the receipt has its own event turn");
    // A prompt that carries the finish handles it as it is accepted. Model one that did not.
    assert_eq!(
        rusqlite::Connection::open(store.path())
            .unwrap()
            .execute(
                "UPDATE agent_inbox SET payload=json_set(payload,'$.state','accepted') \
                 WHERE sequence=?1 AND json_extract(payload,'$.state')='handled'",
                [receipt as i64],
            )
            .unwrap(),
        1
    );
    store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: event_task.prompt_id.clone(),
            run: team.parent_run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.parent, Some(&team.parent_run))
        .unwrap();
    if other_turn {
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: team.room.clone(),
                agent: team.parent.clone(),
                prompt: "sibling-work".into(),
                run: Some(team.parent_run.clone()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
    ack(&team, receipt, true).await;
    if other_turn {
        assert_eq!(
            store.agent_task(&parent_task).unwrap().unwrap().state,
            ExecutionState::Waiting,
            "a running turn holds the wait"
        );
        store
            .agent_lifecycle(Operation::Settle {
                room: team.room.clone(),
                agent: team.parent.clone(),
                prompt: "sibling-work".into(),
                run: team.parent_run.clone(),
                has_answer: true,
                cancelled: false,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
    assert_eq!(
        store.agent_task(&parent_task).unwrap().unwrap().state,
        ExecutionState::Done
    );
    let answer = publish_in_the_gap(&team, &parent_task).await;
    assert_eq!(
        answer["task_id"],
        parent_task.as_str(),
        "a wait closed after its receipt turn answers for itself: {answer}"
    );
}

/// The answer recorded for `task`'s end, if any.
fn published_answer(team: &Family, task: &str) -> Option<serde_json::Value> {
    let db = rusqlite::Connection::open(team.runtime.owned.durable_state_store.path()).unwrap();
    db.query_row(
        "SELECT public_answer FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
        rusqlite::params![team.room, task, format!("task-terminal-{task}")],
        |row| row.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
    .map(|answer| serde_json::from_str(&answer).unwrap())
}

/// Runs the publisher until it recorded `task`'s end, between a turn's prompt and its settlement.
async fn publish_in_the_gap(team: &Family, task: &str) -> serde_json::Value {
    let publisher = {
        let runtime = team.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(answer) = published_answer(team, task) {
                return answer;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    team.runtime.task_work_settled().await;
    answer.expect("the publisher records the end in the gap")
}
