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

#[tokio::test]
async fn deleting_room_y_with_child_deadline_notice_preserves_parent_in_room_x_across_redelete_and_restart(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-deadline-main-purge");
    let mut config = test_config_in(&home);
    config.user_config.state.snapshot_interval_events = Some(1);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (room_x, agent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-room-x", "wt-room-x"))
        .unwrap();
    // Spawn two additional living agents in Room X to cover task-only (`agent_q`) and
    // both notice+task (`agent_r`) cross-room references alongside `agent_p` (notice-only).
    let agent_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_x.id(), "codex").with_alias("room-x-task-only"))
        .expect("spawning agent Q in Room X must succeed");
    let agent_r = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_x.id(), "codex").with_alias("room-x-both"))
        .expect("spawning agent R in Room X must succeed");
    let (room_y, default_y) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-room-y", "wt-room-y"))
        .unwrap();
    let child_c = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_y.id(), "codex")
                .with_alias("child-y")
                .with_parent_agent_id(agent_p.id()),
        )
        .expect("spawning cross-room child C in Room Y must succeed");
    assert_eq!(child_c.session_id(), room_y.id());
    assert_eq!(child_c.parent_agent_id(), Some(agent_p.id()));
    let owner_user_id = room_x.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Write a real owner entity checkpoint before changing P's name, model, and effort so that
    // the pre-change values sit in `durable_state_owner_checkpoint_entities` while the newest
    // values live in post-checkpoint `durable_state_events` (`agent.updated`).
    let ckpt = router
        .durable_snapshot_scheduler()
        .expect("durable snapshot scheduler must be active when snapshot_interval_events is set")
        .tick_once()
        .expect("writing owner checkpoint must succeed");
    assert!(ckpt.wrote_snapshot, "owner checkpoint must be written");

    // Give agent P a custom name, custom model, and custom effort after the checkpoint.
    let custom_name = "parent-custom-name";
    let custom_model = "custom-model-parent";
    let custom_effort = "high";
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::AliasAgent(crate::local::AliasAgentRequest {
            session_id: room_x.id().to_string(),
            agent_id: agent_p.id().to_string(),
            alias: custom_name.into(),
        }),
    )
    .await
    .expect("renaming agent P in Room X must succeed");
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentProfile(crate::local::UpdateAgentProfileRequest {
            session_id: room_x.id().to_string(),
            agent_id: agent_p.id().to_string(),
            provider: None,
            account_profile: None,
            model: Some(custom_model.into()),
            effort: Some(custom_effort.into()),
            clear_effort: false,
            service_tier: None,
            clear_service_tier: false,
            reason: None,
        }),
    )
    .await
    .expect("setting custom model and effort on agent P in Room X must succeed");
    {
        let p_before = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(agent_p.id())
            .expect("agent P must exist before Room Y deletion");
        assert_eq!(p_before.alias(), Some(custom_name));
        assert_eq!(p_before.model(), Some(custom_model));
        assert_eq!(p_before.effort(), Some(custom_effort));
    }

    let word_x = "livingroomxparentword91402";
    let word_x_q = "livingroomxtaskonlyword91405";
    let word_x_r = "livingroomxbothword91406";
    let word_x_roomless = "livingroomxroomlessword91403";
    let word_y = "deletedroomychildword92513";
    let history = router.runtime_state.owned.operational_history_store.clone();
    let _ = populate_conversation_words(&router, room_x.id(), agent_p.id(), &owner_user_id, word_x);
    let _ =
        populate_conversation_words(&router, room_x.id(), agent_q.id(), &owner_user_id, word_x_q);
    let _ =
        populate_conversation_words(&router, room_x.id(), agent_r.id(), &owner_user_id, word_x_r);
    let _ = populate_conversation_words(&router, room_y.id(), child_c.id(), &owner_user_id, word_y);
    // Record roomless history rows for living Room X agents: none may go when Room Y is deleted.
    for (idx, (aid, tag)) in [
        (agent_p.id(), word_x_roomless),
        (agent_q.id(), word_x_q),
        (agent_r.id(), word_x_r),
    ]
    .into_iter()
    .enumerate()
    {
        history
            .append(&crate::history::HistoryEvent::operational(
                1000 + idx as u64,
                crate::history::HistoryEventKind::Notice,
                None,
                Some(format!("roomless notice {tag}")),
                std::collections::BTreeMap::new(),
                crate::history::HistoryEventTurnContext {
                    agent_id: Some(aid.to_string()),
                    ..Default::default()
                },
            ))
            .unwrap();
    }

    // Also test unknown=keep for BOTH agent_inbox and agent_tasks: unknown agents seen only
    // in Room Y's inbox or tasks with NO durable ownership record anywhere must keep their
    // roomless history rows and durable agent.* events.
    let unknown_agent_id = "agent-unknown-inbox-only";
    let unknown_roomless_word = "unknownagentroomlesskeep91404";
    let unknown_task_agent_id = "agent-unknown-task-only";
    let unknown_task_word = "unknowntaskagentkeep91407";
    for (idx, (aid, w)) in [
        (unknown_agent_id, unknown_roomless_word),
        (unknown_task_agent_id, unknown_task_word),
    ]
    .into_iter()
    .enumerate()
    {
        history
            .append(&crate::history::HistoryEvent::operational(
                2000 + idx as u64,
                crate::history::HistoryEventKind::Notice,
                None,
                Some(format!("unknown roomless {w}")),
                std::collections::BTreeMap::new(),
                crate::history::HistoryEventTurnContext {
                    agent_id: Some(aid.to_string()),
                    ..Default::default()
                },
            ))
            .unwrap();
        router
            .runtime_state
            .owned
            .durable_state_store
            .append_event(
                "agent.note",
                Some(aid.to_string()),
                serde_json::json!({ "note": w }),
            )
            .unwrap();
    }
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (
                 room_id, agent_id, source_id, occurrence_id, payload
             ) VALUES (?1, ?2, 'deadline:unknown', 'unknown:ended', '{}')",
            rusqlite::params![room_y.id(), unknown_agent_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES ('task-unknown-y', ?1, ?2, 'prompt-unknown-y', '{}')",
            rusqlite::params![room_y.id(), unknown_task_agent_id],
        )
        .unwrap();
        // Agent Q (living in Room X): task only under Room Y.
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES ('task-q-in-y', ?1, ?2, 'prompt-q-in-y', '{}')",
            rusqlite::params![room_y.id(), agent_q.id()],
        )
        .unwrap();
        // Agent R (living in Room X): BOTH notice and task under Room Y.
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES ('task-r-in-y', ?1, ?2, 'prompt-r-in-y', '{}')",
            rusqlite::params![room_y.id(), agent_r.id()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (
                 room_id, agent_id, source_id, occurrence_id, payload
             ) VALUES (?1, ?2, 'deadline:r-child', 'r-child:ended', '{}')",
            rusqlite::params![room_y.id(), agent_r.id()],
        )
        .unwrap();
    }

    let room_x_events_before = history
        .load_session_events(room_x.id(), None)
        .unwrap()
        .len();
    assert!(room_x_events_before >= 1);

    // Real path: child C's time limit ends in Room Y, storing the notice in agent_inbox under
    // (room_id = room_y, agent_id = agent_p) before deliver_agent_inbox rejects Room Y for P.
    let deadline = crate::local::AgentDeadline {
        session_id: room_y.id().to_string(),
        agent_id: child_c.id().to_string(),
        deadline_ms: crate::session::unix_epoch_ms().saturating_sub(1_000),
        state: crate::local::AgentDeadlineState::Reached,
        reached_at_ms: Some(crate::session::unix_epoch_ms().saturating_sub(500)),
        stopped_at_ms: None,
    };
    let _ = router
        .runtime_state()
        .send_limit_ended_notice(&deadline)
        .await;
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        let inbox_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM agent_inbox WHERE room_id = ?1 AND agent_id = ?2",
                rusqlite::params![room_y.id(), agent_p.id()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            inbox_count >= 1,
            "send_limit_ended_notice must record parent P under Room Y in agent_inbox"
        );
    }

    let assert_room_x_complete = |label: &str, h: &crate::history::OperationalHistoryStore| {
        assert_eq!(
            h.load_session_events(room_x.id(), None).unwrap().len(),
            room_x_events_before,
            "{label}: Room X operational history must stay complete"
        );
        assert!(
            !h.query_events(crate::history::HistoryEventQuery {
                agent_id: Some(agent_p.id().to_string()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .filter(|ev| ev.session_id.is_none()
                && ev
                    .content
                    .as_deref()
                    .is_some_and(|c| c.contains(word_x_roomless)))
            .collect::<Vec<_>>()
            .is_empty(),
            "{label}: agent P's roomless history row must survive while P lives in Room X"
        );
        assert!(
            !h.search_public_history_locked(
                &owner_user_id,
                room_x.id(),
                Some(agent_p.id()),
                word_x,
                20,
                None,
            )
            .unwrap()
            .hits
            .is_empty(),
            "{label}: Room X public search for agent P must stay complete"
        );
        assert!(
            !h.public_history_turn_locked(&owner_user_id, room_x.id(), agent_p.id(), None, 0, 20)
                .unwrap()
                .events
                .is_empty(),
            "{label}: Room X public turn for agent P must stay complete"
        );
        assert!(
            h.load_agent_handoff_brief(room_x.id(), agent_p.id())
                .unwrap()
                .is_some(),
            "{label}: Room X handoff brief for agent P must stay complete"
        );
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        for (tag, aid, w) in [
            ("P (notice-only)", agent_p.id(), word_x),
            ("Q (task-only)", agent_q.id(), word_x_q),
            ("R (notice+task)", agent_r.id(), word_x_r),
        ] {
            assert!(
                !h.search_public_history_locked(
                    &owner_user_id,
                    room_x.id(),
                    Some(aid),
                    w,
                    20,
                    None
                )
                .unwrap()
                .hits
                .is_empty(),
                "{label}: Room X public search for agent {tag} must stay complete"
            );
            assert!(
                !h.public_history_turn_locked(&owner_user_id, room_x.id(), aid, None, 0, 20)
                    .unwrap()
                    .events
                    .is_empty(),
                "{label}: Room X public turn for agent {tag} must stay complete"
            );
            assert!(
                h.load_agent_handoff_brief(room_x.id(), aid)
                    .unwrap()
                    .is_some(),
                "{label}: Room X handoff brief for agent {tag} must stay complete"
            );
            let agent_events: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM durable_state_events WHERE subject_id = ?1 AND kind LIKE 'agent.%'",
                    [aid],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                agent_events >= 1,
                "{label}: agent {tag}'s agent.* events in state.db must survive"
            );
            let agent_checkpoints: i64 = conn
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM durable_state_owner_checkpoint_entities
                             WHERE entity_kind = 'agents' AND entity_id = ?1)
                          + (SELECT COUNT(*) FROM durable_state_checkpoint_entities
                             WHERE entity_kind = 'agents' AND entity_id = ?1)",
                    [aid],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                agent_checkpoints >= 1,
                "{label}: agent {tag}'s checkpoint in state.db must survive"
            );
        }
        // Unknown agents seen only in Room Y's inbox or tasks must keep their roomless rows.
        for (aid, w) in [
            (unknown_agent_id, unknown_roomless_word),
            (unknown_task_agent_id, unknown_task_word),
        ] {
            assert!(
                !h.query_events(crate::history::HistoryEventQuery {
                    agent_id: Some(aid.to_string()),
                    ..Default::default()
                })
                .unwrap()
                .into_iter()
                .filter(|ev| ev.session_id.is_none()
                    && ev.content.as_deref().is_some_and(|c| c.contains(w)))
                .collect::<Vec<_>>()
                .is_empty(),
                "{label}: unknown agent {aid} must keep its roomless history row"
            );
            let unknown_state_events: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM durable_state_events WHERE subject_id = ?1 AND kind LIKE 'agent.%'",
                    [aid],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                unknown_state_events >= 1,
                "{label}: unknown agent {aid} must keep its durable agent.* event"
            );
        }
    };

    // Baseline check before deleting Room Y: Room X and all agents/unknown rows exist cleanly.
    assert_room_x_complete("before deleting Room Y", &history);

    // 1. Delete Room Y.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_y.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("first delete of Room Y must succeed");

    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word_y),
        (0, 0),
        "Room Y words must be completely gone from operational.db and -wal"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), word_y),
        (0, 0),
        "Room Y words must be completely gone from state.db and -wal"
    );
    assert_room_x_complete("after first delete of Room Y", &history);
    {
        let p_after_first = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(agent_p.id())
            .expect("agent P must stay live after first delete of Room Y");
        assert_eq!(
            p_after_first.alias(),
            Some(custom_name),
            "agent P must keep its custom name after first delete of Room Y"
        );
        assert_eq!(
            p_after_first.model(),
            Some(custom_model),
            "agent P must keep its custom model after first delete of Room Y"
        );
        assert_eq!(
            p_after_first.effort(),
            Some(custom_effort),
            "agent P must keep its custom effort after first delete of Room Y"
        );
    }
    // Agents that genuinely lived in Room Y must still be completely purged from state.db and operational.db.
    {
        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        let op_conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        for y_agent_id in [child_c.id(), default_y.id()] {
            let y_events: i64 = state_conn
                .query_row(
                    "SELECT COUNT(*) FROM durable_state_events WHERE subject_id = ?1 AND kind LIKE 'agent.%'",
                    [y_agent_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                y_events, 0,
                "Room Y agent {y_agent_id} must have 0 durable agent.* events after deleting Room Y"
            );
            let y_ckpt: i64 = state_conn
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM durable_state_owner_checkpoint_entities
                             WHERE entity_kind = 'agents' AND entity_id = ?1)
                          + (SELECT COUNT(*) FROM durable_state_checkpoint_entities
                             WHERE entity_kind = 'agents' AND entity_id = ?1)",
                    [y_agent_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                y_ckpt, 0,
                "Room Y agent {y_agent_id} must have 0 checkpoint rows after deleting Room Y"
            );
            let y_hist: i64 = op_conn
                .query_row(
                    "SELECT COUNT(*) FROM history_events WHERE agent_id = ?1",
                    [y_agent_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                y_hist, 0,
                "Room Y agent {y_agent_id} must have 0 history_events after deleting Room Y"
            );
        }
    }

    // 2. Delete Room Y AGAIN by exact ID (including when a leftover agent_inbox row for P under
    //    Room Y still exists from an interrupted first delete), exercising deleted_session_tombstone
    //    and purge_session_history directly.
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (
                 room_id, agent_id, source_id, occurrence_id, payload
             ) VALUES (?1, ?2, 'deadline:leftover', 'leftover:ended', '{}')",
            rusqlite::params![room_y.id(), agent_p.id()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES ('task-q-leftover', ?1, ?2, 'prompt-q-leftover', '{}')",
            rusqlite::params![room_y.id(), agent_q.id()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES ('task-r-leftover', ?1, ?2, 'prompt-r-leftover', '{}')",
            rusqlite::params![room_y.id(), agent_r.id()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (
                 room_id, agent_id, source_id, occurrence_id, payload
             ) VALUES (?1, ?2, 'deadline:r-leftover', 'r-leftover:ended', '{}')",
            rusqlite::params![room_y.id(), agent_r.id()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (
                 room_id, agent_id, source_id, occurrence_id, payload
             ) VALUES (?1, ?2, 'deadline:unknown-leftover', 'unknown-leftover:ended', '{}')",
            rusqlite::params![room_y.id(), unknown_agent_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_tasks (task_id, room_id, agent_id, prompt_id, payload)
             VALUES ('task-unknown-leftover', ?1, ?2, 'prompt-unknown-leftover', '{}')",
            rusqlite::params![room_y.id(), unknown_task_agent_id],
        )
        .unwrap();
    }
    let (_, tombstone_agents) = router
        .runtime_state
        .owned
        .durable_state_store
        .deleted_session_tombstone(room_y.id())
        .unwrap()
        .expect("Room Y tombstone must exist");
    for excluded in [
        agent_p.id(),
        agent_q.id(),
        agent_r.id(),
        unknown_agent_id,
        unknown_task_agent_id,
    ] {
        assert!(
            !tombstone_agents.iter().any(|id| id == excluded),
            "deleted_session_tombstone must not include {excluded}: {tombstone_agents:?}"
        );
    }
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_y.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("second delete of Room Y by exact ID must succeed");
    assert_room_x_complete("after second delete of Room Y", &history);
    {
        let p_after_second = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(agent_p.id())
            .expect("agent P must stay live after second delete of Room Y");
        assert_eq!(
            p_after_second.alias(),
            Some(custom_name),
            "agent P must keep its custom name after second delete of Room Y"
        );
        assert_eq!(
            p_after_second.model(),
            Some(custom_model),
            "agent P must keep its custom model after second delete of Room Y"
        );
        assert_eq!(
            p_after_second.effort(),
            Some(custom_effort),
            "agent P must keep its custom effort after second delete of Room Y"
        );
    }

    // 3. Restart kernel and verify Room X and agent P remain live and complete.
    drop(history);
    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert!(
        restarted_router
            .runtime_state
            .owned
            .session_store
            .get_session(room_x.id())
            .is_ok(),
        "Room X must remain live after restart"
    );
    for aid in [agent_p.id(), agent_q.id(), agent_r.id()] {
        assert!(
            restarted_router
                .runtime_state
                .owned
                .agent_store
                .get_agent(aid)
                .is_ok(),
            "agent {aid} must remain live in Room X after restart"
        );
    }
    let p_after_restart = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_p.id())
        .expect("agent P must remain live in Room X after restart");
    assert_eq!(
        p_after_restart.alias(),
        Some(custom_name),
        "agent P must keep its custom name after restart"
    );
    assert_eq!(
        p_after_restart.model(),
        Some(custom_model),
        "agent P must keep its custom model after restart"
    );
    assert_eq!(
        p_after_restart.effort(),
        Some(custom_effort),
        "agent P must keep its custom effort after restart"
    );
    for y_agent_id in [child_c.id(), default_y.id()] {
        assert!(
            restarted_router
                .runtime_state
                .owned
                .agent_store
                .get_agent(y_agent_id)
                .is_err(),
            "Room Y agent {y_agent_id} must remain absent after restart"
        );
    }
    let restarted_history = &restarted_router
        .runtime_state
        .owned
        .operational_history_store;
    assert_room_x_complete("after restart", restarted_history);

    // 4. Direct defense-in-depth check: even if purge_session_history is called directly with
    //    agent P's ID against Room Y, Room X's Room-scoped rows stay untouched.
    let _ = restarted_history
        .purge_session_history(room_y.id(), &[agent_p.id().to_string()])
        .unwrap();
    assert_eq!(
        restarted_history
            .load_session_events(room_x.id(), None)
            .unwrap()
            .len(),
        room_x_events_before,
        "Room-bound operational purge must never delete Room X events even if given agent P"
    );
}

#[tokio::test]
async fn foreign_agent_named_in_deleted_room_keeps_roomless_history_rows() {
    let home = crate::test_support::TestTempDir::new("foreign-agent-roomless-keep");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_x, agent_m) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-foreign-x", "wt-foreign-x"))
        .unwrap();
    let (room_y, agent_y) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-foreign-y", "wt-foreign-y"))
        .unwrap();
    let owner_user_id = room_x.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Give agent_m its own durable `agent.updated` event so the test verifies durable agent.*
    // rows survive alongside its roomless history rows and Room X history.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::AliasAgent(crate::local::AliasAgentRequest {
            session_id: room_x.id().to_string(),
            agent_id: agent_m.id().to_string(),
            alias: "foreign-live-agent-m".into(),
        }),
    )
    .await
    .expect("renaming agent_m in Room X must succeed");
    let m_events_before: i64 = {
        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        state_conn
            .query_row(
                "SELECT COUNT(*) FROM durable_state_events WHERE subject_id = ?1 AND kind >= 'agent.' AND kind < 'agent/'",
                [agent_m.id()],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert!(
        m_events_before >= 1,
        "agent M must have at least one durable agent.* event before deleting Room Y"
    );

    let word_x = "foreignagentroomxword84101";
    let word_m_roomless = "foreignagentroomlesskeep84102";
    let word_y = "deletedroomyforeignword84103";
    let history = router.runtime_state.owned.operational_history_store.clone();
    let _ = populate_conversation_words(&router, room_x.id(), agent_m.id(), &owner_user_id, word_x);
    let _ = populate_conversation_words(&router, room_y.id(), agent_y.id(), &owner_user_id, word_y);
    history
        .append(&crate::history::HistoryEvent::operational(
            3000,
            crate::history::HistoryEventKind::Notice,
            None,
            Some(format!("roomless notice {word_m_roomless}")),
            std::collections::BTreeMap::new(),
            crate::history::HistoryEventTurnContext {
                agent_id: Some(agent_m.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    // Name `agent_m` (which lives in Room X in agent_store) inside Room Y's stored session
    // agent list so the first deletion receives `agent_m` as a candidate for Room Y.
    {
        let mut sessions = router.runtime_state.owned.session_store.write();
        let mut y_session = sessions.get_session(room_y.id()).unwrap();
        let mut listed = y_session.agents().to_vec();
        listed.push(agent_m.clone());
        y_session.set_agents(listed);
        sessions.restore_session(y_session);
    }

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_y.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting Room Y must succeed");

    // Room Y's own words and agent_y must be gone.
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word_y),
        (0, 0),
        "Room Y words must be completely purged"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), word_y),
        (0, 0),
        "Room Y durable words must be completely purged"
    );

    // Agent M's roomless history row, Room X history, and durable events must ALL survive.
    let surviving_roomless = history
        .query_events(crate::history::HistoryEventQuery {
            agent_id: Some(agent_m.id().to_string()),
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .filter(|ev| {
            ev.session_id.is_none()
                && ev
                    .content
                    .as_deref()
                    .is_some_and(|c| c.contains(word_m_roomless))
        })
        .count();
    assert_eq!(
        surviving_roomless, 1,
        "agent M's roomless history row must survive when M lives in Room X"
    );
    assert!(
        !history
            .search_public_history_locked(
                &owner_user_id,
                room_x.id(),
                Some(agent_m.id()),
                word_x,
                20,
                None,
            )
            .unwrap()
            .hits
            .is_empty(),
        "agent M's Room X history must survive"
    );
    let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    let m_events: i64 = state_conn
        .query_row(
            "SELECT COUNT(*) FROM durable_state_events WHERE subject_id = ?1 AND kind >= 'agent.' AND kind < 'agent/'",
            [agent_m.id()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        m_events, m_events_before,
        "agent M's durable events must survive"
    );
}

#[tokio::test]
async fn restart_between_first_and_second_room_deletion_preserves_other_room_agent() {
    let home = crate::test_support::TestTempDir::new("restart-between-room-deletes");
    let mut config = test_config_in(&home);
    config.user_config.state.snapshot_interval_events = Some(1);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_x, agent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-rbt-x", "wt-rbt-x"))
        .unwrap();
    let (room_y, _default_y) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-rbt-y", "wt-rbt-y"))
        .unwrap();
    let child_c = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_y.id(), "codex")
                .with_alias("child-rbt-y")
                .with_parent_agent_id(agent_p.id()),
        )
        .unwrap();
    let owner_user_id = room_x.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let ckpt = router
        .durable_snapshot_scheduler()
        .expect("snapshot scheduler should be active")
        .tick_once()
        .expect("owner checkpoint should succeed");
    assert!(ckpt.wrote_snapshot);

    let custom_name = "parent-between-restarts";
    let custom_model = "custom-model-between";
    let custom_effort = "high";
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::AliasAgent(crate::local::AliasAgentRequest {
            session_id: room_x.id().to_string(),
            agent_id: agent_p.id().to_string(),
            alias: custom_name.into(),
        }),
    )
    .await
    .unwrap();
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentProfile(crate::local::UpdateAgentProfileRequest {
            session_id: room_x.id().to_string(),
            agent_id: agent_p.id().to_string(),
            provider: None,
            account_profile: None,
            model: Some(custom_model.into()),
            effort: Some(custom_effort.into()),
            clear_effort: false,
            service_tier: None,
            clear_service_tier: false,
            reason: None,
        }),
    )
    .await
    .unwrap();

    let word_x = "betweenrestartsroomx85201";
    let word_x_roomless = "betweenrestartsroomless85202";
    let word_y = "betweenrestartsroomy85203";
    let word_y_leftover = "betweenrestartsleftover85204";
    let history = router.runtime_state.owned.operational_history_store.clone();
    let _ = populate_conversation_words(&router, room_x.id(), agent_p.id(), &owner_user_id, word_x);
    let _ = populate_conversation_words(&router, room_y.id(), child_c.id(), &owner_user_id, word_y);
    history
        .append(&crate::history::HistoryEvent::operational(
            4000,
            crate::history::HistoryEventKind::Notice,
            None,
            Some(format!("roomless notice {word_x_roomless}")),
            std::collections::BTreeMap::new(),
            crate::history::HistoryEventTurnContext {
                agent_id: Some(agent_p.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();
    let room_x_events_before = history
        .load_session_events(room_x.id(), None)
        .unwrap()
        .len();

    let deadline = crate::local::AgentDeadline {
        session_id: room_y.id().to_string(),
        agent_id: child_c.id().to_string(),
        deadline_ms: crate::session::unix_epoch_ms().saturating_sub(1_000),
        state: crate::local::AgentDeadlineState::Reached,
        reached_at_ms: Some(crate::session::unix_epoch_ms().saturating_sub(500)),
        stopped_at_ms: None,
    };
    let _ = router
        .runtime_state()
        .send_limit_ended_notice(&deadline)
        .await;

    // 1. First deletion of Room Y.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_y.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("first delete of Room Y must succeed");
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word_y),
        (0, 0)
    );
    drop(history);
    drop(router);

    // 2. Restart kernel BETWEEN the first and second deletions.
    let mid_app = reboot_after_owner_release(config.clone()).await;
    let mid_router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(mid_app)), 4);
    let p_mid = mid_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_p.id())
        .expect("agent P must survive restart after first deletion");
    assert_eq!(p_mid.alias(), Some(custom_name));
    assert_eq!(p_mid.model(), Some(custom_model));
    assert_eq!(p_mid.effort(), Some(custom_effort));

    // Inject a leftover Room Y inbox row referencing P and a leftover Room Y history row, then
    // run the second deletion by exact ID on the restarted kernel.
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute(
            "INSERT INTO agent_inbox (
                 room_id, agent_id, source_id, occurrence_id, payload
             ) VALUES (?1, ?2, 'deadline:between-restarts', 'between-restarts:ended', '{}')",
            rusqlite::params![room_y.id(), agent_p.id()],
        )
        .unwrap();
    }
    mid_router
        .runtime_state
        .owned
        .operational_history_store
        .append(&crate::history::HistoryEvent::operational(
            4001,
            crate::history::HistoryEventKind::Notice,
            None,
            Some(format!("leftover {word_y_leftover}")),
            std::collections::BTreeMap::new(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room_y.id().to_string()),
                agent_id: Some(child_c.id().to_string()),
                ..Default::default()
            },
        ))
        .unwrap();

    dispatch_as_owner(
        &mid_router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_y.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("second delete of Room Y after restart must succeed");
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), word_y_leftover),
        (0, 0),
        "second delete after restart must purge leftover Room Y words"
    );
    drop(mid_router);

    // 3. Restart again after the second deletion and confirm Room X and P remain intact.
    let final_app = reboot_after_owner_release(config.clone()).await;
    let final_router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(final_app)), 4);
    let p_final = final_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_p.id())
        .expect("agent P must survive second restart");
    assert_eq!(p_final.alias(), Some(custom_name));
    assert_eq!(p_final.model(), Some(custom_model));
    assert_eq!(p_final.effort(), Some(custom_effort));
    let final_history = &final_router.runtime_state.owned.operational_history_store;
    assert_eq!(
        final_history
            .load_session_events(room_x.id(), None)
            .unwrap()
            .len(),
        room_x_events_before
    );
    assert!(
        final_history
            .query_events(crate::history::HistoryEventQuery {
                agent_id: Some(agent_p.id().to_string()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .any(|ev| ev.session_id.is_none()
                && ev
                    .content
                    .as_deref()
                    .is_some_and(|c| c.contains(word_x_roomless))),
        "agent P's roomless history row must survive delete -> restart -> re-delete -> restart"
    );
    assert!(
        !final_history
            .search_public_history_locked(
                &owner_user_id,
                room_x.id(),
                Some(agent_p.id()),
                word_x,
                20,
                None,
            )
            .unwrap()
            .hits
            .is_empty(),
        "Room X public search must survive delete -> restart -> re-delete -> restart"
    );
}

#[tokio::test]
async fn delete_session_reaps_managed_attachments_asynchronously_and_preserves_shared() {
    let home = crate::test_support::TestTempDir::new("row3100-router-async-reap");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-r3100-a", "wt-r3100-a"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-r3100-b", "wt-r3100-b"))
        .unwrap();
    let sid_a = session_a.id().to_string();
    let aid_a = agent_a.id().to_string();
    let sid_b = session_b.id().to_string();
    let aid_b = agent_b.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let roots = chariox_kernel_base::prompt_attachment_storage::ManagedAttachmentRoots::new(
        home.path()
            .join("state")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        home.path()
            .join("legacy-tmp")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        None,
    );
    router
        .runtime_state
        .owned
        .operational_history_store
        .set_attachment_roots_for_tests(roots.clone());
    router
        .runtime_state
        .owned
        .durable_state_store
        .set_attachment_roots_for_tests(roots.clone());

    let dir_a = roots.state_inline_root.join(&sid_a).join(&aid_a);
    std::fs::create_dir_all(&dir_a).unwrap();
    let exclusive_file = dir_a.join("1-0-exclusive.txt");
    let shared_file = dir_a.join("2-0-shared.txt");
    std::fs::write(&exclusive_file, "exclusive").unwrap();
    std::fs::write(&shared_file, "shared").unwrap();

    let history = router.runtime_state.owned.operational_history_store.clone();
    let entry_a = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &sid_a,
        "att-a",
        &aid_a,
        "room a prompt",
        &[
            crate::session::PromptAttachment::new(
                format!("file://{}", exclusive_file.display()),
                "text/plain",
                Some("exclusive.txt".into()),
            ),
            crate::session::PromptAttachment::new(
                format!("file://{}", shared_file.display()),
                "text/plain",
                Some("shared.txt".into()),
            ),
        ],
    );
    history
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry_a,
            crate::history::HistoryEventTurnContext::default(),
        ))
        .unwrap();
    let entry_b = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &sid_b,
        "att-b",
        &aid_b,
        "room b prompt",
        &[crate::session::PromptAttachment::new(
            format!("file://{}", shared_file.display()),
            "text/plain",
            Some("shared.txt".into()),
        )],
    );
    history
        .append(&crate::history::HistoryEvent::transcript(
            2,
            &entry_b,
            crate::history::HistoryEventTurnContext::default(),
        ))
        .unwrap();

    // Delete Room A: exclusive file goes once background cleanup drains; shared file stays.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid_a.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room A should succeed");
    router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await
        .expect("drain attachment cleanup after room A");
    assert!(
        !exclusive_file.exists(),
        "exclusive file should be reaped after room A delete"
    );
    assert!(
        shared_file.exists(),
        "shared file must survive while room B still references it"
    );

    // Delete Room B: last reference gone, shared file is reaped.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid_b.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room B should succeed");
    router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await
        .expect("drain attachment cleanup after room B");
    assert!(
        !shared_file.exists(),
        "shared file must be removed once last room referencing it is deleted"
    );
}

