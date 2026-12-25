//! Row 816 review: a deadline that ends an agent holding a decision tells the agent's parent of
//! the ended task after the decision moved up to that parent, and the move can wait on the
//! parent's provider. However long it waits, the parent is told of the task once.
use super::*;
use crate::durable_state::agent_lifecycle::AgentTaskExecution;
use std::time::Duration;

/// `p` holds `c`'s decision, runs a ledger task and reaches its deadline. Returns `g`'s run: a
/// test that takes its lane keeps `g`'s provider from taking the decision that moves up to it.
async fn deadline_over_a_held_decision(label: &str) -> (Tree, AgentTaskExecution, String) {
    let t = tree(
        label,
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let _answer = t.raise(permission(&format!("perm-{label}"), &t.c)).await;
    assert_eq!(t.decision_events(&t.p).len(), 1, "p holds c's decision");
    let session = t.session();
    let prompt = session.active_prompt_for_agent(&t.p).unwrap().clone();
    let run = |agent: &str| {
        t.runtime
            .owned
            .provider_store
            .get_run_for_agent(&t.room, agent)
            .unwrap()
            .id()
            .to_owned()
    };
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: t.room.clone(),
            agent: t.p.clone(),
            prompt: prompt.id().into(),
            run: Some(run(&t.p)),
            now: 1,
        })
        .unwrap()
    else {
        panic!("begun")
    };
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: t.room.clone(),
            agent: t.p.clone(),
            deadline: Some(crate::session::unix_epoch_ms() + 30),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let g_run = run(&t.g);
    (t, task, g_run)
}

/// Whether a path took the publication of `task` (it may not have told the parent yet).
fn publication_claimed(t: &Tree, task: &AgentTaskExecution) -> bool {
    let db = rusqlite::Connection::open(t.runtime.owned.durable_state_store.path()).unwrap();
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2)",
        rusqlite::params![t.room, format!("task-published:{}", task.task_id)],
        |row| row.get(0),
    )
    .unwrap()
}

/// The `child_finished` events `g` got for `task`.
fn told(t: &Tree, task: &AgentTaskExecution) -> usize {
    t.runtime
        .owned
        .durable_state_store
        .agent_inbox(&t.room, &t.g, 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == "child_finished" && event.payload["child_task_id"] == *task.task_id
        })
        .count()
}

/// The deadline's cleanup is cut short (as its time limit does) while the decision `p` held
/// moves up to `g`, after the task's publication was claimed and the publisher the claim woke
/// found it held and left it. The publisher tells `g` of the task from the claim, once, woken by
/// the cut-short telling alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_cut_short_while_a_decision_moves_up_still_tells_the_parent_once() {
    let (t, task, g_run) = deadline_over_a_held_decision("deadline-cut-short").await;
    let lane = t.runtime.provider_runtime_lanes.acquire(&g_run).await;
    let publisher = {
        let runtime = t.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    {
        let cleanup = t
            .runtime
            .tick_agent_deadlines(crate::session::unix_epoch_ms());
        tokio::pin!(cleanup);
        // The claim's own commit woke the publisher, which left the claim the cleanup holds.
        let left_to_the_cleanup = async {
            while !(publication_claimed(&t, &task) && t.runtime.telling_refused_for_test(&task)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            _ = &mut cleanup => panic!("the cleanup waits while the decision moves up to g"),
            () = left_to_the_cleanup => {}
            () = tokio::time::sleep(Duration::from_secs(10)) => {
                panic!("the publisher the claim woke finds the telling held")
            }
        }
    }
    assert_eq!(told(&t, &task), 0, "cut short before g was told");
    drop(lane);
    let reached = tokio::time::timeout(Duration::from_secs(10), async {
        while told(&t, &task) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    t.runtime.sweep_agent_lifecycle().await.unwrap();
    publisher.abort();
    t.runtime.task_work_settled().await;
    assert!(
        reached.is_ok(),
        "g is told of the task its deadline cancelled"
    );
    assert_eq!(told(&t, &task), 1, "g is told of it once");
}

/// While the deadline still tells `g` (the decision waits on `g`'s lane), the publisher that its
/// claim woke does not tell `g` beside it: `g`'s blocking call takes the end, and `g`'s inbox
/// gets no second one when the deadline's telling goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_still_telling_the_parent_is_not_told_beside_it() {
    let (t, task, g_run) = deadline_over_a_held_decision("deadline-telling").await;
    let lane = t.runtime.provider_runtime_lanes.acquire(&g_run).await;
    let call = t.runtime.wait_for_worker(&t.g, &t.p, "p");
    let publisher = {
        let runtime = t.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let cleanup = {
        let runtime = t.runtime.clone();
        tokio::spawn(async move {
            runtime
                .tick_agent_deadlines(crate::session::unix_epoch_ms())
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !publication_claimed(&t, &task) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the deadline claims the task's publication");
    let _ = cleanup.await;
    drop(lane);
    let end = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("the call takes the deadline's end")
        .unwrap();
    assert_eq!(end.task.task_id, task.task_id);
    t.runtime.sweep_agent_lifecycle().await.unwrap();
    publisher.abort();
    t.runtime.task_work_settled().await;
    assert_eq!(
        told(&t, &task),
        0,
        "the call took the end; g's inbox gets no second one"
    );
}
