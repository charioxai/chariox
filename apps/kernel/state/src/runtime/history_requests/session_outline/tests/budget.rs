use std::collections::{BTreeMap, BTreeSet};

use super::*;

const RELAY_CEILING_BYTES: usize = 1024 * 1024;
const RUN: &str = "run-1";

fn temp_store(label: &str) -> (crate::test_support::TestTempDir, OperationalHistoryStore) {
    let dir = crate::test_support::TestTempDir::new(label);
    let store =
        OperationalHistoryStore::open(dir.join("outline.db")).expect("operational store opens");
    (dir, store)
}

fn turn_context(agent_id: &str, turn_id: &str) -> HistoryEventTurnContext {
    HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some(agent_id.to_string()),
        turn_id: Some(turn_id.to_string()),
        prompt_id: Some(turn_id.to_string()),
        provider_run_id: Some(RUN.to_string()),
        ..HistoryEventTurnContext::default()
    }
}

fn tool_event(
    agent_id: &str,
    turn_id: &str,
    sequence: u64,
    call_id: &str,
    status: &str,
    payload_padding: &str,
) -> HistoryEvent {
    let mut event = HistoryEvent::transcript(
        sequence,
        &SessionHistoryEntry::provider_output(
            "session-1",
            RUN,
            Some(agent_id),
            TerminalOutputKind::ProviderTool,
            Some(call_id.to_string()),
            format!(
                r#"{{"id":"{call_id}","tool":"shell","status":"{status}","command":"echo {call_id}","detail":"{payload_padding}"}}"#
            ),
        ),
        turn_context(agent_id, turn_id),
    );
    event.timestamp_ms = 10_000 + sequence;
    event
}

fn output_event(
    agent_id: &str,
    turn_id: &str,
    sequence: u64,
    merge_key: &str,
    text: &str,
) -> HistoryEvent {
    let mut event = HistoryEvent::transcript(
        sequence,
        &SessionHistoryEntry::provider_output(
            "session-1",
            RUN,
            Some(agent_id),
            TerminalOutputKind::ProviderOutput,
            Some(merge_key.to_string()),
            text.to_string(),
        ),
        turn_context(agent_id, turn_id),
    );
    event.timestamp_ms = 10_000 + sequence;
    event
}

fn prompt_event(agent_id: &str, turn_id: &str, sequence: u64, text: &str) -> HistoryEvent {
    let mut event = HistoryEvent::transcript(
        sequence,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", agent_id, text),
        turn_context(agent_id, turn_id),
    );
    event.timestamp_ms = 10_000 + sequence;
    event
}

fn serialized_len(response: &LocalDaemonResponse) -> usize {
    serde_json::to_vec(response)
        .expect("outline response serializes")
        .len()
}

