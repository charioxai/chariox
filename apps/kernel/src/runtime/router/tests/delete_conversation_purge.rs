// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2594 (tracker 1540): deleting a conversation or an assistant purges every row, index
//! entry, artifact, legacy transcript, and write-ahead frame holding its words in the same
//! operation, without touching other conversations, money/rental records, or follower end
//! notices, and without deleting anything at kernel startup. Old leftovers or interrupted
//! deletes are cleaned by deleting again with the ID (requiring a durable `session.deleted` mark).
use super::*;
use crate::artifacts::{OperationalArtifactStore, StoreArtifactRequest};
use crate::history::{AgentHandoffBrief, HistoryEventTurnContext, SessionHistoryEntry};
use crate::local::{ArchiveProjectRequest, AssistantsResult, DeleteSessionRequest};
use crate::session::{PromptQueueItem, PromptStatus};
use crate::terminal::TerminalOutputKind;

fn count_raw_bytes(path: &std::path::Path, needle: &[u8]) -> usize {
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    if needle.is_empty() || bytes.len() < needle.len() {
        return 0;
    }
    bytes
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

fn count_db_and_wal_bytes(db_path: &std::path::Path, word: &str) -> (usize, usize) {
    let needle = word.as_bytes();
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = std::path::PathBuf::from(wal_os);
    (
        count_raw_bytes(db_path, needle),
        count_raw_bytes(&wal_path, needle),
    )
}

fn test_config_in(home: &crate::test_support::TestTempDir) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.join("config.toml");
    config.user_config.state.path = Some(home.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(home.join("operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(home.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(home.join("operational-artifacts.db").display().to_string());
    config
}

async fn reboot_after_owner_release(config: DaemonConfig) -> DaemonApp {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match DaemonApp::bootstrap(config.clone()) {
            Ok(app) => return app,
            Err(DaemonError::LocalTransport {
                operation: "durable_state.acquire_owner",
                message,
            }) if message == "durable state is already owned by another kernel"
                && tokio::time::Instant::now() < deadline =>
            {
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            Err(error) => panic!("daemon should reboot after owner release: {error}"),
        }
    }
}

async fn dispatch_as_owner(
    router: &CommandRouter,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let mut command = KernelCommand::from_local_request(
        format!("row2594-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "row2594")
        .await;
    router.dispatch(command, request).await
}

fn populate_conversation_words(
    router: &CommandRouter,
    session_id: &str,
    agent_id: &str,
    owner_user_id: &str,
    word: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let history = router.runtime_state.owned.operational_history_store.clone();
    let durable = router.runtime_state.owned.durable_state_store.clone();
    let config = router.runtime_state.owned.config_projection.snapshot();

    let effective_owner = if owner_user_id.is_empty() {
        "local"
    } else {
        owner_user_id
    };
    let mut prompt_ctx = HistoryEventTurnContext {
        public_history_owner_user_id: Some(effective_owner.to_string()),
        session_id: Some(session_id.to_string()),
        agent_id: Some(agent_id.to_string()),
        prompt_id: Some(format!("prompt-{word}")),
        turn_id: Some(format!("prompt-{word}")),
        ..HistoryEventTurnContext::default()
    };
    let prompt_entry = SessionHistoryEntry::user_prompt(
        session_id,
        "att-1",
        agent_id,
        format!("Please explain {word} in detail."),
    );
    let prompt_event = history
        .append_transcript(&prompt_entry, prompt_ctx.clone())
        .expect("prompt event should append");

    prompt_ctx.provider_run_id = Some(format!("run-{word}"));
    let output_entry = SessionHistoryEntry::provider_output(
        session_id,
        &format!("run-{word}"),
        Some(agent_id),
        TerminalOutputKind::ProviderOutput,
        Some(format!("answer-{word}")),
        format!("Answer discussing {word} thoroughly."),
    );
    let output_event = history
        .append_transcript(&output_entry, prompt_ctx)
        .expect("output event should append");

    history
        .enqueue_archive_events(&[prompt_event, output_event])
        .expect("archive outbox should enqueue");
    history
        .save_agent_handoff_brief(
            session_id,
            agent_id,
            &AgentHandoffBrief {
                brief: format!("Handoff summary mentioning {word}"),
                covered_through_sequence: 10,
            },
        )
        .expect("handoff brief should save");
    {
        let _guard = history.lock_public_history().unwrap();
        history.flush_public_history_appends_locked().unwrap();
        // A freshly created database starts with public_history_build.complete=0 until the
        // first rebuild/search step advances the FTS5 index; advance it now so the invented
        // word is genuinely indexed in public_history_fts before delete runs.
        history
            .advance_public_history_rebuild_locked(1_000)
            .unwrap();
    }
    // Verify the invented word is indexed in public_history_fts before any delete runs
    {
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        let indexed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
                [word],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            indexed >= 1,
            "test setup must index invented word `{word}` into public_history_fts before delete"
        );
    }

    // Persist queued prompt state in state.db durable_state_events
    let mut session = router
        .runtime_state
        .owned
        .session_store
        .get_session(session_id)
        .expect("session should exist");
    let queued = PromptQueueItem::new(
        format!("queued-{word}"),
        "att-1",
        agent_id,
        format!("Queued follow-up about {word}"),
        PromptStatus::Queued,
    );
    session.mirror_agent_prompt_state(agent_id, None, std::collections::VecDeque::from([queued]));
    crate::durable_prompt_state::append_durable_prompt_state_event(
        &durable,
        &router.runtime_state.owned.prompt_state_owner,
        &session,
        agent_id,
    )
    .expect("durable prompt state should persist");

    // Also populate agent_tasks, agent_inbox, and person_inbox_notices directly in state.db
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                format!("task-{word}"),
                session_id,
                agent_id,
                format!("prompt-{word}"),
                format!("{{\"original_turn\":\"Task prompt {word}\"}}"),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (room_id, agent_id, source_id, occurrence_id, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                session_id,
                agent_id,
                "peer-1",
                format!("occ-{word}"),
                format!("{{\"message\":\"Inbox note about {word}\"}}"),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO person_inbox_notices
             (card_id, owner_user_id, session_id, agent_id, title, body, link, priority, created_at_ms, read, folded, dismissed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 'normal', 1000, 0, 0, 0)",
            rusqlite::params![
                format!("notice-{word}"),
                owner_user_id,
                session_id,
                agent_id,
                format!("Notice about {word}"),
                format!("Notice body {word}"),
            ],
        )
        .unwrap();
    }

    // Store an artifact + blob containing the invented word
    let artifact_src_dir = crate::test_support::TestTempDir::new("row2594-artifact-src");
    let artifact_src = artifact_src_dir.join(format!("{word}.txt"));
    std::fs::write(&artifact_src, format!("Artifact payload for {word}")).unwrap();
    let artifact_store = OperationalArtifactStore::open(
        config.operational_artifact_root(),
        config.operational_artifact_index_path(),
    )
    .expect("artifact store should open");
    let artifact = artifact_store
        .store_existing_file(StoreArtifactRequest {
            source_path: artifact_src,
            display_name: format!("notes-{word}.txt"),
            source_kind: "prompt_attachment".to_string(),
            media_type: Some("text/plain".to_string()),
            enqueue_archive: true,
            session_id: Some(session_id.to_string()),
            attachment_id: Some("att-1".to_string()),
            workspace_id: Some(session.workspace_id().to_string()),
            worktree_path: Some(session.worktree_id().to_string()),
            metadata: std::collections::BTreeMap::new(),
        })
        .expect("artifact should store");

    // Write a legacy session transcript file containing the invented word
    let legacy_dir = config.session_history_root();
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_file = legacy_dir.join(format!("{session_id}-{}.jsonl", session.created_at_ms()));
    std::fs::write(&legacy_file, format!("{{\"text\":\"Legacy {word}\"}}\n")).unwrap();

    (artifact.operational_path, legacy_file)
}

#[tokio::test]
async fn delete_session_purges_all_words_from_databases_and_wal_while_keeping_second_conversation()
{
    let home = crate::test_support::TestTempDir::new("row2594-delete-session");
    let config = test_config_in(&home);

    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-a", "worktree-a"))
        .expect("session A should create");
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-b", "worktree-b"))
        .expect("session B should create");
    let owner_user_id = session_a.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let deleted_word = "zephyrinequokka74921";
    let kept_word = "cobaltalbatross88314";
    let (blob_a, legacy_a) = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a.id(),
        &owner_user_id,
        deleted_word,
    );
    let (blob_b, legacy_b) = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        kept_word,
    );

    // Delete conversation A through the real DeleteSession command
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete session A should succeed");

    // Operational DB: 0 rows for session A in every table, session B stays complete
    let op_db = config.operational_history_path();
    let conn = rusqlite::Connection::open(&op_db).expect("open operational.db");
    let count_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1 OR agent_id = ?2",
            rusqlite::params![session_a.id(), agent_a.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        count_a, 0,
        "history_events must have 0 rows for deleted session A"
    );

    let public_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM public_history WHERE session_id = ?1 OR agent_id = ?2",
            rusqlite::params![session_a.id(), agent_a.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        public_a, 0,
        "public_history must have 0 rows for deleted session A"
    );

    let fts_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
            [deleted_word],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        fts_a, 0,
        "public_history_fts must have 0 hits for deleted word"
    );

    let outbox_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_archive_outbox WHERE instr(event_json, ?1) > 0",
            [deleted_word],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        outbox_a, 0,
        "history_archive_outbox must have 0 rows for deleted session A"
    );

    let brief_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_agent_handoff_briefs WHERE session_id = ?1",
            [session_a.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        brief_a, 0,
        "handoff briefs must have 0 rows for deleted session A"
    );

    // Second conversation B stays complete
    let count_b: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [session_b.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        count_b >= 2,
        "second conversation B must keep its history_events"
    );
    let fts_b: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
            [kept_word],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        fts_b >= 1,
        "second conversation B must keep its search index entries"
    );
    drop(conn);

    // Raw byte scan on operational.db, state.db, operational-artifacts.db AND their -wal files
    assert_eq!(
        count_db_and_wal_bytes(&op_db, deleted_word),
        (0, 0),
        "invented word must have 0 hits in operational.db and operational.db-wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), deleted_word),
        (0, 0),
        "invented word must have 0 hits in state.db and state.db-wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_artifact_index_path(), deleted_word),
        (0, 0),
        "invented word must have 0 hits in operational-artifacts.db and -wal"
    );
    assert!(
        !blob_a.exists(),
        "unreferenced artifact blob of deleted session A must be removed"
    );
    assert!(
        !legacy_a.exists(),
        "legacy session transcript file of deleted session A must be removed"
    );
    assert!(
        blob_b.exists(),
        "artifact blob of second conversation B must stay"
    );
    assert!(
        legacy_b.exists(),
        "legacy transcript of second conversation B must stay"
    );
}