#[tokio::test]
async fn delete_session_reaper_preserves_pending_file_if_reused_before_reap() {
    let home = crate::test_support::TestTempDir::new("row3100-router-reuse-pending");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-r3100-ra", "wt-r3100-ra"))
        .unwrap();
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-r3100-rb", "wt-r3100-rb"))
        .unwrap();
    let sid_a = session_a.id().to_string();
    let aid_a = agent_a.id().to_string();
    let sid_b = session_b.id().to_string();
    let aid_b = agent_b.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let roots = chariox_kernel_base::prompt_attachment_storage::ManagedAttachmentRoots::new(
        home.path()
            .join("state")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        home.path()
            .join("legacy-tmp")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        None,
    );
    router
        .runtime_state
        .owned
        .operational_history_store
        .set_attachment_roots_for_tests(roots.clone());
    router
        .runtime_state
        .owned
        .durable_state_store
        .set_attachment_roots_for_tests(roots.clone());

    let dir_a = roots.state_inline_root.join(&sid_a).join(&aid_a);
    std::fs::create_dir_all(&dir_a).unwrap();
    let reused_file = dir_a.join("1-0-reused.txt");
    std::fs::write(&reused_file, "reused payload").unwrap();

    let history = router.runtime_state.owned.operational_history_store.clone();
    let entry_a = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &sid_a,
        "att-ra",
        &aid_a,
        "room a prompt",
        &[crate::session::PromptAttachment::new(
            format!("file://{}", reused_file.display()),
            "text/plain",
            Some("reused.txt".into()),
        )],
    );
    history
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry_a,
            crate::history::HistoryEventTurnContext::default(),
        ))
        .unwrap();

    // Delete Room A: reused_file is queued in pending_managed_attachment_deletes with 0 refs.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid_a.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room A should succeed");

    // Before the reaper runs, Room B re-uses reused_file in a new prompt!
    let entry_b = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &sid_b,
        "att-rb",
        &aid_b,
        "room b reused prompt",
        &[crate::session::PromptAttachment::new(
            format!("file://{}", reused_file.display()),
            "text/plain",
            Some("reused.txt".into()),
        )],
    );
    history
        .append(&crate::history::HistoryEvent::transcript(
            2,
            &entry_b,
            crate::history::HistoryEventTurnContext::default(),
        ))
        .unwrap();

    // Draining cleanup must preserve reused_file (still referenced by Room B).
    router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await
        .expect("drain after reuse");
    assert!(
        reused_file.exists(),
        "file re-referenced while pending deletion must not be removed"
    );

    // Deleting Room B finally removes reused_file.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid_b.clone(),
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room B should succeed");
    router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await
        .expect("drain after room B delete");
    assert!(
        !reused_file.exists(),
        "reused file must be removed once Room B is also deleted"
    );
}

