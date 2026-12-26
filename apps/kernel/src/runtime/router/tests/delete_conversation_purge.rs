//! Row 2594 (tracker 1540): deleting a conversation or an assistant purges its words from every
//! database table, search index, outbox, artifact, and write-ahead file, and kernel startup cleans
//! leftovers from conversations deleted earlier without touching live, shared, running, or archived
//! conversations.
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
async fn startup_cleans_leftovers_of_previously_deleted_conversations_and_is_interrupt_safe() {
    let home = crate::test_support::TestTempDir::new("row2594-startup-leftovers");
    let config = test_config_in(&home);

    let (orphan_id, live_id, archived_id, orphan_blob, orphan_legacy) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (live, live_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-live", "wt-live"))
            .unwrap();
        let (archived, archived_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-arch", "wt-arch"))
            .unwrap();
        let (orphan, orphan_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-orphan", "wt-orphan"))
            .unwrap();
        let owner_user_id = live.owner_user_id().to_string();
        let archived_project_id = archived.project_id().to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

        populate_conversation_words(
            &router,
            live.id(),
            live_agent.id(),
            &owner_user_id,
            "liveobsidian31001",
        );
        populate_conversation_words(
            &router,
            archived.id(),
            archived_agent.id(),
            &owner_user_id,
            "archquartz31002",
        );

        // Archive `archived` project
        dispatch_as_owner(
            &router,
            LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
                project_id: archived_project_id,
            }),
        )
        .await
        .unwrap();

        // Simulate an older kernel that deleted `orphan` from active state without purging
        // history_events / public_history / outbox / brief / state.db / artifacts / legacy JSONL:
        let (orphan_blob, orphan_legacy) = populate_conversation_words(
            &router,
            orphan.id(),
            orphan_agent.id(),
            &owner_user_id,
            "legacyleftover84723",
        );
        // Write extra rows so an interrupted partial pass leaves work for the next start
        let history = router.runtime_state.owned.operational_history_store.clone();
        for idx in 0..5 {
            let entry = SessionHistoryEntry::user_prompt(
                orphan.id(),
                "att-1",
                orphan_agent.id(),
                format!("Extra leftover prompt {idx} legacyleftover84723"),
            );
            let ctx = HistoryEventTurnContext {
                public_history_owner_user_id: Some(owner_user_id.clone()),
                session_id: Some(orphan.id().to_string()),
                agent_id: Some(orphan_agent.id().to_string()),
                ..HistoryEventTurnContext::default()
            };
            history.append_transcript(&entry, ctx).unwrap();
        }
        // Remove orphan only from active session state by inserting an old-style unscrubbed
        // `session.deleted` event directly into state.db (simulating pre-Row-2594 delete).
        let state_conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        let old_payload = serde_json::json!({
            "session": orphan,
            "reason": "legacy_delete_before_2594"
        })
        .to_string();
        state_conn
            .execute(
                "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
                 VALUES (?1, 'session.deleted', ?2, 999999, ?3)",
                rusqlite::params!["evt-legacy-del", orphan.id(), old_payload],
            )
            .unwrap();
        drop(state_conn);

        (
            orphan.id().to_string(),
            live.id().to_string(),
            archived.id().to_string(),
            orphan_blob,
            orphan_legacy,
        )
    };

    // Simulate interruption mid-cleanup: run a tiny 2-row budget pass directly on OperationalHistoryStore
    {
        let op_store =
            crate::history::OperationalHistoryStore::open(config.operational_history_path())
                .unwrap();
        let surviving = std::collections::BTreeSet::from([live_id.clone(), archived_id.clone()]);
        let partial = op_store
            .purge_orphaned_sessions_bounded(&surviving, 2, std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            partial.purged_rows, 2,
            "interrupted pass should stop at row budget"
        );
        assert!(
            partial.has_more,
            "interrupted pass should report more work remaining"
        );
    }

    // Now start the kernel normally -> startup finishes cleaning ALL remaining leftovers safely
    let _rebooted = reboot_after_owner_release(config.clone()).await;

    let op_db = config.operational_history_path();
    let conn = rusqlite::Connection::open(&op_db).unwrap();
    let orphan_remaining: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [orphan_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        orphan_remaining, 0,
        "all orphaned history_events must be gone after startup"
    );
    let live_remaining: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [live_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(live_remaining >= 2, "live conversation must remain intact");
    let archived_remaining: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [archived_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        archived_remaining >= 2,
        "archived conversation must remain intact"
    );
    drop(conn);

    assert_eq!(
        count_db_and_wal_bytes(&op_db, "legacyleftover84723"),
        (0, 0),
        "leftover words must have 0 raw hits in operational.db and -wal after startup"
    );
    assert_eq!(
        count_db_and_wal_bytes(&config.durable_state_path(), "legacyleftover84723"),
        (0, 0),
        "leftover words must have 0 raw hits in state.db and -wal after startup"
    );
    assert_eq!(
        count_db_and_wal_bytes(
            &config.operational_artifact_index_path(),
            "legacyleftover84723"
        ),
        (0, 0),
        "leftover words must have 0 raw hits in operational-artifacts.db and -wal after startup"
    );
    assert!(
        !orphan_blob.exists(),
        "orphaned artifact blob must be removed on startup"
    );
    assert!(
        !orphan_legacy.exists(),
        "orphaned legacy transcript must be removed on startup"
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
            msg.contains("operational history") && msg.contains("injected disk failure"),
            "error must clearly state what remains and why: {msg}"
        );
        session.id().to_string()
    };

    // Once the fault clears and the kernel restarts, startup cleans the leftover automatically
    {
        let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        conn.execute_batch("DROP TRIGGER fail_row2594_delete;")
            .unwrap();
    }
    let _rebooted = reboot_after_owner_release(config.clone()).await;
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
        "startup must finish cleaning leftovers after earlier delete failure"
    );
    drop(conn);
    assert_eq!(
        count_db_and_wal_bytes(&config.operational_history_path(), "blockedpurge61904"),
        (0, 0),
        "words must be completely gone from operational.db and -wal after recovery start"
    );
}

