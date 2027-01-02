// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 777: a finished task publishes without waiting behind an unrelated running prompt of the
//! same child, an expired wait still tells the parent, two tasks finishing in opposite order both
//! tell the parent (row 2147), and any notice arriving a minute or more after its turn ended leads
//! with one plain line joined with row 1854 and row 1892 notes.
use super::watch_open::child_fixture;
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};

fn record_settled_answer(f: &Fixture, prompt_id: &str, text: &str, settled_at_ms: u64) {
    let history = &f.runtime.owned.operational_history_store;
    let mut prompt = crate::history::SessionHistoryEntry::user_prompt(
        &f.room,
        prompt_id,
        &f.agent,
        "do the work",
    );
    prompt.merge_key = Some(format!("prompt:{prompt_id}"));
    let output = crate::history::SessionHistoryEntry::provider_output(
        &f.room,
        &f.run,
        Some(&f.agent),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some(format!("answer:{prompt_id}")),
        text,
    );
    for entry in [prompt, output] {
        history
            .append_transcript(&entry, Default::default())
            .unwrap();
    }
    history
        .append_prompt_settlement(
            false,
            &f.room,
            &f.agent,
            prompt_id,
            None,
            settled_at_ms,
            "completed",
            None,
        )
        .unwrap();
}

async fn wait_for_child_finished(
    f: &Fixture,
    task_id: &str,
) -> crate::durable_state::agent_lifecycle::InboxEvent {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(event) = f
                .child_finished()
                .into_iter()
                .find(|event| event.payload["child_task_id"] == task_id)
            {
                return event;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected child_finished for {task_id}"))
}

/// Row 777: an already-Done task publishes immediately even while an unrelated later prompt of the
/// same child is actively running (only its own prompt or its outcome turn may hold it back).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_done_task_publishes_while_an_unrelated_prompt_runs() {
    let f = child_fixture("row777-other-prompt").await;
    // The fixture already has an active prompt (`f.prompt_id`), which plays the role of the
    // child's unrelated currently-running turn.
    let earlier = f.begin("earlier-turn");
    let now = crate::session::unix_epoch_ms();
    record_settled_answer(&f, &earlier.prompt_id, "Earlier work done.", now);
    let Outcome::Settled { task: settled, .. } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: earlier.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled");
    };
    assert_eq!(settled.state, ExecutionState::Done);
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent)
            .map(|prompt| prompt.id().to_owned()),
        Some(f.prompt_id.clone()),
        "an unrelated prompt is actively running on the same child"
    );

    f.runtime.publish_due_finished_tasks();
    let event = wait_for_child_finished(&f, &earlier.task_id).await;
    assert_eq!(
        event.payload["public_answer"]["excerpt"],
        "Earlier work done."
    );
    assert!(
        event.payload.get("note").is_none(),
        "a fresh finish gets no late-notice line: {}",
        event.payload
    );
    assert_eq!(event.payload["child_room_id"], f.room);
    assert_eq!(event.payload["worked_since"], true);
    assert_eq!(event.payload["quiet"], true);
    f.runtime.task_work_settled().await;
}