#[tokio::test]
async fn row3127_outline_with_prefetch_stays_under_relay_ceiling_and_pages_all_turns() {
    let (_dir, store) = temp_store("row3127-outline-prefetch");
    let detail = "d".repeat(420);
    let mut sequence = 1u64;
    let mut expected_turns = Vec::new();
    for turn_index in 0..10u64 {
        let turn_id = format!("turn-{turn_index}");
        expected_turns.push(turn_id.clone());
        let mut batch = Vec::new();
        batch.push(prompt_event(
            "agent-1",
            &turn_id,
            sequence,
            &format!("prompt {turn_index}"),
        ));
        sequence += 1;
        for step in 0..160u64 {
            let call_id = format!("call-{turn_index}-{step}");
            batch.push(tool_event(
                "agent-1",
                &turn_id,
                sequence,
                &call_id,
                "completed",
                &detail,
            ));
            sequence += 1;
        }
        batch.push(output_event(
            "agent-1",
            &turn_id,
            sequence,
            &format!("summary-{turn_index}"),
            &format!("done turn {turn_index}"),
        ));
        sequence += 1;
        store.append_many(&batch).expect("append turn");
        store
            .append_prompt_settlement(
                false,
                "session-1",
                "agent-1",
                &turn_id,
                Some(RUN),
                20_000 + sequence,
                "completed",
                None,
            )
            .expect("append settlement");
        sequence += 1;
    }

    let mut cursor = None;
    let mut pages = 0usize;
    let mut seen_turns = BTreeMap::<String, BTreeSet<String>>::new();
    loop {
        let response = execute_session_history_outline_request(
            store.clone(),
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".to_string(),
                agent_ids: Some(vec!["agent-1".to_string()]),
                latest_prompt_count: Some(10),
                cursor: cursor.clone(),
                after_sequence: None,
                include_prefetched_content: true,
            },
        )
        .await
        .expect("outline request succeeds");
        let bytes = serialized_len(&response);
        assert!(
            bytes <= RELAY_CEILING_BYTES,
            "outline page {pages} was {bytes} bytes (> {RELAY_CEILING_BYTES})"
        );
        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
            panic!("expected SessionHistoryOutline");
        };
        assert_eq!(agents.len(), 1);
        let agent = &agents[0];
        assert!(
            !agent.turns.is_empty(),
            "outline page {pages} must return at least one turn"
        );
        for turn in &agent.turns {
            let calls = seen_turns.entry(turn.turn_id.clone()).or_default();
            for blob in &turn.blobs {
                assert!(
                    calls.insert(blob.blob_id.clone()),
                    "duplicate blob {} across pages for {}",
                    blob.blob_id,
                    turn.turn_id
                );
            }
        }
        pages += 1;
        assert!(pages <= 20, "paging did not terminate");
        match &agent.next_cursor {
            Some(next) => {
                if let Some(prev) = &cursor {
                    assert!(
                        next.before_sequence < prev.before_sequence,
                        "cursor must strictly decrease ({} -> {})",
                        prev.before_sequence,
                        next.before_sequence
                    );
                }
                cursor = Some(next.clone());
            }
            None => break,
        }
    }

    assert!(pages >= 2, "10 heavy turns must span multiple pages");
    assert_eq!(seen_turns.len(), expected_turns.len());
    for turn_id in &expected_turns {
        assert_eq!(
            seen_turns[turn_id].len(),
            160,
            "turn {turn_id} must recover all 160 tool blobs"
        );
    }
}