#[tokio::test]
async fn large_database_does_not_hold_up_startup() {
    const SURVIVING_ROWS: usize = 50_000;
    const ORPHAN_ROWS: usize = 500;
    let home = crate::test_support::TestTempDir::new("row2594-large-db-startup");
    let config = test_config_in(&home);

    let live_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (live, live_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-large", "wt-large"))
            .unwrap();
        let live_id = live.id().to_string();
        let live_agent_id = live_agent.id().to_string();
        drop(app);

        // Bulk-insert 50,000 surviving rows + 500 orphaned rows directly into operational.db
        let mut conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO history_events (
                        event_id, sequence, timestamp_ms, kind, session_id, agent_id,
                        content, metadata_text, event_json
                    ) VALUES (?1, ?2, 1000, 'user_prompt', ?3, ?4, ?5, '', ?6)",
                )
                .unwrap();
            for seq in 1..=SURVIVING_ROWS {
                let event_id = format!("evt_live_{seq}");
                let json = format!(
                    "{{\"event_id\":\"{event_id}\",\"sequence\":{seq},\"timestamp_ms\":1000,\"session_id\":\"{live_id}\",\"agent_id\":\"{live_agent_id}\",\"kind\":\"user_prompt\",\"content\":\"live row {seq}\"}}"
                );
                stmt.execute(rusqlite::params![
                    event_id,
                    seq as i64,
                    &live_id,
                    &live_agent_id,
                    format!("live row {seq}"),
                    json,
                ])
                .unwrap();
            }
            for i in 1..=ORPHAN_ROWS {
                let seq = SURVIVING_ROWS + i;
                let event_id = format!("evt_orphan_{i}");
                let json = format!(
                    "{{\"event_id\":\"{event_id}\",\"sequence\":{seq},\"timestamp_ms\":1000,\"session_id\":\"deleted-orphan-room\",\"agent_id\":\"deleted-orphan-agent\",\"kind\":\"user_prompt\",\"content\":\"orphan_scale_token_55123 {i}\"}}"
                );
                stmt.execute(rusqlite::params![
                    event_id,
                    seq as i64,
                    "deleted-orphan-room",
                    "deleted-orphan-agent",
                    format!("orphan_scale_token_55123 {i}"),
                    json,
                ])
                .unwrap();
            }
        }
        tx.commit().unwrap();
        live_id
    };

    let started = std::time::Instant::now();
    let _rebooted = reboot_after_owner_release(config.clone()).await;
    let boot_ms = started.elapsed().as_millis();
    eprintln!(
        "ROW2594_LARGE_DB_STARTUP: surviving_rows={SURVIVING_ROWS} orphan_rows={ORPHAN_ROWS} boot_ms={boot_ms}"
    );
    assert!(
        boot_ms < 2_000,
        "startup on a {SURVIVING_ROWS}-row database must stay fast, took {boot_ms}ms"
    );

    let conn = rusqlite::Connection::open(config.operational_history_path()).unwrap();
    let surviving_after: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = ?1",
            [live_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(surviving_after, SURVIVING_ROWS as i64);
    let orphan_after: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id = 'deleted-orphan-room'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        orphan_after, 0,
        "all 500 orphaned rows must be cleaned on startup"
    );
    drop(conn);
    assert_eq!(
        count_db_and_wal_bytes(
            &config.operational_history_path(),
            "orphan_scale_token_55123"
        ),
        (0, 0),
        "invented orphan token must have 0 raw hits in operational.db and -wal"
    );
}
