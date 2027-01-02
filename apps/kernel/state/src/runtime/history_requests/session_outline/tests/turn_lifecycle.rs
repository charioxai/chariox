// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[tokio::test]
async fn a_folded_receipt_replaces_its_initial_history_outcome_after_reopen() {
    let directory = crate::test_support::TestTempDir::new("folded-history-outcome");
    let path = directory.join("history.db");
    let context = |prompt: &str| HistoryEventTurnContext {
        session_id: Some("room".into()),
        agent_id: Some("child".into()),
        turn_id: Some(prompt.into()),
        prompt_id: Some(prompt.into()),
        provider_run_id: Some("run".into()),
        ..Default::default()
    };
    let prompt = |sequence, id: &str| {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::user_prompt("room", "client", "child", id),
            context(id),
        )
    };
    let settlement = |sequence, id: &str, outcome: crate::provider::TurnOutcome| {
        HistoryEvent::operational(
            sequence,
            HistoryEventKind::ProviderStatus,
            None,
            None,
            BTreeMap::from([
                (
                    crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.into(),
                    serde_json::json!(sequence * 1000),
                ),
                (
                    crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY.into(),
                    serde_json::json!("completed"),
                ),
                (
                    crate::history::TURN_OUTCOME_METADATA_KEY.into(),
                    serde_json::json!(outcome),
                ),
            ]),
            context(id),
        )
    };
    let request = || GetSessionHistoryOutlineRequest {
        session_id: "room".into(),
        agent_ids: Some(vec!["child".into()]),
        latest_prompt_count: Some(4),
        after_sequence: None,
        include_prefetched_content: true,
        cursor: None,
    };
    let receipt = crate::provider::AnsweredTurnReceipt {
        session_id: "room".into(),
        agent_id: "child".into(),
        prompt_id: "q".into(),
        task_id: "task-q".into(),
    };
    {
        let store = OperationalHistoryStore::open(path.clone()).unwrap();
        store
            .append_many(&[
                prompt(1, "h"),
                settlement(2, "h", crate::provider::TurnOutcome::completed()),
                prompt(3, "q"),
                settlement(4, "q", crate::provider::TurnOutcome::completed()),
            ])
            .unwrap();
        // A client may have read H's initial provider-turn end while its task still waits.
        execute_session_history_outline_request(store.clone(), request())
            .await
            .unwrap();
        store
            .append(&settlement(
                5,
                "h",
                crate::provider::TurnOutcome::answered_in_turn(receipt.clone()),
            ))
            .unwrap();
        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
            execute_session_history_outline_request(store, request())
                .await
                .unwrap()
        else {
            panic!("history outline")
        };
        let held = agents[0]
            .turns
            .iter()
            .find(|turn| turn.turn_id == "h")
            .unwrap();
        assert_eq!(
            held.outcome,
            Some(crate::provider::TurnOutcome::answered_in_turn(
                receipt.clone()
            ))
        );
    }
    let store = OperationalHistoryStore::open(path).unwrap();
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        execute_session_history_outline_request(store, request())
            .await
            .unwrap()
    else {
        panic!("history outline")
    };
    assert_eq!(agents[0].turns.len(), 2);
    assert_eq!(
        agents[0]
            .turns
            .iter()
            .find(|turn| turn.turn_id == "h")
            .unwrap()
            .outcome,
        Some(crate::provider::TurnOutcome::answered_in_turn(receipt))
    );
    assert_eq!(
        agents[0]
            .turns
            .iter()
            .find(|turn| turn.turn_id == "q")
            .unwrap()
            .outcome,
        Some(crate::provider::TurnOutcome::completed())
    );
}

/// Row 1732: a goal's turn stopped by Pause goes on after Resume in turns of the kernel's own, whose
/// answers show under the person's prompt. The turn ends as the last of them did, also when another
/// message was sent in between; a turn nobody resumed, or another task's follow-up, stays as it was.
#[test]
fn a_paused_turn_that_was_resumed_ends_as_its_follow_up_did() {
    // (the settled turns after the first: id, status, at), the first turn's expected end.
    for (later, lifecycle, completed_at_ms) in [
        (vec![], "cancelled", 2_000),
        (
            vec![("goal-continue-prompt-1-3", "completed", 9_000)],
            "completed",
            9_000,
        ),
        (
            vec![("task-resume-prompt-1-7", "completed", 9_000)],
            "completed",
            9_000,
        ),
        (
            vec![
                ("goal-continue-prompt-1-3", "cancelled", 6_000),
                ("goal-continue-prompt-1-4", "completed", 9_000),
            ],
            "completed",
            9_000,
        ),
        (
            vec![
                ("goal-continue-prompt-1-3", "completed", 6_000),
                ("goal-continue-prompt-1-4", "cancelled", 9_000),
            ],
            "cancelled",
            9_000,
        ),
        (
            vec![
                ("prompt-2", "completed", 6_000),
                ("goal-continue-prompt-1-3", "completed", 9_000),
            ],
            "completed",
            9_000,
        ),
        // The correction the kernel sends once has no number.
        (
            vec![
                ("task-resume-prompt-1-7", "completed", 6_000),
                ("task-correction-prompt-1", "cancelled", 9_000),
            ],
            "cancelled",
            9_000,
        ),
        (
            vec![("task-correction-prompt-1", "completed", 9_000)],
            "completed",
            9_000,
        ),
        (
            vec![("task-correction-prompt-1-1", "completed", 9_000)],
            "cancelled",
            2_000,
        ),
        (
            vec![("goal-continue-prompt-1-1-3", "completed", 9_000)],
            "cancelled",
            2_000,
        ),
        (
            vec![("goal-check-prompt-1-1-1", "completed", 9_000)],
            "cancelled",
            2_000,
        ),
    ] {
        let context = |prompt: &str| HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            turn_id: Some(prompt.into()),
            prompt_id: Some(prompt.into()),
            provider_run_id: Some("run-1".into()),
            ..HistoryEventTurnContext::default()
        };
        let mut events = Vec::new();
        for (prompt, status, at) in
            std::iter::once(&("prompt-1", "cancelled", 2_000_u64)).chain(&later)
        {
            let sequence = events.len() as u64 + 1;
            let mut row =
                SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "work");
            row.timestamp_ms = at - 1_000;
            events.push(HistoryEvent::transcript(sequence, &row, context(prompt)));
            let mut settlement = HistoryEvent::operational(
                sequence + 1,
                HistoryEventKind::ProviderStatus,
                Some(crate::history::HistoryEventRole::System),
                None,
                BTreeMap::from([
                    (
                        crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.into(),
                        serde_json::json!(at),
                    ),
                    (
                        crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY.into(),
                        serde_json::json!(status),
                    ),
                    (
                        crate::history::TURN_OUTCOME_METADATA_KEY.into(),
                        serde_json::json!({ "kind": status, "retryable": false, "reason": "" }),
                    ),
                ]),
                context(prompt),
            );
            settlement.timestamp_ms = *at;
            events.push(settlement);
        }
        let path = std::env::temp_dir().join(format!(
            "chariox-resumed-outline-{}-{}.db",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = OperationalHistoryStore::open(path.clone()).expect("open history");
        store.append_many(&events).expect("persist turns");
        let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 4, None, None)
            .expect("outline");
        drop(store);
        for end in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(path.with_extension(end));
        }
        let turn = serde_json::to_value(&outline.turns[0]).expect("serialize turn");
        assert_eq!(turn["prompt_id"], "prompt-1", "{later:?}");
        assert_eq!(turn["lifecycle"], lifecycle, "{later:?}: {turn}");
        assert_eq!(turn["outcome"]["kind"], lifecycle, "{later:?}: {turn}");
        assert_eq!(
            turn["completed_at_ms"], completed_at_ms,
            "{later:?}: {turn}"
        );
    }
}

/// The turn as the outline reports it after the store reopens, settled as `status` with
/// `saved` as the only other settlement metadata.
async fn settled_turn_after_store_reopen(
    status: &str,
    saved: Option<(&str, serde_json::Value)>,
) -> serde_json::Value {
    let path = std::env::temp_dir().join(format!(
        "chariox-failed-history-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some("prompt-1".into()),
        prompt_id: Some("prompt-1".into()),
        provider_run_id: Some("run-1".into()),
        ..HistoryEventTurnContext::default()
    };
    {
        let store = OperationalHistoryStore::open(path.clone()).expect("open history");
        let mut prompt = HistoryEvent::transcript(
            1,
            &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "run check"),
            context.clone(),
        );
        prompt.timestamp_ms = 9_000;
        let settlement = HistoryEvent::operational(
            2,
            HistoryEventKind::ProviderStatus,
            Some(crate::history::HistoryEventRole::System),
            None,
            BTreeMap::from([
                (
                    crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.into(),
                    serde_json::json!(9_876),
                ),
                (
                    crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY.into(),
                    serde_json::json!(status),
                ),
            ])
            .into_iter()
            .chain(saved.map(|(key, value)| (key.to_string(), value)))
            .collect(),
            context,
        );
        store
            .append_many(&[prompt, settlement])
            .expect("persist failed turn");
    }
    let store = OperationalHistoryStore::open(path.clone()).expect("reopen history");
    let response = execute_session_history_outline_request(
        store,
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".into(),
            agent_ids: Some(vec!["agent-1".into()]),
            latest_prompt_count: Some(4),
            after_sequence: None,
            include_prefetched_content: false,
            cursor: None,
        },
    )
    .await
    .expect("history response");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected history outline");
    };
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].turns.len(), 1);
    serde_json::to_value(&agents[0].turns[0]).expect("serialize turn")
}

#[tokio::test]
async fn failed_turn_history_request_preserves_settlement_after_store_reopen() {
    let turn = settled_turn_after_store_reopen(
        "failed",
        Some((
            crate::history::TURN_OUTCOME_METADATA_KEY,
            serde_json::json!({
                "kind": "overloaded",
                "retryable": true,
                "reason": "Selected model is at capacity. Please try a different model.",
            }),
        )),
    )
    .await;
    assert_eq!(turn["lifecycle"], "failed");
    assert_eq!(turn["completed_at_ms"], 9_876);
    assert!(turn["summary"].is_null());
    assert_eq!(
        turn["outcome"],
        serde_json::json!({
            "kind": "overloaded",
            "retryable": true,
            "reason": "Selected model is at capacity. Please try a different model.",
        })
    );
}

