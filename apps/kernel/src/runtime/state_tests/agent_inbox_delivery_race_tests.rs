// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2597: concurrent inbox delivery callers race on durable admission without failing the
//! second caller, posting bogus notices, duplicating delivery, breaking FIFO order, or hanging
//! behind an in-flight delivery.
use super::agent_reply_tests::Fixture;
use crate::durable_state::agent_lifecycle::{
    occurrence, ExecutionState, InboxEvent, Operation, Outcome,
};
use crate::runtime::state::agent_inbox_delivery::InboxDeliveryOutcome;
use crate::runtime::state::agent_queued_messages::UrgentDeliveryAttempt;
use crate::runtime::state::decision_holder::{DecisionHolder, CHILD_DECISION_EVENT};
use crate::runtime::state::pending_runtime_state::PendingInteraction;

fn notices_for_agent(f: &Fixture, agent: &str) -> Vec<String> {
    f.runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&f.room, Some(agent))
        .unwrap()
        .into_iter()
        .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::Notice)
        .map(|entry| entry.text)
        .collect()
}

fn has_already_admitted_notice(f: &Fixture, agent: &str) -> bool {
    notices_for_agent(f, agent)
        .iter()
        .any(|text| text.contains("delivery is already admitted"))
}

fn spawn_child_under(f: &Fixture, parent_id: &str) -> crate::agent::AgentInstance {
    let mut sessions = f.runtime.owned.session_store.write();
    f.runtime
        .owned
        .agent_store
        .create_agent(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_parent_agent_id(parent_id),
            &mut sessions,
        )
        .unwrap()
}

fn count_tasks_for_prompt(f: &Fixture, agent: &str, prompt_id: &str) -> usize {
    f.runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&f.room), Some(agent))
        .unwrap()
        .into_iter()
        .filter(|task| task.prompt_id == prompt_id)
        .count()
}

fn inbox_event(f: &Fixture, sequence: u64) -> InboxEvent {
    f.runtime
        .owned
        .durable_state_store
        .agent_inbox_event(sequence)
        .unwrap()
        .map(|(event, _)| event)
        .expect("inbox event")
}

#[tokio::test]
async fn row2597_send_now_against_sweep_delivers_once_without_error_or_notice() {
    let f = Fixture::with_child_provider("dev-stub");
    let queued = f.message("row2597-send-now", false, false);
    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(Some(queued.sequence));

    let runtime = f.runtime.clone();
    let room = f.room.clone();
    let child = f.child.clone();
    let send_now = tokio::spawn(async move {
        runtime
            .send_queued_agent_message(&room, &child, queued.sequence)
            .await
    });

    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), reached)
            .await
            .expect("send_now reaches admission")
            .expect("reached sender"),
        queued.sequence
    );

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let _ = release.send(());

    let result = send_now.await.expect("send_now join");
    assert!(
        result.is_ok(),
        "Send now racing the background sweep must not fail: {:?}",
        result.err()
    );
    f.runtime.in_flight_inbox_deliveries.wait_until_idle().await;

    let current = inbox_event(&f, queued.sequence);
    assert!(
        matches!(
            current.state.as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "message must be delivered once: {current:?}"
    );
    let prompt_id = current.transport_prompt_id(false);
    assert_eq!(
        count_tasks_for_prompt(&f, &f.child, &prompt_id),
        1,
        "message must start exactly one turn"
    );
    assert!(
        !has_already_admitted_notice(&f, &f.child),
        "no false already-admitted notice in the pane"
    );
}

#[tokio::test]
async fn row2597_promote_against_sweep_returns_true_state_without_error() {
    let f = Fixture::with_child_provider("dev-stub");
    let queued = f.message("row2597-promote", false, false);

    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(Some(queued.sequence));

    let runtime = f.runtime.clone();
    let queued_for_promote = queued.clone();
    let promote = tokio::spawn(async move {
        runtime
            .answer_resent_agent_message(&queued_for_promote, true, "child")
            .await
    });

    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), reached)
            .await
            .expect("promote reaches admission")
            .expect("reached sender"),
        queued.sequence
    );

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let _ = release.send(());

    let tool = promote
        .await
        .expect("promote join")
        .expect("promote runtime tool result");
    assert!(tool.ok, "promote must succeed: {tool:?}");
    let status = tool.payload["status"].as_str().unwrap_or("");
    assert!(
        matches!(
            status,
            "promoted" | "started" | "steered" | "already_delivered" | "already_urgent" | "queued"
        ),
        "promote must report true delivered/in-flight state, never undelivered: {tool:?}"
    );
    assert!(
        !tool
            .payload
            .to_string()
            .contains("delivery is already admitted"),
        "promote payload must never surface already-admitted error: {tool:?}"
    );
    assert!(
        !has_already_admitted_notice(&f, &f.child),
        "no false already-admitted notice in the pane"
    );
}