#[tokio::test]
async fn delete_assistant_purges_all_words_from_databases_wal_and_folder() {
    let home = crate::test_support::TestTempDir::new("row2594-delete-assistant");
    let config = test_config_in(&home);
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let create_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": {
            "action": "create",
            "name": "Temp Assistant",
            "provider": "managed-dev-stub",
            "model": "default"
        }
    }))
    .unwrap();
    let assistant = match dispatch_as_owner(&router, create_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: AssistantsResult::Created { assistant },
        } => assistant,
        other => panic!("unexpected create assistant response: {other:?}"),
    };
    let room = router
        .runtime_state
        .assistant_room(&assistant.assistant_id)
        .expect("assistant room should exist");
    let agent_id = room.agents()[0].id().to_string();
    let owner_user_id = room.owner_user_id().to_string();
    let assistant_dir = home.join("assistants").join(&assistant.assistant_id);
    assert!(
        assistant_dir.exists(),
        "assistant folder should exist before delete"
    );

    let invented = "ambernarwhal51209";
    let (blob, legacy) =
        populate_conversation_words(&router, room.id(), &agent_id, &owner_user_id, invented);

    let delete_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": { "action": "delete", "assistant_id": assistant.assistant_id }
    }))
    .unwrap();
    match dispatch_as_owner(&router, delete_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: AssistantsResult::Deleted { .. },
        } => {}
        other => panic!("unexpected delete assistant response: {other:?}"),
    }

    assert!(!assistant_dir.exists(), "assistant folder must be removed");
    assert!(!blob.exists(), "assistant artifact blob must be removed");
    assert!(
        !legacy.exists(),
        "assistant legacy transcript must be removed"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), invented),
        (0, 0),
        "deleted assistant words must have 0 hits in operational.db and -wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), invented),
        (0, 0),
        "deleted assistant words must have 0 hits in state.db and -wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_artifact_index_path(), invented),
        (0, 0),
        "deleted assistant words must have 0 hits in operational-artifacts.db and -wal"
    );
}

#[tokio::test]
async fn shared_running_and_archived_conversations_are_not_touched() {
    let home = crate::test_support::TestTempDir::new("row2594-protect-other-rooms");
    let config = test_config_in(&home);

    let (shared_id, running_id, archived_id, victim_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (shared, shared_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-shared", "wt-shared"))
            .unwrap();
        let (running, running_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-running", "wt-running"))
            .unwrap();
        let (archived, archived_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-archived", "wt-archived"))
            .unwrap();
        let (victim, victim_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-victim", "wt-victim"))
            .unwrap();
        let owner_user_id = shared.owner_user_id().to_string();

        // Mark `shared` as shared with a Private collaborator
        let mut shared_room = app.session_state_store().get_session(shared.id()).unwrap();
        shared_room.add_member(
            "private-guest",
            None,
            crate::session::CollaborationLevel::Private,
        );
        app.sessions_mut().restore_session(shared_room);

        // Mark `running` with an active running prompt
        let mut running_room = app.session_state_store().get_session(running.id()).unwrap();
        let active = PromptQueueItem::new(
            "active-running-prompt",
            "att-run",
            running_agent.id(),
            "Still running emeraldfalcon63108",
            PromptStatus::Running,
        );
        running_room.mirror_agent_prompt_state(
            running_agent.id(),
            Some(active),
            std::collections::VecDeque::new(),
        );
        app.sessions_mut().restore_session(running_room);

        let archived_project_id = archived.project_id().to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

        populate_conversation_words(
            &router,
            shared.id(),
            shared_agent.id(),
            &owner_user_id,
            "saffronlynx41002",
        );
        populate_conversation_words(
            &router,
            running.id(),
            running_agent.id(),
            &owner_user_id,
            "emeraldfalcon63108",
        );
        populate_conversation_words(
            &router,
            archived.id(),
            archived_agent.id(),
            &owner_user_id,
            "ochreheron77219",
        );
        populate_conversation_words(
            &router,
            victim.id(),
            victim_agent.id(),
            &owner_user_id,
            "crimsonbadger99104",
        );

        // Archive `archived` project (moves Room to retired_sessions, NOT deleted)
        dispatch_as_owner(
            &router,
            LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
                project_id: archived_project_id,
            }),
        )
        .await
        .expect("archive project should succeed");

        // Unauthorized private collaborator tries to delete `shared` -> must fail & leave words intact
        let denied_req = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: shared.id().to_string(),
            workspace_id: None,
        });
        let mut denied_cmd =
            KernelCommand::from_local_request("denied-delete", None, None, &denied_req);
        denied_cmd.caller.user_id = Some("private-guest".into());
        let err = router.dispatch(denied_cmd, denied_req).await;
        assert!(
            matches!(err, Err(DaemonError::SessionAccessDenied { .. })),
            "private collaborator must be denied deleting shared conversation: {err:?}"
        );

        // Delete `victim` conversation
        dispatch_as_owner(
            &router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: victim.id().to_string(),
                workspace_id: None,
            }),
        )
        .await
        .expect("delete victim should succeed");

        (
            shared.id().to_string(),
            running.id().to_string(),
            archived.id().to_string(),
            victim.id().to_string(),
        )
    };

    // Reboot the kernel so startup orphan cleanup runs too
    let _rebooted = reboot_after_owner_release(config.clone()).await;

    let op_db = config.operational_history_path();
    let conn = rusqlite::Connection::open(&op_db).unwrap();
    for (label, sid, word) in [
        ("shared", &shared_id, "saffronlynx41002"),
        ("running", &running_id, "emeraldfalcon63108"),
        ("archived", &archived_id, "ochreheron77219"),
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
                [sid.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            count >= 2,
            "{label} conversation must keep all history_events after delete+restart"
        );
        let fts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
                [word],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            fts >= 1,
            "{label} conversation must keep search hits after delete+restart"
        );
    }
    let victim_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [victim_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        victim_count, 0,
        "deleted victim conversation must have 0 history rows"
    );
    drop(conn);
    assert_eq!(
        count_db_and_wal_bytes(&op_db, "crimsonbadger99104"),
        (0, 0),
        "deleted victim words must stay absent after restart"
    );
}

#[tokio::test]
async fn delete_fails_clearly_and_names_what_remains_when_storage_purge_fails() {
    let home = crate::test_support::TestTempDir::new("row2594-delete-failure");
    let config = test_config_in(&home);
    let session_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-fail", "wt-fail"))
            .unwrap();
        let owner_user_id = session.owner_user_id().to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
        populate_conversation_words(
            &router,
            session.id(),
            agent.id(),
            &owner_user_id,
            "blockedpurge61904",
        );

        // Inject a real SQLite failure on history_events deletion
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_row2594_delete BEFORE DELETE ON history_events
             BEGIN SELECT RAISE(ABORT, 'injected disk failure'); END;",
        )
        .unwrap();
        drop(conn);

        let err = dispatch_as_owner(
            &router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: session.id().to_string(),
                workspace_id: None,
            }),
        )
        .await
        .expect_err("delete must fail clearly when history purge cannot finish");
        let msg = err.to_string();
        assert!(
            msg.contains("operational history")
                && msg.contains("injected disk failure")
                && msg.contains("delete it again"),
            "error must clearly state what remains, why, and say delete it again: {msg}"
        );
        session.id().to_string()
    };

    // Once the fault clears, kernel startup changes 0 rows; deleting AGAIN by ID finishes purge.
    {
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        conn.execute_batch("DROP TRIGGER fail_row2594_delete;")
            .unwrap();
    }
    let op_before = sqlite_table_row_counts(&config.operational_history_path());
    let rebooted = reboot_after_owner_release(config.clone()).await;
    assert_eq!(
        sqlite_table_row_counts(&config.operational_history_path()),
        op_before,
        "startup must change 0 rows in operational.db"
    );
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted)), 2);
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_id.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting again by id after fault clears must finish cleanup");

    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    let remaining: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [session_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        remaining, 0,
        "deleting again by id must finish cleaning leftovers after earlier delete failure"
    );
    drop(conn);
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), "blockedpurge61904"),
        (0, 0),
        "words must be completely gone from operational.db and -wal after re-delete"
    );
}

fn sqlite_table_row_counts(db_path: &std::path::Path) -> std::collections::BTreeMap<String, i64> {
    let conn = rusqlite::Connection::open(db_path).expect("open sqlite db for row count snapshot");
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table'
               AND name NOT LIKE 'sqlite_%'
               AND name NOT LIKE 'public_history_fts%'
             ORDER BY name",
        )
        .unwrap();
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let mut counts = std::collections::BTreeMap::new();
    for name in names {
        let count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM \"{name}\""), [], |r| {
                r.get(0)
            })
            .unwrap();
        counts.insert(name, count);
    }
    counts
}