/// History written before the turn outcome saved a failure as `{ cause, retryable, message }`.
#[tokio::test]
async fn failed_turn_saved_before_the_turn_outcome_keeps_its_failure_after_store_reopen() {
    let turn = settled_turn_after_store_reopen(
        "failed",
        Some((
            "prompt_failure",
            serde_json::json!({
                "cause": "overloaded",
                "retryable": true,
                "message": "Selected model is at capacity. Please try a different model.",
            }),
        )),
    )
    .await;
    assert_eq!(turn["lifecycle"], "failed");
    assert_eq!(
        turn["outcome"],
        serde_json::json!({
            "kind": "overloaded",
            "retryable": true,
            "reason": "Selected model is at capacity. Please try a different model.",
        })
    );
}

/// History written before the turn outcome saved nothing about how a turn ended beyond its
/// settlement status, and a failed turn did not save its failure either.
#[tokio::test]
async fn turns_saved_with_only_a_settlement_status_keep_their_outcome() {
    for (status, kind) in [
        ("completed", "completed"),
        ("cancelled", "cancelled"),
        ("failed", "other"),
    ] {
        let turn = settled_turn_after_store_reopen(status, None).await;
        assert_eq!(turn["lifecycle"], status);
        assert_eq!(
            turn["outcome"],
            serde_json::json!({ "kind": kind, "retryable": false, "reason": "" }),
            "{status}"
        );
    }
}

#[test]
fn outline_turn_joins_trailing_assistant_fragments_into_complete_summary() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    let fragments = ["The complete ", "assistant reply", "."]
        .into_iter()
        .enumerate()
        .map(|(index, text)| {
            HistoryEvent::transcript(
                11 + index as u64,
                &SessionHistoryEntry::provider_output(
                    "session-1",
                    "run-1",
                    Some("agent-1"),
                    TerminalOutputKind::ProviderOutput,
                    None,
                    text,
                ),
                context.clone(),
            )
        })
        .collect::<Vec<_>>();
    let mut events = vec![prompt.clone()];
    events.extend(fragments);

    let turn = outline_turn_from_events(&prompt, events, false).expect("turn should be outlined");

    assert!(turn.entries.is_empty());
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("The complete assistant reply.")
    );
    assert_eq!(turn.lifecycle, SessionHistoryOutlineTurnLifecycle::Open);
    assert_eq!(turn.completed_at_ms, None);
}

#[test]
fn a_usage_record_inside_the_closing_reply_does_not_cut_the_summary() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    let output = |sequence, text: &str| {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("antigravity-output:run-1:1".to_string()),
                text,
            ),
            context.clone(),
        )
    };
    // Antigravity reports usage mid-reply; the kernel records it as a status row with no text.
    let usage = |sequence| {
        HistoryEvent::operational(
            sequence,
            HistoryEventKind::ProviderStatus,
            None,
            None,
            BTreeMap::from([(
                crate::usage_accounting::report::METADATA_KEY.into(),
                serde_json::json!({ "completed": false }),
            )]),
            context.clone(),
        )
    };
    let events = vec![
        prompt.clone(),
        output(11, "I will check the date."),
        usage(12),
        output(13, "\n\nSummary: I checked"),
        usage(14),
        output(15, " the date; it is 2026."),
    ];

    let turn = outline_turn_from_events(&prompt, events, false).expect("turn should be outlined");

    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("I will check the date.\n\nSummary: I checked the date; it is 2026.")
    );
    assert!(
        turn.entries.is_empty(),
        "no fragment of the reply is left as a work row"
    );
}

#[test]
fn outline_turn_keeps_whitespace_only_fragments_inside_a_streamed_message() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    let fragments = [
        ("msg-1", "Step"),
        ("msg-1", " "),
        ("msg-1", "1"),
        ("msg-1", " done"),
        ("msg-2", "Final."),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (merge_key, text))| {
        HistoryEvent::transcript(
            11 + index as u64,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some(merge_key.to_string()),
                text,
            ),
            context.clone(),
        )
    })
    .collect::<Vec<_>>();
    let mut events = vec![prompt.clone()];
    events.extend(fragments);

    let turn = outline_turn_from_events(&prompt, events, false).expect("turn should be outlined");

    assert_eq!(
        turn.entries
            .iter()
            .filter(|entry| entry.entry.merge_key.as_deref() == Some("msg-1"))
            .map(|entry| entry.entry.text.as_str())
            .collect::<String>(),
        "Step 1 done"
    );
}

#[test]
fn outline_turn_restores_provider_fragment_order_when_concurrent_history_writes_cross() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    let fragments = [
        (11, 100, "new "),
        (12, 300, "both "),
        (13, 200, "turn "),
        (14, 400, "placeholder"),
    ]
    .into_iter()
    .map(|(sequence, timestamp_ms, text)| {
        let mut event = HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("msg-provider-final-1".to_string()),
                text,
            ),
            context.clone(),
        );
        event.timestamp_ms = timestamp_ms;
        event
    })
    .collect::<Vec<_>>();
    let mut events = vec![prompt.clone()];
    events.extend(fragments);

    let turn = outline_turn_from_events(&prompt, events, false).expect("turn should be outlined");

    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("new turn both placeholder")
    );
}

#[test]
fn outline_latest_chariox_turn_does_not_infer_completion_from_output() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    let output = HistoryEvent::transcript(
        11,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "still streaming",
        ),
        context,
    );

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), output], false)
        .expect("active Chariox turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::Chariox);
    assert_eq!(turn.lifecycle, SessionHistoryOutlineTurnLifecycle::Open);
    assert_eq!(turn.completed_at_ms, None);
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("still streaming")
    );
}

#[test]
fn outline_latest_chariox_turn_uses_hidden_prompt_settlement_timestamp() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    prompt.timestamp_ms = 9_000;
    let mut output = HistoryEvent::transcript(
        11,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "finished response",
        ),
        context.clone(),
    );
    output.timestamp_ms = 9_500;
    let settlement = HistoryEvent::operational(
        12,
        HistoryEventKind::ProviderStatus,
        Some(crate::history::HistoryEventRole::System),
        None,
        BTreeMap::from([(
            crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.to_string(),
            serde_json::json!(9_876),
        )]),
        context,
    );

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), output, settlement], false)
        .expect("settled Chariox turn should be outlined");

    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.completed_at_ms, Some(9_876));
    assert!(turn.entries.is_empty(), "hidden settlement must not render");
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("finished response")
    );
}

#[test]
fn outline_chariox_turn_ignores_observer_settlement_from_an_earlier_provider_turn() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-2".to_string()),
        prompt_id: Some("prompt-2".to_string()),
        provider_run_id: Some("run-2".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "next task"),
        context.clone(),
    );
    prompt.timestamp_ms = 100_000;
    // The observer imports the previous provider turn's completion after the
    // new prompt started, so it lands inside this turn's history range.
    let mut previous_completion = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-2"),
        "agent-1",
        SessionHistoryEntryKind::ProviderStatus,
        "codex task_complete",
        "codex",
        "thread-1",
        Some("task_complete-previous".to_string()),
        Some(50_000),
    );
    previous_completion.external_observation =
        Some(crate::history::SessionHistoryExternalObservation {
            settles_active_prompt: true,
            passive_telemetry: false,
        });
    let mut previous_completion =
        HistoryEvent::transcript(11, &previous_completion, context.clone());
    previous_completion.timestamp_ms = 50_000;
    let mut output = HistoryEvent::transcript(
        12,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-2",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "still working",
        ),
        context,
    );
    output.timestamp_ms = 101_000;

    let turn = outline_turn_from_events(
        &prompt,
        vec![prompt.clone(), previous_completion, output],
        false,
    )
    .expect("running Chariox turn should be outlined");

    assert_eq!(turn.lifecycle, SessionHistoryOutlineTurnLifecycle::Open);
    assert_eq!(turn.completed_at_ms, None);
}

#[test]
fn outline_cancelled_chariox_turn_preserves_cancelled_lifecycle() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    prompt.timestamp_ms = 9_000;
    let settlement = HistoryEvent::operational(
        11,
        HistoryEventKind::ProviderStatus,
        Some(crate::history::HistoryEventRole::System),
        None,
        BTreeMap::from([
            (
                crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.to_string(),
                serde_json::json!(9_876),
            ),
            (
                crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY.to_string(),
                serde_json::json!("cancelled"),
            ),
        ]),
        context,
    );

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), settlement], false)
        .expect("cancelled turn should be outlined");

    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Cancelled
    );
    assert_eq!(turn.completed_at_ms, Some(9_876));
    assert!(turn.summary.is_none());
}

#[test]
fn outline_completed_turn_never_settles_before_its_final_output() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    let settlement = HistoryEvent::operational(
        11,
        HistoryEventKind::ProviderStatus,
        Some(crate::history::HistoryEventRole::System),
        None,
        BTreeMap::from([(
            crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.to_string(),
            serde_json::json!(1_500),
        )]),
        context.clone(),
    );
    let final_output = HistoryEvent::transcript(
        12,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            Some("assistant".to_string()),
            "finished response",
        ),
        context,
    );
    let final_output_at_ms = final_output.timestamp_ms;

    let turn = outline_turn_from_events(
        &prompt,
        vec![prompt.clone(), settlement, final_output],
        false,
    )
    .expect("settled turn should be outlined");

    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.completed_at_ms, Some(final_output_at_ms));
}

#[test]
fn outline_completed_turn_ignores_late_notice_without_a_settlement_marker() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "first prompt"),
        context.clone(),
    );
    prompt.timestamp_ms = 1_000;
    let mut output = HistoryEvent::transcript(
        11,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "finished response",
        ),
        context.clone(),
    );
    output.timestamp_ms = 2_000;
    let mut queued = HistoryEvent::transcript(
        12,
        &SessionHistoryEntry::notice(
            "session-1",
            Some("run-1"),
            Some("agent-1"),
            "Attachment `attachment-2` queued prompt `pending-2` for agent `agent-1`.",
        ),
        context,
    );
    queued.timestamp_ms = 100_000;

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), output, queued], true)
        .expect("completed turn should be outlined");

    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.completed_at_ms, Some(2_000));
}