#[tokio::test]
async fn row3127_single_turn_over_one_mib_splits_cleanly_without_duplicates_or_gaps() {
    let (_dir, store) = temp_store("row3127-single-turn-split");
    let detail = "x".repeat(480);
    let mut events = Vec::new();
    let prompt_seq = 10u64;
    events.push(prompt_event(
        "agent-1",
        "giant-turn",
        prompt_seq,
        "run giant task",
    ));

    let mut sequence = 11u64;
    let mut expected_blob_starts = BTreeSet::new();
    let mut expected_inline_texts = BTreeSet::new();

    for step in 0..1600u64 {
        if step == 800 {
            // An OpenCode-style tool call whose running and completed rows straddle a sentence.
            expected_blob_starts.insert(sequence);
            events.push(tool_event(
                "agent-1",
                "giant-turn",
                sequence,
                "split-call",
                "running",
                &detail,
            ));
            sequence += 1;
            let sentence = "mid-turn checkpoint sentence".to_string();
            expected_inline_texts.insert(sentence.clone());
            events.push(output_event(
                "agent-1",
                "giant-turn",
                sequence,
                "checkpoint-mid",
                &sentence,
            ));
            sequence += 1;
            events.push(tool_event(
                "agent-1",
                "giant-turn",
                sequence,
                "split-call",
                "completed",
                &detail,
            ));
            sequence += 1;
            continue;
        }
        if step == 200 || step == 1200 {
            let text = format!("progress update {step}");
            expected_inline_texts.insert(text.clone());
            events.push(output_event(
                "agent-1",
                "giant-turn",
                sequence,
                &format!("progress-{step}"),
                &text,
            ));
            sequence += 1;
        }
        expected_blob_starts.insert(sequence);
        events.push(tool_event(
            "agent-1",
            "giant-turn",
            sequence,
            &format!("call-{step}"),
            "completed",
            &detail,
        ));
        sequence += 1;
    }
    events.push(output_event(
        "agent-1",
        "giant-turn",
        sequence,
        "final-answer",
        "giant turn final summary",
    ));
    store.append_many(&events).expect("append giant turn");
    store
        .append_prompt_settlement(
            false,
            "session-1",
            "agent-1",
            "giant-turn",
            Some(RUN),
            50_000,
            "completed",
            None,
        )
        .expect("append settlement");

    let mut cursor = None;
    let mut pages = 0usize;
    let mut seen_blob_ids = BTreeSet::new();
    let mut seen_blob_starts = BTreeSet::new();
    let mut seen_inline_texts = BTreeSet::new();
    let mut saw_split_call_completed = false;
    let mut page1_summary = None;

    loop {
        let response = execute_session_history_outline_request(
            store.clone(),
            GetSessionHistoryOutlineRequest {
                session_id: "session-1".to_string(),
                agent_ids: Some(vec!["agent-1".to_string()]),
                latest_prompt_count: Some(4),
                cursor: cursor.clone(),
                after_sequence: None,
                include_prefetched_content: false,
            },
        )
        .await
        .expect("outline page succeeds");
        let bytes = serialized_len(&response);
        assert!(
            bytes <= RELAY_CEILING_BYTES,
            "split turn page {pages} was {bytes} bytes (> {RELAY_CEILING_BYTES})"
        );
        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
            panic!("expected SessionHistoryOutline");
        };
        assert_eq!(agents.len(), 1);
        let agent = &agents[0];
        assert_eq!(agent.turns.len(), 1);
        let turn = &agent.turns[0];
        assert_eq!(turn.turn_id, "giant-turn");
        assert_eq!(
            turn.lifecycle,
            SessionHistoryOutlineTurnLifecycle::Completed
        );

        if pages == 0 {
            page1_summary = turn.summary.as_ref().map(|entry| entry.entry.text.clone());
            assert!(
                agent
                    .next_cursor
                    .as_ref()
                    .is_some_and(|next| next.before_sequence > prompt_seq),
                "page 1 of a >1 MiB turn must emit an intra-turn cursor"
            );
        } else {
            assert!(
                turn.summary.is_none(),
                "older piece {pages} of a split turn must not promote an intermediate output to summary: {:?}",
                turn.summary
            );
        }

        for entry in &turn.entries {
            assert!(
                seen_inline_texts.insert(entry.entry.text.clone()),
                "duplicate inline entry '{}' on page {pages}",
                entry.entry.text
            );
        }
        for blob in &turn.blobs {
            assert!(
                seen_blob_ids.insert(blob.blob_id.clone()),
                "duplicate blob {} on page {pages}",
                blob.blob_id
            );
            assert!(
                seen_blob_starts.insert(blob.sequence_start),
                "duplicate blob sequence_start {} on page {pages}",
                blob.sequence_start
            );
            if blob.preview.as_deref().is_some_and(|preview| {
                preview.contains("split-call") && preview.contains("completed")
            }) {
                saw_split_call_completed = true;
            }
        }

        pages += 1;
        assert!(pages <= 10, "split turn paging did not terminate");
        match &agent.next_cursor {
            Some(next) => {
                if let Some(prev) = &cursor {
                    assert!(
                        next.before_sequence < prev.before_sequence,
                        "split cursor must strictly decrease"
                    );
                }
                cursor = Some(next.clone());
            }
            None => break,
        }
    }

    assert!(pages >= 2, "giant turn must split across at least 2 pages");
    assert_eq!(page1_summary.as_deref(), Some("giant turn final summary"));
    assert_eq!(seen_inline_texts, expected_inline_texts);
    assert_eq!(seen_blob_starts, expected_blob_starts);
    assert!(
        saw_split_call_completed,
        "straddling tool call must preserve its completed snapshot"
    );
}

#[tokio::test]
async fn row3127_open_giant_turn_keeps_open_lifecycle_when_paging_older_pieces() {
    let (_dir, store) = temp_store("row3127-open-giant-turn");
    let detail = "y".repeat(480);
    let mut events = vec![prompt_event("agent-1", "open-giant", 10, "still running")];
    for step in 0..1400u64 {
        events.push(tool_event(
            "agent-1",
            "open-giant",
            11 + step,
            &format!("open-call-{step}"),
            "completed",
            &detail,
        ));
    }
    store.append_many(&events).expect("append open giant turn");

    let first = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(4),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("first page");
    assert!(serialized_len(&first) <= RELAY_CEILING_BYTES);
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = first else {
        panic!("expected outline");
    };
    assert_eq!(
        agents[0].turns[0].lifecycle,
        SessionHistoryOutlineTurnLifecycle::Open
    );
    let cursor = agents[0]
        .next_cursor
        .clone()
        .expect("open giant turn must emit an intra-turn cursor");

    let second = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(4),
            cursor: Some(cursor),
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("second page");
    assert!(serialized_len(&second) <= RELAY_CEILING_BYTES);
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = second else {
        panic!("expected outline");
    };
    assert_eq!(
        agents[0].turns[0].lifecycle,
        SessionHistoryOutlineTurnLifecycle::Open,
        "paging inside an open turn must not mark it completed"
    );
}