/// Row 777: an expired wait still tells the parent (never silenced), publishes while another prompt
/// runs, and carries one plain late-notice line at the top of the wake prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_expired_wait_publishes_with_late_age_line_while_another_prompt_runs() {
    let f = child_fixture("row777-expired-wait").await;
    let now = crate::session::unix_epoch_ms();
    let ten_minutes_ago = now.saturating_sub(10 * 60_000);
    let earlier = f.begin("expired-turn");
    record_settled_answer(
        &f,
        &earlier.prompt_id,
        "Waiting for build.",
        ten_minutes_ago,
    );
    // Use a deadline-only non-wake registration so `agent_finished_tasks_due` reaches
    // `finished_task_ready` (live wakes remain excluded until the wake itself terminates).
    f.store()
        .agent_lifecycle(Operation::Subscribe {
            task: earlier.task_id.clone(),
            prompt: earlier.prompt_id.clone(),
            registration: crate::durable_state::agent_lifecycle::Registration {
                id: "reg-expired-deadline".into(),
                task_id: earlier.task_id.clone(),
                source_id: "peer-source".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: earlier.task_id.clone(),
            prompt: earlier.prompt_id.clone(),
            registrations: vec!["reg-expired-deadline".into()],
            cursor: 0,
            deadline: Some(ten_minutes_ago + 60_000),
            reason: "wait for peer".into(),
            now: ten_minutes_ago,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: earlier.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: ten_minutes_ago,
        })
        .unwrap();
    assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Waiting);

    // Expire the wait via deadline_reached settled + sweep (leaving the fixture's unrelated
    // `f.prompt_id` actively running on the child).
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now: ten_minutes_ago + 120_000,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    let timeout_event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "deadline_reached")
        .expect("deadline_reached emitted");
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: timeout_event.sequence,
            handled: true,
            now,
            reader: None,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    let expired = f.task(&earlier.task_id);
    assert_eq!(expired.state, ExecutionState::Done);
    assert_eq!(
        expired.reason,
        crate::durable_state::agent_lifecycle::EXPIRED_WAIT_DEADLINE_REASON
    );
    assert!(
        f.store()
            .agent_wakes(Some(&f.room), Some(&f.agent))
            .unwrap()
            .is_empty(),
        "no live wake row holds the expired wait out of agent_finished_tasks_due"
    );

    f.runtime.publish_due_finished_tasks();
    let event = wait_for_child_finished(&f, &earlier.task_id).await;
    let note = event.payload["note"]
        .as_str()
        .expect("late expired wait carries a single plain age note");
    assert!(!note.contains('\n'), "note must be one single line: {note}");
    assert!(
        note.starts_with("This turn ended 10 minutes ago (")
            && note.contains("waited")
            && note.contains("worked on since"),
        "{note}"
    );
    let wake_text = f
        .runtime
        .inline_wake(&f.room, f.parent.as_ref().unwrap(), &event, &[], 0)
        .unwrap()
        .text;
    let quoted_lines: Vec<&str> = wake_text
        .lines()
        .filter(|line| line.starts_with("> "))
        .collect();
    assert_eq!(
        quoted_lines.len(),
        2,
        "one plain top line plus one JSON line, never a duplicate note line: {wake_text}"
    );
    assert_eq!(quoted_lines[0], format!("> {note}"));
    assert!(
        !quoted_lines[1].contains("\"note\""),
        "inline wake must not duplicate the note inside the JSON line: {wake_text}"
    );
    f.runtime.task_work_settled().await;
}