#[tokio::test]
async fn row2597_child_finished_against_sweep_delivers_once_without_error() {
    let f = Fixture::with_child_provider("dev-stub");
    let grandchild = spawn_child_under(&f, &f.child);
    let store = &f.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: f.owner.clone(),
            room: f.room.clone(),
            agent: grandchild.id().into(),
            prompt: "grandchild-turn".into(),
            run: Some("grandchild-run".into()),
            now,
        })
        .unwrap()
    else {
        panic!("task")
    };
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: grandchild.id().into(),
            prompt: task.prompt_id.clone(),
            run: "grandchild-run".into(),
            has_answer: true,
            cancelled: false,
            now: now + 1,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    assert_eq!(task.state, ExecutionState::Done);

    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(None);

    let runtime = f.runtime.clone();
    let task_for_announce = task.clone();
    let announce = tokio::spawn(async move {
        runtime
            .announce_child_finished(&task_for_announce, None, None)
            .await
    });

    let seq = tokio::time::timeout(std::time::Duration::from_secs(5), reached)
        .await
        .expect("announce_child_finished reaches admission")
        .expect("reached sequence");

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let _ = release.send(());

    let result = announce.await.expect("announce join");
    assert!(
        result.is_ok(),
        "announce_child_finished racing sweep must not fail: {result:?}"
    );
    let current = inbox_event(&f, seq);
    assert!(
        matches!(
            current.state.as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "child_finished event must be delivered once: {current:?}"
    );
    assert!(
        !has_already_admitted_notice(&f, &f.child),
        "no false already-admitted notice in the pane"
    );
}

#[tokio::test]
async fn row2597_deadline_notice_against_sweep_delivers_once_without_error() {
    let f = Fixture::with_child_provider("dev-stub");
    let grandchild = spawn_child_under(&f, &f.child);
    let now = crate::session::unix_epoch_ms();
    let deadline = crate::local::AgentDeadline {
        session_id: f.room.clone(),
        agent_id: grandchild.id().into(),
        deadline_ms: now.saturating_sub(1_000),
        state: crate::local::AgentDeadlineState::Reached,
        reached_at_ms: Some(now.saturating_sub(1_000)),
        stopped_at_ms: None,
    };

    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(None);

    let runtime = f.runtime.clone();
    let deadline_clone = deadline.clone();
    let notify =
        tokio::spawn(async move { runtime.send_limit_ended_notice(&deadline_clone).await });

    let seq = tokio::time::timeout(std::time::Duration::from_secs(5), reached)
        .await
        .expect("send_limit_ended_notice reaches admission")
        .expect("reached sequence");

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let _ = release.send(());

    let result = notify.await.expect("notify join");
    assert!(
        result.is_ok(),
        "deadline notice racing sweep must not fail: {result:?}"
    );
    let current = inbox_event(&f, seq);
    assert!(
        matches!(
            current.state.as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "deadline notice event must be delivered once: {current:?}"
    );
    assert!(
        !has_already_admitted_notice(&f, &f.child),
        "no false already-admitted notice in the pane"
    );
}

#[tokio::test]
async fn row2597_decision_holder_settle_done_turn_against_sweep_delivers_once_without_notice() {
    let f = Fixture::with_child_provider("dev-stub");
    let interaction_id = "row2597-decision-done-race";
    let mut pending = PendingInteraction::for_test();
    pending.session_id = f.room.clone();
    pending.holder = DecisionHolder::Agent(f.child.clone());
    pending.holder_tenure = 1;
    f.runtime
        .owned
        .pending_interactions
        .write()
        .insert(interaction_id.to_owned(), pending);

    let occ = format!("child-decision-{interaction_id}-{}-1", f.child);
    let mut decision_event = occurrence(
        &f.room,
        &f.child,
        interaction_id,
        &occ,
        CHILD_DECISION_EVENT,
        serde_json::json!({
            "interaction_id": interaction_id,
            "kind": "permission",
            "question": "Allow test action?",
        }),
    );
    decision_event.urgent = true;
    let Outcome::Event(ev) = f
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(decision_event))
        .unwrap()
    else {
        panic!("decision event")
    };

    // Exercises decision_holder.rs:1176-1183, which spawns inbox delivery and schedules a sweep
    // back-to-back for the same (session, agent).
    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(Some(ev.sequence));

    f.runtime
        .settle_done_turn_decisions(&f.room, &f.child, "ended-child-task", "ended-child-prompt")
        .await
        .unwrap();

    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), reached)
            .await
            .expect("first caller reaches admission")
            .expect("reached sequence"),
        ev.sequence
    );

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let _ = release.send(());
    f.runtime.in_flight_inbox_deliveries.wait_until_idle().await;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let current = loop {
        let ev = inbox_event(&f, ev.sequence);
        if ev.state != "submitting" || tokio::time::Instant::now() >= deadline {
            break ev;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(
        matches!(
            current.state.as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "decision wake must be delivered once: {current:?}"
    );
    assert!(
        !has_already_admitted_notice(&f, &f.child),
        "decision_holder.rs:1176-1183 race must not emit an already-admitted notice"
    );
}

#[tokio::test]
async fn row2597_attempt_urgent_message_across_bind_phone_inbox_gap_returns_true_state_and_no_notice(
) {
    let f = Fixture::with_child_provider("dev-stub");
    let urgent = f.message("row2597-urgent-gap", true, false);

    // Pauses after bind_phone_inbox (agent_inbox_delivery.rs:524-533) and before durable Attempt.
    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(Some(urgent.sequence));

    let runtime = f.runtime.clone();
    let event_clone = urgent.clone();
    let attempt_task =
        tokio::spawn(async move { runtime.attempt_urgent_agent_message(&event_clone).await });

    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), reached)
            .await
            .expect("urgent delivery reaches post-bind_phone_inbox admission")
            .expect("reached sequence"),
        urgent.sequence
    );

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let _ = release.send(());

    let attempt = attempt_task.await.expect("attempt join");
    assert!(
        !matches!(attempt, UrgentDeliveryAttempt::Failed(_)),
        "concurrent urgent delivery must never fail: {attempt:?}"
    );
    let receipt = f
        .runtime
        .urgent_agent_message_receipt(&urgent, &attempt)
        .unwrap();
    let status = receipt["status"].as_str().unwrap_or("");
    assert!(
        matches!(
            status,
            "started" | "steered" | "already_delivered" | "queued"
        ),
        "urgent receipt must report delivered/in-flight state, never undelivered: {receipt:?}"
    );
    assert!(
        !has_already_admitted_notice(&f, &f.child),
        "spawn_agent_inbox_delivery loser must not emit an already-admitted notice"
    );
}

