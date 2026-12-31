// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn reads_claude_observed_user_and_assistant_turns() {
    let temp = temp_dir("claude-observed-turns");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
            session_dir.join("session-1.jsonl"),
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":[{\"text\":\"Summarize external imports.\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:01.000Z\"}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"text\":\"External imports reuse provider sessions.\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:02.000Z\"}\n",
            ),
        )
        .unwrap();

    let turns = read_claude_observed_turns(root, "session-1");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
    assert_eq!(turns[0].text, "Summarize external imports.");
    assert_eq!(turns[1].role, ObservedExternalProviderTurnRole::Assistant);
    assert_eq!(turns[1].provider_turn_id.as_deref(), Some("a1"));
}

#[test]
fn ignores_claude_internal_resume_pair_in_observed_history() {
    let temp = temp_dir("claude-observed-internal-resume-pair");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
        session_dir.join("session-resume.jsonl"),
        concat!(
            "{\"type\":\"user\",\"uuid\":\"synthetic-user\",\"isMeta\":true,\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Continue from where you left off.\"}]},\"sessionId\":\"session-resume\",\"timestamp\":\"2026-02-01T00:00:01.000Z\"}\n",
            "{\"type\":\"assistant\",\"uuid\":\"synthetic-assistant\",\"parentUuid\":\"synthetic-user\",\"message\":{\"id\":\"synthetic-message\",\"model\":\"<synthetic>\",\"role\":\"assistant\",\"stop_reason\":\"stop_sequence\",\"content\":[{\"type\":\"text\",\"text\":\"No response requested.\"}]},\"sessionId\":\"session-resume\",\"timestamp\":\"2026-02-01T00:00:01.001Z\"}\n",
            "{\"type\":\"user\",\"uuid\":\"real-user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Explain authoritative completion.\"}]},\"sessionId\":\"session-resume\",\"timestamp\":\"2026-02-01T00:00:02.000Z\"}\n",
            "{\"type\":\"assistant\",\"uuid\":\"real-assistant\",\"message\":{\"id\":\"real-message\",\"model\":\"claude-opus-4-7\",\"role\":\"assistant\",\"stop_reason\":\"end_turn\",\"content\":[{\"type\":\"text\",\"text\":\"Only the real response settles the turn.\"}]},\"sessionId\":\"session-resume\",\"timestamp\":\"2026-02-01T00:00:03.000Z\"}\n"
        ),
    )
    .unwrap();

    let turns = read_claude_observed_turns(root, "session-resume");

    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].text, "Explain authoritative completion.");
    assert_eq!(turns[1].text, "Only the real response settles the turn.");
    assert!(turns[2].text.starts_with("claude message completed"));
    assert!(turns
        .iter()
        .all(|turn| !turn.text.contains("Continue from where you left off")));
    assert!(turns
        .iter()
        .all(|turn| !turn.text.contains("No response requested")));
}

#[test]
fn ignores_claude_native_interruption_marker_in_observed_history() {
    for marker in [
        "[Request interrupted by user]",
        "[Request interrupted by user for tool use]",
    ] {
        let value = serde_json::json!({
            "type": "user",
            "uuid": "interrupted-user",
            "message": {
                "role": "user",
                "content": [{
                    "type": "text",
                    "text": marker
                }]
            },
            "sessionId": "session-interrupted",
            "timestamp": "2026-02-01T00:00:01.000Z"
        });

        assert!(
            claude_observed_turns_from_value(&value).is_empty(),
            "{marker}"
        );
    }
}

#[test]
fn preserves_claude_synthetic_api_errors_in_observed_history() {
    let value = serde_json::json!({
        "type": "assistant",
        "uuid": "api-error-assistant",
        "isApiErrorMessage": true,
        "error": "authentication_failed",
        "message": {
            "id": "api-error-message",
            "model": "<synthetic>",
            "role": "assistant",
            "stop_reason": "stop_sequence",
            "content": [{
                "type": "text",
                "text": "Login expired · Please run /login"
            }]
        },
        "sessionId": "session-auth-error",
        "timestamp": "2026-02-01T00:00:01.000Z"
    });

    let turns = claude_observed_turns_from_value(&value);

    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::Assistant);
    assert_eq!(turns[0].text, "Login expired · Please run /login");
    assert!(turns[1].text.starts_with("claude message completed"));
    assert!(turns[1].text.contains("authentication_failed"));
}