#[tokio::test]
async fn row3127_multi_agent_outline_stays_under_relay_ceiling() {
    let (_dir, store) = temp_store("row3127-multi-agent");
    let detail = "m".repeat(420);
    let mut sequence = 1u64;
    let agent_ids = (1..=6)
        .map(|index| format!("agent-{index}"))
        .collect::<Vec<_>>();
    for agent_id in &agent_ids {
        for turn_index in 0..4u64 {
            let turn_id = format!("{agent_id}-turn-{turn_index}");
            let mut batch = vec![prompt_event(
                agent_id,
                &turn_id,
                sequence,
                &format!("prompt {turn_index}"),
            )];
            sequence += 1;
            for step in 0..80u64 {
                batch.push(tool_event(
                    agent_id,
                    &turn_id,
                    sequence,
                    &format!("call-{agent_id}-{turn_index}-{step}"),
                    "completed",
                    &detail,
                ));
                sequence += 1;
            }
            batch.push(output_event(
                agent_id,
                &turn_id,
                sequence,
                &format!("ans-{turn_index}"),
                "done",
            ));
            sequence += 1;
            store.append_many(&batch).expect("append agent turn");
        }
    }

    let response = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(agent_ids.clone()),
            latest_prompt_count: Some(4),
            cursor: None,
            after_sequence: Some(BTreeMap::new()),
            include_prefetched_content: true,
        },
    )
    .await
    .expect("multi-agent outline succeeds");
    let bytes = serialized_len(&response);
    assert!(
        bytes <= RELAY_CEILING_BYTES,
        "multi-agent outline was {bytes} bytes (> {RELAY_CEILING_BYTES})"
    );
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected outline");
    };
    assert_eq!(agents.len(), 6);
    for agent in &agents {
        assert!(!agent.turns.is_empty(), "every agent keeps its newest turn");
    }
}

#[tokio::test]
async fn row2615_prefetch_skips_reloading_an_answer_that_cannot_fit() {
    let (_dir, store) = temp_store("row2615-prefetch-oversized");
    store
        .append(&prompt_event("agent-1", "turn-1", 1, "write a huge answer"))
        .expect("append prompt");
    store
        .append(&output_event(
            "agent-1",
            "turn-1",
            2,
            "huge-reply",
            &"x".repeat(2 * 1024 * 1024),
        ))
        .expect("append huge reply");

    let reads_before = store.agent_history_loads();
    let response = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(4),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: true,
        },
    )
    .await
    .expect("outline request succeeds");
    assert!(serialized_len(&response) <= RELAY_CEILING_BYTES);
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected outline");
    };
    assert_eq!(agents[0].turns[0].blobs[0].total_chars, 2 * 1024 * 1024);
    assert!(
        agents[0]
            .prefetched_blobs
            .as_ref()
            .is_some_and(Vec::is_empty),
        "oversized answer must not be prefetched"
    );
    // Incremental outline loading does not increment `agent_history_loads`; prefetch
    // must not issue a range load for an answer that cannot fit the reply budget.
    assert_eq!(
        store.agent_history_loads(),
        reads_before,
        "prefetch should skip reading an oversized blob from disk"
    );
}