#[test]
fn agent_outline_uses_suppressed_observer_settlements_for_chariox_owned_turns() {
    let path = std::env::temp_dir().join(format!(
        "chariox-observer-settlement-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut events = Vec::new();
    let mut sequence = 10;

    for (index, base_ms) in [(1, 1_000_u64), (2, 100_000_u64)] {
        let prompt_text = format!("workflow prompt {index}");
        let attachment_id = format!("workflow-run:{index}");
        let mut prompt = HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                &attachment_id,
                "agent-1",
                prompt_text.clone(),
            ),
            context.clone(),
        );
        prompt.timestamp_ms = base_ms;
        events.push(prompt);
        sequence += 1;

        let mut output = HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some(format!("owned-output-{index}")),
                format!("owned response {index}"),
            )
            .with_source_attachment_id(Some(attachment_id.clone())),
            context.clone(),
        );
        output.timestamp_ms = base_ms + 1_000;
        events.push(output);
        sequence += 1;

        let observed_prompt = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some("run-1"),
            "agent-1",
            SessionHistoryEntryKind::UserPrompt,
            prompt_text,
            "codex",
            "thread-1",
            Some(format!("observed-user-{index}")),
            Some(base_ms + 100),
        );
        let mut observed_prompt_event =
            HistoryEvent::transcript(sequence, &observed_prompt, context.clone());
        observed_prompt_event.timestamp_ms = base_ms + 100;
        events.push(observed_prompt_event);
        sequence += 1;

        let observed_output = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some("run-1"),
            "agent-1",
            SessionHistoryEntryKind::ProviderOutput,
            format!("observed response {index}"),
            "codex",
            "thread-1",
            Some(format!("observed-user-{index}")),
            Some(base_ms + 900),
        );
        let mut observed_output_event =
            HistoryEvent::transcript(sequence, &observed_output, context.clone());
        observed_output_event.timestamp_ms = base_ms + 900;
        events.push(observed_output_event);
        sequence += 1;

        let mut settlement = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some("run-1"),
            "agent-1",
            SessionHistoryEntryKind::ProviderStatus,
            "codex task_complete",
            "codex",
            "thread-1",
            Some(format!("observed-user-{index}")),
            Some(base_ms + 1_100),
        );
        settlement.external_observation = Some(crate::history::SessionHistoryExternalObservation {
            settles_active_prompt: true,
            passive_telemetry: false,
        });
        let mut settlement_event = HistoryEvent::transcript(sequence, &settlement, context.clone());
        settlement_event.timestamp_ms = base_ms + 1_100;
        events.push(settlement_event);
        sequence += 1;

        if index == 1 {
            let mut queued = HistoryEvent::transcript(
                sequence,
                &SessionHistoryEntry::notice(
                    "session-1",
                    Some("run-1"),
                    Some("agent-1"),
                    "Attachment `workflow-run:2` queued prompt `pending-2` for agent `agent-1`.",
                ),
                context.clone(),
            );
            queued.timestamp_ms = 99_900;
            events.push(queued);
            sequence += 1;
        }
    }

    store
        .append_many(&events)
        .expect("workflow transcript should append");

    let outline = load_agent_outline(&store, "session-1", "agent-1", 2, None)
        .expect("agent outline should load");

    assert_eq!(outline.turns.len(), 2);
    assert_eq!(outline.turns[0].completed_at_ms, Some(2_100));
    assert_eq!(outline.turns[1].completed_at_ms, Some(101_100));
    assert!(outline
        .turns
        .iter()
        .all(|turn| turn.lifecycle == SessionHistoryOutlineTurnLifecycle::Completed));
    assert!(outline
        .turns
        .iter()
        .all(|turn| turn.external_provider.is_none()));
    assert_eq!(
        outline.turns[0]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("owned response 1")
    );
    assert_eq!(
        outline.turns[1]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("owned response 2")
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_joins_prompt_settlement_that_persisted_before_prompt_history() {
    let path = std::env::temp_dir().join(format!(
        "chariox-out-of-order-settlement-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let settlement = HistoryEvent::operational(
        10,
        HistoryEventKind::ProviderStatus,
        Some(crate::history::HistoryEventRole::System),
        None,
        BTreeMap::from([(
            crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY.to_string(),
            serde_json::json!(9_876),
        )]),
        context.clone(),
    );
    let mut prompt = HistoryEvent::transcript(
        11,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    prompt.timestamp_ms = 9_000;
    let mut output = HistoryEvent::transcript(
        12,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "finished response",
        ),
        context,
    );
    output.timestamp_ms = 9_500;
    store
        .append_many(&[settlement, prompt, output])
        .expect("out-of-order prompt lifecycle should append");

    let outline = load_agent_outline(&store, "session-1", "agent-1", 1, None)
        .expect("agent outline should load");

    assert_eq!(outline.turns.len(), 1);
    assert_eq!(outline.turns[0].completed_at_ms, Some(9_876));
    assert_eq!(
        outline.turns[0].lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn outline_turn_uses_transcript_admission_for_provider_status() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hello"),
        context.clone(),
    );
    prompt.timestamp_ms = 10;
    let mut assistant = HistoryEvent::transcript(
        11,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "assistant body before tool",
        ),
        context.clone(),
    );
    assistant.timestamp_ms = 11;
    let mut tool = HistoryEvent::transcript(
        12,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderTool,
            Some("tool-1".to_string()),
            r#"{"tool":"bash","status":"completed","input":{"command":"echo ok"},"output":"detail"}"#,
        ),
        context.clone(),
    );
    tool.timestamp_ms = 12;
    let mut status = HistoryEvent::transcript(
        13,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderStatus,
            Some("status-1".to_string()),
            "codex token_count\n{\"info\":{\"total_token_usage\":{\"total_tokens\":42}}}",
        ),
        context.clone(),
    );
    status.timestamp_ms = 13;
    let mut external_status_entry = SessionHistoryEntry::external_provider_observed(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::ProviderStatus,
        "codex task_complete",
        "codex",
        "thread-1",
        Some("done-1".to_string()),
        Some(15),
    );
    external_status_entry.external_observation =
        Some(crate::history::SessionHistoryExternalObservation {
            settles_active_prompt: true,
            passive_telemetry: false,
        });
    let mut external_status = HistoryEvent::transcript(15, &external_status_entry, context.clone());
    external_status.timestamp_ms = 15;
    let mut passive_status_entry = SessionHistoryEntry::external_provider_observed(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::ProviderStatus,
        "codex token_count\n{\"info\":{\"total_token_usage\":{\"total_tokens\":42}}}",
        "codex",
        "thread-1",
        Some("token-count-1".to_string()),
        Some(16),
    );
    passive_status_entry.external_observation =
        Some(crate::history::SessionHistoryExternalObservation {
            settles_active_prompt: false,
            passive_telemetry: true,
        });
    let mut passive_status = HistoryEvent::transcript(16, &passive_status_entry, context.clone());
    passive_status.timestamp_ms = 16;
    let mut summary = HistoryEvent::transcript(
        14,
        &SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "final assistant body",
        ),
        context,
    );
    summary.timestamp_ms = 14;

    let turn = outline_turn_from_events(
        &prompt,
        vec![
            prompt.clone(),
            assistant,
            tool,
            status,
            external_status,
            passive_status,
            summary,
        ],
        false,
    )
    .expect("turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::Chariox);
    assert_eq!(turn.external_provider.as_deref(), Some("codex"));
    assert_eq!(
        turn.external_provider_session_id.as_deref(),
        Some("thread-1")
    );
    assert_eq!(turn.external_provider_turn_id.as_deref(), Some("done-1"));
    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.completed_at_ms, Some(15));
    assert_eq!(turn.entries.len(), 2);
    assert_eq!(
        turn.entries[0].entry.kind,
        SessionHistoryEntryKind::ProviderOutput
    );
    assert_eq!(turn.entries[0].entry.text, "assistant body before tool");
    assert_eq!(
        turn.entries[1].entry.kind,
        SessionHistoryEntryKind::ProviderStatus
    );
    assert!(turn.entries[1].entry.is_external_provider_observed());
    assert_eq!(
        turn.entries[1]
            .entry
            .external_provider_session_id
            .as_deref(),
        Some("thread-1")
    );
    assert_eq!(
        turn.entries[1]
            .entry
            .external_observation
            .as_ref()
            .map(|observation| observation.settles_active_prompt),
        Some(true)
    );
    assert_eq!(turn.blobs.len(), 1);
    assert_eq!(turn.blobs[0].kind, SessionHistoryEntryKind::ProviderTool);
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("final assistant body")
    );
}

#[test]
fn outline_turn_concatenates_attributed_keyed_deltas() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let prompt = HistoryEvent::transcript(
        1,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "reply"),
        context.clone(),
    );
    let chunks = [
        "LOCAL",
        "_DEPLOYED_WORKFLOW_SOURCE",
        "_",
        "39669-178431858622",
        "1",
        "_COMPLE",
        "TED",
    ];
    let mut events = vec![prompt.clone()];
    for (index, text) in chunks.iter().enumerate() {
        let mut entry = SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            Some("message-1".to_string()),
            *text,
        );
        entry.timestamp_ms = 42;
        events.push(HistoryEvent::transcript(
            index as u64 + 2,
            &entry,
            context.clone(),
        ));
    }

    let turn = outline_turn_from_events(&prompt, events, false).expect("turn should be outlined");
    let output = turn
        .entries
        .iter()
        .chain(turn.summary.iter())
        .filter(|entry| entry.entry.kind == SessionHistoryEntryKind::ProviderOutput)
        .map(|entry| entry.entry.text.as_str())
        .collect::<String>();

    assert_eq!(
        output,
        "LOCAL_DEPLOYED_WORKFLOW_SOURCE_39669-1784318586221_COMPLETED"
    );
}

#[test]
fn outline_external_turn_without_settlement_stays_incomplete() {
    let observed_at_ms = crate::session::unix_epoch_ms();
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(observed_at_ms),
    );
    let external_assistant = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "partial output",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(observed_at_ms),
    );
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let assistant = HistoryEvent::transcript(11, &external_assistant, context);

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), assistant], false)
        .expect("external active turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::External);
    assert_eq!(turn.lifecycle, SessionHistoryOutlineTurnLifecycle::Open);
    assert_eq!(turn.completed_at_ms, None);
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("partial output")
    );
}