#[tokio::test]
async fn row2597_two_urgent_messages_preserve_fifo_order_and_second_does_not_hang_behind_in_flight()
{
    let f = Fixture::with_child_provider("dev-stub");
    let first = f.message("row2597-fifo-1", true, false);
    let second = f.message("row2597-fifo-2", true, false);

    // Pause a caller delivering `second` (or `first`) while `first` is already in-flight
    // (`submitting`, as during a slow remote/leased delivery).
    let (reached, release) = f
        .runtime
        .in_flight_inbox_deliveries
        .pause_next_attempt(Some(first.sequence));
    let runtime = f.runtime.clone();
    let room = f.room.clone();
    let child = f.child.clone();
    let racer = tokio::spawn(async move {
        runtime
            .deliver_agent_inbox_with_outcome(&room, &child)
            .await
    });
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), reached)
            .await
            .expect("racer reaches admission")
            .expect("reached sequence"),
        first.sequence
    );

    // Simulate an already-admitted in-flight delivery of `first` (with no in-memory flight
    // finishing yet, matching a slow leased delivery).
    let first_prompt = first.transport_prompt_id(false);
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: first.sequence,
            prompt: first_prompt.clone(),
            target: None,
            run: None,
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: first.sequence,
        })
        .unwrap();

    // Release the racing caller: it must return promptly with HandedOff (never hang, never error),
    // and `second` must NOT overtake `first` while `first` is in flight.
    let _ = release.send(());
    let raced_outcome = tokio::time::timeout(std::time::Duration::from_secs(2), racer)
        .await
        .expect("loser must not hang behind an in-flight delivery")
        .expect("racer join")
        .expect("loser must not fail with already-admitted");
    assert_eq!(raced_outcome, InboxDeliveryOutcome::HandedOff);
    assert_eq!(
        inbox_event(&f, second.sequence).state,
        "pending",
        "second message must stay pending behind in-flight first message (FIFO)"
    );

    // A fresh caller arriving while `first` is still `submitting` also returns HandedOff promptly.
    let while_in_flight = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        f.runtime
            .deliver_agent_inbox_with_outcome(&f.room, &f.child),
    )
    .await
    .expect("second caller must not hang")
    .expect("second caller must not error");
    assert_eq!(while_in_flight, InboxDeliveryOutcome::HandedOff);
    assert_eq!(inbox_event(&f, second.sequence).state, "pending");

    // Once `first` settles (`accepted`), `second` is delivered next in FIFO order.
    f.runtime
        .record_agent_delivery_receipt(&f.room, &f.child, first.sequence, "accepted")
        .unwrap();
    f.runtime
        .deliver_agent_inbox_with_outcome(&f.room, &f.child)
        .await
        .unwrap();
    assert!(
        matches!(
            inbox_event(&f, second.sequence).state.as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "second message must deliver after first settles: {:?}",
        inbox_event(&f, second.sequence)
    );
    assert!(
        first.sequence < second.sequence,
        "FIFO sequence order preserved"
    );
}

