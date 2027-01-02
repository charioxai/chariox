// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
mod legacy_import;
mod v012_rollback;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Barrier};

use base64::Engine;

use crate::app::{DaemonApp, HistoryEventContextResolver, KernelSessionService};
use crate::config::DaemonConfig;
use crate::session::{
    CreateSessionRequest, PromptAttachment, PromptQueueItem, PromptStatus, SessionService,
    WorkflowNodeRun, WorkflowNodeRunStatus, WorkflowRun, WorkflowRunStatus,
};
use crate::terminal::TerminalOutputKind;

use super::{
    HistoryEvent, HistoryEventKind, HistoryEventQuery, HistoryEventRole, HistoryEventTurnContext,
    OperationalHistoryStore, SessionHistoryEntry, SessionHistoryEntryKind,
    SessionHistoryEntrySource, SessionHistoryPromptAttachment, SessionHistoryStore,
};

fn external_observed_entry(session_id: &str) -> SessionHistoryEntry {
    SessionHistoryEntry::external_provider_observed(
        session_id,
        Some("external-observer:agent-1"),
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "external output",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(1_000),
    )
}

#[test]
fn session_history_entry_source_metadata_line_matches_serialized_source() {
    let serialized = serde_json::to_value(SessionHistoryEntrySource::ExternalProviderObserved)
        .expect("source should serialize");
    assert_eq!(serialized, serde_json::json!("external_provider_observed"));
    assert_eq!(
        SessionHistoryEntrySource::ExternalProviderObserved.metadata_line(),
        serialized
            .as_str()
            .expect("serialized source should be a string")
    );
    assert!(
        SessionHistoryEntrySource::metadata_text_contains_external_provider_observed(
            "merge-key\nexternal_provider_observed\nturn-id",
        )
    );
    assert!(
        !SessionHistoryEntrySource::metadata_text_contains_external_provider_observed(
            "merge-key\nexternal_provider_observed_extra",
        )
    );

    let observed = SessionHistoryEntry::external_provider_observed(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "external output",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(1_000),
    );
    assert!(observed.is_external_provider_observed());
    assert_eq!(
        observed.source_attachment_id.as_deref(),
        Some("external:codex")
    );
    assert_eq!(
        observed.external_provider_observed_turn_id(),
        Some("turn-1")
    );
    assert_eq!(
        observed.prompt_origin,
        Some(crate::session::PromptOrigin::External)
    );

    let chariox_owned =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "chariox");
    assert!(!chariox_owned.is_external_provider_observed());
    assert_eq!(chariox_owned.external_provider_observed_turn_id(), None);
    assert_eq!(
        chariox_owned.prompt_origin,
        Some(crate::session::PromptOrigin::Chariox)
    );
}

#[test]
fn appends_and_loads_session_history() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");

    store
        .append(
            &session,
            &SessionHistoryEntry::user_prompt(session.id(), "attachment-1", "agent-1", "hello\n"),
        )
        .expect("user prompt should persist");
    store
        .append(
            &session,
            &SessionHistoryEntry::provider_output(
                session.id(),
                "provider-run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                None,
                "world",
            ),
        )
        .expect("provider output should persist");

    let entries = store.load(&session).expect("history should load");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].kind, SessionHistoryEntryKind::UserPrompt);
    assert_eq!(
        entries[0].prompt_origin,
        Some(crate::session::PromptOrigin::Chariox)
    );
    assert_eq!(entries[1].kind, SessionHistoryEntryKind::ProviderOutput);
    assert_eq!(entries[1].prompt_origin, None);
}

#[test]
fn session_history_append_rejects_prompt_origin_without_source_attachment() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let entry = SessionHistoryEntry::provider_output(
        session.id(),
        "provider-run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        Some("output-1".to_string()),
        "output",
    )
    .with_prompt_origin(crate::session::PromptOrigin::Chariox);

    let error = store
        .append(&session, &entry)
        .expect_err("prompt-owned history without source attachment should fail");

    assert!(
        error
            .to_string()
            .contains("prompt-owned history entry must include source attachment"),
        "{error}"
    );
}

#[test]
fn session_history_append_rejects_external_provider_observed_without_complete_identity() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let valid = external_observed_entry(session.id());

    let invalid_entries = [
        {
            let mut entry = valid.clone();
            entry.external_provider = None;
            (entry, "external provider")
        },
        {
            let mut entry = valid.clone();
            entry.external_provider_session_id = Some(" ".to_string());
            (entry, "external provider session id")
        },
        {
            let mut entry = valid.clone();
            entry.external_provider_turn_id = None;
            (entry, "external provider turn id")
        },
        {
            let mut entry = valid.clone();
            entry.merge_key = None;
            (entry, "external provider merge key")
        },
    ];
    for (entry, missing_field) in invalid_entries {
        let error = store
            .append(&session, &entry)
            .expect_err("external-observed history without complete identity should fail");
        assert!(
            error.to_string().contains(&format!(
                "external-observed history entry must include {missing_field}"
            )),
            "{error}"
        );
    }

    store
        .append(&session, &valid)
        .expect("complete external-observed history should append");
    let entries = store.load(&session).expect("history should load");
    assert_eq!(entries, vec![valid]);
}

#[test]
fn session_history_replace_rejects_external_provider_observed_without_complete_identity() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let valid = external_observed_entry(session.id());
    let merge_key = valid
        .merge_key
        .clone()
        .expect("external observed entry should have a merge key");
    store
        .append(&session, &valid)
        .expect("complete external-observed history should append");

    let mut invalid_replacement = valid.clone();
    invalid_replacement.text = "replacement".to_string();
    invalid_replacement.external_provider_turn_id = None;
    let error = store
        .replace_by_merge_key(&session, &merge_key, &invalid_replacement)
        .expect_err("external-observed replacement without complete identity should fail");
    assert!(
        error
            .to_string()
            .contains("external-observed history entry must include external provider turn id"),
        "{error}"
    );

    let entries = store.load(&session).expect("history should load");
    assert_eq!(entries, vec![valid]);
}

#[test]
fn session_history_replacement_appends_and_deduplicates_without_rewriting_the_file() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let original = external_observed_entry(session.id());
    let merge_key = original.merge_key.clone().expect("merge key");
    store
        .append(&session, &original)
        .expect("original history should append");
    let path = store.path_for_session(&session);
    let original_bytes = std::fs::metadata(&path).expect("history metadata").len();
    let mut replacement = original.clone();
    replacement.text = "replacement output".to_string();

    assert!(store
        .replace_by_merge_key(&session, &merge_key, &replacement)
        .expect("history replacement should append"));

    assert!(
        std::fs::metadata(&path).expect("history metadata").len() > original_bytes,
        "legacy replacement should be append-only"
    );
    assert_eq!(
        store.load(&session).expect("history should load"),
        vec![replacement]
    );
}

/// The history writer re-projects joined messages into public history, a deep JSON path that
/// must not run on a smaller stack than the rest of the kernel.
#[cfg(target_os = "linux")]
#[test]
fn operational_history_writer_runs_on_the_kernel_runtime_stack() {
    if !crate::test_support::rerun_without_min_stack(
        "history::tests::operational_history_writer_runs_on_the_kernel_runtime_stack",
    ) {
        return;
    }
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-writer-stack-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let size = {
        let worker = store.writer.worker.lock().unwrap();
        crate::test_support::spawned_thread_stack_size(worker.as_ref().unwrap())
    };
    drop(store);
    for path in [
        path.clone(),
        path.with_extension("db-wal"),
        path.with_extension("db-shm"),
    ] {
        let _ = std::fs::remove_file(path);
    }
    assert!(
        size >= crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE,
        "operational history writer stack is {size} bytes"
    );
}

#[test]
fn operational_history_append_rejects_prompt_origin_without_source_attachment_before_sequence() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-prompt-owned-validation-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let invalid = SessionHistoryEntry::provider_output(
        "session-1",
        "provider-run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        Some("output-1".to_string()),
        "output",
    )
    .with_prompt_origin(crate::session::PromptOrigin::Chariox);

    let error = store
        .append_transcript(&invalid, HistoryEventTurnContext::default())
        .expect_err("prompt-owned operational history without source attachment should fail");

    assert!(
        error
            .to_string()
            .contains("prompt-owned history entry must include source attachment"),
        "{error}"
    );

    let valid = invalid.with_source_attachment_id(Some("attachment-1".to_string()));
    let event = store
        .append_transcript(&valid, HistoryEventTurnContext::default())
        .expect("valid prompt-owned operational history should append");
    assert_eq!(event.sequence, 1);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_append_rejects_external_provider_observed_without_complete_identity_before_sequence(
) {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-external-observed-validation-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let valid = external_observed_entry("session-1");
    let mut invalid = valid.clone();
    invalid.merge_key = Some(" ".to_string());

    let error = store
        .append_transcript(&invalid, HistoryEventTurnContext::default())
        .expect_err("external-observed operational history without complete identity should fail");
    assert!(
        error
            .to_string()
            .contains("external-observed history entry must include external provider merge key"),
        "{error}"
    );

    let event = store
        .append_transcript(&valid, HistoryEventTurnContext::default())
        .expect("complete external-observed operational history should append");
    assert_eq!(event.sequence, 1);

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn session_history_load_hides_external_observer_state_signals() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let signal = SessionHistoryEntry::external_provider_observed_state_signal(
        session.id(),
        Some("run-1"),
        "agent-1",
        "codex",
        "thread-1",
        crate::history::EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON,
        "external:codex:thread-1:item-1",
        "item-1".to_string(),
        Some(2_000),
    );

    store
        .append(&session, &signal)
        .expect("state signal should persist");

    let entries = store.load(&session).expect("history should load");
    assert!(
        entries.is_empty(),
        "internal external-observer state signals must not render as transcript entries"
    );
}

