// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3045 (tracker #1991): an agent that arms a timer and ends its turn without calling
//! `chariox.events.yield` still writes one `chariox.wait` row, closes it in place with the right
//! duration when the timer fires or when the owner stops it, persists it across reloads and
//! kernel restarts, never duplicates yielded waits, and writes nothing when a timer is armed and
//! cancelled inside the same turn.
use super::*;

fn arm_timer(
    f: &Fixture,
    task: &AgentTaskExecution,
    id: &str,
    label: &str,
    created_at_ms: u64,
    due_at_ms: u64,
    interval_ms: Option<u64>,
) -> AgentWake {
    let mut wake = f.wake(task, id);
    wake.kind = "timer".into();
    wake.label = label.into();
    wake.state = "scheduled".into();
    wake.created_at_ms = created_at_ms;
    wake.next_due_ms = Some(due_at_ms);
    wake.interval_ms = interval_ms;
    f.runtime.arm_wake_source(task, &wake).unwrap();
    f.store().agent_wake(id).unwrap().unwrap()
}

async fn finish_turn_with_answer(f: &Fixture) -> AgentTaskExecution {
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let prompt = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .unwrap();
    let Outcome::Settled { task, correction } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: prompt.id().into(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("turn should settle");
    };
    f.runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &f.agent)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(Some((task.clone(), correction)), &prompt)
        .await
        .unwrap();
    task
}

fn load_wait_rows(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
) -> Vec<(u64, String, serde_json::Value)> {
    runtime
        .owned
        .operational_history_store
        .load_session_events(room, Some(agent))
        .unwrap()
        .into_iter()
        .filter_map(|event| {
            let entry = event.to_session_history_entry()?;
            let key = entry.merge_key.clone()?;
            (entry.kind == crate::history::SessionHistoryEntryKind::ProviderTool
                && key.starts_with("wait:"))
            .then(|| {
                (
                    event.sequence,
                    key,
                    serde_json::from_str(&entry.text).unwrap(),
                )
            })
        })
        .collect()
}

#[tokio::test]
async fn row3045_detached_timer_writes_one_wait_row_and_fire_closes_it_in_place() {
    let f = fixture("row3045-detached-timer-fire", true).await;
    let task = f.begin(&f.prompt_id);
    let t0 = crate::session::unix_epoch_ms().saturating_sub(15_000);
    let due = t0 + 10_000;
    let wake = arm_timer(&f, &task, "timer-check-build", "check build", t0, due, None);

    let settled = finish_turn_with_answer(&f).await;
    assert_eq!(settled.state, ExecutionState::Done);
    assert!(settled.wait.is_none());

    let waiting = f.wait_rows();
    assert_eq!(
        waiting.len(),
        1,
        "one detached timer wait, one row: {waiting:?}"
    );
    let (seq, key, row) = &waiting[0];
    assert_eq!(row["tool"], "chariox.wait", "{row}");
    assert_eq!(row["status"], "running", "{row}");
    assert_eq!(row["work_id"], task.task_id, "{row}");
    assert_eq!(row["started_at_ms"], t0, "{row}");
    assert_eq!(row["input"]["reason"], "check build", "{row}");
    assert_eq!(row["input"]["deadline_ms"], due, "{row}");
    assert!(row["finished_at_ms"].is_null(), "{row}");

    // An urgent message while the timer is still running must neither close the wait row nor add a second one.
    let msg_seq = f.occur_urgency(
        "peer-agent",
        "peer-ping",
        "message",
        serde_json::json!({"text": "status?"}),
        true,
    );
    f.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    f.until_delivered(msg_seq).await;
    let still_waiting = f.wait_rows();
    assert_eq!(still_waiting.len(), 1, "{still_waiting:?}");
    assert_eq!(
        still_waiting[0].2["status"], "running",
        "{}",
        still_waiting[0].2
    );

    // End the peer message turn so the timer fire can start a clean turn.
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();

    let fired_at = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::FireWakes { now: fired_at })
        .unwrap();
    let timer_event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id)
        .expect("timer fire enqueues inbox event");
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    f.until_delivered(timer_event.sequence).await;

    let closed = f.wait_rows();
    assert_eq!(
        closed.len(),
        1,
        "fire updates the same row in place: {closed:?}"
    );
    let (closed_seq, closed_key, closed_row) = &closed[0];
    assert_eq!((closed_seq, closed_key), (seq, key));
    assert_eq!(closed_row["status"], "completed", "{closed_row}");
    assert_eq!(
        closed_row["woken_by"]["kind"], "source_completed",
        "{closed_row}"
    );
    assert_eq!(closed_row["woken_by"]["source_id"], wake.id, "{closed_row}");
    assert_eq!(closed_row["started_at_ms"], t0, "{closed_row}");
    let finished = closed_row["finished_at_ms"].as_u64().unwrap();
    assert!(
        finished >= due,
        "duration must cover the wait ({t0} -> {finished}, due {due}): {closed_row}"
    );
}