#[tokio::test]
async fn legacy_transcript_with_invalid_utf8_byte_keeps_referenced_picture_when_other_room_deleted()
{
    let home = crate::test_support::TestTempDir::new("row2475-legacy-bad-utf8");
    let config = test_config_in(&home);
    let legacy_root = config.session_history_root();
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-utf8-a", "wt-utf8-a"))
        .unwrap();
    let sid_a = session_a.id().to_string();
    let aid_a = agent_a.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let roots = chariox_kernel_base::prompt_attachment_storage::ManagedAttachmentRoots::new(
        home.path()
            .join("state")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        home.path()
            .join("legacy-tmp")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        None,
    );
    router
        .runtime_state
        .owned
        .operational_history_store
        .set_attachment_roots_for_tests(roots.clone());
    router
        .runtime_state
        .owned
        .durable_state_store
        .set_attachment_roots_for_tests(roots.clone());

    let dir_a = roots.state_inline_root.join(&sid_a).join(&aid_a);
    std::fs::create_dir_all(&dir_a).unwrap();
    let picture = dir_a.join("1-0-picture.png");
    std::fs::write(&picture, b"png-bytes").unwrap();

    // Room A references `picture` in operational history.
    let history = router.runtime_state.owned.operational_history_store.clone();
    let entry_a = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &sid_a,
        "att-utf8-a",
        &aid_a,
        "room a prompt with picture",
        &[crate::session::PromptAttachment::new(
            format!("file://{}", picture.display()),
            "image/png",
            Some("picture.png".into()),
        )],
    );
    history
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry_a,
            crate::history::HistoryEventTurnContext::default(),
        ))
        .unwrap();

    // Another Room's legacy JSONL transcript contains one invalid UTF-8 byte (0xFF) AND names `picture`.
    std::fs::create_dir_all(&legacy_root).unwrap();
    let mut legacy_bytes = b"{\"note\":\"corrupt-byte-\xff\"}\n".to_vec();
    let ref_line = serde_json::json!({
        "session_id": "room-legacy-kept",
        "attachments": [{ "url": format!("file://{}", picture.display()) }],
    })
    .to_string();
    legacy_bytes.extend_from_slice(ref_line.as_bytes());
    legacy_bytes.push(b'\n');
    std::fs::write(legacy_root.join("room-legacy-kept.jsonl"), &legacy_bytes).unwrap();

    // Delete Room A and drain attachment cleanup.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid_a,
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room A should succeed");
    router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await
        .expect("drain cleanup should succeed lossily despite bad byte");

    assert!(
        picture.exists(),
        "picture referenced by legacy transcript with one invalid UTF-8 byte must stay"
    );
}