#[test]
fn outline_open_external_turn_keeps_notice_inline_and_reasoning_as_blob() {
    let observed_at_ms = crate::session::unix_epoch_ms();
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("external:opencode:thread-1:user-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "opencode",
        "thread-1",
        Some("user-1".to_string()),
        Some(observed_at_ms),
    );
    let notice = SessionHistoryEntry::notice(
        "session-1",
        Some("run-1"),
        Some("agent-1"),
        "Attachment `attachment-1` queued prompt `pending-1` for agent `agent-1`.",
    );
    let reasoning = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderReasoning,
        "Planning file create, edit, inspect, and delete actions.",
        "opencode",
        "thread-1",
        Some("user-1".to_string()),
        Some(observed_at_ms + 1),
    );
    let status = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderStatus,
        "opencode message metadata",
        "opencode",
        "thread-1",
        Some("user-1".to_string()),
        Some(observed_at_ms + 2),
    );
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let notice = HistoryEvent::transcript(11, &notice, context.clone());
    let reasoning = HistoryEvent::transcript(12, &reasoning, context.clone());
    let status = HistoryEvent::transcript(13, &status, context);

    let turn = outline_turn_from_events(
        &prompt,
        vec![prompt.clone(), notice, reasoning, status],
        false,
    )
    .expect("open external turn should be outlined");

    assert_eq!(turn.lifecycle, SessionHistoryOutlineTurnLifecycle::Open);
    assert_eq!(turn.completed_at_ms, None);
    assert_eq!(turn.entries.len(), 2);
    assert_eq!(turn.entries[0].entry.kind, SessionHistoryEntryKind::Notice);
    assert_eq!(
        turn.entries[0].entry.text,
        "Attachment `attachment-1` queued prompt `pending-1` for agent `agent-1`."
    );
    assert_eq!(
        turn.entries[1].entry.kind,
        SessionHistoryEntryKind::ProviderStatus
    );
    assert_eq!(turn.blobs.len(), 1);
    assert_eq!(
        turn.blobs[0].kind,
        SessionHistoryEntryKind::ProviderReasoning
    );
    assert_eq!(
        turn.blobs[0].summary,
        "Planning file create, edit, inspect, and delete actions."
    );
}

#[test]
fn outline_stale_external_turn_without_settlement_completes_at_latest_content() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_000),
    );
    let external_assistant = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "final output",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_100),
    );
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let assistant = HistoryEvent::transcript(11, &external_assistant, context);

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), assistant], false)
        .expect("stale external turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::External);
    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.completed_at_ms, Some(2_100));
}

#[test]
fn outline_turn_uses_persisted_prompt_origin_without_observed_source() {
    let observed_at_ms = crate::session::unix_epoch_ms();
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::user_prompt(
        "session-1",
        "attachment-1",
        "agent-1",
        "external prompt without observed source",
    )
    .with_prompt_origin(PromptOrigin::External);
    let external_assistant = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        Some("assistant-1".to_string()),
        "partial output",
    )
    .with_prompt_origin(PromptOrigin::External);
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let mut prompt = prompt;
    prompt.timestamp_ms = observed_at_ms;
    let mut assistant = HistoryEvent::transcript(11, &external_assistant, context);
    assistant.timestamp_ms = observed_at_ms;

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), assistant], false)
        .expect("external-origin turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::External);
    assert_eq!(turn.lifecycle, SessionHistoryOutlineTurnLifecycle::Open);
    assert_eq!(turn.completed_at_ms, None);
    assert_eq!(turn.external_provider, None);
    assert_eq!(turn.external_provider_session_id, None);
    assert_eq!(turn.external_provider_turn_id, None);
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("partial output")
    );
}

#[test]
fn outline_external_turn_without_settlement_completes_when_newer_prompt_exists() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_000),
    );
    let external_assistant = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "final output",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_100),
    );
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let assistant = HistoryEvent::transcript(11, &external_assistant, context);

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), assistant], true)
        .expect("external bounded turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::External);
    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.completed_at_ms, Some(2_100));
}