/// Row 1644: the error text Claude Code writes in place of an answer does not finish a turn.
#[test]
fn only_a_finished_claude_record_has_a_final_answer() {
    let answer = "Both files are written.";
    let login = "Login expired · Please run /login";
    for (name, text, stop_reason, error, expected) in [
        ("finished", answer, "end_turn", None, Some(answer)),
        ("sequence", answer, "stop_sequence", None, Some(answer)),
        ("cut-off", answer, "max_tokens", None, None),
        (
            "sign-in",
            login,
            "stop_sequence",
            Some("authentication_failed"),
            None,
        ),
        ("unnamed", "API Error: 500", "stop_sequence", Some(""), None),
    ] {
        let temp = temp_dir(&format!("claude-final-answer-{name}"));
        let session_dir = temp.path().join("projects").join("-repo");
        fs::create_dir_all(&session_dir).unwrap();
        let user = serde_json::json!({
            "type": "user", "uuid": "u-1", "sessionId": "session-1",
            "timestamp": "2026-02-01T00:00:01.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "Write both files."}]},
        });
        let mut assistant = serde_json::json!({
            "type": "assistant", "uuid": "a-1", "sessionId": "session-1",
            "timestamp": "2026-02-01T00:00:02.000Z",
            "message": {"id": "m-1", "role": "assistant", "stop_reason": stop_reason,
                "content": [{"type": "text", "text": text}]},
        });
        if let Some(error) = error {
            assistant["isApiErrorMessage"] = true.into();
            assistant["message"]["model"] = "<synthetic>".into();
            if !error.is_empty() {
                assistant["error"] = error.into();
            }
        }
        fs::write(
            session_dir.join("session-1.jsonl"),
            format!("{user}\n{assistant}\n"),
        )
        .unwrap();
        let turns = read_claude_observed_turns(temp.path(), "session-1");
        assert_eq!(
            crate::provider::ExternalProviderObservationPolicy::for_provider("claude")
                .final_answer_since(&turns, 0),
            expected,
            "{name}: {turns:?}"
        );
    }
}