#[tokio::test]
async fn audit_rented_machine_row_and_budget_survive_room_deletion() {
    use crate::durable_state::acquired_machines::{
        AcquiredMachine, AcquiredMachineWrite, AcquiredState, AcquisitionKey, Admitted, Registered,
    };

    let home = crate::test_support::TestTempDir::new("row2594-audit-rental");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (room_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-rent-a", "wt-rent-a"))
        .unwrap();
    let (room_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-rent-b", "wt-rent-b"))
        .unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
    let durable = router.runtime_state.owned.durable_state_store.clone();
    let now_ms = crate::session::unix_epoch_ms();
    let day_ms = now_ms - (now_ms % 86_400_000);

    let machine_a = AcquiredMachine {
        agent_id: agent_a.id().to_string(),
        request_id: "req-rent-1".into(),
        job_ref: Some("job-rent-1".into()),
        room_id: room_a.id().to_string(),
        class_id: "gpu-small".into(),
        rate_micros: 10_000,
        currency: "USD".into(),
        started_ms: now_ms,
        state: AcquiredState::Pending,
    };
    assert_eq!(
        durable
            .admit_attempt(machine_a, 1, Some(15_000), day_ms)
            .unwrap(),
        Admitted::Registered(Registered::Counted)
    );
    assert!(durable
        .write_acquired_machine(AcquiredMachineWrite::Accept {
            key: AcquisitionKey::Request {
                agent_id: agent_a.id().to_string(),
                request_id: "req-rent-1".into(),
            },
            allocation_ref: "alloc-live-1".into(),
        })
        .unwrap());

    // Delete room_a -> running rental row MUST stay and still count toward maximum & daily cap.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room A should succeed");

    let still_running = durable
        .acquired_machine("alloc-live-1")
        .unwrap()
        .expect("running rented machine row must NOT be deleted when its Room is deleted");
    assert_eq!(
        still_running.state,
        AcquiredState::Running {
            allocation_ref: "alloc-live-1".into(),
        }
    );

    let probe_max = AcquiredMachine {
        agent_id: agent_b.id().to_string(),
        request_id: "req-rent-2".into(),
        job_ref: Some("job-rent-2".into()),
        room_id: room_b.id().to_string(),
        class_id: "gpu-small".into(),
        rate_micros: 1_000,
        currency: "USD".into(),
        started_ms: now_ms + 1_000,
        state: AcquiredState::Pending,
    };
    assert_eq!(
        durable
            .admit_attempt(probe_max.clone(), 1, None, day_ms)
            .unwrap(),
        Admitted::AtMaximum,
        "deleted room's running rental must still count toward max_live"
    );
    assert_eq!(
        durable
            .admit_attempt(
                AcquiredMachine {
                    request_id: "req-rent-3".into(),
                    job_ref: Some("job-rent-3".into()),
                    rate_micros: 10_000,
                    ..probe_max
                },
                5,
                Some(15_000),
                day_ms,
            )
            .unwrap(),
        Admitted::AtCap,
        "deleted room's running rental must still count toward the daily budget cap"
    );
}

#[tokio::test]
async fn audit_unreadable_checkpoint_room_keeps_all_history_over_two_restarts_and_start_changes_no_rows(
) {
    let home = crate::test_support::TestTempDir::new("row2594-audit-corrupt-ckpt");
    let config = test_config_in(&home);

    let (session_id, word, blob, legacy) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-ckpt", "wt-ckpt"))
            .unwrap();
        let owner_user_id = session.owner_user_id().to_string();
        app.save_durable_state_snapshot().unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
        let word = "corruptckptkeep71234";
        let (blob, legacy) =
            populate_conversation_words(&router, session.id(), agent.id(), &owner_user_id, word);
        let sid = session.id().to_string();
        drop(router);

        // Corrupt the Room's checkpoint entry and drop its replayable session.* events + snapshots
        // so restore fails to load it (with NO session.deleted mark).
        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        state_conn
            .execute(
                "UPDATE durable_state_owner_checkpoint_entities
                 SET payload_json = '{unreadable-json'
                 WHERE entity_kind = 'sessions' AND entity_id = ?1",
                [sid.as_str()],
            )
            .unwrap();
        state_conn
            .execute(
                "DELETE FROM durable_state_events WHERE subject_id = ?1",
                [sid.as_str()],
            )
            .unwrap();
        let _ = state_conn.execute("DELETE FROM durable_state_snapshots", []);
        (sid, word, blob, legacy)
    };

    let op_before = sqlite_table_row_counts(&config.operational_history_path());
    let art_before = sqlite_table_row_counts(&config.operational_artifact_index_path());

    // Restart 1 and Restart 2: startup must change 0 rows and preserve the unloaded Room's history.
    for restart_idx in 1..=2 {
        let rebooted = reboot_after_owner_release(config.clone()).await;
        assert!(
            rebooted
                .session_state_store()
                .get_session(&session_id)
                .is_err(),
            "corrupted-checkpoint Room must genuinely fail to load on restart {restart_idx}"
        );
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted)), 2);
        // Deleting an unloaded Room that has NO session.deleted mark must be refused & touch nothing.
        let refused = dispatch_as_owner(
            &router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: session_id.clone(),
                workspace_id: None,
            }),
        )
        .await;
        assert!(
            matches!(refused, Err(DaemonError::SessionNotFound { .. })),
            "unloaded room without session.deleted mark must be refused on restart {restart_idx}: {refused:?}"
        );
        drop(router);

        let op_after = sqlite_table_row_counts(&config.operational_history_path());
        let art_after = sqlite_table_row_counts(&config.operational_artifact_index_path());
        assert_eq!(
            op_after, op_before,
            "restart {restart_idx} must change 0 rows in operational.db"
        );
        assert_eq!(
            art_after, art_before,
            "restart {restart_idx} must change 0 rows in operational-artifacts.db"
        );
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        let events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
                [session_id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            events >= 2,
            "unreadable-checkpoint room must keep all history_events over restart {restart_idx}"
        );
        let fts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
                [word],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            fts >= 1,
            "unreadable-checkpoint room must keep FTS hits over restart {restart_idx}"
        );
        assert!(
            blob.exists(),
            "artifact blob must survive restart {restart_idx}"
        );
        assert!(
            legacy.exists(),
            "legacy transcript must survive restart {restart_idx}"
        );
    }
}

#[tokio::test]
async fn audit_delete_again_by_id_purges_old_leftovers_and_keeps_other_room_and_start_changes_no_rows(
) {
    let home = crate::test_support::TestTempDir::new("row2594-audit-delete-again");
    let config = test_config_in(&home);

    let (orphan_id, kept_id, orphan_blob, orphan_legacy, kept_blob, kept_legacy) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (orphan, orphan_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-old-del", "wt-old-del"))
            .unwrap();
        let (kept, kept_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-other-keep", "wt-other-keep"))
            .unwrap();
        let owner_user_id = orphan.owner_user_id().to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

        let (orphan_blob, orphan_legacy) = populate_conversation_words(
            &router,
            orphan.id(),
            orphan_agent.id(),
            &owner_user_id,
            "redeleteleftover88421",
        );
        let (kept_blob, kept_legacy) = populate_conversation_words(
            &router,
            kept.id(),
            kept_agent.id(),
            &owner_user_id,
            "redeleteotherkeep88422",
        );
        let oid = orphan.id().to_string();
        let kid = kept.id().to_string();
        let old_payload = serde_json::json!({
            "session": orphan,
            "reason": "legacy_delete_before_2594"
        })
        .to_string();
        drop(router);

        // Simulate older kernel deleting `orphan` only via session.deleted without purging words.
        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        state_conn
            .execute(
                "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
                 VALUES (?1, 'session.deleted', ?2, 999999, ?3)",
                rusqlite::params!["evt-old-del-again", oid.as_str(), old_payload],
            )
            .unwrap();
        (oid, kid, orphan_blob, orphan_legacy, kept_blob, kept_legacy)
    };

    let op_before_start = sqlite_table_row_counts(&config.operational_history_path());
    let art_before_start = sqlite_table_row_counts(&config.operational_artifact_index_path());

    // Reboot: start MUST change 0 rows (no startup sweep).
    let rebooted = reboot_after_owner_release(config.clone()).await;
    assert_eq!(
        sqlite_table_row_counts(&config.operational_history_path()),
        op_before_start,
        "startup must not delete any rows from operational.db"
    );
    assert_eq!(
        sqlite_table_row_counts(&config.operational_artifact_index_path()),
        art_before_start,
        "startup must not delete any rows from operational-artifacts.db"
    );

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted)), 2);
    let kept_history_before: i64 = rusqlite::Connection::open(config.operational_history_path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [kept_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();

    // Delete AGAIN by ID -> must remove every leftover row/word of orphan_id and touch 0 rows of kept_id.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: orphan_id.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting an already-marked deleted conversation again by id must succeed");

    // Second re-delete when nothing is left must also succeed cleanly.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: orphan_id.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting again when nothing is left must succeed cleanly");

    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    let orphan_after: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [orphan_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphan_after, 0, "all leftovers of orphan_id must be gone");
    let kept_history_after: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [kept_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        kept_history_after, kept_history_before,
        "deleting orphan_id again must not touch one row of another room"
    );
    drop(conn);

    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), "redeleteleftover88421"),
        (0, 0),
        "re-deleted leftover must have 0 raw hits in operational.db and -wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(
            &config.operational_artifact_index_path(),
            "redeleteleftover88421"
        ),
        (0, 0),
        "re-deleted leftover must have 0 raw hits in operational-artifacts.db and -wal"
    );
    assert!(!orphan_blob.exists(), "orphan blob must be removed");
    assert!(
        !orphan_legacy.exists(),
        "orphan legacy jsonl must be removed"
    );
    assert!(kept_blob.exists(), "kept room blob must stay");
    assert!(kept_legacy.exists(), "kept room legacy jsonl must stay");
}