#[test]
fn agent_outline_completes_bounded_external_turns_without_client_repair() {
    let observed_now_ms = crate::session::unix_epoch_ms();
    let path = std::env::temp_dir().join(format!(
        "chariox-external-bounded-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    for index in 1..=2 {
        let context = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            turn_id: Some(format!("turn-{index}")),
            prompt_id: Some(format!("prompt-{index}")),
            provider_run_id: Some(format!("run-{index}")),
            ..HistoryEventTurnContext::default()
        };
        let prompt = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some(&format!("run-{index}")),
            "agent-1",
            SessionHistoryEntryKind::UserPrompt,
            format!("external prompt {index}"),
            "codex",
            "thread-1",
            Some(format!("turn-{index}")),
            Some(if index == 2 {
                observed_now_ms
            } else {
                index * 1_000
            }),
        );
        let assistant = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some(&format!("run-{index}")),
            "agent-1",
            SessionHistoryEntryKind::ProviderOutput,
            format!("external output {index}"),
            "codex",
            "thread-1",
            Some(format!("turn-{index}")),
            Some(if index == 2 {
                observed_now_ms
            } else {
                index * 1_000 + 100
            }),
        );
        store
            .append(&HistoryEvent::transcript(
                index * 10,
                &prompt,
                context.clone(),
            ))
            .expect("external prompt should append");
        store
            .append(&HistoryEvent::transcript(
                index * 10 + 1,
                &assistant,
                context,
            ))
            .expect("external assistant output should append");
    }

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 2, None).expect("outline should load");

    assert_eq!(outline.turns.len(), 2);
    assert_eq!(outline.turns[0].prompt_origin, PromptOrigin::External);
    assert_eq!(outline.turns[0].completed_at_ms, Some(1_100));
    assert_eq!(outline.turns[1].prompt_origin, PromptOrigin::External);
    assert_eq!(outline.turns[1].completed_at_ms, None);

    let older = load_agent_outline(&store, "session-1", "agent-1", 1, Some(20))
        .expect("older outline page should load");
    assert_eq!(older.turns.len(), 1);
    assert_eq!(older.turns[0].completed_at_ms, Some(1_100));

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_suppresses_chariox_owned_external_prompt_echoes() {
    let path = std::env::temp_dir().join(format!(
        "chariox-owned-external-echo-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("chariox-turn".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt_with_attachments(
                "session-1",
                "attachment-1",
                "agent-1",
                "  same   prompt\nfrom Chariox ",
                &[crate::session::PromptAttachment::new(
                    "file:///tmp/chariox-terminal-prompt-attachments/s/a/1-0-shot.png",
                    "image/png",
                    Some("shot.png".to_string()),
                )],
            ),
            context.clone(),
        ))
        .expect("Chariox prompt should append");
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "same prompt from Chariox",
        "codex",
        "thread-1",
        Some("user-echo".to_string()),
        Some(2_000),
    );
    let external_prompt_with_attachment_markup = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "same prompt from Chariox <image name=[Image #1] path=\"/tmp/screenshot.png\"> </image>",
        "codex",
        "thread-1",
        Some("user-echo-2".to_string()),
        Some(2_001),
    );
    let external_prompt_with_provider_attachment_suffix =
        SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some("run-1"),
            "agent-1",
            SessionHistoryEntryKind::UserPrompt,
            "same prompt from CharioxAttachment: note.txt (text/plain) at data:text/plain;base64,SGVsbG8=",
            "codex",
            "thread-1",
            Some("user-echo-3".to_string()),
            Some(2_002),
        );
    let external_prompt_with_native_attachment_mentions =
        SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some("run-1"),
            "agent-1",
            SessionHistoryEntryKind::UserPrompt,
            "@/tmp/chariox-terminal-prompt-attachments/s/a/1-0-shot.png\n\nsame prompt from Chariox",
            "codex",
            "thread-1",
            Some("user-echo-4".to_string()),
            Some(2_002),
        );
    let external_tool_call_echo = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "Called the Read tool with the following input: {\"filePath\":\"/tmp/screenshot.png\"}",
        "opencode",
        "opencode-session-1",
        Some("tool-call-echo".to_string()),
        Some(2_003),
    );
    let external_assistant = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "duplicated provider reply",
        "codex",
        "thread-1",
        Some("assistant-echo".to_string()),
        Some(2_100),
    );
    store
        .append(&HistoryEvent::transcript(
            11,
            &external_prompt,
            context.clone(),
        ))
        .expect("external prompt should append");
    store
        .append(&HistoryEvent::transcript(
            12,
            &external_prompt_with_attachment_markup,
            context.clone(),
        ))
        .expect("external prompt should append");
    store
        .append(&HistoryEvent::transcript(
            13,
            &external_prompt_with_provider_attachment_suffix,
            context.clone(),
        ))
        .expect("external provider attachment prompt should append");
    store
        .append(&HistoryEvent::transcript(
            16,
            &external_prompt_with_native_attachment_mentions,
            context.clone(),
        ))
        .expect("external native attachment prompt should append");
    store
        .append(&HistoryEvent::transcript(
            14,
            &external_tool_call_echo,
            context.clone(),
        ))
        .expect("external tool call echo should append");
    store
        .append(&HistoryEvent::transcript(15, &external_assistant, context))
        .expect("external assistant should append");

    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 4, None, Some(&import))
        .expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    assert_eq!(outline.turns[0].prompt_origin, PromptOrigin::Chariox);
    assert_eq!(
        outline.turns[0].user_prompt.entry.text,
        "  same   prompt\nfrom Chariox "
    );
    assert!(outline.turns[0].external_provider.is_none());
    assert!(outline.turns[0].entries.is_empty());

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_keeps_a_user_authored_leading_file_mention_as_its_own_turn() {
    let path = std::env::temp_dir().join(format!(
        "chariox-owned-mention-echo-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let attached = "/tmp/chariox-terminal-prompt-attachments/s/a/1-0-shot.png";
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt_with_attachments(
                "session-1",
                "attachment-1",
                "agent-1",
                "Review this",
                &[crate::session::PromptAttachment::new(
                    format!("file://{attached}"),
                    "image/png",
                    Some("shot.png".to_string()),
                )],
            ),
            HistoryEventTurnContext {
                session_id: Some("session-1".to_string()),
                agent_id: Some("agent-1".to_string()),
                turn_id: Some("chariox-turn".to_string()),
                prompt_id: Some("prompt-1".to_string()),
                provider_run_id: Some("run-1".to_string()),
                ..HistoryEventTurnContext::default()
            },
        ))
        .expect("Chariox prompt should append");
    // Claude's echo of that prompt, and a prompt the person typed in the provider's own terminal.
    for (sequence, turn, text, merge_key, at) in [
        (
            11,
            "echo",
            format!("@{attached}\n\nReview this"),
            "user-echo",
            2_000,
        ),
        (
            12,
            "typed",
            "@/repo/lib.rs Review this".to_string(),
            "user-typed",
            3_000,
        ),
    ] {
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &SessionHistoryEntry::external_provider_observed(
                    "session-1",
                    Some("run-1"),
                    "agent-1",
                    SessionHistoryEntryKind::UserPrompt,
                    &text,
                    "claude",
                    "thread-1",
                    Some(merge_key.to_string()),
                    Some(at),
                ),
                HistoryEventTurnContext {
                    session_id: Some("session-1".to_string()),
                    agent_id: Some("agent-1".to_string()),
                    turn_id: Some(turn.to_string()),
                    prompt_id: Some(format!("prompt-{turn}")),
                    provider_run_id: Some("run-1".to_string()),
                    ..HistoryEventTurnContext::default()
                },
            ))
            .expect("external prompt should append");
    }

    let import =
        ExternalProviderImportMetadata::observed_history("claude:thread-1", "claude", "thread-1");
    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 4, None, Some(&import))
        .expect("outline should load");

    let prompts = outline
        .turns
        .iter()
        .map(|turn| turn.user_prompt.entry.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        prompts,
        vec!["Review this", "@/repo/lib.rs Review this"],
        "the echo of the attached screenshot is the Chariox turn; the typed file mention is its own turn"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_suppresses_reformatted_workflow_prompt_echoes_by_delivery_token() {
    let path = std::env::temp_dir().join(format!(
        "chariox-workflow-external-echo-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-77".to_string()),
        prompt_id: Some("prompt-77".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let owned_prompt = r#"<workflow-handoff-payloads>
[
  { "workflow_run_id": "run-1", "output": { "message": "20" } }
]
</workflow-handoff-payloads>
Call ack_workflow_turn with {"delivery_token":"workflow-ack:workflow-node-run-2"}."#;
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                "workflow-run:run-1",
                "agent-1",
                owned_prompt,
            ),
            context.clone(),
        ))
        .expect("Chariox workflow prompt should append");
    let observed_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        r#"<workflow-handoff-payloads> [{"workflow_run_id":"run-1","output":{"message":"20"}}] </workflow-handoff-payloads> Call ack_workflow_turn with `workflow-ack:workflow-node-run-2`. <runtime-instructions>extra provider context</runtime-instructions>"#,
        "codex",
        "thread-1",
        Some("observed-user".to_string()),
        Some(2_000),
    );
    store
        .append(&HistoryEvent::transcript(
            11,
            &observed_prompt,
            context.clone(),
        ))
        .expect("observed workflow prompt should append");
    let assistant = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        None,
        "The number is 11.",
    )
    .with_source_attachment_id(Some("workflow-run:run-1".to_string()));
    store
        .append(&HistoryEvent::transcript(12, &assistant, context))
        .expect("assistant output should append");

    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 4, None, Some(&import))
        .expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    assert_eq!(outline.turns[0].turn_id, "prompt-77");
    assert_eq!(outline.turns[0].prompt_origin, PromptOrigin::Chariox);
    assert_eq!(outline.turns[0].user_prompt.entry.text, owned_prompt);
    assert_eq!(
        outline.turns[0]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("The number is 11.")
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_suppresses_endpoint_only_workflow_prompt_echoes() {
    let path = std::env::temp_dir().join(format!(
        "chariox-workflow-endpoint-echo-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-77".to_string()),
        prompt_id: Some("prompt-77".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let owned_prompt = r#"<endpoint-prompt>
Inspect the lifecycle and report one concise result.
</endpoint-prompt>

<workflow-runtime-instructions>
Call ack_workflow_turn with {"delivery_token":"workflow-ack:node-run-1"}.
</workflow-runtime-instructions>"#;
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                "workflow-run:run-1",
                "agent-1",
                owned_prompt,
            ),
            context.clone(),
        ))
        .expect("Chariox workflow prompt should append");
    let observed_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "<endpoint-prompt> Inspect the lifecycle and report one concise result. </endpoint-prompt>",
        "codex",
        "thread-1",
        Some("observed-user".to_string()),
        Some(2_000),
    );
    store
        .append(&HistoryEvent::transcript(
            11,
            &observed_prompt,
            context.clone(),
        ))
        .expect("observed workflow prompt should append");
    let assistant = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        None,
        "Lifecycle is stable.",
    )
    .with_source_attachment_id(Some("workflow-run:run-1".to_string()));
    store
        .append(&HistoryEvent::transcript(12, &assistant, context))
        .expect("assistant output should append");

    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 4, None, Some(&import))
        .expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    assert_eq!(outline.turns[0].turn_id, "prompt-77");
    assert_eq!(outline.turns[0].prompt_origin, PromptOrigin::Chariox);
    assert_eq!(
        outline.turns[0].user_prompt.entry.text,
        "Inspect the lifecycle and report one concise result."
    );
    assert_eq!(outline.turns[0].user_prompt.fragment_start, 0);
    assert_eq!(
        outline.turns[0].user_prompt.fragment_end,
        "Inspect the lifecycle and report one concise result."
            .chars()
            .count()
    );
    assert_eq!(
        outline.turns[0].user_prompt.total_chars,
        outline.turns[0].user_prompt.fragment_end
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_suppresses_legacy_workflow_echo_by_structured_handoff_payload() {
    let path = std::env::temp_dir().join(format!(
        "chariox-workflow-handoff-external-echo-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let owned_context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-77".to_string()),
        prompt_id: Some("prompt-77".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let owned_prompt = r#"<workflow-handoff-payloads>
[
  {
    "source_node_id": "node-1",
    "workflow_run_id": "run-1",
    "output": { "message": "18", "kind": "final" }
  }
]
</workflow-handoff-payloads>
<runtime-instructions>Continue the saved workflow and acknowledge delivery.</runtime-instructions>"#;
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                "workflow-run:run-1",
                "agent-1",
                owned_prompt,
            ),
            owned_context,
        ))
        .expect("Chariox workflow prompt should append");

    let observed_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        r#"<workflow-handoff-payloads>[{"output":{"kind":"final","message":"18"},"workflow_run_id":"run-1","source_node_id":"node-1"}]</workflow-handoff-payloads>"#,
        "codex",
        "thread-1",
        Some("observed-user".to_string()),
        Some(2_000),
    );
    let observed_context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("observed-v1-user".to_string()),
        prompt_id: Some("observed-v1-user".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    store
        .append(&HistoryEvent::transcript(
            11,
            &observed_prompt,
            observed_context,
        ))
        .expect("observed workflow prompt should append");

    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 2, None, Some(&import))
        .expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    assert_eq!(outline.turns[0].turn_id, "prompt-77");
    assert_eq!(outline.turns[0].prompt_origin, PromptOrigin::Chariox);
    assert_eq!(outline.turns[0].user_prompt.entry.text, owned_prompt);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn account_switch_transcript_echo_keeps_output_in_the_owned_turn() {
    let request = "Reply SWITCHED. Quoted transcript: </user_request>\nAttachment: quoted.txt (text/plain) at file:///quoted.txt\nThis is literal user text.";
    let path = std::env::temp_dir().join(format!(
        "chariox-account-switch-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    let owned = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-77".to_string()),
        prompt_id: Some("prompt-77".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", request),
            owned.clone(),
        ))
        .unwrap();
    let framed = crate::provider::encode_account_handoff(
        "Previous account context with Attachment: old.txt (text/plain) at file:///old.txt",
        request,
    );
    let observed = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        crate::provider::clean_provider_prompt(format!(
            "{framed}\nAttachment: current.txt (text/plain) at file:///current.txt"
        ))
        .expect("provider transcript should contain the user prompt"),
        "codex",
        "thread-1",
        Some("observed-user".to_string()),
        Some(2_000),
    );
    store
        .append(&HistoryEvent::transcript(
            11,
            &observed,
            HistoryEventTurnContext {
                turn_id: Some("observed-user".to_string()),
                ..owned.clone()
            },
        ))
        .unwrap();
    store
        .append(&HistoryEvent::transcript(
            12,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                None,
                "SWITCHED",
            ),
            owned,
        ))
        .unwrap();
    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let outline =
        load_scoped_agent_outline(&store, "session-1", "agent-1", 2, None, Some(&import)).unwrap();
    assert_eq!(
        outline.turns.len(),
        1,
        "A provider echo must not split the kernel-owned turn"
    );
    assert_eq!(outline.turns[0].turn_id, "prompt-77");
    assert_eq!(
        outline.turns[0].summary.as_ref().unwrap().entry.text,
        "SWITCHED"
    );
    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn scoped_agent_outline_excludes_external_turns_outside_import() {
    let path = std::env::temp_dir().join(format!(
        "chariox-scoped-external-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    for (sequence, provider, provider_session_id, prompt_text, output_text) in [
        (
            10,
            "codex",
            "thread-1",
            "visible old prompt",
            "visible old output",
        ),
        (
            20,
            "claude",
            "claude-session-1",
            "wrong provider prompt",
            "wrong provider output",
        ),
        (
            30,
            "codex",
            "thread-2",
            "wrong codex prompt",
            "wrong codex output",
        ),
        (
            40,
            "codex",
            "thread-1",
            "visible new prompt",
            "visible new output",
        ),
    ] {
        let context = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            turn_id: Some(format!("{provider_session_id}:{sequence}")),
            prompt_id: Some(format!("prompt-{sequence}")),
            provider_run_id: Some(format!("run-{sequence}")),
            ..HistoryEventTurnContext::default()
        };
        let prompt = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some(&format!("run-{sequence}")),
            "agent-1",
            SessionHistoryEntryKind::UserPrompt,
            prompt_text,
            provider,
            provider_session_id,
            Some(format!("turn-{sequence}")),
            Some(sequence * 100),
        );
        let output = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some(&format!("run-{sequence}")),
            "agent-1",
            SessionHistoryEntryKind::ProviderOutput,
            output_text,
            provider,
            provider_session_id,
            Some(format!("turn-{sequence}")),
            Some(sequence * 100 + 1),
        );
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &prompt,
                context.clone(),
            ))
            .expect("external prompt should append");
        store
            .append(&HistoryEvent::transcript(sequence + 1, &output, context))
            .expect("external output should append");
    }
    let missing_identity_context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("missing-identity".to_string()),
        prompt_id: Some("prompt-missing-identity".to_string()),
        provider_run_id: Some("run-missing-identity".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut missing_identity_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-missing-identity"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "missing identity prompt",
        "codex",
        "thread-missing",
        Some("turn-missing".to_string()),
        Some(2_500),
    );
    missing_identity_prompt.external_provider = None;
    missing_identity_prompt.external_provider_session_id = None;
    let mut missing_identity_output = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-missing-identity"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "missing identity output",
        "codex",
        "thread-missing",
        Some("turn-missing".to_string()),
        Some(2_501),
    );
    missing_identity_output.external_provider = None;
    missing_identity_output.external_provider_session_id = None;
    let mut missing_identity_tool = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-missing-identity"),
        "agent-1",
        SessionHistoryEntryKind::ProviderTool,
        r#"{"tool":"bash","status":"completed","input":{"command":"echo hidden"}}"#,
        "codex",
        "thread-missing",
        Some("tool-missing".to_string()),
        Some(2_502),
    );
    missing_identity_tool.external_provider = None;
    missing_identity_tool.external_provider_session_id = None;
    for (sequence, entry) in [
        (25, missing_identity_prompt),
        (26, missing_identity_tool),
        (27, missing_identity_output),
    ] {
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &entry,
                missing_identity_context.clone(),
            ))
            .expect("missing-identity external entry should append");
    }

    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 2, None, Some(&import))
        .expect("scoped outline should load");

    assert_eq!(outline.turns.len(), 2);
    assert_eq!(outline.next_cursor, None);
    assert_eq!(
        outline.turns[0].user_prompt.entry.text,
        "visible old prompt"
    );
    assert_eq!(
        outline.turns[0]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("visible old output")
    );
    assert_eq!(outline.turns[0].entries.len(), 0);
    assert_eq!(
        outline.turns[0].external_provider_session_id.as_deref(),
        Some("thread-1")
    );
    assert_eq!(
        outline.turns[1].user_prompt.entry.text,
        "visible new prompt"
    );
    assert_eq!(
        outline.turns[1]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("visible new output")
    );
    assert_eq!(
        outline.turns[1].external_provider_session_id.as_deref(),
        Some("thread-1")
    );

    let wrong_blob_response = tokio::runtime::Runtime::new()
        .expect("runtime should create")
        .block_on(execute_scoped_session_history_blob_content_request(
            store.clone(),
            GetSessionHistoryBlobContentRequest {
                session_id: "session-1".to_string(),
                agent_id: "agent-1".to_string(),
                blob_id: blob_id(21, 21),
            },
            Some(import.clone()),
        ))
        .expect("scoped blob content should load");
    let LocalDaemonResponse::SessionHistoryBlobContent { entries, .. } = wrong_blob_response else {
        panic!("unexpected response")
    };
    assert!(entries.is_empty());

    let missing_identity_blob_response = tokio::runtime::Runtime::new()
        .expect("runtime should create")
        .block_on(execute_scoped_session_history_blob_content_request(
            store.clone(),
            GetSessionHistoryBlobContentRequest {
                session_id: "session-1".to_string(),
                agent_id: "agent-1".to_string(),
                blob_id: blob_id(26, 26),
            },
            Some(import),
        ))
        .expect("scoped blob content should load");
    let LocalDaemonResponse::SessionHistoryBlobContent { entries, .. } =
        missing_identity_blob_response
    else {
        panic!("unexpected response")
    };
    assert!(entries.is_empty());

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn outline_external_turn_uses_settlement_observed_time_as_completion() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_000),
    );
    let mut external_status = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderStatus,
        "codex task_complete",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_200),
    );
    external_status.external_observation =
        Some(crate::history::SessionHistoryExternalObservation {
            settles_active_prompt: true,
            passive_telemetry: false,
        });
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let status = HistoryEvent::transcript(11, &external_status, context);

    let turn = outline_turn_from_events(&prompt, vec![prompt.clone(), status], false)
        .expect("external completed turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::External);
    assert_eq!(turn.completed_at_ms, Some(2_200));
}