#[tokio::test]
async fn row2597_real_failure_still_arrives_as_failure() {
    // 1. Ended deadline refusal still returns an error and surfaces as undelivered.
    let f = Fixture::with_child_provider("dev-stub");
    let msg = f.message("row2597-deadline-fail", true, false);
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            "local",
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.child.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    let err = f
        .runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .expect_err("ended deadline must still refuse delivery");
    assert!(
        crate::error::is_agent_deadline_refusal(&err),
        "expected deadline refusal, got: {err}"
    );
    let attempt = f.runtime.attempt_urgent_agent_message(&msg).await;
    assert!(
        matches!(attempt, UrgentDeliveryAttempt::Failed(_)),
        "deadline refusal must stay a real failure: {attempt:?}"
    );

    // 2. Real start failure (missing workspace directory) still returns an error.
    let f2 = Fixture::with_child_provider("dev-stub");
    let moved = f2.remove_workspace();
    let _msg2 = f2.message("row2597-start-fail", true, false);
    let start_err = f2
        .runtime
        .deliver_agent_inbox(&f2.room, &f2.child)
        .await
        .expect_err("missing workspace must still fail delivery");
    assert!(
        start_err.to_string().contains("does not exist"),
        "expected missing workspace error, got: {start_err}"
    );
    std::fs::rename(&moved, f2._worktree.path()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damaged_earlier_row_does_not_spin_lifecycle_sweep() {
    let f = Fixture::with_child_provider("dev-stub");
    let _ordinary = f.request("ordinary-front-row");
    let damaged = f.message("damaged-behind-row", false, false);
    {
        let conn = rusqlite::Connection::open(f.runtime.owned.durable_state_store.path()).unwrap();
        conn.execute(
            "UPDATE agent_inbox SET payload = '{not-json' WHERE sequence = ?1",
            rusqlite::params![damaged.sequence as i64],
        )
        .unwrap();
    }

    // 1. Direct delivery hitting EarlierMustSettle { in_flight: false } must not schedule an
    //    immediate lifecycle sweep; the normal periodic sweep interval handles retries.
    let direct_before = f.runtime.lifecycle_sweeps.runs();
    let outcome = f
        .runtime
        .deliver_agent_inbox_with_outcome(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(outcome, InboxDeliveryOutcome::HandedOff);
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let direct_sweeps = f
        .runtime
        .lifecycle_sweeps
        .runs()
        .saturating_sub(direct_before);

    // 2. One scheduled sweep must run once and stop, never re-scheduling itself in a tight loop.
    let before = f.runtime.lifecycle_sweeps.runs();
    f.runtime.schedule_agent_lifecycle_sweep();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let sweeps = f.runtime.lifecycle_sweeps.runs().saturating_sub(before);

    // Clear the damaged row before teardown so a failing RED run stops spinning cleanly.
    {
        let conn = rusqlite::Connection::open(f.runtime.owned.durable_state_store.path()).unwrap();
        conn.execute(
            "DELETE FROM agent_inbox WHERE sequence = ?1",
            rusqlite::params![damaged.sequence as i64],
        )
        .unwrap();
    }
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        f.runtime.wait_for_lifecycle_sweeps_idle(),
    )
    .await;

    assert_eq!(
        direct_sweeps, 0,
        "EarlierMustSettle {{ in_flight: false }} must not schedule an immediate lifecycle sweep (ran {direct_sweeps} sweeps)"
    );
    assert_eq!(
        sweeps, 1,
        "a damaged row behind an ordinary one must run one sweep and wait for the normal pause (ran {sweeps} sweeps in 600ms)"
    );
}