#[tokio::test]
async fn row3045_detached_timer_stopped_by_cancel_wake_or_stop_closes_wait_row_as_cancelled() {
    // Case A: owner clicks X on the Waiting row (CancelAgentWake).
    {
        let f = fixture("row3045-cancel-wake", true).await;
        let task = f.begin(&f.prompt_id);
        let t0 = crate::session::unix_epoch_ms().saturating_sub(5_000);
        let wake = arm_timer(
            &f,
            &task,
            "timer-cancel-wake",
            "wait for CI",
            t0,
            t0 + 60_000,
            None,
        );
        let settled = finish_turn_with_answer(&f).await;
        assert_eq!(settled.state, ExecutionState::Done);

        let before = f.wait_rows();
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!(before[0].2["status"], "running", "{}", before[0].2);

        owner_cancel(&f, &wake.id).await;

        let after = f.wait_rows();
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!((after[0].0, &after[0].1), (before[0].0, &before[0].1));
        assert_eq!(after[0].2["status"], "completed", "{}", after[0].2);
        assert_eq!(
            after[0].2["woken_by"]["kind"], "cancelled",
            "{}",
            after[0].2
        );
        assert!(
            after[0].2["finished_at_ms"].as_u64().unwrap() >= t0,
            "{}",
            after[0].2
        );
    }

    // Case B: owner presses Stop on the agent pane (end_parked_agent_tasks -> CancelTask).
    {
        let f = fixture("row3045-pane-stop", true).await;
        let task = f.begin(&f.prompt_id);
        let t0 = crate::session::unix_epoch_ms().saturating_sub(5_000);
        let _wake = arm_timer(
            &f,
            &task,
            "timer-pane-stop",
            "wait for deploy",
            t0,
            t0 + 60_000,
            None,
        );
        let settled = finish_turn_with_answer(&f).await;
        assert_eq!(settled.state, ExecutionState::Done);

        let before = f.wait_rows();
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!(before[0].2["status"], "running", "{}", before[0].2);

        let attachment_id = f
            .runtime
            .owned
            .attachment_store
            .list_session_attachment_ids(&f.room)
            .into_iter()
            .next()
            .unwrap();
        f.runtime
            .end_parked_agent_tasks(&f.room, &attachment_id, &f.agent, None)
            .await
            .unwrap();

        let after = f.wait_rows();
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!((after[0].0, &after[0].1), (before[0].0, &before[0].1));
        assert_eq!(after[0].2["status"], "completed", "{}", after[0].2);
        assert_eq!(
            after[0].2["woken_by"]["kind"], "cancelled",
            "{}",
            after[0].2
        );
    }

    // Case C: two detached timers on one turn -> cancelling only the first keeps the row running;
    // cancelling the second closes that same single row as cancelled.
    {
        let f = fixture("row3045-two-timers-cancel", true).await;
        let task = f.begin(&f.prompt_id);
        let t0 = crate::session::unix_epoch_ms().saturating_sub(5_000);
        let w1 = arm_timer(&f, &task, "timer-one", "first check", t0, t0 + 30_000, None);
        let w2 = arm_timer(
            &f,
            &task,
            "timer-two",
            "second check",
            t0 + 100,
            t0 + 60_000,
            None,
        );
        let settled = finish_turn_with_answer(&f).await;
        assert_eq!(settled.state, ExecutionState::Done);

        let before = f.wait_rows();
        assert_eq!(
            before.len(),
            1,
            "two timers in one turn still write one wait row: {before:?}"
        );

        owner_cancel(&f, &w1.id).await;
        let mid = f.wait_rows();
        assert_eq!(mid.len(), 1, "{mid:?}");
        assert_eq!(
            mid[0].2["status"], "running",
            "second timer is still live: {}",
            mid[0].2
        );

        owner_cancel(&f, &w2.id).await;
        let after = f.wait_rows();
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!((after[0].0, &after[0].1), (before[0].0, &before[0].1));
        assert_eq!(after[0].2["status"], "completed", "{}", after[0].2);
        assert_eq!(
            after[0].2["woken_by"]["kind"], "cancelled",
            "{}",
            after[0].2
        );
    }
}