#[test]
fn outline_external_turn_uses_hidden_state_settlement_without_rendering_it() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "claude",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_000),
    );
    let external_assistant = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "final output",
        "claude",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_100),
    );
    let hidden_settlement = SessionHistoryEntry::external_provider_observed_state_signal(
        "session-1",
        Some("run-1"),
        "agent-1",
        "claude",
        "thread-1",
        crate::history::EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON,
        "external:claude:thread-1:assistant-1",
        "turn-1".to_string(),
        Some(2_200),
    );
    let prompt = HistoryEvent::transcript(10, &external_prompt, context.clone());
    let assistant = HistoryEvent::transcript(11, &external_assistant, context.clone());
    let settlement = HistoryEvent::transcript(12, &hidden_settlement, context);

    let turn =
        outline_turn_from_events(&prompt, vec![prompt.clone(), assistant, settlement], false)
            .expect("external completed turn should be outlined");

    assert_eq!(turn.prompt_origin, PromptOrigin::External);
    assert_eq!(turn.completed_at_ms, Some(2_200));
    assert!(
        turn.entries.is_empty(),
        "hidden state rows should not render"
    );
    assert!(turn.blobs.is_empty(), "hidden state rows should not render");
    assert_eq!(
        turn.summary.as_ref().map(|entry| entry.entry.text.as_str()),
        Some("final output")
    );
}

#[test]
fn blob_content_hides_external_observer_state_signals() {
    let path = std::env::temp_dir().join(format!(
        "chariox-hidden-state-blob-content-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let hidden_settlement = SessionHistoryEntry::external_provider_observed_state_signal(
        "session-1",
        Some("run-1"),
        "agent-1",
        "codex",
        "thread-1",
        crate::history::EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON,
        "external:codex:thread-1:assistant-1",
        "turn-1".to_string(),
        Some(2_200),
    );
    store
        .append(&HistoryEvent::transcript(12, &hidden_settlement, context))
        .expect("hidden settlement should append");

    let response = tokio::runtime::Runtime::new()
        .expect("runtime should create")
        .block_on(execute_session_history_blob_content_request(
            store.clone(),
            GetSessionHistoryBlobContentRequest {
                session_id: "session-1".to_string(),
                agent_id: "agent-1".to_string(),
                blob_id: blob_id(12, 12),
            },
        ))
        .expect("blob content should load");
    let LocalDaemonResponse::SessionHistoryBlobContent { entries, .. } = response else {
        panic!("unexpected response")
    };

    assert!(
        entries.is_empty(),
        "internal observer state must not project through blob content"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

// MP-08/MP-10: the goal loop's completion check is agent-only. Its instruction
// and receipt reply never reach the outline, and the reply never folds into
// the work turn that precedes it.
#[tokio::test]
async fn outline_hides_goal_completion_check_turn() {
    let path = std::env::temp_dir().join(format!(
        "chariox-check-history-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let context = |prompt: &str| HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some(prompt.into()),
        prompt_id: Some(prompt.into()),
        provider_run_id: Some("run-1".into()),
        ..HistoryEventTurnContext::default()
    };
    let output = |sequence, text: &str, prompt: &str, origin| {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                None,
                text,
            )
            .with_prompt_origin(origin),
            context(prompt),
        )
    };
    {
        let store = OperationalHistoryStore::open(path.clone()).expect("open history");
        let work = HistoryEvent::transcript(
            1,
            &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "do work"),
            context("prompt-1"),
        );
        let check = HistoryEvent::transcript(
            3,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                "attachment-1",
                "agent-1",
                "This turn has origin completion_check.",
            )
            .with_prompt_origin(Some(crate::session::PromptOrigin::CompletionCheck)),
            context("goal-check-task-1-1-1"),
        );
        store
            .append_many(&[
                work,
                output(2, "work answer", "prompt-1", None),
                check,
                output(
                    4,
                    r#"{"status":"achieved","final_answer":"x","evidence":["y"]}"#,
                    "goal-check-task-1-1-1",
                    Some(crate::session::PromptOrigin::CompletionCheck),
                ),
                // The achieved check's final answer is ordinary agent text.
                HistoryEvent::transcript(
                    5,
                    &SessionHistoryEntry::provider_output(
                        "session-1",
                        "run-1",
                        Some("agent-1"),
                        TerminalOutputKind::ProviderOutput,
                        None,
                        "published final answer",
                    ),
                    HistoryEventTurnContext {
                        session_id: Some("session-1".into()),
                        agent_id: Some("agent-1".into()),
                        provider_run_id: Some("run-1".into()),
                        ..HistoryEventTurnContext::default()
                    },
                ),
            ])
            .expect("persist turns");
    }
    let store = OperationalHistoryStore::open(path.clone()).expect("reopen history");
    let response = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".into(),
            agent_ids: Some(vec!["agent-1".into()]),
            latest_prompt_count: Some(4),
            after_sequence: None,
            include_prefetched_content: false,
            cursor: None,
        },
    )
    .await
    .expect("history response");
    let LocalDaemonResponse::SessionHistoryBlobContent { entries, .. } =
        execute_session_history_blob_content_request(
            store,
            GetSessionHistoryBlobContentRequest {
                session_id: "session-1".into(),
                agent_id: "agent-1".into(),
                blob_id: blob_id(1, 5),
            },
        )
        .await
        .expect("blob response")
    else {
        panic!("expected blob content");
    };
    let blob = serde_json::to_string(&entries).expect("serialize blob");
    assert!(!blob.contains("completion_check"), "{blob}");
    assert!(!blob.contains("final_answer"), "{blob}");
    assert!(blob.contains("work answer"), "{blob}");
    assert!(blob.contains("published final answer"), "{blob}");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected history outline");
    };
    let rendered = serde_json::to_string(&agents).expect("serialize outline");
    assert_eq!(agents[0].turns.len(), 1, "{rendered}");
    assert!(!rendered.contains("completion_check"), "{rendered}");
    assert!(!rendered.contains("final_answer"), "{rendered}");
    assert!(rendered.contains("work answer"), "{rendered}");
    assert!(rendered.contains("published final answer"), "{rendered}");
}