/// Row 777: late notices (>= 60s) get one plain line saying how long ago the turn ended and
/// whether the agent worked on since; when Row 1892's takeover note is present, both join into
/// ONE single line without breaking Row 1892's text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_late_notice_adds_one_plain_age_line_and_joins_row1892_without_duplicate() {
    // Case 1: late finish WITHOUT any newer work (must NOT say "worked on since").
    {
        let f = child_fixture("row777-late-no-newer").await;
        let now = crate::session::unix_epoch_ms();
        let five_min_ago = now.saturating_sub(5 * 60_000);
        let task = f.begin(&f.prompt_id);
        // Clear the fixture's active prompt before recording the backdated settlement, because
        // `complete_local_prompt_without_advance` appends a settlement stamped with `unix_epoch_ms()`.
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        record_settled_answer(&f, &task.prompt_id, "Solo delayed answer.", five_min_ago);
        f.end_turn(&task.prompt_id).await;
        let event = wait_for_child_finished(&f, &task.task_id).await;
        let note = event.payload["note"].as_str().expect("late note");
        assert!(!note.contains('\n'), "{note}");
        assert!(
            note.starts_with("This turn ended 5 minutes ago ("),
            "{note}"
        );
        assert!(
            !note.contains("worked on since"),
            "must not claim newer work when none happened: {note}"
        );
    }

    // Case 1b: late finish WITH an *older* parked wait still unresolved, no newer turn and no
    // active prompt -> `other_tasks_unfinished` stays true on the wire, but the note must NOT
    // falsely claim the agent worked on since.
    {
        let f = child_fixture("row777-late-older-parked").await;
        let now = crate::session::unix_epoch_ms();
        let ten_min_ago = now.saturating_sub(10 * 60_000);
        let five_min_ago = now.saturating_sub(5 * 60_000);
        let older_parked = f.begin("older-parked-turn");
        record_settled_answer(
            &f,
            &older_parked.prompt_id,
            "Older parked wait.",
            ten_min_ago,
        );
        let wake = f.arm(&older_parked, "wake-older-parked").unwrap();
        f.wait_on(&older_parked, &wake.registration_id);
        assert_eq!(f.task(&older_parked.task_id).state, ExecutionState::Waiting);

        let delayed = f.begin(&f.prompt_id);
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        record_settled_answer(
            &f,
            &delayed.prompt_id,
            "Later delayed answer.",
            five_min_ago,
        );
        f.end_turn(&delayed.prompt_id).await;
        let event = wait_for_child_finished(&f, &delayed.task_id).await;
        assert_eq!(
            event.payload["other_tasks_unfinished"], true,
            "wire flag still reports the older unresolved wait"
        );
        let note = event.payload["note"].as_str().expect("late note");
        assert!(!note.contains('\n'), "{note}");
        assert!(
            note.starts_with("This turn ended 5 minutes ago ("),
            "{note}"
        );
        assert!(
            !note.contains("worked on since"),
            "an older parked wait is not work after this turn: {note}"
        );
    }

    // Case 2: late finish WITH a newer settled turn AND Row 1892 takeover joined into one line.
    {
        let f = child_fixture("row777-late-row1892").await;
        let now = crate::session::unix_epoch_ms();
        let twelve_min_ago = now.saturating_sub(12 * 60_000);
        let first = f.begin(&f.prompt_id);
        let mut wake = f.wake(&first, "long");
        wake.kind = "process".into();
        wake.label = "long build".into();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: first.task_id.clone(),
                prompt: first.prompt_id.clone(),
                wake: Box::new(wake.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::ProcessStarted {
                id: "long".into(),
                pid: 42,
                now: twelve_min_ago,
            })
            .unwrap();
        f.wait_on(&first, &wake.registration_id);
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        record_settled_answer(&f, &first.prompt_id, "Started long build.", twelve_min_ago);

        let second = f.begin("turn-second");
        let mut short_wake = f.wake(&second, "short");
        short_wake.kind = "process".into();
        short_wake.label = "short check".into();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: second.task_id.clone(),
                prompt: second.prompt_id.clone(),
                wake: Box::new(short_wake.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::ProcessStarted {
                id: "short".into(),
                pid: 43,
                now,
            })
            .unwrap();
        f.wait_on(&second, &short_wake.registration_id);
        assert_eq!(f.task(&first.task_id).state, ExecutionState::Done);

        f.runtime.publish_due_finished_tasks();
        let event = wait_for_child_finished(&f, &first.task_id).await;
        let note = event.payload["note"]
            .as_str()
            .expect("joined late + row1892 note");
        assert!(!note.contains('\n'), "must stay one single line: {note}");
        assert!(
            note.starts_with("This turn ended 12 minutes ago (")
                && note.contains("worked on since")
                && note.contains("Replaced by a newer wait")
                && note.contains("nothing to do"),
            "must join age line with row 1892 note: {note}"
        );
        f.runtime.task_work_settled().await;
    }
}