#[tokio::test]
async fn audit_worker_kernel_with_leased_agent_keeps_history_turn_and_pending_home_state_across_restart(
) {
    let home = crate::test_support::TestTempDir::new("row2594-audit-worker-lease");
    let config = test_config_in(&home);

    let home_room_id = "remote-home-room-99";
    let leased_agent_id = "leased-worker-agent-99";
    let projection_id = format!("{home_room_id}:{leased_agent_id}:run-lease-99");

    {
        let app = DaemonApp::bootstrap(config.clone()).expect("worker kernel should boot");
        let history = app.operational_history_store().clone();
        // Ensure leased projection tables exist via normal API or schema, then populate worker state
        // for a leased agent whose home Room is NOT a local RuntimeSession on this worker kernel.
        let entry = SessionHistoryEntry::provider_output(
            home_room_id,
            "run-lease-99",
            Some(leased_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("msg-lease-99".into()),
            "Leased worker partial answer leasedworkerword99111",
        );
        let ctx = HistoryEventTurnContext {
            session_id: Some(home_room_id.into()),
            agent_id: Some(leased_agent_id.into()),
            provider_run_id: Some("run-lease-99".into()),
            prompt_id: Some("prompt-lease-99".into()),
            ..HistoryEventTurnContext::default()
        };
        history.append_transcript(&entry, ctx).unwrap();
        let _ = history.pending_leased_accounting_agents();
        drop(app);

        let op_conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        op_conn
            .execute(
                "INSERT INTO leased_projection_cursors (projection_id, cursor_json) VALUES (?1, '{\"seq\":1}')",
                [projection_id.as_str()],
            )
            .unwrap();
        op_conn
            .execute(
                "INSERT INTO leased_projection_pending_keys (key, projection_id) VALUES ('k-99', ?1)",
                [projection_id.as_str()],
            )
            .unwrap();
        op_conn
            .execute(
                "INSERT INTO remote_lease_context_pending
                 (session_id, agent_id, worker_kernel_id, execution_lease_id, leased_agent_id, replay_prompt_id)
                 VALUES (?1, ?2, 'worker-k', 'lease-99', ?2, 'prompt-lease-99')",
                rusqlite::params![home_room_id, leased_agent_id],
            )
            .unwrap();
        op_conn
            .execute(
                "INSERT INTO pending_leased_accounting
                 (session_id, agent_id, home_prompt_id, worker_kernel_id, worker_machine_id, execution_lease_id, leased_agent_id, provider_run_id, retry_json)
                 VALUES (?1, ?2, 'prompt-lease-99', 'worker-k', 'worker-m', 'lease-99', ?2, 'run-lease-99', '{\"tokens\":42}')",
                rusqlite::params![home_room_id, leased_agent_id],
            )
            .unwrap();

        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        state_conn
            .execute(
                "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
                 VALUES ('task-lease-99', ?1, ?2, 'prompt-lease-99', '{\"status\":\"running\"}')",
                rusqlite::params![home_room_id, leased_agent_id],
            )
            .unwrap();
    }

    let op_before = sqlite_table_row_counts(&config.operational_history_path());
    let _rebooted = reboot_after_owner_release(config.clone()).await;
    let op_after = sqlite_table_row_counts(&config.operational_history_path());
    assert_eq!(
        op_after, op_before,
        "worker kernel restart must keep every leased-agent history, projection, context, and accounting row intact"
    );

    let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    let task_count: i64 = state_conn
        .query_row(
            "SELECT COUNT(*) FROM agent_tasks WHERE task_id = 'task-lease-99'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        task_count, 1,
        "worker kernel restart must keep the leased agent's open turn task intact"
    );
}

#[tokio::test]
async fn audit_interrupted_artifact_blob_removal_finishes_on_redelete() {
    use std::os::unix::fs::PermissionsExt;

    let home = crate::test_support::TestTempDir::new("row2594-audit-pending-blob");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-blob-fail", "wt-blob-fail"))
        .unwrap();
    let owner_user_id = session.owner_user_id().to_string();
    let sid = session.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let (blob_path, _legacy) = populate_conversation_words(
        &router,
        &sid,
        agent.id(),
        &owner_user_id,
        "pendingblobword73901",
    );
    assert!(blob_path.exists());

    // Make the blob's parent directory read-only (as non-root? wait: root bypasses chmod on Linux,
    // so verify via replacing blob with a non-empty directory at the same path so unlink fails even as root!).
    let blob_backup = std::fs::read(&blob_path).unwrap();
    std::fs::remove_file(&blob_path).unwrap();
    std::fs::create_dir(&blob_path).unwrap();
    std::fs::write(blob_path.join("blocker"), b"prevent-unlink").unwrap();
    let _ = std::fs::set_permissions(&blob_path, std::fs::Permissions::from_mode(0o755));

    let err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("delete must fail clearly when blob removal fails");
    let msg = err.to_string();
    assert!(
        msg.contains("delete it again"),
        "half-finished delete error must instruct caller to delete it again: {msg}"
    );
    assert!(
        msg.contains("artifact"),
        "half-finished delete error must name remaining artifacts: {msg}"
    );

    // Restore normal file at blob_path so retry unlink succeeds.
    std::fs::remove_dir_all(&blob_path).unwrap();
    std::fs::write(&blob_path, blob_backup).unwrap();
    assert!(blob_path.exists());

    // Re-delete by ID must read persisted pending_artifact_blob_removals and unlink the blob!
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("re-deleting by id after fault clears must succeed");

    assert!(
        !blob_path.exists(),
        "re-delete by id must remove the pending artifact blob that survived the first failed unlink"
    );
}

#[tokio::test]
async fn audit_delete_assistant_again_by_id_finishes_leftover_words_and_folder() {
    let home = crate::test_support::TestTempDir::new("row2594-audit-assistant-redelete");
    let config = test_config_in(&home);
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let create_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": {
            "action": "create",
            "name": "Retry Assistant",
            "provider": "managed-dev-stub",
            "model": "default"
        }
    }))
    .unwrap();
    let assistant = match dispatch_as_owner(&router, create_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: AssistantsResult::Created { assistant },
        } => assistant,
        other => panic!("unexpected create assistant response: {other:?}"),
    };
    let room = router
        .runtime_state
        .assistant_room(&assistant.assistant_id)
        .expect("assistant room should exist");
    let agent_id = room.agents()[0].id().to_string();
    let owner_user_id = room.owner_user_id().to_string();
    let assistant_dir = home.join("assistants").join(&assistant.assistant_id);
    let invented = "assistantretryword49123";
    let (_blob, _legacy) =
        populate_conversation_words(&router, room.id(), &agent_id, &owner_user_id, invented);

    // Block operational history delete on first try so assistant delete stops half-finished.
    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_assistant_del BEFORE DELETE ON history_events
         BEGIN SELECT RAISE(ABORT, 'injected assistant purge failure'); END;",
    )
    .unwrap();
    drop(conn);

    let delete_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": { "action": "delete", "assistant_id": assistant.assistant_id }
    }))
    .unwrap();
    let err = dispatch_as_owner(&router, delete_req.clone())
        .await
        .expect_err("first assistant delete must fail clearly when history purge fails");
    assert!(
        err.to_string().contains("delete it again"),
        "assistant delete error must say delete it again: {err}"
    );
    assert!(
        assistant_dir.exists(),
        "assistant folder stayed because first delete failed before folder removal"
    );

    // Clear fault and delete AGAIN by assistant_id -> removes remaining words AND folder!
    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    conn.execute_batch("DROP TRIGGER fail_assistant_del;")
        .unwrap();
    drop(conn);

    match dispatch_as_owner(&router, delete_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: AssistantsResult::Deleted { assistant_id },
        } => assert_eq!(assistant_id, assistant.assistant_id),
        other => panic!("unexpected retry delete assistant response: {other:?}"),
    }
    assert!(!assistant_dir.exists(), "assistant folder must be gone");
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), invented),
        (0, 0),
        "retried assistant delete must leave 0 raw hits in operational.db and -wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), invented),
        (0, 0),
        "retried assistant delete must leave 0 raw hits in state.db and -wal"
    );
}

#[tokio::test]
async fn audit_busy_wal_readers_report_unfinished_delete_and_finish_on_redelete_by_id() {
    let home = crate::test_support::TestTempDir::new("row2594-audit-busy-wal");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-busy-wal", "wt-busy-wal"))
        .unwrap();
    let owner_user_id = session.owner_user_id().to_string();
    let sid = session.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let word = "busystatewalword62819";
    let (_blob, _legacy) =
        populate_conversation_words(&router, &sid, agent.id(), &owner_user_id, word);

    // Hold open read transactions on BOTH state.db and operational.db so PRAGMA wal_checkpoint(TRUNCATE)
    // reports busy=1 on both databases during deletion.
    let state_reader = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    state_reader.execute_batch("BEGIN;").unwrap();
    let _: i64 = state_reader
        .query_row("SELECT COUNT(*) FROM durable_state_events", [], |r| {
            r.get(0)
        })
        .unwrap();
    let op_reader = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    op_reader.execute_batch("BEGIN;").unwrap();
    let _: i64 = op_reader
        .query_row("SELECT COUNT(*) FROM history_events", [], |r| r.get(0))
        .unwrap();

    let started = std::time::Instant::now();
    let err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("delete must fail clearly instead of only warning when WAL files are busy");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "busy WAL delete must fail promptly instead of stalling for tens of seconds: {:?}",
        started.elapsed()
    );
    let msg = err.to_string();
    assert!(
        msg.contains("state.db-wal")
            && msg.contains("operational.db-wal")
            && msg.contains("delete it again"),
        "busy WAL error must name both busy WAL files and instruct caller to delete it again: {msg}"
    );

    // Release both readers, then delete AGAIN by the exact conversation ID to finish emptying both WALs.
    state_reader.execute_batch("COMMIT;").unwrap();
    drop(state_reader);
    op_reader.execute_batch("COMMIT;").unwrap();
    drop(op_reader);

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("re-deleting by exact id after WAL readers finish must succeed");

    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), word),
        (0, 0),
        "state.db and state.db-wal must have 0 raw hits after re-delete empties the WAL"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word),
        (0, 0),
        "operational.db and operational.db-wal must have 0 raw hits after re-delete empties the WAL"
    );
}

#[tokio::test]
async fn audit_late_task_publication_after_delete_writes_no_words_back() {
    let home = crate::test_support::TestTempDir::new("row2594-audit-late-pub");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-late-pub", "wt-late-pub"))
        .unwrap();
    let owner_user_id = session.owner_user_id().to_string();
    let sid = session.id().to_string();
    let aid = agent.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let word = "latepublicationword51923";
    let (_blob, _legacy) = populate_conversation_words(&router, &sid, &aid, &owner_user_id, word);

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete session should succeed");

    // Simulate a background agent_lifecycle sweep that read the task before delete and commits
    // ClaimTaskPublication + SourceOutcome after PurgeDeletedSession already finished.
    let durable = router.runtime_state.owned.durable_state_store.clone();
    durable
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::ClaimTaskPublication {
                room: sid.clone(),
                task: format!("task-{word}"),
                delivery: serde_json::json!({"answer": format!("Late answer {word}")}),
                terminal: Some(Box::new(
                    crate::durable_state::agent_lifecycle::Operation::SourceOutcome {
                        room: sid.clone(),
                        source: format!("task-{word}"),
                        occurrence: format!("task-terminal-task-{word}"),
                        success: true,
                        public_answer: Some(serde_json::json!({"text": format!("Late {word}")})),
                        now: crate::session::unix_epoch_ms(),
                    },
                )),
            },
        )
        .expect("late ClaimTaskPublication after delete should be a clean no-op");

    let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_source_occurrences WHERE room_id = ?1",
            [sid.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        rows, 0,
        "late ClaimTaskPublication must not re-insert rows into agent_source_occurrences for a deleted room"
    );
    drop(conn);
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), word),
        (0, 0),
        "state.db and state.db-wal must keep 0 raw hits after late ClaimTaskPublication"
    );
}

fn copy_sqlite_files(src_db: &std::path::Path, dst_db: &std::path::Path) {
    if let Some(parent) = dst_db.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut src_os = src_db.as_os_str().to_os_string();
        src_os.push(suffix);
        let src = std::path::PathBuf::from(src_os);
        let mut dst_os = dst_db.as_os_str().to_os_string();
        dst_os.push(suffix);
        let dst = std::path::PathBuf::from(dst_os);
        if src.is_file() {
            std::fs::copy(&src, &dst).unwrap();
        } else {
            let _ = std::fs::remove_file(&dst);
        }
    }
}

fn copy_databases_for_backup(src_config: &DaemonConfig, dst_config: &DaemonConfig) {
    copy_sqlite_files(
        &src_config.durable_state_path(),
        &dst_config.durable_state_path(),
    );
    copy_sqlite_files(
        &src_config.operational_history_path(),
        &dst_config.operational_history_path(),
    );
    copy_sqlite_files(
        &src_config.operational_artifact_index_path(),
        &dst_config.operational_artifact_index_path(),
    );
}