#[tokio::test]
async fn row3045_timer_armed_and_cancelled_in_same_turn_writes_no_wait_row() {
    let f = fixture("row3045-same-turn-cancel", true).await;
    let task = f.begin(&f.prompt_id);
    let t0 = crate::session::unix_epoch_ms();
    let wake = arm_timer(
        &f,
        &task,
        "timer-ephemeral",
        "never waited",
        t0,
        t0 + 60_000,
        None,
    );

    f.runtime
        .cancel_agent_wake(&wake, &task.task_id, Some(&task.prompt_id))
        .await
        .unwrap();

    let settled = finish_turn_with_answer(&f).await;
    assert_eq!(settled.state, ExecutionState::Done);
    assert!(
        f.wait_rows().is_empty(),
        "a timer armed and removed inside the same turn must write nothing: {:?}",
        f.wait_rows()
    );
}

#[tokio::test]
async fn row3045_detached_timer_wait_row_survives_restart_and_closes_after_restart() {
    let worktree = crate::test_support::TestWorktree::new("row3045-restart");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (session_id, agent_id, wake_id, task_id, t0, due, before_seq, before_key) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-row3045-restart",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "set a timer and end turn",
                Vec::new(),
            )
            .unwrap()
        else {
            panic!("prompt starts immediately");
        };
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let Outcome::Task(task) = runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.id().into(),
                run: Some(run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("begin task");
        };
        let t0 = crate::session::unix_epoch_ms().saturating_sub(15_000);
        let due = t0 + 10_000;
        let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
            &task,
            "timer",
            "after restart check".into(),
            t0,
        );
        wake.state = "scheduled".into();
        wake.next_due_ms = Some(due);
        runtime.arm_wake_source(&task, &wake).unwrap();
        let Outcome::Settled {
            task: settled,
            correction,
        } = runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.id().into(),
                run: run.id().into(),
                has_answer: true,
                cancelled: false,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("turn should settle");
        };
        assert_eq!(settled.state, ExecutionState::Done);
        let live_session = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&live_session, agent.id())
            .unwrap();
        runtime
            .finish_agent_task_settlement(Some((settled, correction)), &prompt)
            .await
            .unwrap();
        let rows = load_wait_rows(&runtime, session.id(), agent.id());
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].2["status"], "running", "{}", rows[0].2);
        (
            session.id().to_string(),
            agent.id().to_string(),
            wake.id,
            task.task_id,
            t0,
            due,
            rows[0].0,
            rows[0].1.clone(),
        )
    };

    // Cold-restart #1: running wait row must survive, then close in place when the timer fires.
    {
        let restarted_app = Arc::new(Mutex::new(
            crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
        ));
        let restarted = owned_runtime_state(&restarted_app).await;
        let rows = load_wait_rows(&restarted, &session_id, &agent_id);
        assert_eq!(rows.len(), 1, "wait row survives restart: {rows:?}");
        assert_eq!(rows[0].1, before_key);
        assert_eq!(rows[0].2["status"], "running", "{}", rows[0].2);

        let now = crate::session::unix_epoch_ms();
        restarted
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::FireWakes { now })
            .unwrap();
        let event = restarted
            .owned
            .durable_state_store
            .agent_inbox(&session_id, &agent_id, 0)
            .unwrap()
            .into_iter()
            .find(|e| e.source_id == wake_id)
            .expect("timer fire event after restart");
        let waiting = restarted.owned.waiting_tasks(&session_id, &agent_id);
        let Outcome::Event(attempt) = restarted
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Attempt {
                room: session_id.clone(),
                agent: agent_id.clone(),
                sequence: event.sequence,
                prompt: "prompt-after-restart".into(),
                target: None,
                run: None,
                now,
                work: None,
                through: event.sequence,
            })
            .unwrap()
        else {
            panic!("attempt")
        };
        restarted.owned.record_woken_waits(&waiting, &attempt);

        let closed = load_wait_rows(&restarted, &session_id, &agent_id);
        assert_eq!(closed.len(), 1, "{closed:?}");
        assert_eq!((closed[0].0, &closed[0].1), (before_seq, &before_key));
        assert_eq!(closed[0].2["work_id"], task_id, "{}", closed[0].2);
        assert_eq!(closed[0].2["status"], "completed", "{}", closed[0].2);
        assert_eq!(
            closed[0].2["woken_by"]["kind"], "source_completed",
            "{}",
            closed[0].2
        );
        assert_eq!(closed[0].2["started_at_ms"], t0, "{}", closed[0].2);
        assert!(
            closed[0].2["finished_at_ms"].as_u64().unwrap() >= due,
            "{}",
            closed[0].2
        );
    }

    // Cold-restart #2: completed "Waited ..." row must still be there after another restart.
    {
        let restarted_app = Arc::new(Mutex::new(
            crate::test_support::bootstrap_after_test_owner_exit(config).await,
        ));
        let restarted = owned_runtime_state(&restarted_app).await;
        let persisted = load_wait_rows(&restarted, &session_id, &agent_id);
        assert_eq!(persisted.len(), 1, "{persisted:?}");
        assert_eq!((persisted[0].0, &persisted[0].1), (before_seq, &before_key));
        assert_eq!(persisted[0].2["status"], "completed", "{}", persisted[0].2);
        assert_eq!(
            persisted[0].2["woken_by"]["kind"], "source_completed",
            "{}",
            persisted[0].2
        );
    }
}