#[test]
fn reads_claude_observed_turns_preserves_latest_user_before_recent_jsonl_window() {
    let temp = temp_dir("claude-observed-window-user");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    let mut lines = vec![
            "{\"type\":\"user\",\"uuid\":\"u-window\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Run a long Claude external drill.\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:01.000Z\"}".to_string(),
        ];
    for index in 0..MAX_JSONL_LINES + 25 {
        lines.push(format!(
                "{{\"type\":\"mode\",\"mode\":\"default\",\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:02.{index:03}Z\"}}"
            ));
    }
    lines.push(
            "{\"type\":\"assistant\",\"uuid\":\"a-final\",\"message\":{\"role\":\"assistant\",\"stop_reason\":\"end_turn\",\"content\":[{\"type\":\"text\",\"text\":\"FINAL_EXTERNAL_PARITY_SUMMARY\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:03.000Z\"}".to_string(),
        );
    fs::write(
        session_dir.join("session-1.jsonl"),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();

    let turns = read_claude_observed_turns(root, "session-1");
    assert_eq!(turns.len(), MAX_OBSERVED_TURNS + 1);
    assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
    assert_eq!(turns[0].text, "Run a long Claude external drill.");
    assert_eq!(turns[0].provider_turn_id.as_deref(), Some("u-window"));
    assert!(turns
        .iter()
        .any(|turn| turn.text == "FINAL_EXTERNAL_PARITY_SUMMARY"));
    assert!(turns
        .iter()
        .any(|turn| turn.text.starts_with("claude message completed")));
}

#[test]
fn reads_changed_claude_observed_turns_reuses_cached_user_anchor() {
    let temp = temp_dir("claude-observed-cached-user");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    let transcript = session_dir.join("session-cached-user.jsonl");
    let mut lines = vec![
            "{\"type\":\"user\",\"uuid\":\"u-window\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Run a long cached Claude external drill.\"}]},\"sessionId\":\"session-cached-user\",\"timestamp\":\"2026-02-01T00:00:01.000Z\"}".to_string(),
        ];
    for index in 0..MAX_JSONL_LINES + 25 {
        lines.push(format!(
                "{{\"type\":\"mode\",\"mode\":\"default\",\"sessionId\":\"session-cached-user\",\"timestamp\":\"2026-02-01T00:00:02.{index:03}Z\"}}"
            ));
    }
    fs::write(&transcript, format!("{}\n", lines.join("\n"))).unwrap();

    reset_jsonl_read_counts();
    let first = read_claude_observed_turns(root, "session-cached-user");
    assert_eq!(jsonl_prefix_read_count(), 2);
    assert_eq!(jsonl_recent_read_count(), 1);
    assert_eq!(jsonl_incremental_read_count(), 0);
    assert_eq!(first[0].role, ObservedExternalProviderTurnRole::User);
    assert_eq!(first[0].text, "Run a long cached Claude external drill.");

    let mut file = OpenOptions::new().append(true).open(&transcript).unwrap();
    writeln!(
            file,
            "{{\"type\":\"assistant\",\"uuid\":\"a-after-cache\",\"message\":{{\"role\":\"assistant\",\"stop_reason\":\"end_turn\",\"content\":[{{\"type\":\"text\",\"text\":\"CACHE_REUSED_CLAUDE_REPLY\"}}]}},\"sessionId\":\"session-cached-user\",\"timestamp\":\"2026-02-01T00:00:03.000Z\"}}"
        )
        .unwrap();

    reset_jsonl_read_counts();
    let appended = read_claude_observed_turns(root, "session-cached-user");
    assert_eq!(jsonl_prefix_read_count(), 0);
    assert_eq!(jsonl_recent_read_count(), 0);
    assert_eq!(jsonl_incremental_read_count(), 1);
    assert_eq!(appended[0].role, ObservedExternalProviderTurnRole::User);
    assert_eq!(appended[0].text, "Run a long cached Claude external drill.");
    assert!(appended
        .iter()
        .any(|turn| turn.text == "CACHE_REUSED_CLAUDE_REPLY"));
}

#[test]
fn reads_claude_end_turn_as_completion_status() {
    let temp = temp_dir("claude-observed-completion");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
            session_dir.join("session-1.jsonl"),
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Run a drill.\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:01.000Z\"}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"role\":\"assistant\",\"stop_reason\":\"end_turn\",\"content\":[{\"type\":\"text\",\"text\":\"FINAL_EXTERNAL_PARITY_SUMMARY\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:02.000Z\"}\n",
                "{\"type\":\"last-prompt\",\"sessionId\":\"session-1\",\"leafUuid\":\"a1\"}\n",
            ),
        )
        .unwrap();

    let turns = read_claude_observed_turns(root, "session-1");
    assert_eq!(
        turns.iter().map(|turn| turn.role).collect::<Vec<_>>(),
        vec![
            ObservedExternalProviderTurnRole::User,
            ObservedExternalProviderTurnRole::Assistant,
            ObservedExternalProviderTurnRole::Status,
            ObservedExternalProviderTurnRole::Status,
        ]
    );
    assert_eq!(turns[1].text, "FINAL_EXTERNAL_PARITY_SUMMARY");
    assert_eq!(turns[2].provider_turn_id.as_deref(), Some("a1:completed"));
    assert!(turns[2].text.starts_with("claude message completed"));
    assert!(turns[2].text.contains("stop_reason"));
    assert!(turns[2].text.contains("end_turn"));
    assert_eq!(
        turns[3].provider_turn_id.as_deref(),
        Some("last-prompt-leaf-a1")
    );
    assert!(turns[3].text.starts_with("claude last-prompt"));
}

