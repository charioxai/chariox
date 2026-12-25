//! Row 777: a sub-agent's turn that ends while work it started still runs is finished for its
//! parent at once. The work's own end is told to the sub-agent, never as a second finish.
use super::child_finished::{child_finished, team_apart, team_with, Team};
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, Operation, Outcome};

const WORK: &str = "left-build";

/// The parent delegated the child's turn, which starts work of `kind` that goes on after it.
fn start_work(team: &Team, kind: &str) {
    start_work_of(team, kind, WORK);
}

fn start_work_of(team: &Team, kind: &str, source: &str) {
    let store = &team.runtime.owned.durable_state_store;
    let parent = store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .pop()
        .expect("spawning registered the delegate on the parent's turn");
    let (parent_task, child_task) = (parent.task_id, team.task.task_id.clone());
    store
        .agent_lifecycle(if team.child_room == team.room {
            Operation::BindDelegate {
                parent_task,
                child_task,
            }
        } else {
            Operation::BindCrossRoomDelegate {
                parent_task,
                child_task,
            }
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: team.child_room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: Some(team.child_run.clone()),
            id: format!("{source}-{kind}"),
            kind: kind.into(),
            resource: Some(source.into()),
            now: 2,
        })
        .unwrap();
}

/// The child's turn ends with an answer, through the turn end's own settlement.
async fn end_turn(team: &Team) -> AgentTaskExecution {
    let store = &team.runtime.owned.durable_state_store;
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: team.child_room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 3,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.child_room, &team.child, Some(&team.child_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((task.clone(), correction)), &team.child_prompt)
        .await
        .unwrap();
    task
}

/// The work ends; the finished-task publisher reads the task as it does after every step.
async fn end_work(team: &Team, task: &AgentTaskExecution) {
    end_work_of(team, task, WORK).await;
}

async fn end_work_of(team: &Team, task: &AgentTaskExecution, source: &str) {
    let owned = &team.runtime.owned;
    owned
        .durable_state_store
        .agent_lifecycle(Operation::SourceOutcome {
            now: 4,
            public_answer: None,
            room: team.child_room.clone(),
            source: source.into(),
            occurrence: "exited".into(),
            success: true,
        })
        .unwrap();
    let session = owned.session_store.get_session(&team.child_room).unwrap();
    let task = owned
        .durable_state_store
        .agent_task(&task.task_id)
        .unwrap()
        .unwrap();
    team.runtime
        .publish_finished_task(&task, &session)
        .await
        .unwrap();
    team.runtime.task_work_settled().await;
}