fn append_extra_history_rows(
    history: &crate::history::OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    word: &str,
    count: usize,
) -> String {
    let ctx = HistoryEventTurnContext {
        public_history_owner_user_id: Some("local".to_string()),
        session_id: Some(session_id.to_string()),
        agent_id: Some(agent_id.to_string()),
        prompt_id: Some(format!("prompt-extra-{session_id}")),
        turn_id: Some(format!("turn-extra-{session_id}")),
        provider_run_id: Some(format!("run-extra-{session_id}")),
        ..HistoryEventTurnContext::default()
    };
    let run_id = format!("run-extra-{session_id}");
    let entries: Vec<_> = (0..count)
        .map(|idx| {
            SessionHistoryEntry::provider_output(
                session_id,
                &run_id,
                Some(agent_id),
                TerminalOutputKind::ProviderOutput,
                None,
                format!("chunk-{idx} mentioning {word}"),
            )
        })
        .collect();
    let refs: Vec<_> = entries.iter().map(|entry| (entry, ctx.clone())).collect();
    let events = history.append_transcripts(refs).unwrap();
    events
        .last()
        .map(|event| event.event_id.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn large_room_delete_hides_words_immediately_and_purges_in_background() {
    let home = crate::test_support::TestTempDir::new("row3105-large-bg-purge");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-large-a", "wt-large-a"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-large-b", "wt-large-b"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let deleted_word = "largebgpurgeword93841";
    let kept_word = "largebgkeepword93842";
    let (blob_a, legacy_a) = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a.id(),
        &owner_user_id,
        deleted_word,
    );
    let (blob_b, legacy_b) = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        kept_word,
    );

    let history = router.runtime_state.owned.operational_history_store.clone();
    let last_event_id_a =
        append_extra_history_rows(&history, session_a.id(), agent_a.id(), deleted_word, 120);
    history
        .save_agent_handoff_brief(
            session_a.id(),
            agent_a.id(),
            &crate::history::AgentHandoffBrief {
                brief: format!("handoff mentioning {deleted_word}"),
                covered_through_sequence: 100,
            },
        )
        .unwrap();

    // Pause the background worker BEFORE DeleteSession so we can deterministically inspect the
    // exact mid-purge state right after DeleteSession returns (piece 1 done, pieces 2..N still on disk).
    let bg_pause = router
        .runtime_state()
        .pause_background_session_purges_for_test()
        .await;

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("large Room delete should return Ok immediately");

    // Confirm rows are STILL physically on disk mid-purge (proving the visibility checks below
    // are genuinely tested during purge, not after completion).
    let remaining_mid_purge: i64 = rusqlite::Connection::open(config.operational_history_path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [session_a.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        remaining_mid_purge > 0,
        "expected remaining rows on disk while background purge is paused between pieces"
    );

    // Condition 2: Room A and its words are GONE immediately for search, reads, turns, agents,
    // and cross-room queries while chunks are still draining on disk.
    assert!(
        router
            .runtime_state
            .owned
            .session_store
            .get_session(session_a.id())
            .is_err(),
        "Room A must be gone from active memory immediately when DeleteSession returns"
    );
    {
        let _lock = history.lock_public_history().unwrap();
        let search_a = history
            .search_public_history_locked("local", session_a.id(), None, deleted_word, 20, None)
            .unwrap();
        assert!(
            search_a.hits.is_empty(),
            "public history search during purge must return 0 hits"
        );
        let read_a = history
            .read_public_history_locked("local", session_a.id(), &last_event_id_a)
            .unwrap();
        assert!(
            read_a.is_none(),
            "public history read during purge must return None"
        );
        let turn_a = history
            .public_history_turn_locked("local", session_a.id(), agent_a.id(), None, 0, 20)
            .unwrap();
        assert!(
            turn_a.events.is_empty(),
            "public history turn read during purge must return empty"
        );
        let search_b = history
            .search_public_history_locked("local", session_b.id(), None, kept_word, 20, None)
            .unwrap();
        assert!(
            !search_b.hits.is_empty(),
            "live Room B search must still find its words during Room A purge"
        );
    }
    assert!(
        history
            .load_session_events(session_a.id(), None)
            .unwrap()
            .is_empty(),
        "load_session_events during purge must return empty"
    );
    assert!(
        history
            .load_session_history_entries(session_a.id(), None)
            .unwrap()
            .is_empty(),
        "load_session_history_entries during purge must return empty"
    );
    assert!(
        history
            .query_events(crate::history::HistoryEventQuery {
                session_id: Some(session_a.id().to_string()),
                ..Default::default()
            })
            .unwrap()
            .is_empty(),
        "scoped query_events during purge must return empty"
    );
    assert!(
        history
            .query_events(crate::history::HistoryEventQuery {
                text: Some(deleted_word.to_string()),
                ..Default::default()
            })
            .unwrap()
            .is_empty(),
        "cross-room query_events during purge must not surface deleted Room words"
    );
    assert!(
        history
            .load_agent_handoff_brief(session_a.id(), agent_a.id())
            .unwrap()
            .is_none(),
        "handoff brief during purge must return None"
    );
    assert!(
        !history.has_session_events(session_a.id()).unwrap(),
        "has_session_events during purge must return false"
    );

    // Concurrent writes on Room B succeed while Room A's background purge drains in chunks.
    let concurrent_word = "concurrentappendword93843";
    let b_ctx = HistoryEventTurnContext {
        public_history_owner_user_id: Some("local".to_string()),
        session_id: Some(session_b.id().to_string()),
        agent_id: Some(agent_b.id().to_string()),
        prompt_id: Some("prompt-b-concurrent".to_string()),
        turn_id: Some("turn-b-concurrent".to_string()),
        provider_run_id: Some("run-b-concurrent".to_string()),
        ..HistoryEventTurnContext::default()
    };
    let b_entry = SessionHistoryEntry::provider_output(
        session_b.id(),
        "run-b-concurrent",
        Some(agent_b.id()),
        TerminalOutputKind::ProviderOutput,
        None,
        format!("concurrent reply {concurrent_word}"),
    );
    history.append_transcript(&b_entry, b_ctx).unwrap();

    // Release the background worker and wait for all chunks to complete.
    drop(bg_pause);
    router
        .runtime_state()
        .pending_session_purges_settled()
        .await;

    let pending = router
        .runtime_state
        .owned
        .durable_state_store
        .list_pending_deleted_session_purges()
        .unwrap();
    assert!(
        pending.is_empty(),
        "pending_deleted_session_purges must be empty once background purge settles: {pending:?}"
    );

    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    let count_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1 OR agent_id = ?2",
            rusqlite::params![session_a.id(), agent_a.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_a, 0, "Room A must have 0 history_events after purge");
    let fts_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
            [deleted_word],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts_a, 0, "Room A words must be gone from FTS");
    let count_b: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [session_b.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        count_b >= 3,
        "Room B must retain original and concurrent rows"
    );
    drop(conn);

    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), deleted_word),
        (0, 0),
        "deleted Room A words must be gone from operational.db and -wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), deleted_word),
        (0, 0),
        "deleted Room A words must be gone from state.db and -wal"
    );
    assert!(
        !blob_a.exists() && !legacy_a.exists(),
        "Room A files must be removed"
    );
    assert!(
        blob_b.exists() && legacy_b.exists(),
        "Room B files must remain"
    );
}

#[tokio::test]
async fn kill_and_restart_between_purge_pieces_finishes_exactly_once_and_keeps_other_rooms() {
    let home = crate::test_support::TestTempDir::new("row3105-restart-mid-purge");
    let config = test_config_in(&home);
    let deleted_word = "restartmidpurgeword77411";
    let kept_word = "restartmidkeepword77412";
    let corrupt_word = "restartmidcorruptword77413";

    let (sid_a, aid_a, sid_b, sid_c, blob_a, legacy_a, blob_b, legacy_b, blob_c, legacy_c) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-mid-a", "wt-mid-a"))
            .unwrap();
        let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-mid-b", "wt-mid-b"))
            .unwrap();
        let (session_c, agent_c) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-mid-c", "wt-mid-c"))
            .unwrap();
        let owner_user_id = session_a.owner_user_id().to_string();
        app.save_durable_state_snapshot().unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        let (blob_a, legacy_a) = populate_conversation_words(
            &router,
            session_a.id(),
            agent_a.id(),
            &owner_user_id,
            deleted_word,
        );
        let (blob_b, legacy_b) = populate_conversation_words(
            &router,
            session_b.id(),
            agent_b.id(),
            &owner_user_id,
            kept_word,
        );
        let (blob_c, legacy_c) = populate_conversation_words(
            &router,
            session_c.id(),
            agent_c.id(),
            &owner_user_id,
            corrupt_word,
        );

        let history = router.runtime_state.owned.operational_history_store.clone();
        append_extra_history_rows(&history, session_a.id(), agent_a.id(), deleted_word, 120);

        // Pause background worker BEFORE DeleteSession so we interrupt the kernel deterministically
        // right between piece 1 (inline) and piece 2 (background).
        let bg_pause = router
            .runtime_state()
            .pause_background_session_purges_for_test()
            .await;

        dispatch_as_owner(
            &router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: session_a.id().to_string(),
                workspace_id: None,
            }),
        )
        .await
        .expect("large Room delete must succeed before interruption");

        let remaining_before_kill: i64 =
            rusqlite::Connection::open(config.operational_history_path())
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
                    [session_a.id()],
                    |r| r.get(0),
                )
                .unwrap();
        assert!(
            remaining_before_kill > 0,
            "simulated kill between pieces must leave Room A rows still on disk"
        );

        let sid_a = session_a.id().to_string();
        let aid_a = agent_a.id().to_string();
        let sid_b = session_b.id().to_string();
        let sid_c = session_c.id().to_string();
        // Signal kernel stopping (as on shutdown/kill) before dropping the pause gate so chunk 2
        // does not run in this process.
        router
            .runtime_state
            .owned
            .kernel_stopping
            .store(true, std::sync::atomic::Ordering::Release);
        drop(bg_pause);
        drop(router);

        // Corrupt Room C's checkpoint (NO session.deleted and NO pending purge mark) so it fails
        // to load on restart; startup must NEVER delete Room C by "not on the living list".
        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        state_conn
            .execute(
                "UPDATE durable_state_owner_checkpoint_entities
                 SET payload_json = '{unreadable-json'
                 WHERE entity_kind = 'sessions' AND entity_id = ?1",
                [sid_c.as_str()],
            )
            .unwrap();
        state_conn
            .execute(
                "DELETE FROM durable_state_events WHERE subject_id = ?1",
                [sid_c.as_str()],
            )
            .unwrap();
        let _ = state_conn.execute("DELETE FROM durable_state_snapshots", []);
        (
            sid_a, aid_a, sid_b, sid_c, blob_a, legacy_a, blob_b, legacy_b, blob_c, legacy_c,
        )
    };

    // Reboot 1: immediately at bootstrap, Room A is hidden from reads/search and NOT restored;
    // background worker finishes ONLY Room A while keeping Room B (live) and Room C (unreadable) intact.
    let rebooted = reboot_after_owner_release(config.clone()).await;
    assert!(
        rebooted.session_state_store().get_session(&sid_a).is_err(),
        "Room A must not come back on restart"
    );
    assert!(
        rebooted.session_state_store().get_session(&sid_c).is_err(),
        "Room C must be unloaded on restart"
    );
    assert!(
        rebooted
            .operational_history_store()
            .is_session_purging(&sid_a),
        "bootstrap must immediately hide pending-purge Room A before router starts"
    );
    assert!(
        rebooted
            .operational_history_store()
            .load_session_events(&sid_a, None)
            .unwrap()
            .is_empty(),
        "reads of pending-purge Room A must immediately return empty on restart"
    );

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted)), 4);
    router
        .runtime_state()
        .pending_session_purges_settled()
        .await;

    let pending = router
        .runtime_state
        .owned
        .durable_state_store
        .list_pending_deleted_session_purges()
        .unwrap();
    assert!(
        pending.is_empty(),
        "Room A pending purge must finish after restart"
    );

    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    let count_a: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1 OR agent_id = ?2",
            rusqlite::params![sid_a.as_str(), aid_a.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_a, 0, "Room A must be completely purged after restart");
    let count_b: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [sid_b.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(count_b >= 2, "live Room B must keep all rows");
    let count_c: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [sid_c.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        count_c >= 2,
        "unloaded Room C without pending deletion mark must keep all rows"
    );
    let fts_c: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
            [corrupt_word],
            |r| r.get(0),
        )
        .unwrap();
    assert!(fts_c >= 1, "unloaded Room C must keep FTS hits");
    drop(conn);

    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), deleted_word),
        (0, 0),
        "Room A words must be 0 in operational.db and -wal after restart"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), deleted_word),
        (0, 0),
        "Room A words must be 0 in state.db and -wal after restart"
    );
    assert!(
        !blob_a.exists() && !legacy_a.exists(),
        "Room A files must be removed"
    );
    assert!(
        blob_b.exists() && legacy_b.exists(),
        "Room B files must stay"
    );
    assert!(
        blob_c.exists() && legacy_c.exists(),
        "Room C files must stay"
    );

    // Reboot 2: purge already finished once; next start has 0 pending items and touches 0 rows.
    drop(router);
    let op_before = sqlite_table_row_counts(&config.operational_history_path());
    let rebooted_again = reboot_after_owner_release(config.clone()).await;
    assert!(
        rebooted_again
            .durable_state_store()
            .list_pending_deleted_session_purges()
            .unwrap()
            .is_empty(),
        "purge must finish exactly once and not re-queue on subsequent restarts"
    );
    let router_again =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted_again)), 4);
    router_again
        .runtime_state()
        .pending_session_purges_settled()
        .await;
    assert_eq!(
        sqlite_table_row_counts(&config.operational_history_path()),
        op_before,
        "second restart must not touch any rows"
    );
}