#[tokio::test]
async fn unreadable_legacy_transcript_halts_reap_without_deleting_until_readable_again() {
    let home = crate::test_support::TestTempDir::new("row2475-legacy-unreadable");
    let config = test_config_in(&home);
    let legacy_root = config.session_history_root();
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-unr-a", "wt-unr-a"))
        .unwrap();
    let sid_a = session_a.id().to_string();
    let aid_a = agent_a.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    let roots = chariox_kernel_base::prompt_attachment_storage::ManagedAttachmentRoots::new(
        home.path()
            .join("state")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        home.path()
            .join("legacy-tmp")
            .join(chariox_kernel_base::prompt_attachment_storage::INLINE_PROMPT_ATTACHMENT_DIR),
        None,
    );
    router
        .runtime_state
        .owned
        .operational_history_store
        .set_attachment_roots_for_tests(roots.clone());
    router
        .runtime_state
        .owned
        .durable_state_store
        .set_attachment_roots_for_tests(roots.clone());

    let dir_a = roots.state_inline_root.join(&sid_a).join(&aid_a);
    std::fs::create_dir_all(&dir_a).unwrap();
    let unused_picture = dir_a.join("1-0-unused.png");
    let kept_picture = dir_a.join("2-0-kept.png");
    std::fs::write(&unused_picture, b"unused-bytes").unwrap();
    std::fs::write(&kept_picture, b"kept-bytes").unwrap();

    let history = router.runtime_state.owned.operational_history_store.clone();
    let entry_a = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &sid_a,
        "att-unr-a",
        &aid_a,
        "room a prompt",
        &[
            crate::session::PromptAttachment::new(
                format!("file://{}", unused_picture.display()),
                "image/png",
                Some("unused.png".into()),
            ),
            crate::session::PromptAttachment::new(
                format!("file://{}", kept_picture.display()),
                "image/png",
                Some("kept.png".into()),
            ),
        ],
    );
    history
        .append(&crate::history::HistoryEvent::transcript(
            1,
            &entry_a,
            crate::history::HistoryEventTurnContext::default(),
        ))
        .unwrap();

    // Plant an unopenable `.jsonl` path (directory causes EISDIR even when running as root).
    let blocked_jsonl = legacy_root.join("room-legacy-other.jsonl");
    std::fs::create_dir_all(&blocked_jsonl).unwrap();

    // Delete Room A: reap must stop on the read error, delete nothing, and keep pending rows.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: sid_a,
            workspace_id: None,
        }),
    )
    .await
    .expect("delete room A should succeed");

    let first_drain = router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await;
    assert!(
        first_drain.is_err(),
        "unreadable legacy transcript must return an error and halt the reap pass"
    );
    assert!(
        unused_picture.exists() && kept_picture.exists(),
        "neither file may be deleted while a legacy transcript cannot be read"
    );

    // Once the transcript can be read again (and names only `kept_picture`), the unused file goes.
    std::fs::remove_dir(&blocked_jsonl).unwrap();
    let ref_line = serde_json::json!({
        "session_id": "room-legacy-other",
        "attachments": [{ "url": format!("file://{}", kept_picture.display()) }],
    })
    .to_string();
    std::fs::write(&blocked_jsonl, format!("{ref_line}\n")).unwrap();

    router
        .runtime_state
        .drain_attachment_cleanup_for_tests()
        .await
        .expect("drain must succeed once legacy transcript is readable again");
    assert!(
        !unused_picture.exists(),
        "unused file must be removed once legacy transcript is readable again"
    );
    assert!(
        kept_picture.exists(),
        "picture still referenced by readable legacy transcript must stay"
    );
}