/// Row 777 + Row 2147: when two tasks of the same child finish in opposite order (the newer task
/// finishes and reports to the parent first, then the older task finishes), BOTH tasks tell the
/// parent — the newer notice never swallows the older task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_two_tasks_finishing_in_opposite_order_both_tell_parent() {
    let f = child_fixture("row777-opposite-order").await;
    let now = crate::session::unix_epoch_ms();
    let two_min_ago = now.saturating_sub(2 * 60_000);

    // Task 1 starts first and waits on its wake.
    let first = f.begin(&f.prompt_id);
    let wake = f.arm(&first, "wake-first").unwrap();
    f.wait_on(&first, &wake.registration_id);
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    record_settled_answer(&f, &first.prompt_id, "First task waiting.", two_min_ago);

    // Task 2 starts later and finishes FIRST.
    let second = f.begin("second-turn");
    record_settled_answer(&f, &second.prompt_id, "Second task done first.", now);
    f.end_turn(&second.prompt_id).await;
    let second_notice = wait_for_child_finished(&f, &second.task_id).await;
    assert_eq!(
        second_notice.payload["public_answer"]["excerpt"],
        "Second task done first."
    );

    // Now Task 1's wake completes and is handled; Task 1 finishes SECOND and MUST still tell.
    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: wake.id,
            occurrence: "first-done".into(),
            kind: "exit".into(),
            payload: serde_json::json!({}),
            summary: None,
            end: Some(WakeEnd::Succeeded),
            now,
        })
        .unwrap();
    let receipt = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.occurrence_id == "first-done")
        .expect("wake receipt");
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: receipt.sequence,
            handled: true,
            now,
            reader: None,
        })
        .unwrap();
    assert_eq!(f.task(&first.task_id).state, ExecutionState::Done);

    f.runtime.publish_due_finished_tasks();
    let first_notice = wait_for_child_finished(&f, &first.task_id).await;
    assert_eq!(
        first_notice.payload["public_answer"]["excerpt"],
        "First task waiting."
    );
    let note = first_notice.payload["note"]
        .as_str()
        .expect("late older task carries age + later turn reference");
    assert!(
        note.starts_with("This turn ended 2 minutes ago (")
            && note.contains("worked on since")
            && note.contains(&second.prompt_id),
        "{note}"
    );
    assert_eq!(
        f.child_finished().len(),
        2,
        "both tasks must tell the parent"
    );
    f.runtime.task_work_settled().await;
}