#[tokio::test]
async fn database_copy_made_mid_purge_does_not_bring_room_back_and_finishes_purging() {
    let home = crate::test_support::TestTempDir::new("row3105-copy-mid-purge-src");
    let copy_home = crate::test_support::TestTempDir::new("row3105-copy-mid-purge-dst");
    let config = test_config_in(&home);
    let deleted_word = "copymidpurgeword88321";
    let kept_word = "copymidkeepword88322";

    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-copy-a", "wt-copy-a"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-copy-b", "wt-copy-b"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    app.save_durable_state_snapshot().unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let _ = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a.id(),
        &owner_user_id,
        deleted_word,
    );
    let _ = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        kept_word,
    );
    let history = router.runtime_state.owned.operational_history_store.clone();
    append_extra_history_rows(&history, session_a.id(), agent_a.id(), deleted_word, 120);

    // Pause background purge right after piece 1 so Room A still has rows in operational.db
    // when the database copy is taken.
    let bg_pause = router
        .runtime_state()
        .pause_background_session_purges_for_test()
        .await;

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("large Room delete must succeed");

    let mid_rows: i64 = rusqlite::Connection::open(config.operational_history_path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [session_a.id()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        mid_rows > 0,
        "copy must be taken while Room A still has unpurged rows in operational.db"
    );

    // Copy the databases mid-purge into backup_home while Room A still has unpurged rows on disk.
    let backup_config = test_config_in(&copy_home);
    copy_databases_for_backup(&config, &backup_config);

    // Let original finish and stop cleanly.
    drop(bg_pause);
    router
        .runtime_state()
        .pending_session_purges_settled()
        .await;
    let sid_a = session_a.id().to_string();
    let sid_b = session_b.id().to_string();
    drop(router);

    // Restore the mid-purge database copy back into the kernel's home and boot: Room A must NOT
    // come back, must be hidden from reads immediately, and must finish purging cleanly on the copy!
    copy_databases_for_backup(&backup_config, &config);
    let restored_mid_rows: i64 = rusqlite::Connection::open(config.operational_history_path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [sid_a.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        restored_mid_rows > 0,
        "restored mid-purge backup copy must still have unpurged Room A rows before boot"
    );

    let copy_app = reboot_after_owner_release(config.clone()).await;
    assert!(
        copy_app.session_state_store().get_session(&sid_a).is_err(),
        "database copy made mid-purge must NOT bring deleted Room A back"
    );
    assert!(
        copy_app.session_state_store().get_session(&sid_b).is_ok(),
        "database copy made mid-purge must keep live Room B"
    );
    assert!(
        copy_app
            .operational_history_store()
            .load_session_events(&sid_a, None)
            .unwrap()
            .is_empty(),
        "database copy must hide Room A words immediately before background purge finishes"
    );
    let copy_router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(copy_app)), 4);
    copy_router
        .runtime_state()
        .pending_session_purges_settled()
        .await;

    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), deleted_word),
        (0, 0),
        "database copy must finish purging Room A words to (0, 0)"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), deleted_word),
        (0, 0),
        "database copy must finish purging Room A state to (0, 0)"
    );
    let copy_b_rows: i64 = rusqlite::Connection::open(config.operational_history_path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [sid_b.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(copy_b_rows >= 2, "database copy must keep Room B intact");
}

#[tokio::test]
async fn large_room_delete_with_active_wal_reader_hides_words_and_finishes_on_restart_and_copy() {
    let home = crate::test_support::TestTempDir::new("row3105-wal-reader-src");
    let copy_home = crate::test_support::TestTempDir::new("row3105-wal-reader-copy");
    let config = test_config_in(&home);
    let deleted_word = "walreaderlargeword66511";
    let kept_word = "walreaderkeepword66512";

    let (sid_a, sid_b) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-wal-a", "wt-wal-a"))
            .unwrap();
        let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-wal-b", "wt-wal-b"))
            .unwrap();
        let owner_user_id = session_a.owner_user_id().to_string();
        app.save_durable_state_snapshot().unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        let _ = populate_conversation_words(
            &router,
            session_a.id(),
            agent_a.id(),
            &owner_user_id,
            deleted_word,
        );
        let _ = populate_conversation_words(
            &router,
            session_b.id(),
            agent_b.id(),
            &owner_user_id,
            kept_word,
        );
        let history = router.runtime_state.owned.operational_history_store.clone();
        append_extra_history_rows(&history, session_a.id(), agent_a.id(), deleted_word, 120);

        // Hold an active WAL snapshot on operational.db before deleting large Room A.
        let wal_reader = rusqlite::Connection::open_with_flags(
            config.operational_history_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        wal_reader.execute_batch("BEGIN DEFERRED;").unwrap();
        let _: i64 = wal_reader
            .query_row("SELECT COUNT(*) FROM history_events", [], |r| r.get(0))
            .unwrap();

        // Large Room delete must succeed promptly instead of blocking/failing on the WAL reader.
        dispatch_as_owner(
            &router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: session_a.id().to_string(),
                workspace_id: None,
            }),
        )
        .await
        .expect("large Room delete must return Ok even while a WAL reader is active");

        // Room A is immediately gone from search and history reads even while WAL cleanup waits.
        {
            let _lock = history.lock_public_history().unwrap();
            let hits = history
                .search_public_history_locked("local", session_a.id(), None, deleted_word, 20, None)
                .unwrap()
                .hits;
            assert!(
                hits.is_empty(),
                "deleted Room A must return 0 search hits immediately"
            );
        }
        assert!(
            history
                .load_session_events(session_a.id(), None)
                .unwrap()
                .is_empty(),
            "deleted Room A must return 0 events immediately"
        );
        assert!(
            history
                .query_events(crate::history::HistoryEventQuery {
                    text: Some(deleted_word.to_string()),
                    ..Default::default()
                })
                .unwrap()
                .is_empty(),
            "cross-room query must return 0 hits for deleted Room A immediately"
        );

        // Take a DB copy while the purge is still pending on the WAL reader.
        let copy_config = test_config_in(&copy_home);
        copy_databases_for_backup(&config, &copy_config);

        let sid_a = session_a.id().to_string();
        let sid_b = session_b.id().to_string();
        drop(router);
        drop(wal_reader);
        (sid_a, sid_b)
    };

    // Original kernel restarts after the WAL reader is gone -> must finish purging to (0, 0).
    let rebooted = reboot_after_owner_release(config.clone()).await;
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted)), 4);
    for _ in 0..200 {
        if count_db_and_wal_bytes(&config.operational_history_path(), deleted_word) == (0, 0)
            && count_db_and_wal_bytes(&config.durable_state_path(), deleted_word) == (0, 0)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), deleted_word),
        (0, 0),
        "restarted kernel must finish purging operational.db and -wal to (0, 0)"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), deleted_word),
        (0, 0),
        "restarted kernel must finish purging state.db and -wal to (0, 0)"
    );
    assert!(
        router
            .runtime_state
            .owned
            .session_store
            .get_session(&sid_a)
            .is_err()
            && router
                .runtime_state
                .owned
                .session_store
                .get_session(&sid_b)
                .is_ok(),
        "restarted kernel must keep Room A deleted and Room B alive"
    );

    // Stop original kernel, restore the mid-purge backup copy back into home, and boot:
    // the restored mid-purge copy must NOT bring Room A back and must finish purging to (0, 0).
    drop(router);
    let backup_config = test_config_in(&copy_home);
    copy_databases_for_backup(&backup_config, &config);
    let copy_app = reboot_after_owner_release(config.clone()).await;
    let copy_router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(copy_app)), 4);
    for _ in 0..200 {
        if count_db_and_wal_bytes(&config.operational_history_path(), deleted_word) == (0, 0)
            && count_db_and_wal_bytes(&config.durable_state_path(), deleted_word) == (0, 0)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        copy_router
            .runtime_state
            .owned
            .session_store
            .get_session(&sid_a)
            .is_err()
            && copy_router
                .runtime_state
                .owned
                .session_store
                .get_session(&sid_b)
                .is_ok(),
        "database copy must not bring Room A back and must keep Room B"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), deleted_word),
        (0, 0),
        "database copy must finish purging operational.db and -wal to (0, 0)"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), deleted_word),
        (0, 0),
        "database copy must finish purging state.db and -wal to (0, 0)"
    );
}