#[test]
fn reads_claude_observed_reasoning_tools_and_status_metadata() {
    let temp = temp_dir("claude-observed-metadata");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
            session_dir.join("session-1.jsonl"),
            concat!(
                "{\"type\":\"mode\",\"mode\":\"default\",\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:00.000Z\"}\n",
                "{\"type\":\"permission-mode\",\"permissionMode\":\"acceptEdits\",\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:00.500Z\"}\n",
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Create, inspect, and delete a file.\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:01.000Z\"}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"id\":\"msg-1\",\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"Planning file changes.\"},{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"Bash\",\"input\":{\"command\":\"printf alpha > drill.txt\"}},{\"type\":\"text\",\"text\":\"I will inspect the file next.\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:02.000Z\"}\n",
                "{\"type\":\"user\",\"uuid\":\"u2\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"toolu_1\",\"content\":\"created\"}]},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:03.000Z\"}\n",
                "{\"type\":\"last-prompt\",\"prompt\":\"Create, inspect, and delete a file.\",\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:04.000Z\"}\n",
                "{\"type\":\"file-history-snapshot\",\"snapshot\":{\"large\":true},\"sessionId\":\"session-1\",\"timestamp\":\"2026-02-01T00:00:05.000Z\"}\n",
            ),
        )
        .unwrap();

    let turns = read_claude_observed_turns(root, "session-1");
    assert_eq!(
        turns.iter().map(|turn| turn.role).collect::<Vec<_>>(),
        vec![
            ObservedExternalProviderTurnRole::Status,
            ObservedExternalProviderTurnRole::Status,
            ObservedExternalProviderTurnRole::User,
            ObservedExternalProviderTurnRole::Reasoning,
            ObservedExternalProviderTurnRole::Tool,
            ObservedExternalProviderTurnRole::Assistant,
            ObservedExternalProviderTurnRole::Tool,
            ObservedExternalProviderTurnRole::Status,
        ]
    );
    assert!(turns[0].text.contains("claude mode"));
    assert!(turns[1].text.contains("permissionMode"));
    assert_eq!(turns[2].text, "Create, inspect, and delete a file.");
    assert_eq!(turns[3].text, "Planning file changes.");
    assert!(turns[4].text.contains("Bash"));
    assert!(turns[4].text.contains("printf alpha > drill.txt"));
    assert_eq!(turns[5].text, "I will inspect the file next.");
    assert!(turns[6].text.contains("tool_result"));
    assert!(turns[6].text.contains("created"));
    assert!(turns[7].text.contains("claude last-prompt"));
    assert!(turns
        .iter()
        .all(|turn| !turn.text.contains("file-history-snapshot")));
}

#[test]
fn compact_command_echoes_do_not_split_the_real_claude_user_turn() {
    let temp = temp_dir("claude-compact-control-echoes");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    let prompts = [
        ("compact-command", "<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args>Keep the latest accepted decisions.</command-args>"),
        ("real-probe", "Recall the earlier accepted decisions."),
        ("compact-output", "<local-command-stdout>Compacted </local-command-stdout>"),
    ];
    let mut lines = prompts
        .into_iter()
        .map(|(id, prompt)| {
            serde_json::json!({
                "type": "user", "uuid": id, "sessionId": "session-compact",
                "message": {"role": "user", "content": [{"type": "text", "text": prompt}]}
            })
            .to_string()
        })
        .collect::<Vec<_>>();
    lines.push(serde_json::json!({
        "type": "assistant", "uuid": "reply", "sessionId": "session-compact",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "The accepted decisions are preserved."}]}
    }).to_string());
    fs::write(
        session_dir.join("session-compact.jsonl"),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();
    let turns = read_claude_observed_turns(root, "session-compact");
    assert_eq!(
        turns.len(),
        2,
        "compact control echoes must not create user turns"
    );
    assert_eq!(turns[0].provider_turn_id.as_deref(), Some("real-probe"));
    assert_eq!(turns[1].text, "The accepted decisions are preserved.");
}