#[tokio::test]
async fn row3127_live_refresh_after_very_long_turn_keeps_joining_turn_with_and_without_delta() {
    let (_dir, store) = temp_store("row3127-live-refresh-very-long");
    let padding = "x".repeat(420);
    let mut seq = 1u64;

    // Early turn (already on screen before the very long turn).
    store
        .append_many(&[
            prompt_event("agent-1", "turn-early", seq, "early prompt"),
            output_event("agent-1", "turn-early", seq + 1, "early-ans", "early reply"),
        ])
        .expect("append early turn");
    seq += 2;

    // Very long turn whose serialized outline alone exceeds the 768 KiB reply budget.
    let long_prompt_seq = seq;
    let mut long_batch = vec![prompt_event("agent-1", "turn-long", seq, "run huge turn")];
    seq += 1;
    for step in 0..1_200 {
        let call_id = format!("long-call-{step:04}");
        long_batch.push(tool_event(
            "agent-1",
            "turn-long",
            seq,
            &call_id,
            "completed",
            &padding,
        ));
        seq += 1;
    }
    let long_last_seq = seq;
    long_batch.push(output_event(
        "agent-1",
        "turn-long",
        seq,
        "long-final",
        "long turn done",
    ));
    seq += 1;
    store.append_many(&long_batch).expect("append long turn");

    // Capture the delta cursor as the client held it right after `turn-long` finished.
    let before_next = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(2),
            cursor: None,
            after_sequence: Some(BTreeMap::new()),
            include_prefetched_content: false,
        },
    )
    .await
    .expect("outline before next prompt succeeds");
    let LocalDaemonResponse::SessionHistoryOutline {
        agents: before_agents,
        ..
    } = before_next
    else {
        panic!("expected outline");
    };
    let delta_cursor = before_agents[0]
        .delta_cursor
        .clone()
        .expect("delta cursor returned before next prompt");

    // Person sends the next prompt right after the very long turn.
    store
        .append_many(&[
            prompt_event("agent-1", "turn-next", seq, "next question"),
            output_event("agent-1", "turn-next", seq + 1, "next-ans", "short answer"),
        ])
        .expect("append next turn");

    // 1) Live refresh WITHOUT a delta cursor (e.g. first refresh after AttachSessionView or
    // state+history refresh): must stay below 1 MiB AND keep turn-long's tail alongside turn-next
    // so mergeTranscript keeps earlier turns on screen.
    let no_delta = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(2),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("no-delta live refresh succeeds");
    assert!(
        serialized_len(&no_delta) <= RELAY_CEILING_BYTES,
        "no-delta live refresh must fit under 1 MiB"
    );
    let LocalDaemonResponse::SessionHistoryOutline {
        agents: no_delta_agents,
        ..
    } = no_delta
    else {
        panic!("expected outline");
    };
    let turn_ids: Vec<&str> = no_delta_agents[0]
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    assert_eq!(
        turn_ids,
        vec!["turn-long", "turn-next"],
        "live refresh after a very long turn must keep the joining turn alongside the new turn"
    );
    let split_cursor = no_delta_agents[0]
        .next_cursor
        .as_ref()
        .expect("trimmed joining turn must carry an intra-turn next_cursor");
    assert!(
        split_cursor.before_sequence > long_prompt_seq
            && split_cursor.before_sequence <= long_last_seq,
        "joining turn split cursor ({}) must fall inside turn-long ({long_prompt_seq}..={long_last_seq})",
        split_cursor.before_sequence
    );

    // 2) Live refresh WITH the client's delta cursor: post-delta sizing compresses turn-long into
    // retained indices so both turns stay in turn_deltas without dropping turn-long.
    let mut cursors = BTreeMap::new();
    cursors.insert("agent-1".to_string(), delta_cursor);
    let with_delta = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(2),
            cursor: None,
            after_sequence: Some(cursors),
            include_prefetched_content: false,
        },
    )
    .await
    .expect("delta live refresh succeeds");
    assert!(
        serialized_len(&with_delta) <= RELAY_CEILING_BYTES,
        "delta live refresh must fit under 1 MiB"
    );
    let LocalDaemonResponse::SessionHistoryOutline {
        agents: delta_agents,
        ..
    } = with_delta
    else {
        panic!("expected outline");
    };
    assert_eq!(
        delta_agents[0].turn_deltas.as_ref().map(Vec::len),
        Some(2),
        "delta live refresh must preserve both turn-long and turn-next via turn_deltas"
    );
}

#[tokio::test]
async fn row3127_live_refresh_multi_agent_medium_long_turns_keep_joining_turn_for_every_agent() {
    let (_dir, store) = temp_store("row3127-live-refresh-multi-agent");
    let padding = "m".repeat(420);
    let agent_ids: Vec<String> = (1..=4).map(|i| format!("agent-{i}")).collect();
    let mut seq = 1u64;

    // Each of 4 agents has an early turn, a ~260 KiB medium-long turn (total > 1 MiB across 4
    // agents), and a new follow-up turn.
    for agent_id in &agent_ids {
        store
            .append_many(&[
                prompt_event(agent_id, &format!("{agent_id}-early"), seq, "early"),
                output_event(agent_id, &format!("{agent_id}-early"), seq + 1, "e", "ok"),
            ])
            .expect("append early");
        seq += 2;

        let mut medium_batch = vec![prompt_event(
            agent_id,
            &format!("{agent_id}-medium"),
            seq,
            "medium work",
        )];
        seq += 1;
        for step in 0..380 {
            let call_id = format!("{agent_id}-call-{step:03}");
            medium_batch.push(tool_event(
                agent_id,
                &format!("{agent_id}-medium"),
                seq,
                &call_id,
                "completed",
                &padding,
            ));
            seq += 1;
        }
        medium_batch.push(output_event(
            agent_id,
            &format!("{agent_id}-medium"),
            seq,
            "m-done",
            "medium done",
        ));
        seq += 1;
        store
            .append_many(&medium_batch)
            .expect("append medium turn");

        store
            .append_many(&[
                prompt_event(agent_id, &format!("{agent_id}-next"), seq, "next"),
                output_event(agent_id, &format!("{agent_id}-next"), seq + 1, "n", "ok"),
            ])
            .expect("append next");
        seq += 2;
    }

    let response = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(agent_ids.clone()),
            latest_prompt_count: Some(2),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("multi-agent live refresh succeeds");
    let bytes = serialized_len(&response);
    assert!(
        bytes <= RELAY_CEILING_BYTES,
        "multi-agent live refresh was {bytes} bytes (> {RELAY_CEILING_BYTES})"
    );
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected outline");
    };
    assert_eq!(agents.len(), 4);
    for agent in &agents {
        let ids: Vec<&str> = agent.turns.iter().map(|t| t.turn_id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                format!("{}-medium", agent.agent_id),
                format!("{}-next", agent.agent_id),
            ],
            "agent {} lost its joining turn during multi-agent live refresh",
            agent.agent_id
        );
    }
}