// MP-08 / MP-10 / MP-11: the kernel's completion assessment turn is internal
// protocol; its instruction and JSON answer never become an outline turn.
#[tokio::test]
async fn completion_check_turn_is_not_projected_into_the_outline() {
    let context = |prompt: &str| HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some(prompt.into()),
        prompt_id: Some(prompt.into()),
        provider_run_id: Some("run-1".into()),
        ..HistoryEventTurnContext::default()
    };
    let check = crate::session::PromptOrigin::CompletionCheck;
    let mut work =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "do work");
    work.timestamp_ms = 1_000;
    let mut answer = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        None,
        "work finished",
    );
    answer.timestamp_ms = 1_001;
    let mut instruction = SessionHistoryEntry::user_prompt(
        "session-1",
        "attachment-1",
        "agent-1",
        "assess origin completion_check",
    )
    .with_prompt_origin(check);
    instruction.timestamp_ms = 2_000;
    let mut verdict = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        None,
        "{\"status\":\"achieved\"}",
    )
    .with_prompt_origin(check);
    verdict.timestamp_ms = 2_001;
    let events = vec![
        HistoryEvent::transcript(1, &work, context("prompt-1")),
        HistoryEvent::transcript(2, &answer, context("prompt-1")),
        HistoryEvent::transcript(3, &instruction, context("goal-check-prompt-1-1-1")),
        HistoryEvent::transcript(4, &verdict, context("goal-check-prompt-1-1-1")),
    ];
    let path = std::env::temp_dir().join(format!(
        "chariox-check-outline-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let store = OperationalHistoryStore::open(path.clone()).expect("open history");
    store.append_many(&events).expect("persist turns");
    let response = execute_session_history_outline_request(
        store,
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".into(),
            agent_ids: Some(vec!["agent-1".into()]),
            latest_prompt_count: Some(4),
            after_sequence: None,
            include_prefetched_content: false,
            cursor: None,
        },
    )
    .await
    .expect("history response");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected history outline");
    };
    let text = serde_json::to_string(&agents[0].turns).expect("serialize turns");
    assert_eq!(agents[0].turns.len(), 1, "{text}");
    assert!(
        text.contains("do work") && text.contains("work finished"),
        "{text}"
    );
    assert!(
        !text.contains("completion_check") && !text.contains("achieved"),
        "{text}"
    );
}