#[tokio::test]
async fn pending_purge_worker_rests_when_only_live_room_remains_pending() {
    let home = crate::test_support::TestTempDir::new("row3105-live-pending-rests");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-rest-a", "wt-rest-a"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-rest-b", "wt-rest-b"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let word_a = "liverestpurgeword91021";
    let word_b = "liverestkeepword91022";
    let _ = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a.id(),
        &owner_user_id,
        word_a,
    );
    let _ = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        word_b,
    );

    let history = router.runtime_state.owned.operational_history_store.clone();
    append_extra_history_rows(&history, session_a.id(), agent_a.id(), word_a, 80);

    // Simulate Room B having enqueued its pending purge mark while still live in session_store
    // (before owned.delete_session runs), while Room A finishes purging in the background worker.
    let owner_id = router
        .runtime_state
        .owned
        .config_projection
        .snapshot()
        .daemon_id;
    router
        .runtime_state
        .owned
        .durable_state_store
        .enqueue_pending_deleted_session_purge(
            &owner_id,
            session_b.id(),
            &[agent_b.id().to_string()],
        )
        .unwrap();

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting Room A must succeed");

    // Worker must finish Room A and come to rest promptly (not spin!) even though live Room B
    // is still in pending_deleted_session_purges.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge worker must come to rest instead of spinning on live Room B");

    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word_a),
        (0, 0),
        "Room A must be completely purged"
    );
    assert!(
        router
            .runtime_state
            .owned
            .session_store
            .get_session(session_b.id())
            .is_ok(),
        "live Room B must remain active"
    );
    assert!(
        !history
            .load_session_events(session_b.id(), None)
            .unwrap()
            .is_empty(),
        "live Room B must keep its history untouched"
    );
}

#[tokio::test]
async fn failed_delete_before_room_removal_clears_pending_purge_and_keeps_words_visible() {
    let home = crate::test_support::TestTempDir::new("row3105-failed-delete-rollback");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-fail-b", "wt-fail-b"))
        .unwrap();
    let owner_user_id = session_b.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let word_b = "faileddeleterollbackword91031";
    let _ = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        word_b,
    );

    // Inject a failure at append_project_durable_event("project.deleted") — strictly AFTER
    // enqueue_pending_deleted_session_purge + mark_session_purging and BEFORE owned.delete_session.
    let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    state_conn
        .execute_batch(
            "CREATE TRIGGER fail_project_deleted_once
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'project.deleted'
             BEGIN
                 SELECT RAISE(ABORT, 'simulated project.deleted failure');
             END;",
        )
        .unwrap();
    drop(state_conn);

    let err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_b.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("delete must fail when project.deleted write fails");
    assert!(
        err.to_string()
            .contains("simulated project.deleted failure"),
        "unexpected error: {err}"
    );

    // Remove the test trigger before inspecting state.
    let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    state_conn
        .execute_batch("DROP TRIGGER fail_project_deleted_once;")
        .unwrap();
    drop(state_conn);

    // Room B is still alive in session_store, its pending purge mark was rolled back, and its
    // words remain visible to reads and search.
    assert!(
        router
            .runtime_state
            .owned
            .session_store
            .get_session(session_b.id())
            .is_ok(),
        "Room B must remain in session_store when delete fails before removal"
    );
    let pending = router
        .runtime_state
        .owned
        .durable_state_store
        .list_pending_deleted_session_purges()
        .unwrap();
    assert!(
        pending
            .iter()
            .all(|entry| entry.session_id != session_b.id()),
        "failed delete before removal must clear pending purge mark for Room B: {pending:?}"
    );
    let history = router.runtime_state.owned.operational_history_store.clone();
    assert!(
        !history.is_session_purging(session_b.id()),
        "failed delete before removal must clear operational history purging mask"
    );
    assert!(
        !history
            .load_session_events(session_b.id(), None)
            .unwrap()
            .is_empty(),
        "live Room B events must stay visible after failed delete"
    );
    {
        let _lock = history.lock_public_history().unwrap();
        let hits = history
            .search_public_history_locked("local", session_b.id(), None, word_b, 20, None)
            .unwrap()
            .hits;
        assert!(
            !hits.is_empty(),
            "live Room B search hits must stay visible after failed delete"
        );
    }
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge worker must remain idle after rolled-back delete");
}

#[tokio::test]
async fn chunked_state_purge_erases_destroyed_historical_agent_events_and_checkpoints() {
    let home = crate::test_support::TestTempDir::new("row3105-destroyed-agent-chunked");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-hist-a", "wt-hist-a"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let live_word = "histliveagentword92001";
    let destroyed_word = "destroyedagentword92002";
    let destroyed_agent_id = "agent-destroyed-historical-92002";
    let _ = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a1.id(),
        &owner_user_id,
        live_word,
    );

    // Seed > 250 agent_tasks rows so state.db purge spans multiple chunks, plus a historical
    // destroyed agent (NOT in live agent_ids) referenced in agent_tasks, agent_inbox,
    // durable_state_events (`agent.*` without `$.agent.session_id`), and checkpoint entities.
    let owner_id = router
        .runtime_state
        .owned
        .config_projection
        .snapshot()
        .daemon_id;
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch("PRAGMA secure_delete = ON;").unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for idx in 0..260 {
            tx.execute(
                "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    format!("bulk-task-{idx}"),
                    session_a.id(),
                    if idx == 0 {
                        destroyed_agent_id
                    } else {
                        agent_a1.id()
                    },
                    format!("bulk-prompt-{idx}"),
                    format!("{{\"original_turn\":\"Bulk task {idx} {live_word}\"}}"),
                ],
            )
            .unwrap();
        }
        tx.execute(
            "INSERT INTO agent_inbox (room_id, agent_id, source_id, occurrence_id, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                session_a.id(),
                destroyed_agent_id,
                "peer-1",
                "occ-destroyed-92002",
                format!("{{\"message\":\"Historical destroyed inbox {destroyed_word}\"}}"),
            ],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
             VALUES (?1, 'agent.note', ?2, 1000, ?3)",
            rusqlite::params![
                "evt-destroyed-agent-92002",
                destroyed_agent_id,
                format!("{{\"note\":\"secret {destroyed_word} without session_id\"}}"),
            ],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO durable_state_owner_checkpoint_entities
             (owner_id, entity_kind, entity_id, checkpoint_sequence, payload_json)
             VALUES (?1, 'agents', ?2, 1, ?3)",
            rusqlite::params![
                owner_id,
                destroyed_agent_id,
                format!("{{\"id\":\"{destroyed_agent_id}\",\"memo\":\"{destroyed_word}\"}}"),
            ],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let bg_pause = router
        .runtime_state()
        .pause_background_session_purges_for_test()
        .await;
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting Room with >250 state rows must succeed immediately");

    // Atomic enqueue must have already harvested `destroyed_agent_id` before chunked deletion.
    let pending = router
        .runtime_state
        .owned
        .durable_state_store
        .list_pending_deleted_session_purges()
        .unwrap();
    let entry = pending
        .iter()
        .find(|item| item.session_id == session_a.id())
        .expect("pending purge entry must exist atomically with session.deleted");
    assert!(
        entry.agent_ids.iter().any(|id| id == destroyed_agent_id),
        "pending purge entry must include historical destroyed agent_id: {:?}",
        entry.agent_ids
    );

    drop(bg_pause);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge must complete for Room with destroyed historical agent");

    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), destroyed_word),
        (0, 0),
        "destroyed historical agent's events and checkpoints must be completely purged across chunks"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), live_word),
        (0, 0),
        "all live agent state rows must be purged"
    );
}

#[tokio::test]
async fn concurrent_delete_of_same_room_keeps_winner_pending_mark_and_mask() {
    let home = crate::test_support::TestTempDir::new("row3105-concurrent-delete");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-conc-a", "wt-conc-a"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    let sid = session_a.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let word = "concurrentdeleteword92011";
    let _ = populate_conversation_words(&router, &sid, agent_a.id(), &owner_user_id, word);
    let history = router.runtime_state.owned.operational_history_store.clone();
    append_extra_history_rows(&history, &sid, agent_a.id(), word, 80);

    // Pause background purge AND hold an operational.db WAL reader so a losing concurrent caller
    // falling through to `purge_previously_deleted_session` fails on WAL busy and must NEVER
    // unmask or clear the winner's pending purge.
    let bg_pause = router
        .runtime_state()
        .pause_background_session_purges_for_test()
        .await;
    let op_reader = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    op_reader.execute_batch("BEGIN;").unwrap();
    let _: i64 = op_reader
        .query_row("SELECT COUNT(*) FROM history_events", [], |r| r.get(0))
        .unwrap();

    let req1 = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: sid.clone(),
        workspace_id: None,
    });
    let req2 = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: sid.clone(),
        workspace_id: None,
    });
    let (res1, res2) = tokio::join!(
        dispatch_as_owner(&router, req1),
        dispatch_as_owner(&router, req2),
    );
    assert!(
        res1.is_ok() || res2.is_ok(),
        "winner of concurrent DeleteSession must succeed: res1={res1:?}, res2={res2:?}"
    );

    // Room must remain masked and pending while WAL reader holds frames.
    assert!(
        history.is_session_purging(&sid),
        "concurrent delete loser must never unmask winner's purging Room"
    );
    assert!(
        history.load_session_events(&sid, None).unwrap().is_empty(),
        "deleted Room must stay invisible while background purge is paused"
    );
    let pending = router
        .runtime_state
        .owned
        .durable_state_store
        .list_pending_deleted_session_purges()
        .unwrap();
    assert!(
        pending.iter().any(|entry| entry.session_id == sid),
        "concurrent delete loser must never remove winner's pending purge mark"
    );

    // Drop reader and background pause: background drainer finishes cleanly.
    op_reader.execute_batch("COMMIT;").unwrap();
    drop(op_reader);
    drop(bg_pause);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge must settle after concurrent delete");
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word),
        (0, 0),
        "operational.db and -wal must be completely empty after purge settles"
    );
}