#[test]
fn session_history_load_rehydrates_file_image_attachment_previews() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let image_path = std::env::temp_dir().join(format!(
        "chariox-jsonl-history-preview-{}-{}.png",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    std::fs::write(&image_path, b"file-image").expect("fixture image should write");
    let mut entry =
        SessionHistoryEntry::user_prompt(session.id(), "attachment-1", "agent-1", "inspect");
    entry.attachments = vec![SessionHistoryPromptAttachment {
        url: format!("file://{}", image_path.display()),
        mime: "image/png".to_string(),
        filename: Some("file-screenshot.png".to_string()),
        preview_url: None,
        size_bytes: None,
        contents_base64: None,
    }];

    store
        .append(&session, &entry)
        .expect("entry should persist");
    let entries = store.load(&session).expect("history should load");

    assert_eq!(
        entries[0]
            .attachments
            .first()
            .and_then(|attachment| attachment.preview_url.as_deref()),
        Some("data:image/png;base64,ZmlsZS1pbWFnZQ==")
    );

    let _ = std::fs::remove_file(image_path);
}

#[test]
fn converts_session_history_entry_to_canonical_history_event() {
    let entry = SessionHistoryEntry::provider_output(
        "session-1",
        "provider-run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderTool,
        Some("tool:browser".to_string()),
        "called browser",
    )
    .with_prompt_origin(crate::session::PromptOrigin::External);
    let event = HistoryEvent::transcript(
        7,
        &entry,
        HistoryEventTurnContext {
            provider: Some("codex".to_string()),
            model: Some("gpt-5.2".to_string()),
            turn_id: Some("turn-1".to_string()),
            prompt_id: Some("prompt-1".to_string()),
            worktree_path: Some("/repo".to_string()),
            ..HistoryEventTurnContext::default()
        },
    );

    assert_eq!(event.event_id, format!("evt_{}_7", entry.timestamp_ms));
    assert_eq!(event.sequence, 7);
    assert_eq!(event.session_id.as_deref(), Some("session-1"));
    assert_eq!(event.agent_id.as_deref(), Some("agent-1"));
    assert_eq!(event.provider.as_deref(), Some("codex"));
    assert_eq!(event.model.as_deref(), Some("gpt-5.2"));
    assert_eq!(event.turn_id.as_deref(), Some("turn-1"));
    assert_eq!(event.prompt_id.as_deref(), Some("prompt-1"));
    assert_eq!(event.provider_run_id.as_deref(), Some("provider-run-1"));
    assert_eq!(event.worktree_path.as_deref(), Some("/repo"));
    assert_eq!(event.kind, HistoryEventKind::ProviderTool);
    assert_eq!(event.role, Some(HistoryEventRole::Tool));
    assert_eq!(event.content.as_deref(), Some("called browser"));
    assert_eq!(
        event
            .metadata
            .get("merge_key")
            .and_then(|value| value.as_str()),
        Some("tool:browser")
    );
    assert_eq!(
        event
            .metadata
            .get("prompt_origin")
            .and_then(|value| value.as_str()),
        Some("external")
    );
    let round_tripped = event
        .to_session_history_entry()
        .expect("transcript event should convert back");
    assert_eq!(round_tripped.kind, SessionHistoryEntryKind::ProviderTool);
    assert_eq!(round_tripped.text, "called browser");
    assert_eq!(round_tripped.merge_key.as_deref(), Some("tool:browser"));
    assert_eq!(
        round_tripped.prompt_origin,
        Some(crate::session::PromptOrigin::External)
    );
}

#[test]
fn active_workflow_prompt_context_survives_history_conversion_and_query() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-history-workflow-context",
            "worktree-history-workflow-context",
        ))
        .expect("session should create");
    let kernel_session_id = session.id().to_string();
    let workflow_id = "workflow-history-context";
    let workflow_run_id = "workflow-run-history-context";
    let workflow_node_run_id = "workflow-node-history-context";
    let node_run = WorkflowNodeRun::new(
        workflow_node_run_id,
        "review-node",
        agent.id(),
        0,
        WorkflowNodeRunStatus::Running,
    );
    let mut workflow_run = WorkflowRun::new(
        workflow_run_id,
        workflow_id,
        "review-endpoint",
        "review-node",
        Some("review the change".to_string()),
        None,
        vec![node_run],
        Vec::new(),
    );
    workflow_run.set_active_node_run(workflow_node_run_id);
    workflow_run.set_status(WorkflowRunStatus::Running);

    let mut session_with_run = app
        .sessions()
        .get_session(&kernel_session_id)
        .expect("session should still exist");
    session_with_run.create_workflow_run(workflow_run);
    app.sessions.restore_session(session_with_run);
    app.prompt_owner_activate_prompt(
        &kernel_session_id,
        PromptQueueItem::new(
            "prompt-history-workflow-context",
            "attachment-history-workflow-context",
            agent.id(),
            "review prompt",
            PromptStatus::Queued,
        )
        .with_workflow_context(workflow_run_id, workflow_node_run_id),
    )
    .expect("workflow prompt should activate");

    let entry = SessionHistoryEntry::provider_output(
        &kernel_session_id,
        "provider-run-history-context",
        Some(agent.id()),
        TerminalOutputKind::ProviderOutput,
        Some("history-workflow-context".to_string()),
        "review output",
    );
    let context = HistoryEventContextResolver::new(
        app.providers().clone(),
        app.session_state_store(),
        app.prompt_state_owner(),
        app.active_turns.clone(),
        app.agents.clone(),
        app.provider_run_projection_store(),
    )
    .resolve(&entry);

    assert_eq!(
        context.session_id.as_deref(),
        Some(kernel_session_id.as_str())
    );
    assert_eq!(context.workflow_id.as_deref(), Some(workflow_id));
    assert_eq!(context.workflow_run_id.as_deref(), Some(workflow_run_id));
    assert_eq!(
        context.workflow_node_id.as_deref(),
        Some(workflow_node_run_id)
    );
    assert_ne!(context.session_id.as_deref(), Some(workflow_run_id));

    let event = HistoryEvent::transcript(1, &entry, context);
    assert_eq!(
        event.session_id.as_deref(),
        Some(kernel_session_id.as_str())
    );
    assert_eq!(event.workflow_id.as_deref(), Some(workflow_id));
    assert_eq!(event.workflow_run_id.as_deref(), Some(workflow_run_id));
    assert_eq!(
        event.workflow_node_id.as_deref(),
        Some(workflow_node_run_id)
    );

    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-workflow-context-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    store.append(&event).expect("workflow event should append");
    let queried = store
        .query_events(HistoryEventQuery {
            workflow_id: Some(workflow_id.to_string()),
            limit: Some(10),
            ..HistoryEventQuery::default()
        })
        .expect("workflow query should load matching events");
    assert_eq!(queried.len(), 1);
    assert_eq!(queried[0].event_id, event.event_id);
    assert_eq!(
        queried[0].session_id.as_deref(),
        Some(kernel_session_id.as_str())
    );
    assert_eq!(queried[0].workflow_run_id.as_deref(), Some(workflow_run_id));
    assert_eq!(
        queried[0].workflow_node_id.as_deref(),
        Some(workflow_node_run_id)
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_replaces_transcripts_through_merge_key_index() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-indexed-replace-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let original = SessionHistoryEntry::provider_output(
        "session-1",
        "provider-run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        Some("provider-turn-1".to_string()),
        "partial",
    );
    let event = store
        .append_transcript(&original, HistoryEventTurnContext::default())
        .expect("original transcript should append");
    let replacement = SessionHistoryEntry::provider_output(
        "session-1",
        "provider-run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        Some("provider-turn-1".to_string()),
        "complete",
    );
    let replaced = store
        .replace_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "provider-turn-1",
            &replacement,
            HistoryEventTurnContext::default(),
        )
        .expect("indexed replacement should succeed")
        .expect("indexed transcript should exist");
    assert_eq!(replaced.event_id, event.event_id);
    assert_eq!(replaced.sequence, event.sequence);
    assert_eq!(replaced.content.as_deref(), Some("complete"));

    let connection = store.connection.lock().expect("history lock should hold");
    let plan = connection
        .query_row(
            "EXPLAIN QUERY PLAN SELECT event_json FROM history_events
             WHERE session_id = ?1 AND agent_id IS ?2 AND merge_key = ?3
             ORDER BY sequence ASC LIMIT 1",
            rusqlite::params!["session-1", "agent-1", "provider-turn-1"],
            |row| row.get::<_, String>(3),
        )
        .expect("replacement query plan should load");
    assert!(
        plan.contains("idx_history_events_session_agent_merge_sequence"),
        "replacement lookup should use the merge-key index: {plan}"
    );
    drop(connection);
    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_reads_do_not_hold_the_writer_connection() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-read-write-isolation-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let read_connection = store
        .lock_read_connection(Some("session-1"))
        .expect("read connection should lock");
    let entry = SessionHistoryEntry::provider_output(
        "session-1",
        "provider-run-1",
        Some("agent-1"),
        TerminalOutputKind::ProviderOutput,
        None,
        "output while hydration holds a reader",
    );
    store
        .append_transcript(&entry, HistoryEventTurnContext::default())
        .expect("writer should remain independent from hydration readers");
    drop(read_connection);
    assert!(store
        .has_session_events("session-1")
        .expect("session history should remain readable"));
    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn canonical_history_events_preserve_prompt_attachments() {
    let image_path = std::env::temp_dir().join(format!(
        "chariox-history-preview-{}-{}.png",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    std::fs::write(&image_path, b"file-image").expect("fixture image should write");
    let contents_base64 = base64::engine::general_purpose::STANDARD.encode("image");
    let inline_attachment = PromptAttachment::new(
        "chariox-terminal://prompt-attachment/attachment-1/screenshot.png",
        "image/png",
        Some("screenshot.png".to_string()),
    )
    .with_contents_base64(contents_base64);
    let file_attachment = PromptAttachment::new(
        format!("file://{}", image_path.display()),
        "image/png",
        Some("file-screenshot.png".to_string()),
    );
    let entry = SessionHistoryEntry::user_prompt_with_attachments(
        "session-1",
        "attachment-1",
        "agent-1",
        "inspect",
        &[inline_attachment, file_attachment],
    );
    let event = HistoryEvent::transcript(7, &entry, HistoryEventTurnContext::default());
    let round_tripped = event
        .to_session_history_entry()
        .expect("transcript event should convert back");
    let attachment = round_tripped
        .attachments
        .first()
        .expect("attachment should round-trip through operational history");

    assert_eq!(attachment.filename.as_deref(), Some("screenshot.png"));
    assert_eq!(attachment.mime, "image/png");
    assert_eq!(
        attachment.preview_url.as_deref(),
        Some("data:image/png;base64,aW1hZ2U=")
    );
    assert_eq!(
        round_tripped
            .attachments
            .get(1)
            .and_then(|attachment| attachment.preview_url.as_deref()),
        Some("data:image/png;base64,ZmlsZS1pbWFnZQ==")
    );

    let _ = std::fs::remove_file(image_path);
}

#[test]
fn canonical_history_events_rehydrate_file_image_attachment_previews() {
    let image_path = std::env::temp_dir().join(format!(
        "chariox-operational-history-preview-{}-{}.png",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    std::fs::write(&image_path, b"file-image").expect("fixture image should write");
    let mut entry =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "inspect");
    entry.attachments = vec![SessionHistoryPromptAttachment {
        url: format!("file://{}", image_path.display()),
        mime: "image/png".to_string(),
        filename: Some("file-screenshot.png".to_string()),
        preview_url: None,
        size_bytes: None,
        contents_base64: None,
    }];
    let event = HistoryEvent::transcript(7, &entry, HistoryEventTurnContext::default());
    let round_tripped = event
        .to_session_history_entry()
        .expect("transcript event should convert back");

    assert_eq!(
        round_tripped
            .attachments
            .first()
            .and_then(|attachment| attachment.preview_url.as_deref()),
        Some("data:image/png;base64,ZmlsZS1pbWFnZQ==")
    );

    let _ = std::fs::remove_file(image_path);
}

#[test]
fn operational_history_store_excludes_external_observed_prompts_from_chariox_owned_prompts() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-chariox-prompts-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let chariox_prompt =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "chariox");
    let external_origin_prompt =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "external origin")
            .with_prompt_origin(crate::session::PromptOrigin::External);
    let external_prompt = SessionHistoryEntry::external_provider_observed(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external",
        "codex",
        "thread-1",
        Some("turn-1".to_string()),
        Some(2_000),
    );
    for (sequence, entry) in [
        (1, chariox_prompt),
        (2, external_origin_prompt),
        (3, external_prompt),
    ] {
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &entry,
                HistoryEventTurnContext {
                    turn_id: Some(format!("turn-{sequence}")),
                    prompt_id: Some(format!("prompt-{sequence}")),
                    ..HistoryEventTurnContext::default()
                },
            ))
            .expect("prompt event should append");
    }

    assert_eq!(
        store
            .load_chariox_owned_prompts("session-1", "agent-1")
            .expect("chariox-owned prompts should load"),
        vec![crate::history::CharioxOwnedPrompt {
            text: "chariox".to_string(),
            attachment_paths: Vec::new()
        }]
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_store_indexes_external_import_history() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-external-index-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let chariox_prompt =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "chariox");
    let external_origin_prompt =
        SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "external origin")
            .with_prompt_origin(crate::session::PromptOrigin::External);
    let external_prompt = SessionHistoryEntry::external_provider_observed_with_merge_key(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::UserPrompt,
        "external prompt",
        "codex",
        "thread-1",
        Some("external:codex:thread-1:turn-1:prompt".to_string()),
        Some("turn-1".to_string()),
        Some(2_000),
    );
    let external_output = SessionHistoryEntry::external_provider_observed_with_merge_key(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::ProviderOutput,
        "external output",
        "codex",
        "thread-1",
        Some("external:codex:thread-1:turn-1:output".to_string()),
        Some("turn-1".to_string()),
        Some(2_100),
    );
    let mut external_status = SessionHistoryEntry::external_provider_observed_with_merge_key(
        "session-1",
        None,
        "agent-1",
        SessionHistoryEntryKind::ProviderStatus,
        "external settled",
        "codex",
        "thread-1",
        Some("external:codex:thread-1:turn-1:status".to_string()),
        Some("turn-1".to_string()),
        Some(2_200),
    );
    external_status.external_observation =
        Some(crate::history::SessionHistoryExternalObservation::active_prompt_settled());
    let external_state_signal = SessionHistoryEntry::external_provider_observed_state_signal(
        "session-1",
        None,
        "agent-1",
        "codex",
        "thread-1",
        crate::history::EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON,
        "external:codex:thread-1:turn-1:status",
        "active_prompt_settled".to_string(),
        Some(2_300),
    );
    let state_signal_merge_key = external_state_signal
        .merge_key
        .clone()
        .expect("state signal should have merge key");
    assert_eq!(
        HistoryEvent::transcript(4, &external_status, HistoryEventTurnContext::default())
            .session_history_external_observation(),
        Some(crate::history::SessionHistoryExternalObservation::active_prompt_settled())
    );

    for (sequence, entry) in [
        (1, chariox_prompt),
        (2, external_origin_prompt),
        (3, external_prompt),
        (4, external_output),
        (5, external_status),
        (6, external_state_signal),
    ] {
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &entry,
                HistoryEventTurnContext {
                    turn_id: entry
                        .external_provider_observed_turn_id()
                        .map(str::to_string),
                    prompt_id: Some(format!("prompt-{sequence}")),
                    ..HistoryEventTurnContext::default()
                },
            ))
            .expect("history event should append");
    }

    let index = store
        .load_external_import_history_index("session-1", "agent-1", "external:codex:thread-1")
        .expect("external import index should load");
    assert_eq!(index.chariox_owned_prompts, vec!["chariox".to_string()]);
    assert_eq!(
        index
            .external_entries_by_merge_key
            .get("external:codex:thread-1:turn-1:prompt")
            .map(|entry| (entry.kind, entry.text.as_str())),
        Some((SessionHistoryEntryKind::UserPrompt, "external prompt"))
    );
    let external_prompt_entry = index
        .external_entries_by_merge_key
        .get("external:codex:thread-1:turn-1:prompt")
        .expect("external prompt should be indexed");
    assert_eq!(
        external_prompt_entry.external_provider.as_deref(),
        Some("codex")
    );
    assert_eq!(
        external_prompt_entry
            .external_provider_session_id
            .as_deref(),
        Some("thread-1")
    );
    assert_eq!(
        external_prompt_entry.external_provider_turn_id.as_deref(),
        Some("turn-1")
    );
    assert_eq!(external_prompt_entry.observed_at_ms, Some(2_000));
    assert_eq!(
        index
            .external_entries_by_merge_key
            .get("external:codex:thread-1:turn-1:output")
            .map(|entry| (entry.kind, entry.text.as_str())),
        Some((SessionHistoryEntryKind::ProviderOutput, "external output"))
    );
    assert_eq!(
        index
            .external_entries_by_merge_key
            .get("external:codex:thread-1:turn-1:status")
            .and_then(|entry| entry.external_observation.as_ref())
            .map(|observation| observation.settles_active_prompt),
        Some(true)
    );
    assert!(
        !index
            .external_entries_by_merge_key
            .contains_key(&state_signal_merge_key),
        "internal external-observer state signals must not pollute the provider transcript index"
    );
    let visible_entries = store
        .load_session_history_entries("session-1", Some("agent-1"))
        .expect("session history entries should load");
    assert!(
        visible_entries
            .iter()
            .all(|entry| entry.merge_key.as_ref() != Some(&state_signal_merge_key)),
        "internal external-observer state signals must not render as transcript entries"
    );
    assert!(
        store
            .load_session_events("session-1", Some("agent-1"))
            .expect("raw operational events should load")
            .iter()
            .filter_map(|event| event.to_session_history_entry())
            .any(|entry| entry.merge_key.as_ref() == Some(&state_signal_merge_key)),
        "raw operational events must retain state signals for lifecycle projection"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_lists_agents_by_first_event_sequence() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-agent-order-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    for (sequence, agent_id, prompt) in [
        (20, "agent-1", "created last"),
        (10, "agent-10", "created first"),
        (15, "agent-2", "created second"),
    ] {
        let entry = SessionHistoryEntry::user_prompt("session-1", "attachment-1", agent_id, prompt);
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &entry,
                HistoryEventTurnContext {
                    turn_id: Some(format!("{agent_id}-turn")),
                    prompt_id: Some(format!("{agent_id}-prompt")),
                    ..HistoryEventTurnContext::default()
                },
            ))
            .expect("agent history event should append");
    }

    assert_eq!(
        store
            .list_session_history_agent_ids("session-1")
            .expect("history agent ids should load"),
        vec![
            "agent-10".to_string(),
            "agent-2".to_string(),
            "agent-1".to_string()
        ]
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_external_import_index_uses_latest_duplicate_merge_key() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-external-index-duplicate-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    let merge_key = "external:codex:thread-1:assistant-1";
    for (sequence, text, settles_active_prompt) in [
        (20, "old assistant snapshot", false),
        (30, "new assistant snapshot", true),
    ] {
        let mut entry = SessionHistoryEntry::external_provider_observed_with_merge_key(
            "session-1",
            None,
            "agent-1",
            SessionHistoryEntryKind::ProviderOutput,
            text,
            "codex",
            "thread-1",
            Some(merge_key.to_string()),
            Some("assistant-1".to_string()),
            Some(sequence * 100),
        );
        entry.external_observation = settles_active_prompt
            .then(crate::history::SessionHistoryExternalObservation::active_prompt_settled);
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &entry,
                HistoryEventTurnContext {
                    turn_id: Some("assistant-1".to_string()),
                    prompt_id: Some("external:codex:thread-1:user-1".to_string()),
                    ..HistoryEventTurnContext::default()
                },
            ))
            .expect("duplicate external event should append");
    }

    let index = store
        .load_external_import_history_index("session-1", "agent-1", "external:codex:thread-1")
        .expect("external import index should load");

    let latest = index
        .external_entries_by_merge_key
        .get(merge_key)
        .expect("duplicate merge key should be indexed");
    assert_eq!(latest.text, "new assistant snapshot");
    assert_eq!(latest.external_provider.as_deref(), Some("codex"));
    assert_eq!(
        latest.external_provider_session_id.as_deref(),
        Some("thread-1")
    );
    assert_eq!(
        latest.external_provider_turn_id.as_deref(),
        Some("assistant-1")
    );
    assert_eq!(latest.observed_at_ms, Some(3_000));
    assert_eq!(
        latest
            .external_observation
            .as_ref()
            .map(|observation| observation.settles_active_prompt),
        Some(true)
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_store_appends_and_loads_events_idempotently() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let entry = SessionHistoryEntry::user_prompt("session-1", "attachment-1", "agent-1", "hi");
    let event = HistoryEvent::transcript(
        1,
        &entry,
        HistoryEventTurnContext {
            provider: Some("opencode".to_string()),
            model: Some("gpt-5.2".to_string()),
            ..HistoryEventTurnContext::default()
        },
    );

    store
        .append(&event)
        .expect("event should append to operational history");
    store
        .append(&event)
        .expect("duplicate event should be ignored");

    let all_events = store
        .load_session_events("session-1", None)
        .expect("session events should load");
    assert_eq!(all_events.len(), 1);
    assert_eq!(all_events[0].event_id, event.event_id);
    assert_eq!(all_events[0].kind, HistoryEventKind::UserPrompt);
    assert_eq!(all_events[0].provider.as_deref(), Some("opencode"));

    let agent_events = store
        .load_session_events("session-1", Some("agent-1"))
        .expect("agent events should load");
    assert_eq!(agent_events.len(), 1);

    let queried = store
        .query_events(HistoryEventQuery {
            session_id: Some("session-1".to_string()),
            provider: Some("opencode".to_string()),
            text: Some("hi".to_string()),
            limit: Some(10),
            ..HistoryEventQuery::default()
        })
        .expect("query should load matching events");
    assert_eq!(queried.len(), 1);
    assert_eq!(queried[0].event_id, event.event_id);

    store
        .enqueue_archive_events(std::slice::from_ref(&event))
        .expect("event should enqueue for archive");
    store
        .enqueue_archive_events(std::slice::from_ref(&event))
        .expect("duplicate outbox event should refresh pending payload");
    let pending = store
        .load_pending_archive_events(10)
        .expect("pending outbox events should load");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].event.event_id, event.event_id);
    assert_eq!(pending[0].attempts, 0);

    let mut replacement_event = event.clone();
    replacement_event.timestamp_ms += 1;
    replacement_event.event_id = event.event_id.clone();
    replacement_event.content = Some("final observed content".to_string());
    store
        .mark_archive_events_failed(std::slice::from_ref(&event.event_id), "adapter down")
        .expect("outbox failure should record before replacement");
    store
        .enqueue_archive_events(std::slice::from_ref(&replacement_event))
        .expect("replacement event should refresh pending outbox payload");
    let pending_after_replacement = store
        .load_pending_archive_events(10)
        .expect("pending replacement outbox event should load");
    assert_eq!(pending_after_replacement.len(), 1);
    assert_eq!(pending_after_replacement[0].event.event_id, event.event_id);
    assert_eq!(
        pending_after_replacement[0].event.content.as_deref(),
        Some("final observed content")
    );
    assert_eq!(pending_after_replacement[0].attempts, 0);
    assert_eq!(pending_after_replacement[0].last_error, None);

    drop(store);
    let store = OperationalHistoryStore::open(path.clone())
        .expect("operational history store should reopen");
    let pending_after_reopen = store
        .load_pending_archive_events(10)
        .expect("pending outbox should survive reopen");
    assert_eq!(pending_after_reopen.len(), 1);
    store
        .mark_archive_events_failed(std::slice::from_ref(&event.event_id), "adapter down")
        .expect("outbox failure should record");
    let pending_after_failure = store
        .load_pending_archive_events(10)
        .expect("failed outbox item should remain pending");
    assert_eq!(pending_after_failure[0].attempts, 1);
    assert_eq!(
        pending_after_failure[0].last_error.as_deref(),
        Some("adapter down")
    );
    store
        .mark_archive_events_accepted(std::slice::from_ref(&event.event_id))
        .expect("outbox acceptance should record");
    assert!(
        store
            .load_pending_archive_events(10)
            .expect("pending outbox should load")
            .is_empty(),
        "accepted outbox item should stop being pending"
    );
    let deleted = store
        .prune_events_before(i64::MAX as u64, false)
        .expect("archived events should prune");
    assert_eq!(deleted, 1);
    assert!(!store
        .has_session_events("session-1")
        .expect("session event presence should load"));
    assert!(
        store
            .legacy_fallback_disabled("session-1")
            .expect("legacy fallback marker should load"),
        "pruned sessions should not fall back to legacy JSONL"
    );

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_amortizes_wal_checks_for_small_appends() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-amortized-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let entry = SessionHistoryEntry::provider_output(
        "session-amortized",
        "provider-run-amortized",
        Some("agent-amortized"),
        TerminalOutputKind::ProviderOutput,
        Some("chunk-1".to_string()),
        "small output",
    );
    let event = HistoryEvent::transcript(1, &entry, HistoryEventTurnContext::default());
    store.append(&event).expect("event should append");
    assert!(
        store.appended_bytes_since_wal_check.load(Ordering::Acquire) > 0,
        "small appends should defer the WAL check until the byte threshold is reached"
    );

    store
        .checkpoint_large_wal()
        .expect("explicit WAL check should succeed");
    assert_eq!(
        store.appended_bytes_since_wal_check.load(Ordering::Acquire),
        0
    );

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_writer_groups_concurrent_acknowledged_appends() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-grouped-writes-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");
    let writers = 32;
    let barrier = Arc::new(Barrier::new(writers));
    let mut threads = Vec::new();
    for index in 0..writers {
        let store = store.clone();
        let barrier = Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            store
                .append_operational_event(
                    HistoryEventKind::Notice,
                    Some(HistoryEventRole::System),
                    Some(format!("event-{index}")),
                    Default::default(),
                    HistoryEventTurnContext::default(),
                )
                .expect("concurrent history event should append");
        }));
    }
    for thread in threads {
        thread.join().expect("history append thread should join");
    }

    let health = store.writer_health_snapshot();
    assert_eq!(health.committed_records, writers as u64);
    assert!(health.committed_batches < writers as u64, "{health:?}");
    assert!(health.max_batch_records > 1, "{health:?}");
    assert_eq!(
        store
            .query_events(HistoryEventQuery::default())
            .expect("written history should query")
            .len(),
        writers
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn operational_history_capture_can_be_disabled_and_reenabled_live() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-capture-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let _ = std::fs::remove_file(&path);
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history store should open");

    store.set_capture_enabled(false);
    store
        .append_operational_event(
            HistoryEventKind::Notice,
            Some(HistoryEventRole::System),
            Some("not recorded".to_string()),
            Default::default(),
            HistoryEventTurnContext::default(),
        )
        .expect("disabled capture should be a successful no-op");
    assert!(store
        .query_events(HistoryEventQuery::default())
        .expect("history should query")
        .is_empty());

    store.set_capture_enabled(true);
    store
        .append_operational_event(
            HistoryEventKind::Notice,
            Some(HistoryEventRole::System),
            Some("recorded".to_string()),
            Default::default(),
            HistoryEventTurnContext::default(),
        )
        .expect("reenabled capture should append");
    assert_eq!(
        store
            .query_events(HistoryEventQuery::default())
            .expect("history should query")
            .len(),
        1
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn answered_provider_sessions_outlive_retention_and_backfill_once() {
    let path = std::env::temp_dir().join(format!(
        "chariox-operational-history-answered-sessions-{}-{}.db",
        std::process::id(),
        super::unix_epoch_ms()
    ));
    let answer = |sequence: u64, provider_session_id: &str| {
        let mut event = HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                "session-1",
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                None,
                "answer",
            ),
            HistoryEventTurnContext {
                provider_session_id: Some(provider_session_id.to_string()),
                ..HistoryEventTurnContext::default()
            },
        );
        event.timestamp_ms = 1_000;
        event
    };
    let answered = |store: &OperationalHistoryStore, provider_session_id: &str| {
        store
            .provider_session_answered_agent("session-1", "agent-1", provider_session_id)
            .expect("answered sessions should load")
    };

    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should open");
    store
        .append(&answer(1, "thread-1"))
        .expect("answer should append");
    store
        .prune_events_before(2_000, true)
        .expect("retention should prune the answer");
    assert!(answered(&store, "thread-1"));
    assert!(!answered(&store, "thread-2"));
    store
        .append(&answer(2, "thread-2"))
        .expect("answer should append");
    drop(store);

    // A history written before the table existed is backfilled when opened.
    rusqlite::Connection::open(&path)
        .and_then(|connection| {
            connection.execute("DROP TABLE history_answered_provider_sessions", [])
        })
        .expect("the answered-session table should drop");
    let store =
        OperationalHistoryStore::open(path.clone()).expect("operational history should reopen");
    assert!(answered(&store, "thread-2"));

    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn delivered_pdf_attachment_history_keeps_its_size() {
    use base64::Engine;
    let attachment = PromptAttachment::new(
        "chariox-terminal://prompt-attachment/report.pdf",
        "application/pdf",
        Some("report.pdf".into()),
    )
    .with_contents_base64(base64::engine::general_purpose::STANDARD.encode(vec![42; 42_310]));
    let entry = SessionHistoryEntry::user_prompt_with_attachments(
        "session",
        "client",
        "agent",
        "Read this",
        &[attachment],
    );
    let event = HistoryEvent::transcript(1, &entry, HistoryEventTurnContext::default());
    let restored = event.to_session_history_entry().unwrap();
    let value = serde_json::to_value(restored).unwrap();
    assert_eq!(
        value.pointer("/attachments/0/size_bytes"),
        Some(&serde_json::json!(42_310))
    );
    assert!(
        value.pointer("/attachments/0/contents_base64").is_none(),
        "history should not retain the PDF body"
    );
}

#[test]
fn test_clock_pins_history_timestamps_and_restores_on_drop() {
    const START_MS: u64 = 1_700_000_000_000;
    const OUTPUT_MS: u64 = 1_700_000_004_000;
    const NESTED_MS: u64 = 1_700_000_007_000;

    let clock = crate::session::test_clock::pin(START_MS);
    let prompt = SessionHistoryEntry::user_prompt("session", "client", "agent", "hello");
    assert_eq!(prompt.timestamp_ms, START_MS);

    clock.set(OUTPUT_MS);
    let output = SessionHistoryEntry::provider_output(
        "session",
        "run-1",
        Some("agent"),
        TerminalOutputKind::ProviderOutput,
        None,
        "world",
    );
    assert_eq!(output.timestamp_ms, OUTPUT_MS);

    {
        let _nested = crate::session::test_clock::pin(NESTED_MS);
        assert_eq!(super::unix_epoch_ms(), NESTED_MS);
    }
    assert_eq!(super::unix_epoch_ms(), OUTPUT_MS);

    drop(clock);
    assert!(super::unix_epoch_ms() > NESTED_MS);
}

#[test]
fn append_prompt_settlement_for_workflow_follow_up_also_settles_source_prompt() {
    let dir = crate::test_support::TestTempDir::new("workflow-follow-up-settlement");
    let store = OperationalHistoryStore::open(dir.join("history.db")).expect("history should open");
    let follow_up_id = format!(
        "{}prompt-42",
        crate::session::WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX
    );

    let write = store
        .append_prompt_settlement(
            false,
            "session-1",
            "agent-1",
            &follow_up_id,
            Some("run-1"),
            12_345,
            "completed",
            None,
        )
        .expect("follow-up settlement should append");
    assert_eq!(write, super::PromptSettlementWrite::Written);

    let follow_up = store
        .prompt_ending("session-1", "agent-1", &follow_up_id)
        .expect("follow-up ending should load")
        .expect("follow-up prompt must be settled");
    let source = store
        .prompt_ending("session-1", "agent-1", "prompt-42")
        .expect("source ending should load")
        .expect("source workflow prompt must also be settled");
    assert_eq!(follow_up.ended_at_ms, 12_345);
    assert_eq!(source.ended_at_ms, 12_345);
    assert_eq!(source.status, follow_up.status);
    assert_eq!(source.outcome, follow_up.outcome);
    let source_event = store
        .load_prompt_settlement_event("session-1", "agent-1", "prompt-42")
        .expect("source settlement event should load")
        .expect("source settlement event must exist");
    let follow_up_event = store
        .load_prompt_settlement_event("session-1", "agent-1", &follow_up_id)
        .expect("follow-up settlement event should load")
        .expect("follow-up settlement event must exist");
    assert!(
        source_event.sequence < follow_up_event.sequence,
        "follow-up settlement must keep the higher sequence ({} < {})",
        source_event.sequence,
        follow_up_event.sequence
    );

    // Bare prefix with no source prompt id must not synthesize an empty prompt id settlement.
    store
        .append_prompt_settlement(
            false,
            "session-1",
            "agent-1",
            crate::session::WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX,
            Some("run-1"),
            12_346,
            "completed",
            None,
        )
        .expect("bare prefix settlement should append");
    assert!(
        store
            .load_prompt_settlement_event("session-1", "agent-1", "")
            .expect("empty prompt settlement query should succeed")
            .is_none(),
        "empty source prompt id must not be recorded"
    );
}

#[test]
fn row2615_operational_history_keeps_event_one_after_growth_and_reopen() {
    let config = DaemonConfig::for_tests();
    let path = config.operational_history_path();
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    for sequence in 1..=24 {
        let entry = SessionHistoryEntry::user_prompt(
            "room",
            "attachment",
            "agent",
            format!("message {sequence} {}", "x".repeat(64 * 1024)),
        );
        store
            .append(&HistoryEvent::transcript(
                sequence,
                &entry,
                HistoryEventTurnContext::default(),
            ))
            .unwrap();
    }
    drop(store);
    let reopened = OperationalHistoryStore::open(path).unwrap();
    let events = reopened.load_session_events("room", None).unwrap();
    assert_eq!(events.first().map(|event| event.sequence), Some(1));
    assert_eq!(events.len(), 24);
}

#[test]
fn row2615_room_history_keeps_first_message_after_growth_and_reopen() {
    let config = DaemonConfig::for_tests();
    let mut sessions = SessionService::new(&config);
    let session = sessions
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .unwrap();
    let store = SessionHistoryStore::new(config.session_history_root()).unwrap();
    for sequence in 1..=24 {
        let entry = SessionHistoryEntry::user_prompt(
            session.id(),
            "attachment",
            "agent",
            format!("message {sequence} {}", "x".repeat(64 * 1024)),
        );
        store.append(&session, &entry).unwrap();
    }
    drop(store);
    let reopened = SessionHistoryStore::new(config.session_history_root()).unwrap();
    let entries = reopened.load(&session).unwrap();
    assert!(entries.first().unwrap().text.starts_with("message 1 "));
    assert_eq!(entries.len(), 24);
}

#[test]
fn row3106_second_incremental_read_of_old_room_does_not_scan_other_rooms_tail() {
    let dir = crate::test_support::TestTempDir::new("row3106-old-room-tail");
    let store = OperationalHistoryStore::open(dir.join("operational.db")).unwrap();

    let make_event = |session_id: &str, agent_id: &str, seq: u64, text: &str| {
        let entry = SessionHistoryEntry::provider_output(
            session_id,
            "run-1",
            Some(agent_id),
            TerminalOutputKind::ProviderOutput,
            None,
            text,
        );
        HistoryEvent::transcript(
            seq,
            &entry,
            HistoryEventTurnContext {
                session_id: Some(session_id.to_string()),
                agent_id: Some(agent_id.to_string()),
                ..HistoryEventTurnContext::default()
            },
        )
    };

    store
        .append_many(&[
            make_event("room-old", "agent-old", 1, "old-1"),
            make_event("room-old", "agent-old", 2, "old-2"),
        ])
        .unwrap();
    let filler: Vec<_> = (0..3_000)
        .map(|i| make_event("room-other", "agent-other", 10 + i, "other room payload"))
        .collect();
    store.append_many(&filler).unwrap();

    let vm_ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
    for conn in store.read_connections.iter() {
        let ticks = Arc::clone(&vm_ticks);
        conn.lock()
            .unwrap()
            .progress_handler(
                10,
                Some(move || {
                    ticks.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
    }

    let first = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-old",
            "agent-old",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(first.len(), 2);

    vm_ticks.store(0, Ordering::Relaxed);
    let second = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-old",
            "agent-old",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    let second_ticks = vm_ticks.load(Ordering::Relaxed);
    assert_eq!(second.len(), 2);
    assert!(
        second_ticks < 200,
        "second incremental read of an old room must not full-scan other rooms' rows (vm_ticks={second_ticks})"
    );
}

#[test]
fn row3106_incremental_read_after_other_room_writes_many_rows_skips_other_rooms_and_sees_own_new_rows(
) {
    let dir = crate::test_support::TestTempDir::new("row3106-other-room-burst");
    let store = OperationalHistoryStore::open(dir.join("operational.db")).unwrap();

    let make_event = |session_id: &str, agent_id: &str, seq: u64, text: &str| {
        let entry = SessionHistoryEntry::provider_output(
            session_id,
            "run-1",
            Some(agent_id),
            TerminalOutputKind::ProviderOutput,
            None,
            text,
        );
        HistoryEvent::transcript(
            seq,
            &entry,
            HistoryEventTurnContext {
                session_id: Some(session_id.to_string()),
                agent_id: Some(agent_id.to_string()),
                ..HistoryEventTurnContext::default()
            },
        )
    };

    store
        .append_many(&[
            make_event("room-old", "agent-old", 10, "old-10"),
            make_event("room-old", "agent-old", 12, "old-12"),
        ])
        .unwrap();

    let first = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-old",
            "agent-old",
            10,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        first.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![10, 12]
    );

    // Another room writes thousands of rows, then room-old commits an out-of-order sequence.
    let burst: Vec<_> = (0..3_000)
        .map(|i| make_event("room-other", "agent-other", 100 + i, "burst payload"))
        .collect();
    store.append_many(&burst).unwrap();
    store
        .append(&make_event("room-old", "agent-old", 11, "old-11-late"))
        .unwrap();

    let vm_ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
    for conn in store.read_connections.iter() {
        let ticks = Arc::clone(&vm_ticks);
        conn.lock()
            .unwrap()
            .progress_handler(
                10,
                Some(move || {
                    ticks.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
    }

    let decoded_before = store.rows_decoded();
    let second = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-old",
            "agent-old",
            10,
            i64::MAX as u64,
        )
        .unwrap();
    let second_ticks = vm_ticks.load(Ordering::Relaxed);
    assert_eq!(
        second.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![10, 11, 12]
    );
    assert_eq!(
        store.rows_decoded() - decoded_before,
        1,
        "only the newly written row for room-old should be decoded"
    );
    assert!(
        second_ticks < 300,
        "incremental read after another room wrote 3000 rows must not scan other rooms (vm_ticks={second_ticks})"
    );

    // A third read with no writes should short-circuit without scanning.
    vm_ticks.store(0, Ordering::Relaxed);
    let decoded_before_third = store.rows_decoded();
    let third = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-old",
            "agent-old",
            10,
            i64::MAX as u64,
        )
        .unwrap();
    let third_ticks = vm_ticks.load(Ordering::Relaxed);
    assert_eq!(
        third.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![10, 11, 12]
    );
    assert_eq!(store.rows_decoded() - decoded_before_third, 0);
    assert!(
        third_ticks < 50,
        "read with no new table writes must short-circuit (vm_ticks={third_ticks})"
    );
}

#[test]
fn row3106_incremental_read_after_deleting_newest_room_sees_reused_rowids() {
    let dir = crate::test_support::TestTempDir::new("row3106-delete-newest-reuse");
    let store = OperationalHistoryStore::open(dir.join("operational.db")).unwrap();

    let make_event = |session_id: &str, agent_id: &str, seq: u64, text: &str| {
        let entry = SessionHistoryEntry::provider_output(
            session_id,
            "run-1",
            Some(agent_id),
            TerminalOutputKind::ProviderOutput,
            None,
            text,
        );
        HistoryEvent::transcript(
            seq,
            &entry,
            HistoryEventTurnContext {
                session_id: Some(session_id.to_string()),
                agent_id: Some(agent_id.to_string()),
                ..HistoryEventTurnContext::default()
            },
        )
    };

    store
        .append_many(&[
            make_event("room-a", "agent-a", 1, "a-1"),
            make_event("room-a", "agent-a", 2, "a-2"),
        ])
        .unwrap();
    let room_b: Vec<_> = (0..100)
        .map(|i| make_event("room-b", "agent-b", 3 + i, "b-row"))
        .collect();
    store.append_many(&room_b).unwrap();

    let first = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(first.len(), 2);

    // Delete the newest room via purge (invalidates RangeCache and lowers MAX(rowid)),
    // insert a reused-rowid row into room-a, AND insert >100 rows into room-e so
    // MAX(rowid) exceeds the pre-purge frontier again.
    store
        .purge_session_history("room-b", &["agent-b".to_string()])
        .unwrap();
    store
        .append(&make_event("room-a", "agent-a", 200, "a-reused-rowid"))
        .unwrap();
    let room_e: Vec<_> = (0..150)
        .map(|i| make_event("room-e", "agent-e", 210 + i, "e-row"))
        .collect();
    store.append_many(&room_e).unwrap();
    let after_purge = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        after_purge.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![1, 2, 200]
    );

    // Also prove safety if newest rows were deleted directly before invalidation so MAX(rowid)
    // dropped below the cached frontier and a new insert reused a lower rowid.
    let room_c: Vec<_> = (0..100)
        .map(|i| make_event("room-c", "agent-c", 400 + i, "c-row"))
        .collect();
    store.append_many(&room_c).unwrap();
    let before_direct_delete = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(before_direct_delete.len(), 3);

    store
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM history_events WHERE session_id = 'room-c'", [])
        .unwrap();
    store
        .append(&make_event(
            "room-a",
            "agent-a",
            600,
            "a-reused-after-direct-delete",
        ))
        .unwrap();
    let after_direct_delete = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        after_direct_delete
            .iter()
            .map(|e| e.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2, 200, 600]
    );
}

#[test]
fn row3106_concurrent_write_between_snapshot_frontier_and_range_read_is_never_skipped() {
    let dir = crate::test_support::TestTempDir::new("row3106-snapshot-writer-in-between");
    let store = OperationalHistoryStore::open(dir.join("operational.db")).unwrap();

    let make_event = |session_id: &str, agent_id: &str, seq: u64, text: &str| {
        let entry = SessionHistoryEntry::provider_output(
            session_id,
            "run-1",
            Some(agent_id),
            TerminalOutputKind::ProviderOutput,
            None,
            text,
        );
        HistoryEvent::transcript(
            seq,
            &entry,
            HistoryEventTurnContext {
                session_id: Some(session_id.to_string()),
                agent_id: Some(agent_id.to_string()),
                ..HistoryEventTurnContext::default()
            },
        )
    };

    store
        .append_many(&[
            make_event("room-a", "agent-a", 1, "a-1"),
            make_event("room-a", "agent-a", 2, "a-2"),
        ])
        .unwrap();

    // Commit a new row for room-a right after Read 1 pins its WAL snapshot and reads MAX(rowid),
    // before Read 1 executes its range SELECT.
    let writer_store = store.clone();
    let mid_event = make_event("room-a", "agent-a", 3, "a-3-written-mid-snapshot");
    super::operational_session::AFTER_INCREMENTAL_RANGE_SNAPSHOT.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            writer_store.append(&mid_event).unwrap();
        }));
    });

    let first = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        first.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![1, 2],
        "first read must stay on its pinned WAL snapshot"
    );

    // The next read must see the row written during Read 1's snapshot, never skip it.
    let second = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        second.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![1, 2, 3],
        "row committed during previous read's snapshot must be seen by the next read"
    );

    // Also test a write arriving during a short-circuit read (snapshot_max_rowid == table_frontier).
    let writer_store2 = store.clone();
    let mid_event2 = make_event("room-a", "agent-a", 4, "a-4-written-mid-short-circuit");
    super::operational_session::AFTER_INCREMENTAL_RANGE_SNAPSHOT.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            writer_store2.append(&mid_event2).unwrap();
        }));
    });
    let third = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        third.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let fourth = store
        .load_session_events_for_agent_sequence_range_incrementally(
            "room-a",
            "agent-a",
            1,
            i64::MAX as u64,
        )
        .unwrap();
    assert_eq!(
        fourth.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![1, 2, 3, 4],
        "row committed during short-circuit snapshot must be seen by the next read"
    );
}