use crate::provider::ContextCompaction;

fn claude_compaction_transcript(summary_content: serde_json::Value) -> String {
    [
        serde_json::json!({
            "type": "user", "uuid": "real-1", "sessionId": "session-auto",
            "timestamp": "2026-02-01T00:00:01.000Z",
            "message": {"role": "user", "content": "Plan the migration."}
        }),
        serde_json::json!({
            "type": "system", "subtype": "compact_boundary", "uuid": "boundary-1",
            "sessionId": "session-auto", "timestamp": "2026-02-01T00:00:03.200Z",
            "compactMetadata": {"trigger": "auto", "preservedSegment": {"anchorUuid": "summary-1"}}
        }),
        serde_json::json!({
            "type": "user", "uuid": "summary-1", "sessionId": "session-auto",
            "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
            "timestamp": "2026-02-01T00:00:03.000Z",
            "message": {"role": "user", "content": summary_content}
        }),
        serde_json::json!({
            "type": "assistant", "uuid": "reply-1", "sessionId": "session-auto",
            "timestamp": "2026-02-01T00:00:04.000Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Continuing the migration."}]}
        }),
    ]
    .map(|line| line.to_string())
    .join("\n")
        + "\n"
}

fn read_auto_compaction_turns(
    name: &str,
    summary_content: serde_json::Value,
) -> Vec<ObservedExternalProviderTurn> {
    let temp = temp_dir(name);
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
        session_dir.join("session-auto.jsonl"),
        claude_compaction_transcript(summary_content),
    )
    .unwrap();
    read_claude_observed_turns(root, "session-auto")
}

#[test]
fn claude_auto_compaction_is_one_compaction_row_not_a_user_turn() {
    // The wording is not the Anthropic one: only Claude's `isCompactSummary` flag marks the entry.
    let turns = read_auto_compaction_turns(
        "claude-auto-compaction-row",
        serde_json::json!("Earlier work, condensed by Claude. <system-reminder>tools-used-before-summary</system-reminder>"),
    );
    let users = turns
        .iter()
        .filter(|turn| turn.role == ObservedExternalProviderTurnRole::User)
        .map(|turn| turn.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(users, ["Plan the migration."]);
    let compactions = turns
        .iter()
        .filter(|turn| turn.role == ObservedExternalProviderTurnRole::ContextCompacted)
        .collect::<Vec<_>>();
    assert_eq!(
        compactions.len(),
        1,
        "one row per compaction, not one per marker"
    );
    assert_eq!(
        compactions[0].provider_turn_id.as_deref(),
        Some("summary-1")
    );
    let state: ContextCompaction = serde_json::from_str(&compactions[0].text).unwrap();
    assert!(
        matches!(state, ContextCompaction::Done { summary } if summary.starts_with("Earlier work, condensed by Claude."))
    );
}

#[test]
fn claude_compaction_without_summary_text_is_still_one_row() {
    let turns = read_auto_compaction_turns("claude-compaction-cut-summary", serde_json::json!([]));
    assert!(turns
        .iter()
        .all(|turn| turn.role != ObservedExternalProviderTurnRole::User
            || turn.text == "Plan the migration."));
    let compactions = turns
        .iter()
        .filter(|turn| turn.role == ObservedExternalProviderTurnRole::ContextCompacted)
        .collect::<Vec<_>>();
    assert_eq!(compactions.len(), 1);
    assert_eq!(
        compactions[0].text,
        ContextCompaction::Done {
            summary: String::new()
        }
        .to_text(),
        "a compaction Claude wrote no summary for is still one row"
    );
}

#[test]
fn a_person_quoting_the_summary_wording_is_still_a_user_turn() {
    let temp = temp_dir("claude-quoted-summary-wording");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    let quote = "This session is being continued from a previous conversation that ran out of context. Why did that appear?";
    fs::write(
        session_dir.join("session-quote.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({"type": "user", "uuid": "q1", "sessionId": "session-quote",
                "message": {"role": "user", "content": quote}})
        ),
    )
    .unwrap();
    let turns = read_claude_observed_turns(root, "session-quote");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
}