/// What the parent still has to hear of the child's task, beside `child_finished`.
fn open_receipts(team: &Team) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.occurrence_id.starts_with("task-terminal-"))
        .filter(|event| event.state != "handled")
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_a_turn_that_leaves_work_running_is_told_at_its_end_and_once() {
    for kind in ["adopted_process", "process", "job", "timer"] {
        let team = team_with(&format!("finish-open-{kind}"), None, false).await;
        let store = &team.runtime.owned.durable_state_store;
        start_work(&team, kind);

        let task = end_turn(&team).await;
        let told = child_finished(&team);
        assert_eq!(told.len(), 1, "{kind}: told when the turn ends: {told:?}");
        assert_eq!(told[0].payload["child_task_id"], task.task_id.as_str());
        assert_eq!(told[0].payload["success"], true);
        assert_eq!(
            told[0].payload["background_work_still_running"],
            serde_json::json!([kind]),
            "the parent reads that work still runs"
        );
        assert!(
            !store.agent_task_terminal_recorded(&task).unwrap(),
            "{kind}: Stop reaches the work while it runs"
        );

        // A later turn's end reads the task again: nothing more is told.
        let session = team
            .runtime
            .owned
            .session_store
            .get_session(&team.room)
            .unwrap();
        assert!(!team
            .runtime
            .publish_finished_task(&task, &session)
            .await
            .unwrap());

        end_work(&team, &task).await;
        assert!(store.agent_task_terminal_recorded(&task).unwrap(), "{kind}");
        let told = child_finished(&team);
        assert_eq!(told.len(), 1, "{kind}: one finish in all: {told:?}");
        assert!(open_receipts(&team).is_empty(), "{kind}");
        let after: Vec<_> = store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == WORK)
            .collect();
        assert_eq!(after.len(), 1, "{kind}: the child hears of its work");
        assert_eq!(after[0].payload["after_turn"], true, "{kind}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_a_blocking_call_returns_when_the_turn_ends_and_hears_nothing_later() {
    let team = team_with("finish-open-call", None, false).await;
    start_work(&team, "adopted_process");
    let call = team
        .runtime
        .wait_for_worker(&team.parent, &team.child, "worker");
    let (end, task) = tokio::join!(
        tokio::time::timeout(std::time::Duration::from_secs(5), call),
        end_turn(&team),
    );
    let end = end
        .expect("the call does not wait for the work left running")
        .unwrap();
    assert_eq!(end.task.task_id, task.task_id);
    team.runtime
        .owned
        .durable_state_store
        .record_agent_worker_results_returned(&team.room, &team.parent, [&task], Vec::new())
        .unwrap();
    drop(end);

    end_work(&team, &task).await;
    assert!(child_finished(&team).is_empty(), "the call told the end");
    assert!(open_receipts(&team).is_empty());
}

/// What the parent's turn still waits for of the child's task.
fn open_delegations(team: &Team) -> usize {
    let bound = Some(team.task.task_id.as_str());
    team.runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .iter()
        .flat_map(|task| &task.obligations)
        .filter(|o| o.kind == "delegate" && o.status == "open")
        .filter(|o| o.completion_task_id.as_deref() == bound)
        .count()
}

/// The parent of a child in another Room hears of the finish, or its blocking call returns it
/// before or after the work ends. Each way the delegation in the parent's Room ends with the work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_the_end_of_left_work_closes_the_delegation_in_the_parents_room() {
    for (label, call, returned_first) in [
        ("apart-event", false, false),
        ("apart-returned-first", true, true),
        ("apart-returned-last", true, false),
    ] {
        let team = team_apart(label).await;
        start_work(&team, "adopted_process");
        assert_eq!(open_delegations(&team), 1, "{label}: bound");
        let waiting = call.then(|| {
            team.runtime
                .wait_for_worker(&team.parent, &team.child, "worker")
        });
        let task = end_turn(&team).await;
        let mut ends = Vec::new();
        if let Some(waiting) = waiting {
            ends.push(
                tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
                    .await
                    .expect("the call has the end")
                    .unwrap(),
            );
        }
        let give_back = |ends: Vec<_>| {
            team.runtime
                .settle_returned_workers(&team.room, &team.parent, &ends)
                .unwrap();
        };
        if returned_first {
            give_back(std::mem::take(&mut ends));
        }
        assert_eq!(open_delegations(&team), 1, "{label}: Stop reaches the work");

        end_work(&team, &task).await;
        give_back(ends);
        assert_eq!(open_delegations(&team), 0, "{label}: nothing left to wait");
        let told = if call { 0 } else { 1 };
        assert_eq!(child_finished(&team).len(), told, "{label}: told once");
        assert!(open_receipts(&team).is_empty(), "{label}");
    }
}

/// A coordinator heard 27 minutes late of a turn that left two watched builds running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_a_turn_that_leaves_two_builds_running_is_told_before_either_ends() {
    let team = team_with("finish-open-two", None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    for build in ["first-build", "second-build"] {
        start_work_of(&team, "adopted_process", build);
    }

    let task = end_turn(&team).await;
    let told = child_finished(&team);
    assert_eq!(told.len(), 1, "told while both builds run: {told:?}");
    assert_eq!(
        told[0].payload["background_work_still_running"],
        serde_json::json!(["adopted_process", "adopted_process"])
    );

    end_work_of(&team, &task, "first-build").await;
    assert_eq!(
        child_finished(&team).len(),
        1,
        "one build's end is no finish"
    );
    assert!(
        !store.agent_task_terminal_recorded(&task).unwrap(),
        "Stop still reaches the other build"
    );

    // The first build's end may have woken the child: the task publishes once it is idle again.
    end_work_of(&team, &task, "second-build").await;
    let owned = &team.runtime.owned;
    let settled = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !store.agent_task_terminal_recorded(&task).unwrap() {
            let session = owned.session_store.get_session(&team.room).unwrap();
            if owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &team.child)
                .is_some()
            {
                owned
                    .complete_local_prompt_without_advance(
                        &team.room,
                        &team.child,
                        Some(&team.child_run),
                    )
                    .unwrap();
            }
            let ended = store.agent_task(&task.task_id).unwrap().unwrap();
            team.runtime
                .publish_finished_task(&ended, &session)
                .await
                .unwrap();
            team.runtime.task_work_settled().await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        settled.is_ok(),
        "the last build's end settles the task: {:?}",
        store.agent_task(&task.task_id).unwrap()
    );
    assert_eq!(child_finished(&team).len(), 1, "one finish in all");
    assert!(open_receipts(&team).is_empty());
}