#[tokio::test]
async fn row3045_yield_on_timer_writes_one_wait_row_never_two() {
    let f = fixture("row3045-yield-timer-once", true).await;
    let task = f.begin(&f.prompt_id);
    let t0 = crate::session::unix_epoch_ms().saturating_sub(15_000);
    let due = t0 + 10_000;
    let wake = arm_timer(&f, &task, "timer-yielded", "yielded timer", t0, due, None);
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(t0 + 60_000),
            reason: "Wait for timer".into(),
            now: t0,
        })
        .unwrap();

    let settled = finish_turn_with_answer(&f).await;
    assert_eq!(settled.state, ExecutionState::Waiting);

    let before = f.wait_rows();
    assert_eq!(
        before.len(),
        1,
        "yield on timer must write exactly one row: {before:?}"
    );

    f.store()
        .agent_lifecycle(Operation::FireWakes {
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let timer_event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id)
        .expect("timer fire event");
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    f.until_delivered(timer_event.sequence).await;

    let after = f.wait_rows();
    assert_eq!(after.len(), 1, "never two rows: {after:?}");
    assert_eq!((after[0].0, &after[0].1), (before[0].0, &before[0].1));
    assert_eq!(after[0].2["status"], "completed", "{}", after[0].2);
}

#[tokio::test]
async fn row3045_detached_timer_refused_wake_reopens_and_closes_on_retry() {
    let f = fixture("row3045-refused-wake", true).await;
    let task = f.begin(&f.prompt_id);
    let t0 = crate::session::unix_epoch_ms().saturating_sub(15_000);
    let wake = arm_timer(
        &f,
        &task,
        "timer-refused",
        "retry check",
        t0,
        t0 + 10_000,
        None,
    );
    let settled = finish_turn_with_answer(&f).await;
    assert_eq!(settled.state, ExecutionState::Done);
    assert_eq!(f.wait_rows().len(), 1);

    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::FireWakes { now })
        .unwrap();
    let sequence = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id)
        .unwrap()
        .sequence;

    let waiting = f.runtime.owned.waiting_tasks(&f.room, &f.agent);
    let Outcome::Event(attempt) = f
        .store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence,
            prompt: "prompt-wake-1".into(),
            target: None,
            run: None,
            now,
            work: None,
            through: sequence,
        })
        .unwrap()
    else {
        panic!("attempt")
    };
    f.runtime.owned.record_woken_waits(&waiting, &attempt);
    assert_eq!(f.wait_rows()[0].2["status"], "completed");

    f.runtime
        .record_agent_delivery_receipt(&f.room, &f.agent, sequence, "rejected")
        .unwrap();
    let reopened = f.wait_rows();
    assert_eq!(reopened.len(), 1, "{reopened:?}");
    assert_eq!(reopened[0].2["status"], "running", "{}", reopened[0].2);
    assert!(reopened[0].2["woken_by"].is_null(), "{}", reopened[0].2);

    let Outcome::Event(retry) = f
        .store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence,
            prompt: "prompt-wake-2".into(),
            target: None,
            run: None,
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: sequence,
        })
        .unwrap()
    else {
        panic!("retry attempt")
    };
    f.runtime.owned.record_woken_waits(&waiting, &retry);
    let final_rows = f.wait_rows();
    assert_eq!(final_rows.len(), 1, "{final_rows:?}");
    assert_eq!(
        final_rows[0].2["status"], "completed",
        "{}",
        final_rows[0].2
    );
    assert_eq!(
        final_rows[0].2["woken_by"]["kind"], "source_completed",
        "{}",
        final_rows[0].2
    );
}