#[test]
fn row2985_claude_queue_operation_is_ignored_as_internal_plumbing() {
    let temp = temp_dir("claude-queue-operation-ignored");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
        session_dir.join("session-queue.jsonl"),
        concat!(
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Check the profile.\"}]},\"sessionId\":\"session-queue\",\"timestamp\":\"2026-12-28T15:00:01.000Z\"}\n",
            "{\"type\":\"queue-operation\",\"operation\":\"enqueue\",\"sessionId\":\"session-queue\",\"timestamp\":\"2026-12-28T15:00:02.000Z\",\"content\":\"internal\"}\n",
            "{\"type\":\"queue-operation\",\"operation\":\"dequeue\",\"sessionId\":\"session-queue\",\"timestamp\":\"2026-12-28T15:00:02.500Z\"}\n",
            "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"copy-12e2ddd90443\"}]},\"sessionId\":\"session-queue\",\"timestamp\":\"2026-12-28T15:00:03.000Z\"}\n",
        ),
    )
    .unwrap();

    let turns = read_claude_observed_turns(root, "session-queue");
    assert!(
        turns
            .iter()
            .all(|turn| !turn.text.contains("queue-operation")),
        "queue-operation records must not project into observed turns: {turns:?}"
    );
    assert_eq!(
        turns
            .iter()
            .map(|turn| (turn.role, turn.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (ObservedExternalProviderTurnRole::User, "Check the profile."),
            (
                ObservedExternalProviderTurnRole::Assistant,
                "copy-12e2ddd90443",
            ),
        ]
    );
}

#[test]
fn row2985_agent_own_words_quoting_queue_operation_stay_verbatim() {
    let temp = temp_dir("claude-quote-queue-operation");
    let root = temp.path();
    let session_dir = root.join("projects").join("-repo");
    fs::create_dir_all(&session_dir).unwrap();
    let quoted = "The log showed {\"type\":\"queue-operation\",\"operation\":\"enqueue\"} and queue-operation in the trace.";
    fs::write(
        session_dir.join("session-quote-queue.jsonl"),
        format!(
            "{}\n{}\n",
            serde_json::json!({"type": "queue-operation", "operation": "enqueue", "sessionId": "session-quote-queue", "timestamp": "2026-12-28T15:00:01.000Z"}),
            serde_json::json!({"type": "assistant", "uuid": "a1", "sessionId": "session-quote-queue", "timestamp": "2026-12-28T15:00:02.000Z", "message": {"role": "assistant", "content": [{"type": "text", "text": quoted}]}}),
        ),
    )
    .unwrap();

    let turns = read_claude_observed_turns(root, "session-quote-queue");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::Assistant);
    assert_eq!(turns[0].text, quoted);
}