/// Row 777: a child's turn that ended with `provider_crashed` while the child has other open tasks
/// publishes through both `publish_other_finished_tasks` (without skipping `Cancelled` tasks) and
/// `publish_due_finished_tasks`, carrying the `provider_crashed` outcome and one plain late-age
/// line at the top of the wake when it arrives a minute or more after the crash.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row777_provider_crashed_turn_publishes_while_other_tasks_are_open_and_dates_late_notice() {
    let f = child_fixture("row777-provider-crashed").await;
    let now = crate::session::unix_epoch_ms();
    let crash_age_ms = 13_690_000;
    let crashed_at_ms = now.saturating_sub(crash_age_ms);

    // Keep an unrelated running prompt (`f.prompt_id`) and a second open Working task on the child.
    let other_open = f.begin("other-open-turn");
    assert_eq!(f.task(&other_open.task_id).state, ExecutionState::Working);

    // Record a failed turn whose provider crashed 3h 48m ago and ended its plain task as Cancelled.
    let crashed = f.begin("crashed-turn");
    let crash_outcome = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::ProviderCrashed,
        true,
        "The provider process stopped unexpectedly.",
    );
    f.runtime
        .owned
        .operational_history_store
        .append_prompt_settlement(
            false,
            &f.room,
            &f.agent,
            &crashed.prompt_id,
            Some(&f.run),
            crashed_at_ms,
            "failed",
            Some(&crash_outcome),
        )
        .unwrap();
    let ended = crate::durable_state::agent_lifecycle::end_failed_turn(
        f.store(),
        &crashed,
        crash_outcome.reason.clone(),
    )
    .unwrap()
    .expect("plain working task transitions on EndFailedTurn");
    assert_eq!(ended.state, ExecutionState::Cancelled);

    // A peer turn continuing/settling on the child (`publish_other_finished_tasks`) must also
    // publish the unpublished `Cancelled` (`provider_crashed`) task without waiting for open tasks.
    f.runtime
        .publish_other_finished_tasks(&other_open)
        .await
        .unwrap();
    let event = wait_for_child_finished(&f, &crashed.task_id).await;
    assert_eq!(event.payload["outcome"]["kind"], "provider_crashed");
    assert_eq!(event.payload["success"], false);
    assert_eq!(event.payload["other_tasks_unfinished"], true);
    let note = event.payload["note"]
        .as_str()
        .expect("late provider_crashed finish carries one plain age line");
    assert!(!note.contains('\n'), "note must be one single line: {note}");
    assert!(
        note.starts_with("This turn ended 3h 48m ago (") && note.contains("worked on since"),
        "{note}"
    );
    let wake_text = f
        .runtime
        .inline_wake(&f.room, f.parent.as_ref().unwrap(), &event, &[], 0)
        .unwrap()
        .text;
    let quoted_lines: Vec<&str> = wake_text
        .lines()
        .filter(|line| line.starts_with("> "))
        .collect();
    assert_eq!(
        quoted_lines.len(),
        2,
        "one plain top line plus one JSON line, never a duplicate note line: {wake_text}"
    );
    assert_eq!(quoted_lines[0], format!("> {note}"));
    assert!(
        !quoted_lines[1].contains("\"note\""),
        "note must not be duplicated in JSON body: {wake_text}"
    );

    // A fresh `provider_crashed` task publishes immediately via `publish_due_finished_tasks` while
    // other tasks stay open, with no late-age note.
    let fresh_crash = f.begin("fresh-crashed-turn");
    f.runtime
        .owned
        .operational_history_store
        .append_prompt_settlement(
            false,
            &f.room,
            &f.agent,
            &fresh_crash.prompt_id,
            Some(&f.run),
            now,
            "failed",
            Some(&crash_outcome),
        )
        .unwrap();
    let fresh_ended = crate::durable_state::agent_lifecycle::end_failed_turn(
        f.store(),
        &fresh_crash,
        crash_outcome.reason.clone(),
    )
    .unwrap()
    .expect("plain working task transitions on EndFailedTurn");
    assert_eq!(fresh_ended.state, ExecutionState::Cancelled);

    f.runtime.publish_due_finished_tasks();
    let fresh_event = wait_for_child_finished(&f, &fresh_crash.task_id).await;
    assert_eq!(fresh_event.payload["outcome"]["kind"], "provider_crashed");
    assert_eq!(fresh_event.payload["success"], false);
    assert_eq!(fresh_event.payload["other_tasks_unfinished"], true);
    assert!(
        fresh_event.payload.get("note").is_none(),
        "a fresh provider_crashed finish gets no late-age line: {}",
        fresh_event.payload
    );
    f.runtime.task_work_settled().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn next_wake_groups_quiet_turns_without_acknowledging_their_answers() {
    use crate::durable_state::agent_lifecycle::{is_open, occurrence};
    let f = child_fixture("quiet-turns").await;
    let parent = f.parent.as_deref().unwrap();
    let mut turns = Vec::new();
    for n in 1..=4 {
        let task = format!("quiet-{n}");
        let mut payload = serde_json::json!({"success":true,"child_task_id":task,
            "child_agent_id":f.agent, "child_alias":"Rowan",
            "public_answer":{"excerpt":format!("Part {n}")}});
        if n == 4 {
            payload["success"] = false.into();
            payload["outcome"] = serde_json::json!({"kind":"model_refused"});
        }
        let event = occurrence(&f.room, parent, &f.agent, &task, "child_finished", payload);
        let Outcome::Event(row) = f.store().agent_lifecycle(Operation::Occur(event)).unwrap()
        else {
            panic!("no event")
        };
        turns.push(row);
    }
    let render = || {
        f.runtime
            .inline_wake(&f.room, parent, &turns[3], &[], 0)
            .unwrap()
    };
    let wake = render();
    assert_eq!(
        wake.text.matches("Rowan: turn ended").count(),
        1,
        "{}",
        wake.text
    );
    assert!(wake.text.contains("3 notices"));
    assert!(wake.text.contains("Rowan: refused by its provider"));
    assert_eq!(wake.shown.len(), 4);
    f.runtime
        .mark_prompt_events_shown(&f.room, parent, &wake.shown)
        .unwrap();
    assert!(!render().text.contains("Rowan: turn ended"));
    let rows = f.child_finished();
    assert_eq!(rows.len(), 4);
    for (n, row) in rows.iter().enumerate() {
        assert!(is_open(row));
        assert_eq!(
            row.payload["public_answer"]["excerpt"],
            format!("Part {}", n + 1)
        );
    }
    f.runtime.task_work_settled().await;
}