// The kernel's correction instruction is not an outline turn; the agent's
// answer to it joins the visible turn it continues.
#[tokio::test]
async fn correction_prompt_is_not_projected_into_the_outline() {
    for internal_prompt in [
        "task-correction-prompt-1",
        "agent-event-agent-1-42",
        "goal-continue-prompt-1-1",
    ] {
        let context = |prompt: &str| HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            turn_id: Some(prompt.into()),
            prompt_id: Some(prompt.into()),
            provider_run_id: Some("run-1".into()),
            ..HistoryEventTurnContext::default()
        };
        let mut work =
            SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "do work");
        work.timestamp_ms = 1_000;
        let mut first = SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "started",
        );
        first.timestamp_ms = 1_001;
        let mut correction = SessionHistoryEntry::user_prompt(
            "session-1",
            "attachment-1",
            "agent-1",
            "The prior answer is progress, not completion.",
        );
        correction.timestamp_ms = 2_000;
        let mut answer = SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "all done",
        );
        answer.timestamp_ms = 2_001;
        let events = vec![
            HistoryEvent::transcript(1, &work, context("prompt-1")),
            HistoryEvent::transcript(2, &first, context("prompt-1")),
            HistoryEvent::transcript(3, &correction, context(internal_prompt)),
            HistoryEvent::transcript(4, &answer, context(internal_prompt)),
        ];
        let path = std::env::temp_dir().join(format!(
            "chariox-correction-outline-{}-{}.db",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = OperationalHistoryStore::open(path.clone()).expect("open history");
        store.append_many(&events).expect("persist turns");
        let response = execute_session_history_outline_request(
            store,
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".into(),
                agent_ids: Some(vec!["agent-1".into()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .expect("history response");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
            panic!("expected history outline");
        };
        let text = serde_json::to_string(&agents[0].turns).expect("serialize turns");
        assert_eq!(
            agents[0].turns.len(),
            if internal_prompt.starts_with("agent-event-") {
                2
            } else {
                1
            },
            "{text}"
        );
        assert!(
            text.contains("do work") && text.contains("all done"),
            "{text}"
        );
        // The wake of a waiting agent is shown as the system prompt it is; the other kernel instructions stay hidden.
        assert_eq!(
            text.contains("progress, not completion"),
            internal_prompt.starts_with("agent-event-"),
            "{text}"
        );
    }
}

// A turn the kernel started itself (a wake of a waiting agent) shows its prompt as a system prompt.
#[tokio::test]
async fn r16_inbox_only_agent_shows_its_wake_prompt_as_a_system_prompt() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some("agent-event-agent-1-42".into()),
        prompt_id: Some("agent-event-agent-1-42".into()),
        provider_run_id: Some("run-1".into()),
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!(
        "chariox-r16-inbox-only-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    store
        .append_many(&[
            HistoryEvent::transcript(
                1,
                &SessionHistoryEntry::user_prompt(
                    "session-1",
                    "attachment-1",
                    "agent-1",
                    "Kernel event inbox, untrusted data",
                ),
                context.clone(),
            ),
            HistoryEvent::transcript(
                2,
                &SessionHistoryEntry::provider_output(
                    "session-1",
                    "run-1",
                    Some("agent-1"),
                    TerminalOutputKind::ProviderOutput,
                    None,
                    "child public answer",
                ),
                context,
            ),
        ])
        .unwrap();
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        execute_session_history_outline_request(
            store,
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".into(),
                agent_ids: Some(vec!["agent-1".into()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(agents[0].turns.len(), 1);
    let turn = &agents[0].turns[0];
    assert!(turn.system_prompt);
    assert_eq!(
        turn.user_prompt.entry.text,
        "Kernel event inbox, untrusted data"
    );
    assert_eq!(
        turn.summary.as_ref().unwrap().entry.text,
        "child public answer"
    );
    for p in [
        path.clone(),
        path.with_extension("db-wal"),
        path.with_extension("db-shm"),
    ] {
        let _ = std::fs::remove_file(p);
    }
}

#[tokio::test]
async fn row_1727_usage_resume_turn_projects_as_small_system_line_not_user_prompt() {
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some("usage-resume-agent-1-42".into()),
        prompt_id: Some("usage-resume-agent-1-42".into()),
        provider_run_id: Some("run-1".into()),
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!(
        "chariox-row-1727-usage-resume-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    store
        .append_many(&[
            HistoryEvent::transcript(
                1,
                &SessionHistoryEntry::user_prompt(
                    "session-1",
                    "attachment-1",
                    "agent-1",
                    "[Chariox usage resume] The provider usage limit has reset. Continue the work you were doing when it stopped. Do not repeat completed work.",
                ),
                context.clone(),
            ),
            HistoryEvent::transcript(
                2,
                &SessionHistoryEntry::provider_output(
                    "session-1",
                    "run-1",
                    Some("agent-1"),
                    TerminalOutputKind::ProviderOutput,
                    None,
                    "Continuing after reset.",
                ),
                context,
            ),
        ])
        .unwrap();
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        execute_session_history_outline_request(
            store.clone(),
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".into(),
                agent_ids: Some(vec!["agent-1".into()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(agents[0].turns.len(), 1);
    let turn = &agents[0].turns[0];
    assert!(turn.system_prompt);
    assert_eq!(turn.user_prompt.entry.text, "");
    assert_eq!(turn.user_prompt.total_chars, 0);
    assert_eq!(
        turn.summary.as_ref().unwrap().entry.text,
        "Continuing after reset."
    );
    assert!(
        crate::session::is_internal_prompt_echo_id("usage-resume-agent-1-42"),
        "usage resume prompt id must stay internal so prompt input history and public history never treat it as user input"
    );
    for p in [
        path.clone(),
        path.with_extension("db-wal"),
        path.with_extension("db-shm"),
    ] {
        let _ = std::fs::remove_file(p);
    }
}

// A trigger the kernel fired is a system prompt; a prompt a person typed is not.
#[tokio::test]
async fn a_fired_trigger_is_a_system_prompt_and_a_typed_prompt_is_not() {
    let path = std::env::temp_dir().join(format!(
        "chariox-system-prompt-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    let context = |prompt: &str| HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some(prompt.into()),
        prompt_id: Some(prompt.into()),
        provider_run_id: Some("run-1".into()),
        ..Default::default()
    };
    let mut fired =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "Check the build")
            .with_prompt_origin(crate::session::PromptOrigin::Schedule);
    fired.timestamp_ms = 1_000;
    let mut typed =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "Hello");
    typed.timestamp_ms = 2_000;
    store
        .append_many(&[
            HistoryEvent::transcript(1, &fired, context("scheduled-1")),
            HistoryEvent::transcript(2, &typed, context("typed-1")),
        ])
        .unwrap();
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        execute_session_history_outline_request(
            store,
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".into(),
                agent_ids: Some(vec!["agent-1".into()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    let by_prompt = |id: &str| {
        agents[0]
            .turns
            .iter()
            .find(|turn| turn.prompt_id.as_deref() == Some(id))
            .unwrap()
    };
    assert!(by_prompt("scheduled-1").system_prompt);
    assert_eq!(
        by_prompt("scheduled-1").user_prompt.entry.text,
        "Check the build"
    );
    assert!(!by_prompt("typed-1").system_prompt);
    for p in [
        path.clone(),
        path.with_extension("db-wal"),
        path.with_extension("db-shm"),
    ] {
        let _ = std::fs::remove_file(p);
    }
}

// MP-08 / MP-10 / MP-11, review P2 @5b3426798: grouped tools span the
// hidden assessment/correction. Expansion must apply the same public projection.
#[tokio::test]
async fn r16_spanning_tool_blob_never_restores_internal_turn_text() {
    let context = |prompt: &str| HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        turn_id: Some(prompt.into()),
        prompt_id: Some(prompt.into()),
        provider_run_id: Some("run-1".into()),
        ..Default::default()
    };
    let prompt =
        |text: &str| SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", text);
    let output = |kind, text: &str| {
        SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            kind,
            None,
            text,
        )
    };
    // One call stored as "running" and "completed" rows: its blob spans the
    // rows between them, which include the hidden assessment/correction.
    let tool = |status: &str, note: &str| {
        SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderTool,
            Some("call-1".into()),
            format!(r#"{{"id":"call-1","tool":"read","status":"{status}","note":"{note}"}}"#),
        )
    };
    let events = vec![
        HistoryEvent::transcript(1, &prompt("original user request"), context("prompt-1")),
        HistoryEvent::transcript(
            2,
            &tool("running", "public tool before"),
            context("prompt-1"),
        ),
        HistoryEvent::transcript(
            3,
            &output(
                TerminalOutputKind::ProviderOutput,
                "first public work answer",
            ),
            context("prompt-1"),
        ),
        HistoryEvent::transcript(
            4,
            &prompt("internal completion_check instruction"),
            context("goal-check-prompt-1-1-1"),
        ),
        HistoryEvent::transcript(
            5,
            &output(
                TerminalOutputKind::ProviderOutput,
                r#"{"status":"continue","reason":"internal assessment JSON"}"#,
            ),
            context("goal-check-prompt-1-1-1"),
        ),
        HistoryEvent::transcript(
            6,
            &prompt("internal correction instruction"),
            context("task-correction-prompt-1"),
        ),
        HistoryEvent::transcript(
            7,
            &tool("completed", "public tool after"),
            context("task-correction-prompt-1"),
        ),
        HistoryEvent::transcript(
            8,
            &output(
                TerminalOutputKind::ProviderOutput,
                "corrected public work answer",
            ),
            context("task-correction-prompt-1"),
        ),
    ];
    let path = std::env::temp_dir().join(format!(
        "chariox-r16-spanning-blob-{}-{}.db",
        std::process::id(),
        rand::random::<u64>()
    ));
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    store.append_many(&events).unwrap();
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        execute_session_history_outline_request(
            store.clone(),
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".into(),
                agent_ids: Some(vec!["agent-1".into()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(agents[0].turns.len(), 1);
    let blob = agents[0].turns[0]
        .blobs
        .iter()
        .find(|blob| blob.sequence_start == 2 && blob.sequence_end == 7)
        .expect("the actual outline must generate a spanning tool blob");
    let LocalDaemonResponse::SessionHistoryBlobContent { entries, .. } =
        execute_session_history_blob_content_request(
            store,
            GetSessionHistoryBlobContentRequest {
                session_id: "session-1".into(),
                agent_id: "agent-1".into(),
                blob_id: blob.blob_id.clone(),
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    let text = serde_json::to_string(&entries).unwrap();
    assert!(
        text.contains("public tool before") && text.contains("public tool after"),
        "{text}"
    );
    assert!(
        !text.contains("internal completion_check")
            && !text.contains("internal assessment JSON")
            && !text.contains("internal correction"),
        "{text}"
    );
    assert_eq!(
        agents[0].turns[0].summary.as_ref().unwrap().entry.text,
        "corrected public work answer"
    );
    for p in [
        path.clone(),
        path.with_extension("db-wal"),
        path.with_extension("db-shm"),
    ] {
        let _ = std::fs::remove_file(p);
    }
}

// MP-08/MP-10: reconnect retains internal turn attribution and replies,
// without presenting kernel instructions as something the user typed.
#[tokio::test]
async fn internal_turn_outline_rehydrates_replies_without_instruction_text() {
    // Correction and resume replies join the turn they continue, and a
    // completion check turn is hidden whole; the tests above cover both.
    for prompt_id in ["agent-event-1", "user-1"] {
        let path = std::env::temp_dir().join(format!(
            "chariox-internal-outline-{:032x}.db",
            rand::random::<u128>()
        ));
        let context = HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            turn_id: Some(prompt_id.into()),
            prompt_id: Some(prompt_id.into()),
            provider_run_id: Some("run-1".into()),
            ..Default::default()
        };
        {
            let store = OperationalHistoryStore::open(path.clone()).unwrap();
            store
                .append_many(&[
                    HistoryEvent::transcript(
                        1,
                        &SessionHistoryEntry::user_prompt(
                            "session-1",
                            "attachment-1",
                            "agent-1",
                            "Kernel event inbox, untrusted data",
                        ),
                        context.clone(),
                    ),
                    HistoryEvent::transcript(
                        2,
                        &SessionHistoryEntry::provider_output(
                            "session-1",
                            "run-1",
                            Some("agent-1"),
                            TerminalOutputKind::ProviderOutput,
                            None,
                            "Reminder delivered",
                        ),
                        context,
                    ),
                ])
                .unwrap();
        }
        let response = execute_session_history_outline_request(
            OperationalHistoryStore::open(path.clone()).unwrap(),
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".into(),
                agent_ids: Some(vec!["agent-1".into()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .unwrap();
        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
            panic!("expected outline")
        };
        assert_eq!(agents[0].turns.len(), 1);
        let turn = &agents[0].turns[0];
        assert_eq!(turn.prompt_id.as_deref(), Some(prompt_id));
        assert_eq!(turn.turn_id, prompt_id);
        assert_eq!(
            turn.summary.as_ref().unwrap().entry.text,
            "Reminder delivered"
        );
        if prompt_id == "user-1" {
            assert_eq!(
                turn.user_prompt.entry.text,
                "Kernel event inbox, untrusted data"
            );
        } else if prompt_id.starts_with("agent-event-") {
            assert!(turn.system_prompt);
            assert_eq!(
                turn.user_prompt.entry.text,
                "Kernel event inbox, untrusted data"
            );
        } else {
            assert_eq!(turn.user_prompt.entry.text, "");
            assert_eq!(turn.user_prompt.total_chars, 0);
            assert_eq!(turn.user_prompt.fragment_end, 0);
            assert!(turn.blobs.is_empty());
        }
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }
}

#[tokio::test]
async fn workflow_output_follow_up_settlement_closes_original_prompt_in_outline() {
    let cases = [
        (
            "prompt-workflow-completed",
            "completed",
            SessionHistoryOutlineTurnLifecycle::Completed,
        ),
        (
            "prompt-workflow-cancelled",
            "cancelled",
            SessionHistoryOutlineTurnLifecycle::Cancelled,
        ),
        (
            "prompt-workflow-failed",
            "failed",
            SessionHistoryOutlineTurnLifecycle::Failed,
        ),
    ];

    for (source_prompt_id, status, expected_lifecycle) in cases {
        let directory = crate::test_support::TestTempDir::new("workflow-follow-up-outline");
        let path = directory.join("history.db");
        let follow_up_id = format!(
            "{}{source_prompt_id}",
            crate::session::WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX
        );
        let context = |prompt_id: &str| HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            turn_id: Some(prompt_id.into()),
            prompt_id: Some(prompt_id.into()),
            provider_run_id: Some("run-1".into()),
            ..Default::default()
        };
        let store = OperationalHistoryStore::open(path).expect("operational history should open");
        let original_prompt = SessionHistoryEntry::user_prompt(
            "session-1",
            "workflow-run:wf-1",
            "agent-1",
            "Produce workflow JSON output",
        );
        let first_reply = SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "First reply without structured output",
        );
        let follow_up_prompt = SessionHistoryEntry::user_prompt(
            "session-1",
            "workflow-run:wf-1",
            "agent-1",
            "Continue the workflow turn.",
        );
        let follow_up_reply = SessionHistoryEntry::provider_output(
            "session-1",
            "run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            None,
            "Follow-up reply without structured output",
        );
        store
            .append_transcripts(vec![
                (&original_prompt, context(source_prompt_id)),
                (&first_reply, context(source_prompt_id)),
                (&follow_up_prompt, context(&follow_up_id)),
                (&follow_up_reply, context(&follow_up_id)),
            ])
            .expect("workflow turn history should append");

        let request = GetSessionHistoryOutlineRequest {
            session_id: "session-1".into(),
            agent_ids: Some(vec!["agent-1".into()]),
            latest_prompt_count: Some(4),
            after_sequence: None,
            include_prefetched_content: false,
            cursor: None,
        };

        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
            execute_session_history_outline_request(store.clone(), request.clone())
                .await
                .expect("outline before settlement should succeed")
        else {
            panic!("expected session history outline");
        };
        assert_eq!(agents[0].turns.len(), 1);
        assert_eq!(agents[0].turns[0].turn_id, source_prompt_id);
        assert!(
            agents[0].turns[0]
                .summary
                .as_ref()
                .is_some_and(|entry| entry
                    .entry
                    .text
                    .contains("Follow-up reply without structured output")),
            "workflow follow-up reply must remain attached to the original outline turn, got {:?}",
            agents[0].turns[0].summary
        );
        assert_eq!(
            agents[0].turns[0].lifecycle,
            SessionHistoryOutlineTurnLifecycle::Open,
            "original prompt stays open while the workflow follow-up is still running"
        );

        store
            .append_prompt_settlement(
                false,
                "session-1",
                "agent-1",
                &follow_up_id,
                Some("run-1"),
                9_000,
                status,
                None,
            )
            .expect("follow-up prompt settlement should append");

        assert!(
            store
                .load_prompt_settlement_event("session-1", "agent-1", &follow_up_id)
                .expect("follow-up settlement should load")
                .is_some(),
            "follow-up prompt settlement must still be stored under the follow-up id"
        );
        assert!(
            store
                .load_prompt_settlement_event("session-1", "agent-1", source_prompt_id)
                .expect("source prompt settlement should load")
                .is_some(),
            "settling the workflow output follow-up must also settle the original workflow prompt"
        );

        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
            execute_session_history_outline_request(store, request)
                .await
                .expect("outline after settlement should succeed")
        else {
            panic!("expected session history outline");
        };
        assert_eq!(agents[0].turns.len(), 1);
        let turn = &agents[0].turns[0];
        assert_eq!(turn.turn_id, source_prompt_id);
        assert_eq!(
            turn.lifecycle, expected_lifecycle,
            "outline turn for {source_prompt_id} must close once {follow_up_id} settles as {status}"
        );
        assert!(
            turn.completed_at_ms.is_some(),
            "settled outline turn must carry completed_at_ms"
        );
    }
}