#[test]
fn row2971_claude_provider_task_notifications_are_excluded_by_origin_while_person_text_stays() {
    let bare_notification = "<task-notification>\n<task-id>bg-task-1</task-id>\n<tool-use-id>toolu_bg1</tool-use-id>\n<status>completed</status>\n<summary>Agent \"helper-1\" finished</summary>\n</task-notification>";
    let prefixed_notification = "[SYSTEM NOTIFICATION - NOT USER INPUT]\n<task-notification>\n<task-id>bg-task-2</task-id>\n<tool-use-id>toolu_bg2</tool-use-id>\n<status>stopped</status>\n<summary>Background command stopped</summary>\n</task-notification>";

    // 1. Provider-originated task notifications (matching recorded Claude 2.1.296 schema)
    //    never become observed User turns or first_prompt, while finished_background_task
    //    still extracts their ids for background task tracking.
    for (uuid, content, expected_task_id) in [
        ("prov-notif-1", bare_notification, "bg-task-1"),
        ("prov-notif-2", prefixed_notification, "bg-task-2"),
    ] {
        let record = serde_json::json!({
            "type": "user",
            "uuid": uuid,
            "sessionId": "session-2971",
            "timestamp": "2026-11-15T03:14:35.068Z",
            "message": {"role": "user", "content": content},
            "origin": {"kind": "task-notification", "producer": "session-task", "runId": "r1"},
            "promptSource": "system",
            "turnOrigin": "task_notification",
            "queueSkipAttachments": true,
        });
        assert_eq!(
            crate::provider::claude_user_turn_origin(&record),
            crate::provider::ClaudeUserTurnOrigin::TaskNotification
        );
        assert!(
            claude_observed_turns_from_value(&record).is_empty(),
            "provider task notification {uuid} must not become a person bubble"
        );
        assert!(
            claude_user_prompt(&record).is_none(),
            "provider task notification {uuid} must not become session first_prompt"
        );
        let ended = crate::provider::finished_background_task(&record)
            .expect("agent/runtime background tracker still reads task notification");
        assert_eq!(ended.task_id, Some(expected_task_id));
    }

    // 2. A person typing the exact same markup (human TUI or Chariox SDK origin) keeps
    //    their own words as a Person-originated User turn.
    for (uuid, record) in [
        (
            "human-bare",
            serde_json::json!({
                "type": "user",
                "uuid": "human-bare",
                "sessionId": "session-2971",
                "timestamp": "2026-11-15T03:15:00.000Z",
                "message": {"role": "user", "content": bare_notification},
                "origin": {"kind": "human"},
                "promptSource": "typed",
                "turnOrigin": "human",
            }),
        ),
        (
            "human-prefixed",
            serde_json::json!({
                "type": "user",
                "uuid": "human-prefixed",
                "sessionId": "session-2971",
                "timestamp": "2026-11-15T03:15:01.000Z",
                "message": {"role": "user", "content": prefixed_notification},
                "origin": {"kind": "human"},
                "promptSource": "typed",
                "turnOrigin": "human",
            }),
        ),
        (
            "sdk-bare",
            serde_json::json!({
                "type": "user",
                "uuid": "sdk-bare",
                "sessionId": "session-2971",
                "timestamp": "2026-11-15T03:15:02.000Z",
                "message": {"role": "user", "content": bare_notification},
                "promptSource": "sdk",
                "turnOrigin": "sdk",
            }),
        ),
    ] {
        assert_eq!(
            crate::provider::claude_user_turn_origin(&record),
            crate::provider::ClaudeUserTurnOrigin::Person,
            "{uuid}"
        );
        let turns = claude_observed_turns_from_value(&record);
        assert_eq!(turns.len(), 1, "{uuid}");
        assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
        assert_eq!(
            turns[0].user_origin,
            crate::provider::ClaudeUserTurnOrigin::Person
        );
        assert!(turns[0].text.contains("<task-notification>"), "{uuid}");
        assert!(claude_user_prompt(&record).is_some(), "{uuid}");
    }

    // 3. Bare `promptSource: "system"` without task-notification origin is NOT silently hidden,
    //    and an older Claude record with no origin fields stays Unknown.
    let other_system = serde_json::json!({
        "type": "user",
        "uuid": "other-system",
        "sessionId": "session-2971",
        "message": {"role": "user", "content": "System note that is not a task notification"},
        "promptSource": "system",
    });
    assert_eq!(
        crate::provider::claude_user_turn_origin(&other_system),
        crate::provider::ClaudeUserTurnOrigin::Unknown
    );
    assert_eq!(claude_observed_turns_from_value(&other_system).len(), 1);

    let legacy_unmarked = serde_json::json!({
        "type": "user",
        "uuid": "legacy-unmarked",
        "sessionId": "session-2971",
        "message": {"role": "user", "content": bare_notification},
    });
    assert_eq!(
        crate::provider::claude_user_turn_origin(&legacy_unmarked),
        crate::provider::ClaudeUserTurnOrigin::Unknown
    );
    let legacy_turns = claude_observed_turns_from_value(&legacy_unmarked);
    assert_eq!(legacy_turns.len(), 1);
    assert_eq!(
        legacy_turns[0].user_origin,
        crate::provider::ClaudeUserTurnOrigin::Unknown
    );
}
