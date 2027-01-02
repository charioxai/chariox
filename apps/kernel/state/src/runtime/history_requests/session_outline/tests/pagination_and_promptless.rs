// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn agent_outline_makes_legacy_duplicate_turn_ids_unique() {
    let path = std::env::temp_dir().join(format!(
        "chariox-duplicate-turn-outline-{}-{}.db",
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
        turn_id: Some("prompt-2".to_string()),
        prompt_id: Some("prompt-2".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let first_prompt = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "first prompt"),
        context.clone(),
    );
    let second_prompt = HistoryEvent::transcript(
        20,
        &SessionHistoryEntry::user_prompt("session-1", "attachment-2", "agent-1", "second prompt"),
        context,
    );
    store
        .append(&first_prompt)
        .expect("first prompt should append");
    store
        .append(&second_prompt)
        .expect("second prompt should append");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 2, None).expect("outline should load");

    assert_eq!(outline.turns.len(), 2);
    assert_eq!(outline.turns[0].turn_id, "prompt-2");
    assert_eq!(outline.turns[0].prompt_id.as_deref(), Some("prompt-2"));
    assert_eq!(outline.turns[0].user_prompt.entry.text, "first prompt");
    assert_eq!(outline.turns[1].turn_id, "prompt-2:seq-20");
    assert_eq!(outline.turns[1].prompt_id.as_deref(), Some("prompt-2"));
    assert_eq!(outline.turns[1].user_prompt.entry.text, "second prompt");

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_keeps_steering_prompts_inside_turns() {
    let path = std::env::temp_dir().join(format!(
        "chariox-steering-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let first_context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let second_context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-2".to_string()),
        prompt_id: Some("prompt-2".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                "attachment-1",
                "agent-1",
                "first prompt",
            ),
            first_context.clone(),
        ))
        .expect("first prompt should append");
    store
        .append(&HistoryEvent::operational(
            20,
            HistoryEventKind::UserPrompt,
            Some(crate::history::HistoryEventRole::User),
            Some("steer this turn".to_string()),
            std::collections::BTreeMap::from([
                (
                    "merge_key".to_string(),
                    serde_json::Value::String(crate::history::steering_prompt_merge_key(
                        "queued-1",
                    )),
                ),
                (
                    "source_attachment_id".to_string(),
                    serde_json::Value::String("attachment-1".to_string()),
                ),
            ]),
            first_context,
        ))
        .expect("steering prompt should append");
    store
        .append(&HistoryEvent::transcript(
            30,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                "attachment-1",
                "agent-1",
                "second prompt",
            ),
            second_context,
        ))
        .expect("second prompt should append");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 2, None).expect("outline should load");

    assert_eq!(outline.turns.len(), 2);
    assert_eq!(outline.turns[0].user_prompt.entry.text, "first prompt");
    assert_eq!(outline.turns[0].entries.len(), 1);
    assert_eq!(outline.turns[0].entries[0].entry.text, "steer this turn");
    assert_eq!(
        outline.turns[0].entries[0].entry.merge_key.as_deref(),
        Some("steering-prompt:queued-1")
    );
    assert_eq!(outline.turns[1].user_prompt.entry.text, "second prompt");
    assert_eq!(outline.turns[1].entries.len(), 0);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_pages_older_turns_with_cursor() {
    let path = std::env::temp_dir().join(format!(
        "chariox-cursor-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    for index in 1..=5 {
        let sequence = index * 10;
        let context = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            turn_id: Some(format!("turn-{index}")),
            prompt_id: Some(format!("prompt-{index}")),
            ..HistoryEventTurnContext::default()
        };
        let prompt = HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::user_prompt(
                "session-1",
                &format!("attachment-{index}"),
                "agent-1",
                format!("prompt {index}"),
            ),
            context,
        );
        store.append(&prompt).expect("prompt should append");
    }

    let newest = load_agent_outline(&store, "session-1", "agent-1", 2, None)
        .expect("newest page should load");
    assert_eq!(newest.turns.len(), 2);
    assert_eq!(newest.turns[0].user_prompt.entry.text, "prompt 4");
    assert_eq!(newest.turns[1].user_prompt.entry.text, "prompt 5");
    assert_eq!(
        newest
            .next_cursor
            .as_ref()
            .map(|cursor| cursor.before_sequence),
        Some(40)
    );

    let older = load_agent_outline(
        &store,
        "session-1",
        "agent-1",
        2,
        newest
            .next_cursor
            .as_ref()
            .map(|cursor| cursor.before_sequence),
    )
    .expect("older page should load");
    assert_eq!(older.turns.len(), 2);
    assert_eq!(older.turns[0].user_prompt.entry.text, "prompt 2");
    assert_eq!(older.turns[1].user_prompt.entry.text, "prompt 3");
    assert_eq!(
        older
            .next_cursor
            .as_ref()
            .map(|cursor| cursor.before_sequence),
        Some(20)
    );

    let oldest = load_agent_outline(
        &store,
        "session-1",
        "agent-1",
        2,
        older
            .next_cursor
            .as_ref()
            .map(|cursor| cursor.before_sequence),
    )
    .expect("oldest page should load");
    assert_eq!(oldest.turns.len(), 1);
    assert_eq!(oldest.turns[0].user_prompt.entry.text, "prompt 1");
    assert_eq!(oldest.next_cursor, None);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_rehydrates_file_image_attachment_previews() {
    let image_path = std::env::temp_dir().join(format!(
        "chariox-outline-preview-{}-{}.png",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::write(&image_path, b"file-image").expect("fixture image should write");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("turn-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut entry =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "inspect image");
    entry.attachments = vec![SessionHistoryPromptAttachment {
        url: format!("file://{}", image_path.display()),
        mime: "image/png".to_string(),
        filename: Some("file-screenshot.png".to_string()),
        preview_url: None,
        size_bytes: None,
        contents_base64: None,
    }];
    let event = HistoryEvent::transcript(10, &entry, context);

    let page_entry = page_entry_from_event(&event).expect("page entry should project");

    assert_eq!(
        page_entry
            .entry
            .attachments
            .first()
            .and_then(|attachment| attachment.preview_url.as_deref()),
        Some("data:image/png;base64,ZmlsZS1pbWFnZQ==")
    );

    let _ = std::fs::remove_file(image_path);
}

#[test]
fn agent_outline_leaves_promptless_local_provider_activity_empty() {
    let path = std::env::temp_dir().join(format!(
        "chariox-promptless-outline-{}-{}.db",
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
        provider_run_id: Some("run-1".to_string()),
        provider: Some("codex".to_string()),
        model: Some("gpt-5".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let mut tool_entry = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderTool,
        Some("tool-1".to_string()),
        r#"{"tool":"bash","status":"completed","input":{"command":"cargo test"}}"#,
    );
    tool_entry.timestamp_ms = 1_234;
    let tool = HistoryEvent::transcript(1, &tool_entry, context);
    store
        .append(&tool)
        .expect("promptless provider activity should append");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 1, None).expect("outline should load");

    assert!(outline.turns.is_empty());
    assert_eq!(outline.next_cursor, None);

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_omits_persisted_external_recovery_envelopes() {
    let path = std::env::temp_dir().join(format!(
        "chariox-recovery-envelope-outline-{}-{}.db",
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
        turn_id: Some("recovery-turn".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let recovery_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "[Chariox recovery operation chariox-recovery:prompt-1:1] Continue the active task.",
        "codex",
        "thread-1",
        Some("observed-recovery".to_string()),
        Some(1),
    );
    let recovery_tool = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderTool,
        r#"{"tool":"bash","input":{"command":"internal"}}"#,
        "codex",
        "thread-1",
        Some("observed-tool".to_string()),
        Some(2),
    );
    store
        .append(&HistoryEvent::transcript(
            1,
            &recovery_prompt,
            context.clone(),
        ))
        .expect("recovery prompt should persist");
    store
        .append(&HistoryEvent::transcript(2, &recovery_tool, context))
        .expect("recovery tool should persist");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 4, None).expect("outline should load");

    assert!(outline.turns.is_empty());
    assert_eq!(outline.next_cursor, None);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_keeps_cancelled_chariox_turn_without_codex_abort_echo() {
    let path = std::env::temp_dir().join(format!(
        "chariox-codex-abort-envelope-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let chariox_context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("prompt-1".to_string()),
        prompt_id: Some("prompt-1".to_string()),
        provider_run_id: Some("run-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let observed_context = HistoryEventTurnContext {
        turn_id: Some("observed-abort".to_string()),
        prompt_id: None,
        ..chariox_context.clone()
    };
    let prompt = SessionHistoryEntry::user_prompt(
        "session-1",
        "attachment-1",
        "agent-1",
        "wait for thirty seconds",
    );
    let running_tool = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderTool,
        Some("tool-1".to_string()),
        r#"{"tool":"bash","status":"running","input":{"command":"sleep 30"}}"#,
    );
    let abort_echo = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "<turn_aborted> The user interrupted the previous turn on purpose. </turn_aborted>",
        "codex",
        "thread-1",
        Some("observed-abort".to_string()),
        Some(3),
    );
    let completed_tool_echo = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderTool,
        r#"{"tool":"bash","status":"completed","input":{"command":"sleep 30"}}"#,
        "codex",
        "thread-1",
        Some("observed-tool".to_string()),
        Some(4),
    );
    store
        .append_many(&[
            HistoryEvent::transcript(1, &prompt, chariox_context.clone()),
            HistoryEvent::transcript(2, &running_tool, chariox_context),
            HistoryEvent::transcript(3, &abort_echo, observed_context.clone()),
            HistoryEvent::transcript(4, &completed_tool_echo, observed_context),
        ])
        .expect("cancelled turn history should append");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 4, None).expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    assert_eq!(
        outline.turns[0].user_prompt.entry.text,
        "wait for thirty seconds"
    );
    assert!(outline.turns[0]
        .entries
        .iter()
        .chain(outline.turns[0].summary.iter())
        .all(|entry| !entry.entry.text.contains("turn_aborted")));

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn session_history_outline_recovers_multiple_agents_and_image_attachment_after_store_restart() {
    let path = std::env::temp_dir().join(format!(
        "chariox-history-restart-outline-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    {
        let store = OperationalHistoryStore::open(path.clone())
            .expect("operational history store should open before restart");
        let promptless_context = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-primary".to_string()),
            turn_id: Some("turn-primary".to_string()),
            provider_run_id: Some("run-primary".to_string()),
            provider: Some("codex".to_string()),
            model: Some("gpt-5".to_string()),
            ..HistoryEventTurnContext::default()
        };
        store
            .append(&HistoryEvent::transcript(
                10,
                &SessionHistoryEntry::provider_output(
                    "session-1",
                    "run-primary",
                    Some("agent-primary"),
                    TerminalOutputKind::ProviderOutput,
                    Some("assistant-primary".to_string()),
                    "recovered promptless output",
                ),
                promptless_context,
            ))
            .expect("promptless output should persist");

        let image_context = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-image".to_string()),
            turn_id: Some("turn-image".to_string()),
            prompt_id: Some("prompt-image".to_string()),
            provider_run_id: Some("run-image".to_string()),
            ..HistoryEventTurnContext::default()
        };
        let mut image_prompt = SessionHistoryEntry::user_prompt(
            "session-1",
            "attachment-image",
            "agent-image",
            "inspect this image",
        );
        image_prompt.attachments = vec![SessionHistoryPromptAttachment {
            url: "data:image/png;base64,aW1hZ2U=".to_string(),
            mime: "image/png".to_string(),
            filename: Some("screen.png".to_string()),
            preview_url: Some("data:image/png;base64,aW1hZ2U=".to_string()),
            size_bytes: None,
            contents_base64: None,
        }];
        store
            .append(&HistoryEvent::transcript(
                20,
                &image_prompt,
                image_context.clone(),
            ))
            .expect("image prompt should persist");
        store
            .append(&HistoryEvent::transcript(
                21,
                &SessionHistoryEntry::provider_output(
                    "session-1",
                    "run-image",
                    Some("agent-image"),
                    TerminalOutputKind::ProviderOutput,
                    Some("assistant-image".to_string()),
                    "image response",
                ),
                image_context,
            ))
            .expect("image response should persist");
    }

    let restored = OperationalHistoryStore::open(path.clone())
        .expect("operational history store should reopen after restart");
    let promptless = load_agent_outline(&restored, "session-1", "agent-primary", 4, None)
        .expect("promptless provider activity should reload after restart");
    let image = load_agent_outline(&restored, "session-1", "agent-image", 4, None)
        .expect("image history should reload after restart");

    assert!(promptless.turns.is_empty());
    assert_eq!(image.turns.len(), 1);
    assert_eq!(image.turns[0].user_prompt.entry.text, "inspect this image");
    assert_eq!(
        image.turns[0].user_prompt.entry.attachments[0]
            .filename
            .as_deref(),
        Some("screen.png")
    );
    assert_eq!(
        image.turns[0]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("image response")
    );

    drop(restored);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_leaves_promptless_imported_provider_activity_empty() {
    let path = std::env::temp_dir().join(format!(
        "chariox-promptless-outline-pages-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    for index in 1..=3 {
        let context = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            turn_id: Some(format!("turn-{index}")),
            provider_run_id: Some(format!("run-{index}")),
            provider: Some("codex".to_string()),
            model: Some("gpt-5".to_string()),
            ..HistoryEventTurnContext::default()
        };
        let output = HistoryEvent::transcript(
            index * 10,
            &SessionHistoryEntry::provider_output(
                "session-1",
                &format!("run-{index}"),
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some(format!("merge-{index}")),
                format!("promptless output {index}"),
            ),
            context,
        );
        store
            .append(&output)
            .expect("promptless provider activity should append");
    }

    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let latest = load_scoped_agent_outline(&store, "session-1", "agent-1", 2, None, Some(&import))
        .expect("latest outline should load");

    assert!(latest.turns.is_empty());
    assert_eq!(latest.next_cursor, None);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_leaves_promptless_observed_activity_empty() {
    let path = std::env::temp_dir().join(format!(
        "chariox-promptless-external-outline-{}-{}.db",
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
        provider_run_id: Some("run-1".to_string()),
        provider: Some("codex".to_string()),
        model: Some("gpt-5".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let tool_entry = SessionHistoryEntry::external_provider_observed(
        "session-1",
        Some("run-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderTool,
        r#"{"tool":"bash","status":"completed","input":{"command":"cargo test"}}"#,
        "codex",
        "thread-1",
        Some("tool-1".to_string()),
        Some(42),
    );
    let tool = HistoryEvent::transcript(1, &tool_entry, context);
    store
        .append(&tool)
        .expect("promptless external activity should append");

    let import =
        ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
    let outline = load_scoped_agent_outline(&store, "session-1", "agent-1", 1, None, Some(&import))
        .expect("outline should load");

    assert!(outline.turns.is_empty());
    assert_eq!(outline.next_cursor, None);

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_caps_large_provider_output_inline_payloads() {
    let path = std::env::temp_dir().join(format!(
        "chariox-large-output-outline-{}-{}.db",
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
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "prompt"),
            context.clone(),
        ))
        .expect("prompt should append");
    let large_output = "x".repeat(MAX_OUTLINE_INLINE_CHARS + 1024);
    store
        .append(&HistoryEvent::transcript(
            20,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("merge-1".to_string()),
                large_output.clone(),
            ),
            context,
        ))
        .expect("large provider output should append");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 1, None).expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    let turn = &outline.turns[0];
    let summary = turn.summary.as_ref().expect("summary should be present");
    assert_eq!(summary.total_chars, large_output.chars().count());
    assert_eq!(summary.fragment_end, MAX_OUTLINE_INLINE_CHARS);
    assert_eq!(summary.entry.text.chars().count(), MAX_OUTLINE_INLINE_CHARS);
    assert!(turn.entries.is_empty());
    assert_eq!(turn.blobs.len(), 1);
    assert_eq!(turn.blobs[0].kind, SessionHistoryEntryKind::ProviderOutput);
    assert_eq!(turn.blobs[0].total_chars, large_output.chars().count());

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn agent_outline_groups_large_blob_metadata_sets() {
    let path = std::env::temp_dir().join(format!(
        "chariox-large-blob-metadata-outline-{}-{}.db",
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
    store
        .append(&HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "prompt"),
            context.clone(),
        ))
        .expect("prompt should append");
    for index in 0..(MAX_OUTLINE_EVENTS_PER_BLOB + 17) {
        let event = HistoryEvent::transcript(
            20 + index as u64,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                // One long thought: a blob covers at most
                // MAX_OUTLINE_EVENTS_PER_BLOB of its rows (MP-08 / MP-10 panes R7
                // gives each tool call its own blob).
                TerminalOutputKind::ProviderReasoning,
                Some("thought-1".to_string()),
                format!("step {index} "),
            ),
            context.clone(),
        );
        store
            .append(&event)
            .expect("reasoning output should append");
    }

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 1, None).expect("outline should load");

    assert_eq!(outline.turns.len(), 1);
    let turn = &outline.turns[0];
    assert_eq!(turn.blobs.len(), 2);
    assert_eq!(turn.blobs[0].entry_count, MAX_OUTLINE_EVENTS_PER_BLOB);
    assert_eq!(turn.blobs[1].entry_count, 17);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

// MP-08/MP-10/MP-11: legacy diagnostic blobs never become agent speech on expansion.
#[test]
fn amfix_r19_internal_dispatch_history_diagnostics_are_not_agent_output() {
    let text = "Provider prompt dispatch failed: provider protocol `session_permissions` failed for run `private-run`: read failed";
    let error = SessionHistoryEntry::provider_output(
        "s",
        "r",
        Some("a"),
        crate::terminal::TerminalOutputKind::ProviderError,
        None,
        text,
    );
    let context = HistoryEventTurnContext {
        session_id: Some("s".into()),
        agent_id: Some("a".into()),
        provider_run_id: Some("r".into()),
        ..Default::default()
    };
    let event = HistoryEvent::transcript(1, &error, context.clone());
    assert!(page_entry_from_event(&event).is_none());
    let mut notice = event.clone();
    notice.kind = HistoryEventKind::Notice;
    assert!(page_entry_from_event(&notice).is_none());
    let mut agent = event.clone();
    agent.kind = HistoryEventKind::ProviderOutput;
    assert!(
        page_entry_from_event(&agent).is_some(),
        "actual agent text remains visible"
    );
    let user = HistoryEvent::transcript(
        2,
        &SessionHistoryEntry::user_prompt("s", "t", "a", text),
        context,
    );
    assert!(
        page_entry_from_event(&user).is_some(),
        "quoting a diagnostic does not hide a user prompt"
    );
}
// MP-08 / MP-10 / MP-11: hidden continuations cannot exhaust a visible history page.
#[tokio::test]
async fn outline_pages_past_internal_prompt_windows() {
    for newer_visible in [0, 2] {
        let path = std::env::temp_dir().join(format!(
            "chariox-hidden-window-outline-{}-{}.db",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = OperationalHistoryStore::open(path.clone()).expect("open history");
        let context = |prompt: &str| HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            turn_id: Some(prompt.into()),
            prompt_id: Some(prompt.into()),
            provider_run_id: Some("run-1".into()),
            ..HistoryEventTurnContext::default()
        };
        let mut sequence = 0;
        let mut events = Vec::new();
        {
            let mut push_turn = |id: &str, prompt: String, output: String| {
                sequence += 1;
                events.push(HistoryEvent::transcript(
                    sequence,
                    &SessionHistoryEntry::user_prompt(
                        "session-1",
                        "attachment-1",
                        "agent-1",
                        prompt,
                    ),
                    context(id),
                ));
                sequence += 1;
                events.push(HistoryEvent::transcript(
                    sequence,
                    &SessionHistoryEntry::provider_output(
                        "session-1",
                        "run-1",
                        Some("agent-1"),
                        TerminalOutputKind::ProviderOutput,
                        None,
                        output,
                    ),
                    context(id),
                ));
            };
            for i in 1..=6 {
                push_turn(
                    &format!("prompt-{i}"),
                    format!("owner request {i}"),
                    format!("public answer {i}"),
                );
            }
            // More than two default candidate windows, followed optionally by a
            // partially filled visible page. Neither case may lose older anchors.
            for i in 0..85 {
                let (id, output) = match i % 4 {
                    0 => (
                        format!("goal-check-prompt-6-{i}"),
                        "private assessment".to_string(),
                    ),
                    1 => (
                        format!("task-correction-prompt-6-{i}"),
                        format!("continued public answer {i}"),
                    ),
                    2 => (
                        format!("goal-continue-prompt-6-{i}"),
                        format!("continued public answer {i}"),
                    ),
                    _ => (
                        format!("task-resume-prompt-6-{i}"),
                        format!("continued public answer {i}"),
                    ),
                };
                push_turn(&id, "hidden instruction".into(), output);
            }
            for i in 7..7 + newer_visible {
                push_turn(
                    &format!("prompt-{i}"),
                    format!("owner request {i}"),
                    format!("public answer {i}"),
                );
            }
        }
        store.append_many(&events).expect("persist history");
        let mut cursor = None;
        let mut seen = Vec::new();
        let mut pages = 0;
        loop {
            let response = execute_session_history_outline_request(
                store.clone(),
                GetSessionHistoryOutlineRequest {
                    session_id: "session-1".into(),
                    agent_ids: Some(vec!["agent-1".into()]),
                    latest_prompt_count: None,
                    after_sequence: None,
                    include_prefetched_content: false,
                    cursor,
                },
            )
            .await
            .expect("outline entry point");
            let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
                panic!("expected outline");
            };
            let agent = &agents[0];
            assert!(
                !agent.turns.is_empty(),
                "hidden prompts cannot hide visible anchors"
            );
            assert!(agent.turns.len() <= 4);
            if pages == 0 {
                assert_eq!(
                    agent.turns.len(),
                    4,
                    "fill the requested page across hidden windows"
                );
                assert!(
                    agent.next_cursor.is_some(),
                    "older visible anchors still exist"
                );
            }
            for turn in &agent.turns {
                let text = serde_json::to_string(turn).unwrap();
                assert!(
                    !text.contains("hidden instruction") && !text.contains("private assessment")
                );
                let id = turn.prompt_id.as_deref().unwrap();
                assert!(
                    !seen.contains(&id.to_string()),
                    "cursor repeated a visible turn"
                );
                seen.push(id.to_string());
                if id == "prompt-6" {
                    let mut public_text = text;
                    for blob in &turn.blobs {
                        let response = execute_session_history_blob_content_request(
                            store.clone(),
                            GetSessionHistoryBlobContentRequest {
                                session_id: "session-1".into(),
                                agent_id: "agent-1".into(),
                                blob_id: blob.blob_id.clone(),
                            },
                        )
                        .await
                        .expect("public blob entry point");
                        public_text.push_str(&serde_json::to_string(&response).unwrap());
                    }
                    assert!(public_text.contains("public answer 6"));
                    assert!(
                        public_text.contains("continued public answer"),
                        "retain work performed by hidden continuations"
                    );
                    assert!(
                        !public_text.contains("hidden instruction")
                            && !public_text.contains("private assessment")
                    );
                }
            }
            pages += 1;
            assert!(pages <= 3, "history cursor must advance");
            cursor = agent.next_cursor.clone();
            if cursor.is_none() {
                break;
            }
        }
        seen.sort();
        assert_eq!(
            seen,
            (1..7 + newer_visible)
                .map(|i| format!("prompt-{i}"))
                .collect::<Vec<_>>()
        );
        drop(store);
        for suffix in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(path.with_extension(suffix));
        }
    }
}

#[test]
fn row325_promptless_agent_notice_returns_in_outline_without_diagnostics() {
    let path = std::env::temp_dir().join(format!(
        "chariox-row325-promptless-notice-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let context = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let trust_notice = HistoryEvent::transcript(
        10,
        &SessionHistoryEntry::notice(
            "session-1",
            None,
            Some("agent-1"),
            "Chariox trusted /work/project for Claude Code.",
        ),
        context.clone(),
    );
    let diagnostic = HistoryEvent::transcript(
        11,
        &SessionHistoryEntry::notice(
            "session-1",
            None,
            Some("agent-1"),
            "Provider prompt dispatch failed: internal transport closed",
        ),
        context,
    );
    store.append(&trust_notice).expect("notice should append");
    store.append(&diagnostic).expect("diagnostic should append");

    let outline =
        load_agent_outline(&store, "session-1", "agent-1", 4, None).expect("outline should load");
    assert!(outline.turns.is_empty());
    assert_eq!(outline.notices.len(), 1);
    assert_eq!(outline.notices[0].entry_index, 10);
    assert_eq!(
        outline.notices[0].entry.kind,
        SessionHistoryEntryKind::Notice
    );
    assert_eq!(
        outline.notices[0].entry.text,
        "Chariox trusted /work/project for Claude Code."
    );

    drop(store);
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
}

#[test]
fn row325_pre_first_prompt_notice_returns_once_on_oldest_page_only() {
    let path = std::env::temp_dir().join(format!(
        "chariox-row325-paged-notice-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let notice_ctx = HistoryEventTurnContext {
        session_id: Some("session-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        ..HistoryEventTurnContext::default()
    };
    store
        .append(&HistoryEvent::transcript(
            5,
            &SessionHistoryEntry::notice(
                "session-1",
                None,
                Some("agent-1"),
                "Chariox trusted /work/project for Claude Code.",
            ),
            notice_ctx,
        ))
        .expect("leading notice should append");
    for index in 1..=3 {
        let seq = index * 10;
        let ctx = HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            turn_id: Some(format!("turn-{index}")),
            prompt_id: Some(format!("prompt-{index}")),
            ..HistoryEventTurnContext::default()
        };
        store
            .append(&HistoryEvent::transcript(
                seq,
                &SessionHistoryEntry::user_prompt(
                    "session-1",
                    &format!("att-{index}"),
                    "agent-1",
                    format!("prompt {index}"),
                ),
                ctx,
            ))
            .expect("prompt should append");
    }

    let newer =
        load_agent_outline(&store, "session-1", "agent-1", 2, None).expect("newer page loads");
    assert_eq!(newer.turns.len(), 2);
    assert!(
        newer.notices.is_empty(),
        "pre-first-prompt notice waits for the oldest page so it is never duplicated"
    );
    let older = load_agent_outline(
        &store,
        "session-1",
        "agent-1",
        2,
        newer.next_cursor.as_ref().map(|c| c.before_sequence),
    )
    .expect("oldest page loads");
    assert_eq!(older.turns.len(), 1);
    assert_eq!(older.next_cursor, None);
    assert_eq!(older.notices.len(), 1);
    assert_eq!(
        older.notices[0].entry.text,
        "Chariox trusted /work/project for Claude Code."
    );

    drop(store);
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
}

#[tokio::test]
async fn row325_room_wide_notice_returns_on_initial_outline_only_and_advances_delta() {
    let path = std::env::temp_dir().join(format!(
        "chariox-row325-room-notice-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    store
        .append(&HistoryEvent::transcript(
            3,
            &SessionHistoryEntry::notice(
                "session-1",
                None,
                None,
                "Kernel storage has space again. The kernel is saving changes again.",
            ),
            HistoryEventTurnContext {
                session_id: Some("session-1".to_string()),
                ..HistoryEventTurnContext::default()
            },
        ))
        .expect("room notice appends");
    store
        .append(&HistoryEvent::transcript(
            4,
            &SessionHistoryEntry::notice(
                "session-1",
                None,
                Some("agent-1"),
                "Chariox trusted /work/project for Claude Code.",
            ),
            HistoryEventTurnContext {
                session_id: Some("session-1".to_string()),
                agent_id: Some("agent-1".to_string()),
                ..HistoryEventTurnContext::default()
            },
        ))
        .expect("agent notice appends");

    let initial = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(4),
            cursor: None,
            after_sequence: Some(Default::default()),
            include_prefetched_content: false,
        },
    )
    .await
    .expect("initial outline loads");
    let LocalDaemonResponse::SessionHistoryOutline { agents, notices } = initial else {
        panic!("expected outline");
    };
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0].entry.text,
        "Kernel storage has space again. The kernel is saving changes again."
    );
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].notices.len(), 1);
    assert_eq!(
        agents[0].delta_cursor.as_ref().map(|c| c.after_sequence),
        Some(4)
    );

    let paged = execute_session_history_outline_request(
        store.clone(),
        GetSessionHistoryOutlineRequest {
            session_id: "session-1".to_string(),
            agent_ids: Some(vec!["agent-1".to_string()]),
            latest_prompt_count: Some(4),
            cursor: Some(SessionHistoryOutlineCursor {
                before_sequence: 10,
            }),
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("paged outline loads");
    let LocalDaemonResponse::SessionHistoryOutline { notices, .. } = paged else {
        panic!("expected paged outline");
    };
    assert!(
        notices.is_empty(),
        "room-wide notices are not repeated when paging older agent turns"
    );

    drop(store);
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
}

#[test]
fn agent_outline_does_not_stitch_later_orphan_events_across_history_gap() {
    let path = std::env::temp_dir().join(format!(
        "chariox-outline-gap-stitch-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");

    let dec24_ctx = HistoryEventTurnContext {
        session_id: Some("session-gap".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("agent-event-agent-1-532140".to_string()),
        prompt_id: Some("agent-event-agent-1-532140".to_string()),
        provider_run_id: Some("run-dec24".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let dec27_orphan_ctx = HistoryEventTurnContext {
        session_id: Some("session-gap".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("agent-event-agent-1-797041".to_string()),
        prompt_id: Some("agent-event-agent-1-797041".to_string()),
        provider_run_id: Some("run-dec27-orphan".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let dec27_next_ctx = HistoryEventTurnContext {
        session_id: Some("session-gap".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("agent-event-agent-1-798433".to_string()),
        prompt_id: Some("agent-event-agent-1-798433".to_string()),
        provider_run_id: Some("run-dec27-next".to_string()),
        ..HistoryEventTurnContext::default()
    };

    let mut events = vec![
        HistoryEvent::transcript(
            12_581_662,
            &SessionHistoryEntry::user_prompt(
                "session-gap",
                "ev-dec24-p",
                "agent-1",
                "dec24 question",
            ),
            dec24_ctx.clone(),
        ),
        HistoryEvent::transcript(
            12_581_700,
            &SessionHistoryEntry::provider_output(
                "session-gap",
                "run-dec24",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("ev-dec24-out".to_string()),
                "dec24 answer",
            ),
            dec24_ctx,
        ),
        // 1.55M-sequence gap: 27 Dec orphan tail whose user_prompt was in the lost gap.
        HistoryEvent::transcript(
            14_138_721,
            &SessionHistoryEntry::provider_output(
                "session-gap",
                "run-dec27-orphan",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("ev-dec27-orphan-out".to_string()),
                "dec27 orphan answer that must not attach to dec24",
            ),
            dec27_orphan_ctx,
        ),
        HistoryEvent::transcript(
            14_149_420,
            &SessionHistoryEntry::user_prompt(
                "session-gap",
                "ev-dec27-p",
                "agent-1",
                "dec27 question",
            ),
            dec27_next_ctx.clone(),
        ),
        HistoryEvent::transcript(
            14_149_450,
            &SessionHistoryEntry::provider_output(
                "session-gap",
                "run-dec27-next",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("ev-dec27-out".to_string()),
                "dec27 answer",
            ),
            dec27_next_ctx,
        ),
    ];
    events[0].timestamp_ms = 1_798_098_126_000;
    events[1].timestamp_ms = 1_798_098_130_000;
    events[2].timestamp_ms = 1_798_392_939_000;
    events[3].timestamp_ms = 1_798_394_079_000;
    events[4].timestamp_ms = 1_798_394_085_000;
    for event in &events {
        store
            .append(event)
            .expect("gap fixture event should persist");
    }

    let outline = load_agent_outline(&store, "session-gap", "agent-1", 10, None)
        .expect("outline across gap should load");
    assert_eq!(outline.turns.len(), 2, "pagination must cross the gap");
    let dec24_turn = &outline.turns[0];
    assert_eq!(dec24_turn.user_prompt.entry.text, "dec24 question");
    assert_eq!(
        dec24_turn
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("dec24 answer"),
        "24 Dec turn must keep its own reply and not adopt 27 Dec orphan provider_output"
    );
    assert!(
        dec24_turn
            .entries
            .iter()
            .all(|entry| !entry.entry.text.contains("dec27 orphan")),
        "24 Dec turn must not include 27 Dec orphan events inline"
    );
    assert!(
        dec24_turn
            .completed_at_ms
            .is_none_or(|ts| ts < 1_798_300_000_000),
        "24 Dec turn completion timestamp must stay on 24 Dec, got {:?}",
        dec24_turn.completed_at_ms
    );

    drop(store);
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
}

#[test]
fn agent_outline_does_not_stitch_next_turn_after_single_missing_user_prompt() {
    let path = std::env::temp_dir().join(format!(
        "chariox-outline-single-miss-{}-{}.db",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");

    let observed_ctx = HistoryEventTurnContext {
        session_id: Some("session-miss".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("antigravity:conv-1:step:3938".to_string()),
        prompt_id: None,
        provider_run_id: Some("run-ext".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let next_turn_ctx = HistoryEventTurnContext {
        session_id: Some("session-miss".to_string()),
        agent_id: Some("agent-1".to_string()),
        turn_id: Some("agent-event-agent-1-831139".to_string()),
        prompt_id: Some("agent-event-agent-1-831139".to_string()),
        provider_run_id: Some("run-next".to_string()),
        ..HistoryEventTurnContext::default()
    };

    // Sequence 14_663_462 (the next turn's user_prompt) is missing.
    let events = vec![
        HistoryEvent::transcript(
            14_663_450,
            &SessionHistoryEntry::user_prompt(
                "session-miss",
                "ev-ext-p",
                "agent-1",
                "earlier observed question",
            ),
            observed_ctx.clone(),
        ),
        HistoryEvent::transcript(
            14_663_460,
            &SessionHistoryEntry::provider_output(
                "session-miss",
                "run-ext",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("ev-ext-out".to_string()),
                "earlier observed answer",
            ),
            observed_ctx,
        ),
        HistoryEvent::transcript(
            14_663_463,
            &SessionHistoryEntry::provider_output(
                "session-miss",
                "run-next",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("ev-next-out".to_string()),
                "next turn reply after missing user_prompt",
            ),
            next_turn_ctx,
        ),
    ];
    for event in &events {
        store
            .append(event)
            .expect("single-miss fixture event should persist");
    }

    let outline = load_agent_outline(&store, "session-miss", "agent-1", 10, None)
        .expect("outline with single missing user_prompt should load");
    assert_eq!(outline.turns.len(), 1);
    assert_eq!(
        outline.turns[0]
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("earlier observed answer"),
        "earlier turn must not swallow the next turn's reply when one user_prompt is missing"
    );

    drop(store);
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(suffix));
    }
}

#[test]
fn event_belongs_to_different_prompt_preserves_own_follow_ups_and_cuts_foreign_continuations() {
    let make_event = |prompt_id: &str| {
        HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                Some("ev-1".to_string()),
                "reply",
            ),
            HistoryEventTurnContext {
                session_id: Some("session-1".to_string()),
                agent_id: Some("agent-1".to_string()),
                prompt_id: Some(prompt_id.to_string()),
                ..HistoryEventTurnContext::default()
            },
        )
    };

    // Own prompt, follow-ups, workflow follow-ups, and chained catalog continuations stay.
    for own in [
        "prompt-1",
        "goal-continue-prompt-1-3",
        "task-resume-prompt-1-2",
        "task-correction-prompt-1",
        "workflow-output-follow-up-prompt-1",
        "task-catalog:prompt-1",
        "task-catalog:goal-continue-prompt-1-3",
        "task-catalog:workflow-output-follow-up-prompt-1",
    ] {
        assert!(
            !event_belongs_to_different_prompt("prompt-1", &make_event(own)),
            "own follow-up {own} must stay in prompt-1's turn"
        );
    }

    // Foreign prompts, foreign catalog continuations, and foreign workflow/correction follow-ups are cut.
    for foreign in [
        "prompt-2",
        "task-catalog:prompt-2",
        "task-catalog:workflow-output-follow-up-prompt-2",
        "task-correction-prompt-2",
        "workflow-output-follow-up-prompt-2",
    ] {
        assert!(
            event_belongs_to_different_prompt("prompt-1", &make_event(foreign)),
            "foreign prompt {foreign} must cut prompt-1's turn"
        );
    }
}