#[test]
fn row2735_first_prompt_of_provider_tool_uses_merge_key_index() {
    let dir = crate::test_temp_dir::TestTempDir::new("row2735-index-plan");
    let path = dir.path().join("history.db");
    let store = OperationalHistoryStore::open(path).unwrap();
    let connection = store.lock_read_connection(Some("room")).unwrap();
    let mut statement = connection
        .prepare(
            "EXPLAIN QUERY PLAN
             SELECT prompt_id FROM history_events
             WHERE session_id = ?1 AND agent_id IS ?2 AND merge_key = ?3
               AND provider_run_id = ?4 AND kind = 'provider_tool'
             ORDER BY sequence ASC LIMIT 1",
        )
        .unwrap();
    let plan = statement
        .query_map(
            rusqlite::params!["room", Some("agent"), "toolu_bg", "run-1"],
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("idx_history_events_session_agent_merge_sequence"),
        "expected merge-key index lookup, got:\n{plan}"
    );
}

#[test]
fn row2735_capture_disabled_never_reserves_or_advances_sequence() {
    let dir = crate::test_temp_dir::TestTempDir::new("row2735-capture-disabled");
    let path = dir.path().join("history.db");
    let store = OperationalHistoryStore::open(path).unwrap();

    let first = store
        .append_transcript(
            &SessionHistoryEntry::user_prompt("room", "att", "agent", "first"),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    assert_eq!(first.sequence, 1);

    // Disabled capture must not burn a sequence number across any store entry point.
    store.set_capture_enabled(false);
    let skipped = store
        .append_transcript(
            &SessionHistoryEntry::user_prompt("room", "att", "agent", "skipped"),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    assert_eq!(skipped.sequence, 0);
    let batch_entry = SessionHistoryEntry::user_prompt("room", "att", "agent", "skipped-batch");
    let skipped_batch = store
        .append_transcripts(vec![(&batch_entry, HistoryEventTurnContext::default())])
        .unwrap();
    assert_eq!(skipped_batch.len(), 1);
    assert_eq!(skipped_batch[0].sequence, 0);
    let skipped_op = store
        .append_operational_event(
            HistoryEventKind::Notice,
            Some(HistoryEventRole::System),
            Some("skipped-notice".into()),
            std::collections::BTreeMap::new(),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    assert_eq!(skipped_op.sequence, 0);
    let skipped_git = crate::git_observer::append_observations(
        &store,
        vec![crate::transport::relay_peer::RemoteGitObservation {
            kind: HistoryEventKind::GitCommitDetected,
            content: Some("skipped-git".into()),
            metadata: std::collections::BTreeMap::new(),
            context: HistoryEventTurnContext::default(),
            candidate_agent_ids: Vec::new(),
            candidate_prompt_ids: Vec::new(),
            candidate_turn_ids: Vec::new(),
            attribution_confidence: None,
        }],
    )
    .unwrap();
    assert!(skipped_git.is_empty());
    store.set_capture_enabled(true);

    let second = store
        .append_transcript(
            &SessionHistoryEntry::user_prompt("room", "att", "agent", "second"),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    assert_eq!(
        second.sequence, 2,
        "disabled capture must not advance next_sequence"
    );
}

#[test]
fn row2735_two_writers_with_failing_batch_between_keep_strictly_rising_unique_sequences() {
    let dir = crate::test_temp_dir::TestTempDir::new("row2735-two-writers-failing-batch");
    let path = dir.path().join("history.db");
    let store = OperationalHistoryStore::open(path.clone()).unwrap();

    // Writer A commits sequence 1.
    let writer_a = store
        .append_transcript(
            &SessionHistoryEntry::user_prompt("room", "att", "agent-a", "writer-a"),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    assert_eq!(writer_a.sequence, 1);

    // A failing batch in between leaves an honest gap and NEVER rewinds or doubles a number.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER row2735_refuse_fail_marker BEFORE INSERT ON history_events \
         WHEN NEW.content LIKE 'FAIL_BATCH:%' \
         BEGIN SELECT RAISE(ABORT, 'simulated batch refusal'); END;",
    )
    .unwrap();

    let fail_1 = SessionHistoryEntry::user_prompt("room", "att", "agent-f", "FAIL_BATCH:1");
    let fail_2 = SessionHistoryEntry::user_prompt("room", "att", "agent-f", "FAIL_BATCH:2");
    assert!(store
        .append_transcripts(vec![
            (&fail_1, HistoryEventTurnContext::default()),
            (&fail_2, HistoryEventTurnContext::default()),
        ])
        .is_err());

    // Writer B commits after the failed batch: sequence must be strictly above the failed ones.
    let writer_b = store
        .append_transcript(
            &SessionHistoryEntry::user_prompt("room", "att", "agent-b", "writer-b"),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    assert!(
        writer_b.sequence > writer_a.sequence + 1,
        "failed batch sequences must never be given back: writer_a={}, writer_b={}",
        writer_a.sequence,
        writer_b.sequence
    );

    // Concurrent writers racing alongside failing batches must produce strictly rising,
    // unique sequences in SQLite with zero duplicates.
    let store_ok_1 = store.clone();
    let store_fail = store.clone();
    let store_ok_2 = store.clone();
    let t1 = std::thread::spawn(move || {
        let mut seqs = Vec::new();
        for idx in 0..16 {
            if let Ok(event) = store_ok_1.append_transcript(
                &SessionHistoryEntry::user_prompt(
                    "room",
                    "att",
                    "agent-1",
                    format!("ok-writer-1-{idx}"),
                ),
                HistoryEventTurnContext::default(),
            ) {
                seqs.push(event.sequence);
            }
        }
        seqs
    });
    let t_fail = std::thread::spawn(move || {
        for idx in 0..16 {
            let e1 = SessionHistoryEntry::user_prompt(
                "room",
                "att",
                "agent-fail",
                format!("FAIL_BATCH:c1-{idx}"),
            );
            let e2 = SessionHistoryEntry::user_prompt(
                "room",
                "att",
                "agent-fail",
                format!("FAIL_BATCH:c2-{idx}"),
            );
            let _ = store_fail.append_transcripts(vec![
                (&e1, HistoryEventTurnContext::default()),
                (&e2, HistoryEventTurnContext::default()),
            ]);
        }
    });
    let t2 = std::thread::spawn(move || {
        let mut seqs = Vec::new();
        for idx in 0..16 {
            if let Ok(event) = store_ok_2.append_transcript(
                &SessionHistoryEntry::user_prompt(
                    "room",
                    "att",
                    "agent-2",
                    format!("ok-writer-2-{idx}"),
                ),
                HistoryEventTurnContext::default(),
            ) {
                seqs.push(event.sequence);
            }
        }
        seqs
    });

    let seqs_1 = t1.join().unwrap();
    t_fail.join().unwrap();
    let seqs_2 = t2.join().unwrap();
    // Each writer's own committed sequences are strictly rising.
    for window in seqs_1.windows(2) {
        assert!(
            window[0] < window[1],
            "writer 1 not strictly rising: {seqs_1:?}"
        );
    }
    for window in seqs_2.windows(2) {
        assert!(
            window[0] < window[1],
            "writer 2 not strictly rising: {seqs_2:?}"
        );
    }

    // Stored rows in SQLite must have strictly rising, never-duplicated sequence numbers.
    let stored_sequences: Vec<u64> = store
        .query_events(HistoryEventQuery::default())
        .unwrap()
        .into_iter()
        .map(|event| event.sequence)
        .collect();
    assert!(
        stored_sequences.len() >= 2,
        "expected committed events, got {stored_sequences:?}"
    );
    for window in stored_sequences.windows(2) {
        assert!(
            window[0] < window[1],
            "history_events sequences must be strictly rising and never equal: {stored_sequences:?}"
        );
    }
}

#[test]
#[ignore = "writes a 3 GiB invented history database; run with -- --ignored --nocapture"]
fn row2735_large_3gb_history_in_place_rewrite_has_no_sequence_gap() {
    let dir = crate::test_temp_dir::TestTempDir::new("row2735-3gb-history");
    let path = dir.path().join("history.db");
    // Initialize schema and write the background tool launch row at sequence 1.
    {
        let store = OperationalHistoryStore::open(path.clone()).unwrap();
        let launch = SessionHistoryEntry::provider_output(
            "room-3gb",
            "run-3gb",
            Some("agent-3gb"),
            crate::terminal::TerminalOutputKind::ProviderTool,
            Some("toolu_bg_3gb".into()),
            serde_json::json!({
                "id": "toolu_bg_3gb",
                "background": true,
                "status": "running",
                "finished_at_ms": null
            })
            .to_string(),
        );
        let launched = store
            .append_transcript(
                &launch,
                HistoryEventTurnContext {
                    session_id: Some("room-3gb".into()),
                    agent_id: Some("agent-3gb".into()),
                    turn_id: Some("prompt-1".into()),
                    prompt_id: Some("prompt-1".into()),
                    provider_run_id: Some("run-3gb".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(launched.sequence, 1);
    }

    // Populate >3.0 GiB of invented history rows inside the same session so any missing index
    // would scan the full 3 GiB table.
    let target_bytes: u64 = 3 * 1024 * 1024 * 1024;
    let payload_pad = "p".repeat(1024 * 1024);
    let bulk_rows: u64 = 3_200;
    {
        let mut db = rusqlite::Connection::open(&path).unwrap();
        db.pragma_update(None, "synchronous", "OFF").unwrap();
        let tx = db.transaction().unwrap();
        {
            let mut stmt = tx.prepare(super::OPERATIONAL_HISTORY_INSERT_SQL).unwrap();
            let event_json = format!(r#"{{"pad":"{payload_pad}"}}"#);
            for seq in 2..=(bulk_rows + 1) {
                let event_id = format!("evt-3gb-{seq}");
                stmt.execute(rusqlite::params![
                    event_id,
                    seq as i64,
                    1_793_700_000_000_i64 + seq as i64,
                    "provider_output",
                    "room-3gb",
                    "agent-3gb",
                    Option::<&str>::None,
                    Option::<&str>::None,
                    "prompt-2",
                    "prompt-2",
                    "run-3gb",
                    Option::<&str>::None,
                    Option::<&str>::None,
                    Option::<&str>::None,
                    Option::<&str>::None,
                    Option::<&str>::None,
                    Option::<&str>::None,
                    "invented bulk row",
                    Option::<&str>::None,
                    "",
                    Option::<&str>::None,
                    event_json,
                ])
                .unwrap();
            }
        }
        tx.commit().unwrap();
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }

    let db_size_bytes = std::fs::metadata(&path).unwrap().len();
    eprintln!(
        "row2735_3gb_db_size_bytes={db_size_bytes} ({:.3} GiB), rows={}",
        db_size_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        bulk_rows + 1
    );
    assert!(
        db_size_bytes >= target_bytes,
        "invented history db must be at least 3 GiB, got {db_size_bytes} bytes"
    );

    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    let max_before = bulk_rows + 1;

    // Rewrite the Turn 1 background command in place under Turn 2 on the >3 GiB DB.
    let finish = SessionHistoryEntry::provider_output(
        "room-3gb",
        "run-3gb",
        Some("agent-3gb"),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some("toolu_bg_3gb".into()),
        serde_json::json!({
            "id": "toolu_bg_3gb",
            "background": true,
            "status": "completed",
            "finished_at_ms": 1_793_700_009_999_u64
        })
        .to_string(),
    );
    let t0 = std::time::Instant::now();
    let kept = store
        .keep_background_tool_row_in_its_turn(
            &finish,
            &HistoryEventTurnContext {
                session_id: Some("room-3gb".into()),
                agent_id: Some("agent-3gb".into()),
                turn_id: Some("prompt-2".into()),
                prompt_id: Some("prompt-2".into()),
                provider_run_id: Some("run-3gb".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .expect("background finish must rewrite the Turn 1 row in place");
    let rewrite_ms = t0.elapsed().as_millis();
    assert_eq!(kept.sequence, 1);
    assert_eq!(kept.prompt_id.as_deref(), Some("prompt-1"));

    // Next real append must get `max_before + 1` with zero gap.
    let t1 = std::time::Instant::now();
    let appended = store
        .append_transcript(
            &SessionHistoryEntry::user_prompt("room-3gb", "att", "agent-3gb", "next after rewrite"),
            HistoryEventTurnContext {
                session_id: Some("room-3gb".into()),
                agent_id: Some("agent-3gb".into()),
                turn_id: Some("prompt-2".into()),
                prompt_id: Some("prompt-2".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let append_ms = t1.elapsed().as_millis();
    assert_eq!(appended.sequence, max_before + 1);

    let (count, min_seq, max_seq): (i64, i64, i64) = {
        let conn = store.lock_read_connection(Some("room-3gb")).unwrap();
        conn.query_row(
            "SELECT COUNT(*), MIN(sequence), MAX(sequence) FROM history_events",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    };
    eprintln!(
        "row2735_3gb_result: db_bytes={db_size_bytes} rewrite_ms={rewrite_ms} append_ms={append_ms} count={count} min={min_seq} max={max_seq}"
    );
    assert_eq!(min_seq, 1);
    assert_eq!(max_seq as u64, max_before + 1);
    assert_eq!(count as u64, max_before + 1);
}

#[test]
fn row2615_older_page_seeks_to_the_cursor_without_visiting_newer_turns() {
    let config = DaemonConfig::for_tests();
    let store = OperationalHistoryStore::open(config.operational_history_path()).unwrap();
    let prompt = SessionHistoryEntry::user_prompt("room", "attachment", "agent", "question");
    let reply = SessionHistoryEntry::provider_output(
        "room",
        "run",
        Some("agent"),
        TerminalOutputKind::ProviderOutput,
        None,
        "answer",
    );
    let batch = (0..2100)
        .flat_map(|_| {
            [
                (&prompt, HistoryEventTurnContext::default()),
                (&reply, HistoryEventTurnContext::default()),
            ]
        })
        .collect();
    store.append_transcripts(batch).unwrap();

    // Count SQLite work on every reader, since consecutive requests rotate through the pool.
    let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for reader in store.read_connections.iter() {
        let steps = Arc::clone(&steps);
        reader
            .lock()
            .unwrap()
            .progress_handler(
                1,
                Some(move || {
                    steps.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
    }
    let page = |depth: u64| {
        let before = 2 * (2100 - depth) + 1;
        steps.store(0, Ordering::Relaxed);
        let rows = store
            .load_latest_user_prompt_events("room", "agent", Some(before), 4)
            .unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows.first().unwrap().sequence, before - 8);
        assert_eq!(rows.last().unwrap().sequence, before - 2);
        steps.load(Ordering::Relaxed)
    };
    let shallow = page(40);
    let deep = page(2000);
    assert!(shallow > 0);
    assert_eq!(
        deep, shallow,
        "cursor lookup work must be independent of depth"
    );
}