/// Reading of row 3127: `busy` agents hold a newest turn of `steps` tool calls after a small one;
/// agent-next has a finished turn of 300 calls and has just been sent its next prompt.
async fn l22p2_joining_turn_of_next_agent(label: &str, busy: usize, steps: usize) -> Vec<String> {
    let (_dir, store) = temp_store(label);
    let padding = "m".repeat(420);
    let mut seq = 1u64;
    let mut ids = Vec::new();
    let mut turn = |agent: &str, name: &str, steps: usize| {
        let id = format!("{agent}-{name}");
        let mut batch = vec![prompt_event(agent, &id, seq, name)];
        seq += 1;
        for step in 0..steps {
            batch.push(tool_event(
                agent,
                &id,
                seq,
                &format!("{id}-{step:04}"),
                "completed",
                &padding,
            ));
            seq += 1;
        }
        batch.push(output_event(agent, &id, seq, &format!("{id}-end"), "ok"));
        seq += 1;
        store.append_many(&batch).expect("append turn");
    };
    for index in 0..busy {
        let agent = format!("agent-{index:02}");
        turn(&agent, "before", 1);
        turn(&agent, "running", steps);
        ids.push(agent);
    }
    turn("agent-next", "finished", 300);
    turn("agent-next", "next", 0);
    ids.push("agent-next".to_string());
    let response = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(ids),
            latest_prompt_count: Some(2),
            cursor: None,
            after_sequence: Some(BTreeMap::new()),
            include_prefetched_content: true,
        },
    )
    .await
    .expect("refresh succeeds");
    let bytes = serialized_len(&response);
    println!("{label}: {bytes} bytes");
    assert!(
        bytes <= RELAY_CEILING_BYTES,
        "{label}: reply {bytes} B exceeded relay ceiling {RELAY_CEILING_BYTES}"
    );
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("expected outline");
    };
    agents
        .iter()
        .find(|agent| agent.agent_id == "agent-next")
        .expect("agent-next")
        .turns
        .iter()
        .map(|turn| turn.turn_id.clone())
        .collect()
}

#[tokio::test]
async fn l22p2_next_prompt_beside_one_very_long_running_turn_keeps_joining_turn() {
    assert_eq!(
        l22p2_joining_turn_of_next_agent("l22p2-one", 1, 1_400).await,
        ["agent-next-finished", "agent-next-next"]
    );
}

#[tokio::test]
async fn l22p2_next_prompt_in_a_room_of_forty_agents_keeps_joining_turn() {
    assert_eq!(
        l22p2_joining_turn_of_next_agent("l22p2-forty", 40, 45).await,
        ["agent-next-finished", "agent-next-next"]
    );
}

#[tokio::test]
async fn l22p2_control_two_small_agents_keep_joining_turn() {
    assert_eq!(
        l22p2_joining_turn_of_next_agent("l22p2-control", 2, 45).await,
        ["agent-next-finished", "agent-next-next"]
    );
}

#[tokio::test]
async fn row3127_next_prompt_in_a_room_of_sixty_agents_keeps_joining_turn_under_budget() {
    assert_eq!(
        l22p2_joining_turn_of_next_agent("r3127-sixty", 60, 45).await,
        ["agent-next-finished", "agent-next-next"]
    );
}