#[tokio::test]
async fn failed_inline_and_redelete_keep_deleted_room_masked_and_large_state_room_hands_off() {
    let home = crate::test_support::TestTempDir::new("row3105-failed-mask-and-state-handoff");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_small, agent_small) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-mask-s", "wt-mask-s"))
        .unwrap();
    let (session_large_state, agent_large_state) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-mask-l", "wt-mask-l"))
        .unwrap();
    let owner_user_id = session_small.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let history = router.runtime_state.owned.operational_history_store.clone();

    let small_word = "failedinlinekeepmask92021";
    let _ = populate_conversation_words(
        &router,
        session_small.id(),
        agent_small.id(),
        &owner_user_id,
        small_word,
    );

    // Part A: inject delete failure on operational.db for small Room. Both initial DeleteSession
    // and failing re-delete must keep the Room masked (never re-exposing remaining rows).
    {
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_mask_keep_delete BEFORE DELETE ON history_events
             BEGIN SELECT RAISE(ABORT, 'injected inline fault'); END;",
        )
        .unwrap();
    }
    let _ = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_small.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("initial delete must report injected fault");
    assert!(
        history.is_session_purging(session_small.id()),
        "failed inline purge after session removal must NOT unmask remaining rows"
    );
    assert!(
        history
            .load_session_events(session_small.id(), None)
            .unwrap()
            .is_empty(),
        "remaining rows of failed-purge Room must stay hidden"
    );
    let _ = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_small.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("re-delete while fault persists must still fail");
    assert!(
        history.is_session_purging(session_small.id()),
        "failed re-delete must NOT unmask remaining rows"
    );

    // Clear fault and re-delete: now completes and unmasks.
    {
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        conn.execute_batch("DROP TRIGGER fail_mask_keep_delete;")
            .unwrap();
    }
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_small.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("re-delete after fault clears must finish");
    assert!(!history.is_session_purging(session_small.id()));

    // Part B: Room with <= 20 history rows, > 250 state.db rows, AND active operational.db WAL
    // reader must hand off to background purge cleanly instead of failing inline and unmasking.
    let large_state_word = "largestateroomhandoff92022";
    let _ = populate_conversation_words(
        &router,
        session_large_state.id(),
        agent_large_state.id(),
        &owner_user_id,
        large_state_word,
    );
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch("PRAGMA secure_delete = ON;").unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for idx in 0..260 {
            tx.execute(
                "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    format!("state-big-{idx}"),
                    session_large_state.id(),
                    agent_large_state.id(),
                    format!("state-prompt-{idx}"),
                    format!("{{\"original_turn\":\"Big state row {idx} {large_state_word}\"}}"),
                ],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let op_reader = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    op_reader.execute_batch("BEGIN;").unwrap();
    let _: i64 = op_reader
        .query_row("SELECT COUNT(*) FROM history_events", [], |r| r.get(0))
        .unwrap();

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_large_state.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("large state.db Room with active WAL reader must hand off to background purge");
    assert!(
        history.is_session_purging(session_large_state.id()),
        "large state.db Room must stay masked while WAL reader holds operational.db-wal"
    );

    op_reader.execute_batch("COMMIT;").unwrap();
    drop(op_reader);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge must settle once WAL reader closes");
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), large_state_word),
        (0, 0),
        "operational.db and -wal must be purged to (0, 0)"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), large_state_word),
        (0, 0),
        "state.db and -wal must be purged to (0, 0)"
    );
}

#[tokio::test]
async fn archive_outbox_never_leaks_half_deleted_room_words_and_does_not_starve_live_room() {
    let home = crate::test_support::TestTempDir::new("row3105-archive-outbox-mask");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-arch-a", "wt-arch-a"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-arch-b", "wt-arch-b"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let history = router.runtime_state.owned.operational_history_store.clone();

    let word_a = "archivepurgeleak92031";
    let word_b = "archivelivekeep92032";
    let _ = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a.id(),
        &owner_user_id,
        word_a,
    );
    // Add 120 extra archive outbox rows for Room A FIRST so >100 unsent purging rows remain
    // ahead of Room B in the outbox after DeleteSession's inline chunk (requiring multiple pages).
    for idx in 0..120 {
        let entry = SessionHistoryEntry::provider_output(
            session_a.id(),
            &format!("run-arch-{idx}"),
            Some(agent_a.id()),
            TerminalOutputKind::ProviderOutput,
            Some(format!("arch-ans-{idx}")),
            format!("Room A archive row {idx} {word_a}"),
        );
        let ev = history
            .append_transcript(
                &entry,
                HistoryEventTurnContext {
                    public_history_owner_user_id: Some(owner_user_id.clone()),
                    session_id: Some(session_a.id().to_string()),
                    agent_id: Some(agent_a.id().to_string()),
                    prompt_id: Some(format!("arch-prompt-{idx}")),
                    turn_id: Some(format!("arch-prompt-{idx}")),
                    provider_run_id: Some(format!("run-arch-{idx}")),
                    ..HistoryEventTurnContext::default()
                },
            )
            .unwrap();
        history.enqueue_archive_events(&[ev]).unwrap();
    }
    let _ = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        word_b,
    );

    let bg_pause = router
        .runtime_state()
        .pause_background_session_purges_for_test()
        .await;
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("large Room A delete must succeed immediately");

    // While Room A still has ~100 unpurged rows in history_archive_outbox, scanning past them
    // must: (1) release the history connection lock between small pages so a concurrent writer
    // for live Room B can acquire the lock and commit between pages, (2) return ZERO Room A
    // events, and (3) still return live Room B's events (no head-of-line starvation).
    let mut writer_commits_between_pages = 0usize;
    let pending = history
        .load_pending_archive_events_with_page_hook(50, |page_num| {
            // Proves `self.connection` is NOT held across pages: if it were still locked, this
            // concurrent Room B history write would deadlock instead of committing cleanly.
            let interleave_entry = SessionHistoryEntry::provider_output(
                session_b.id(),
                &format!("run-interleave-{page_num}"),
                Some(agent_b.id()),
                TerminalOutputKind::ProviderOutput,
                Some(format!("interleave-ans-{page_num}")),
                format!("Room B concurrent write between archive pages {page_num}"),
            );
            history
                .append_transcript(
                    &interleave_entry,
                    HistoryEventTurnContext {
                        public_history_owner_user_id: Some(owner_user_id.clone()),
                        session_id: Some(session_b.id().to_string()),
                        agent_id: Some(agent_b.id().to_string()),
                        prompt_id: Some(format!("interleave-prompt-{page_num}")),
                        turn_id: Some(format!("interleave-prompt-{page_num}")),
                        provider_run_id: Some(format!("run-interleave-{page_num}")),
                        ..HistoryEventTurnContext::default()
                    },
                )
                .expect("concurrent Room B history write must acquire lock between archive pages");
            writer_commits_between_pages += 1;
        })
        .unwrap();
    assert!(
        writer_commits_between_pages >= 3,
        "archive outbox scan must release the lock between small pages while skipping purging Room A (commits={writer_commits_between_pages})"
    );
    assert!(
        pending.iter().all(
            |item| item.event.session_id.as_deref() != Some(session_a.id())
                && item.event.agent_id.as_deref() != Some(agent_a.id())
        ),
        "archive outbox must never expose half-deleted Room A events: {pending:?}"
    );
    assert!(
        pending
            .iter()
            .any(|item| item.event.session_id.as_deref() == Some(session_b.id())),
        "live Room B archive outbox items must not be starved behind purging Room A"
    );

    drop(bg_pause);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge must complete");
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word_a),
        (0, 0),
        "Room A archive outbox rows must be purged from disk"
    );
}

#[tokio::test]
async fn background_state_purge_does_not_stall_on_active_state_db_wal_reader() {
    let home = crate::test_support::TestTempDir::new("row3105-state-wal-nonblocking");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-swal-a", "wt-swal-a"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-swal-b", "wt-swal-b"))
        .unwrap();
    let owner_user_id = session_a.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let history = router.runtime_state.owned.operational_history_store.clone();

    let word_a = "statewalnonblocking92041";
    let word_b = "statewallivekeep92042";
    let _ = populate_conversation_words(
        &router,
        session_a.id(),
        agent_a.id(),
        &owner_user_id,
        word_a,
    );
    let _ = populate_conversation_words(
        &router,
        session_b.id(),
        agent_b.id(),
        &owner_user_id,
        word_b,
    );
    append_extra_history_rows(&history, session_a.id(), agent_a.id(), word_a, 80);

    // Hold an open read transaction on state.db BEFORE deleting large Room A.
    let state_reader = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    state_reader.execute_batch("BEGIN;").unwrap();
    let _: i64 = state_reader
        .query_row("SELECT COUNT(*) FROM durable_state_events", [], |r| {
            r.get(0)
        })
        .unwrap();

    // DeleteSession must NOT suffer a 250 ms blocking state.db-wal TRUNCATE stall.
    let delete_started = std::time::Instant::now();
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("large Room A delete must succeed while state.db WAL reader is active");
    assert!(
        delete_started.elapsed() < std::time::Duration::from_millis(200),
        "DeleteSession must not block 250ms on state.db-wal while reader holds frames: {:?}",
        delete_started.elapsed()
    );

    // Give the background drainer time to reach state.db final WAL retry while reader is still open,
    // then verify concurrent writes for live Room B stay fast (no 250ms writer-thread stalls).
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let durable = router.runtime_state.owned.durable_state_store.clone();
    let mut max_write_ms = 0u128;
    for idx in 0..5 {
        let t0 = std::time::Instant::now();
        durable
            .append_event(
                "session.note",
                Some(session_b.id().to_string()),
                serde_json::json!({ "idx": idx, "word": word_b }),
            )
            .unwrap();
        max_write_ms = max_write_ms.max(t0.elapsed().as_millis());
        tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    }
    assert!(
        max_write_ms < 150,
        "background state.db purge retry must not stall other Rooms' writes for 250ms (max={max_write_ms}ms)"
    );

    // Release state.db reader: background purge truncates state.db-wal and settles to (0, 0).
    state_reader.execute_batch("COMMIT;").unwrap();
    drop(state_reader);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        router.runtime_state().pending_session_purges_settled(),
    )
    .await
    .expect("background purge must settle once state.db WAL reader closes");
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), word_a),
        (0, 0),
        "state.db and -wal must have 0 raw hits after state.db reader closes"
    );
}