#[tokio::test]
async fn row3045_cancel_done_detached_timer_preserves_unread_output_dot() {
    let f = fixture("row3045-cancel-preserves-unread", true).await;
    let task = f.begin(&f.prompt_id);
    let t0 = crate::session::unix_epoch_ms().saturating_sub(5_000);
    let wake = arm_timer(
        &f,
        &task,
        "timer-preserve-unread",
        "wait for deploy",
        t0,
        t0 + 60_000,
        None,
    );
    let settled = finish_turn_with_answer(&f).await;
    assert_eq!(settled.state, ExecutionState::Done);

    // Simulate a newer turn producing unread output at sequence 99 while Turn 1's detached timer
    // is still live.
    f.runtime
        .owned
        .session_store
        .note_agent_output_sequence(&f.room, &f.agent, 99)
        .unwrap();
    let before_session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(
        before_session.agent_has_unread_output(crate::session::DEFAULT_LOCAL_USER_ID, &f.agent),
        "newer unread output must show the blue dot before cancelling Turn 1's timer"
    );

    owner_cancel(&f, &wake.id).await;

    let rows = f.wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].2["status"], "completed", "{}", rows[0].2);
    assert_eq!(rows[0].2["woken_by"]["kind"], "cancelled", "{}", rows[0].2);

    let mut after_session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(
        after_session.agent_has_unread_output(crate::session::DEFAULT_LOCAL_USER_ID, &f.agent),
        "cancelling a Done turn's detached timer must never erase a newer turn's unread dot"
    );
    assert!(
        !after_session.note_agent_output_sequence(&f.agent, 99),
        "cancelling a Done turn's detached timer must not clear or regress latest_output_sequence (99)"
    );
}

#[tokio::test]
async fn row3045_done_turn_wait_rows_never_scan_retained_finished_wakes() {
    let f = fixture("row3045-no-finished-wake-scan", true).await;

    // Seed a retained finished wake row (`state = "fired"`) whose payload is valid JSON for the
    // partial-index predicate (`json_extract(payload,'$.state')`) but not a full `AgentWake`.
    // `agent_live_wakes_for_agent` (using `agent_wakes_room_armed`) never touches it; a full
    // `agent_wakes(...)` scan decodes it and fails.
    let db = rusqlite::Connection::open(f.store().path()).unwrap();
    db.execute(
        "INSERT INTO agent_wakes(id, task_id, room_id, agent_id, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            "finished-sentinel-wake",
            "earlier-finished-task",
            &f.room,
            &f.agent,
            r#"{"state":"fired"}"#,
        ],
    )
    .unwrap();

    // Part A: Done turn with a live detached timer uses the armed-wake partial index (one pass,
    // never scanning retained finished wakes).
    let task = f.begin(&f.prompt_id);
    let t0 = crate::session::unix_epoch_ms().saturating_sub(5_000);
    let _wake = arm_timer(
        &f,
        &task,
        "timer-armed-index",
        "indexed check",
        t0,
        t0 + 60_000,
        None,
    );
    let settled = finish_turn_with_answer(&f).await;
    assert_eq!(settled.state, ExecutionState::Done);
    let rows = f.wait_rows();
    assert_eq!(
        rows.len(),
        1,
        "detached timer wait row must be written via armed-wake partial index without scanning finished wakes: {rows:?}"
    );
    assert_eq!(rows[0].2["status"], "running", "{}", rows[0].2);

    // Part B: Plain Done turn with no timer obligations short-circuits before querying SQLite or
    // writing any wait row (even if SQLite holds a live timer under that task_id).
    let task2 = f.begin("prompt-plain-done-shortcircuit");
    let t2 = crate::session::unix_epoch_ms().saturating_sub(2_000);
    let _wake2 = arm_timer(
        &f,
        &task2,
        "timer-not-in-obligations",
        "unseen",
        t2,
        t2 + 60_000,
        None,
    );
    let Outcome::Settled {
        task: mut plain_done,
        ..
    } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task2.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("settle task2");
    };
    plain_done.obligations.clear();
    f.runtime.owned.record_wait_started(&plain_done);
    let rows_after_plain = f.wait_rows();
    assert_eq!(
        rows_after_plain.len(),
        1,
        "a plain Done turn with no timer obligations must short-circuit without touching SQLite: {rows_after_plain:?}"
    );
}
