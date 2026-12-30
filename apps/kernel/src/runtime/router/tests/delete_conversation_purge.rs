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
