// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The Room of an old deployment copy goes by itself, so what was written in it stays. Only what a person
//! deletes takes its words along.
use super::*;
use crate::artifacts::{OperationalArtifactStore, StoreArtifactRequest};
use crate::history::{AgentHandoffBrief, HistoryEventTurnContext, SessionHistoryEntry};
use crate::session::{PromptQueueItem, PromptStatus};
use rusqlite::{params, Connection};

/// Everything a Room can hold of a person, each with `word` in it.
struct Written {
    word: String,
    artifact: PathBuf,
    legacy: PathBuf,
}

fn write_words(
    harness: &LocalRouterTestHarness,
    config: &crate::DaemonConfig,
    session_id: &str,
    word: &str,
) -> Written {
    let runtime = harness.runtime_state();
    let session = runtime.fixture_session(session_id).unwrap();
    let agents = runtime.fixture_session_agents(session_id);
    let agent_id = agents[0].id();
    let history = harness.with_app(|app| app.operational_history_store());
    let run = format!("run-{word}");
    let context = HistoryEventTurnContext {
        public_history_owner_user_id: Some(DEFAULT_LOCAL_USER_ID.into()),
        session_id: Some(session_id.into()),
        agent_id: Some(agent_id.into()),
        prompt_id: Some(format!("prompt-{word}")),
        turn_id: Some(format!("prompt-{word}")),
        ..Default::default()
    };
    let events = [
        SessionHistoryEntry::user_prompt(
            session_id,
            "client",
            agent_id,
            format!("A received mail says {word}."),
        ),
        SessionHistoryEntry::provider_output(
            session_id,
            &run,
            Some(agent_id),
            TerminalOutputKind::ProviderOutput,
            Some(format!("answer-{word}")),
            format!("The answer about {word}."),
        ),
    ]
    .map(|entry| history.append_transcript(&entry, context.clone()).unwrap());
    history.enqueue_archive_events(&events).unwrap();
    history
        .save_agent_handoff_brief(
            session_id,
            agent_id,
            &AgentHandoffBrief {
                brief: format!("What was said about {word}"),
                covered_through_sequence: 10,
            },
        )
        .unwrap();
    {
        let _guard = history.lock_public_history().unwrap();
        history.flush_public_history_appends_locked().unwrap();
        history
            .advance_public_history_rebuild_locked(1_000)
            .unwrap();
    }

    let mut queued = session.clone();
    queued.mirror_agent_prompt_state(
        agent_id,
        None,
        std::collections::VecDeque::from([PromptQueueItem::new(
            format!("queued-{word}"),
            "client",
            agent_id,
            format!("Next, about {word}"),
            PromptStatus::Queued,
        )]),
    );
    crate::durable_prompt_state::append_durable_prompt_state_event(
        &runtime.owned.durable_state_store,
        &runtime.owned.prompt_state_owner,
        &queued,
        agent_id,
    )
    .unwrap();

    let state = Connection::open(config.durable_state_path()).unwrap();
    let row = |sql: &str, values: &[&dyn rusqlite::ToSql]| {
        state.execute(sql, values).unwrap();
    };
    row(
        "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,?2,?3,?4,?5)",
        params![
            format!("task-{word}"),
            session_id,
            agent_id,
            format!("prompt-{word}"),
            serde_json::json!({"original_turn": format!("A task about {word}")}).to_string()
        ],
    );
    row(
        "INSERT INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,?2,'peer',?3,?4)",
        params![
            session_id,
            agent_id,
            format!("message-{word}"),
            serde_json::json!({"message": format!("A message about {word}")}).to_string()
        ],
    );
    // A snooze belongs to a notice of the Room.
    row(
        "INSERT INTO person_inbox_notices
         (card_id,owner_user_id,session_id,agent_id,title,body,link,priority,created_at_ms,read,folded,dismissed)
         VALUES(?1,?2,?3,?4,?5,?5,NULL,'normal',1000,0,0,0)",
        params![
            format!("notice-{word}"),
            DEFAULT_LOCAL_USER_ID,
            session_id,
            agent_id,
            format!("A notice about {word}")
        ],
    );
    row(
        "INSERT INTO person_inbox_snoozes(owner_user_id,card_id,until_ms) VALUES(?1,?2,?3)",
        params![DEFAULT_LOCAL_USER_ID, format!("notice-{word}"), i64::MAX],
    );
    // What an agent outside this kernel has not fetched yet, and a question it was shown.
    row(
        "INSERT INTO agent_outside_identity VALUES(1,'this-kernel','this-machine') ON CONFLICT(singleton) DO NOTHING",
        params![],
    );
    let kernel: String = state
        .query_row(
            "SELECT kernel FROM agent_outside_identity WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    row(
        "INSERT INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload) VALUES('','outside',?1,?2,?3)",
        params![
            kernel,
            format!("outside-{word}"),
            serde_json::json!({"session_id": session_id, "summary": format!("Told outside: {word}")})
                .to_string()
        ],
    );
    row(
        "INSERT INTO agent_outside_interaction_history(sequence,subscription_id,payload) VALUES(?1,'outside',?2)",
        params![
            state.last_insert_rowid() + 1_000_000,
            serde_json::json!({
                "kernel": kernel, "session_id": session_id, "question": format!("Asked outside: {word}")
            })
            .to_string()
        ],
    );

    let source = config.durable_state_path().with_file_name(word);
    std::fs::write(&source, format!("A file about {word}")).unwrap();
    let artifact = OperationalArtifactStore::open(
        config.operational_artifact_root(),
        config.operational_artifact_index_path(),
    )
    .unwrap()
    .store_existing_file(StoreArtifactRequest {
        source_path: source,
        display_name: format!("{word}.txt"),
        source_kind: "prompt_attachment".into(),
        media_type: Some("text/plain".into()),
        enqueue_archive: true,
        session_id: Some(session_id.into()),
        attachment_id: Some("client".into()),
        workspace_id: Some(session.workspace_id().into()),
        worktree_path: Some(session.worktree_id().into()),
        metadata: BTreeMap::new(),
    })
    .unwrap()
    .operational_path;
    std::fs::create_dir_all(config.session_history_root()).unwrap();
    let legacy = config
        .session_history_root()
        .join(format!("{session_id}-{}.jsonl", session.created_at_ms()));
    std::fs::write(&legacy, format!("{{\"text\":\"Long ago: {word}\"}}\n")).unwrap();
    Written {
        word: word.into(),
        artifact,
        legacy,
    }
}

/// In which tables `word` is, with the number of rows.
fn tables_with(config: &crate::DaemonConfig, word: &str) -> BTreeMap<String, i64> {
    let mut found = BTreeMap::new();
    for path in [
        config.durable_state_path(),
        config.operational_history_path(),
        config.operational_artifact_index_path(),
    ] {
        let db = Connection::open(&path).unwrap();
        let names = |sql: &str| {
            db.prepare(sql)
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        // The search index is read as an index, below.
        for table in names(
            "SELECT name FROM sqlite_master WHERE type='table'
             AND sql NOT LIKE 'CREATE VIRTUAL%' AND name NOT LIKE 'public_history_fts%'",
        ) {
            let any_column = names(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .iter()
                .map(|column| format!("instr(CAST(\"{column}\" AS TEXT),?1)>0"))
                .collect::<Vec<_>>()
                .join(" OR ");
            let rows: i64 = db
                .query_row(
                    &format!("SELECT count(*) FROM \"{table}\" WHERE {any_column}"),
                    [word],
                    |row| row.get(0),
                )
                .unwrap();
            if rows > 0 {
                found.insert(table, rows);
            }
        }
    }
    let indexed: i64 = Connection::open(config.operational_history_path())
        .unwrap()
        .query_row(
            "SELECT count(*) FROM public_history_fts WHERE public_history_fts MATCH ?1",
            [word],
            |row| row.get(0),
        )
        .unwrap();
    if indexed > 0 {
        found.insert("public_history_fts".into(), indexed);
    }
    found
}

/// What the owner reads when they look for `word` in all their Rooms, by a query and by the search.
fn recalled(harness: &LocalRouterTestHarness, word: &str) -> Vec<(Option<String>, String)> {
    let read = |request| {
        let LocalDaemonResponse::RecallEvents { events, .. } = harness.dispatch(request).unwrap()
        else {
            panic!("the history should answer")
        };
        events
            .into_iter()
            .map(|event| (event.session_id, event.content.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let queried = read(LocalDaemonRequest::QueryRecall(QueryRecallRequest {
        text: Some(word.into()),
        ..Default::default()
    }));
    let searched = read(LocalDaemonRequest::SearchRecall(
        crate::local::SearchRecallRequest {
            query: word.into(),
            session_id: None,
            agent_id: None,
            provider: None,
            model: None,
            workflow_id: None,
            machine_id: None,
            repo_root: None,
            worktree_path: None,
            kind: None,
            after_sequence: None,
            limit: None,
        },
    ));
    assert_eq!(queried, searched, "the search finds what the query finds");
    queried
}

fn copy_installed(harness: &LocalRouterTestHarness) {
    harness.with_app(|app| {
        crate::durable_state::app_state::fixture_copy_installation(
            &app.durable_state_store(),
            DEFAULT_LOCAL_USER_ID,
            "copy",
            DEPLOYMENT,
            crate::durable_state::app_state::fixture_inbox_package(),
        )
    });
}

/// Every place a word was written in, so that no place is missed when one is renamed.
const PLACES: [&str; 12] = [
    "agent_inbox",
    "agent_outside_interaction_history",
    "agent_tasks",
    "artifact_archive_outbox",
    "artifacts",
    "durable_state_events",
    "history_agent_handoff_briefs",
    "history_archive_outbox",
    "history_events",
    "person_inbox_notices",
    "person_inbox_snoozes",
    "public_history_fts",
];

fn assert_words_stay(
    harness: &LocalRouterTestHarness,
    config: &crate::DaemonConfig,
    old_room: &str,
    written: &Written,
    before: &BTreeMap<String, i64>,
) {
    let word = &written.word;
    assert_eq!(
        recalled(harness, word),
        [
            (
                Some(old_room.to_owned()),
                format!("A received mail says {word}.")
            ),
            (
                Some(old_room.to_owned()),
                format!("The answer about {word}.")
            ),
        ],
        "the words of the old copy must stay readable"
    );
    let after = tables_with(config, word);
    for (table, rows) in before {
        // The notices of a Room that is gone went before, too; a snooze is nothing without its notice.
        if table.starts_with("person_inbox_") {
            continue;
        }
        // This masked second copy is read only by agents of a live Room, and it goes with the Room's
        // list of protected values, as in v0.1.2. Its messages stay in `history_events`.
        if ["public_history", "public_history_fts"].contains(&table.as_str()) {
            continue;
        }
        assert!(
            after.get(table).copied().unwrap_or(0) >= *rows,
            "`{table}` lost words of the old copy: {before:?} -> {after:?}"
        );
    }
    assert!(written.artifact.exists(), "the file of the old copy stays");
    assert!(written.legacy.exists(), "the old transcript stays");
    // Its record says what the Room was, not only that there was one.
    let record: String = Connection::open(config.durable_state_path())
        .unwrap()
        .query_row(
            "SELECT payload_json FROM durable_state_events WHERE kind='session.deleted' AND subject_id=?1",
            [old_room],
            |row| row.get(0),
        )
        .unwrap();
    let record: serde_json::Value = serde_json::from_str(&record).unwrap();
    assert!(
        record["session"]["workflows"]
            .as_array()
            .is_some_and(|workflows| !workflows.is_empty()),
        "the record of the old copy lost its workflow: {record}"
    );
}

fn check_old_copy_keeps_its_words(
    label: &str,
    retire: impl FnOnce(&LocalRouterTestHarness, Deployed),
) {
    let root = temp_root(label);
    let mut config = crate::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    let harness = harness_with_app_config(&root, config.clone());
    let deployed = deployed(&harness, label, true);
    copy_installed(&harness);
    let old_room = ensure(&harness, &deployed).unwrap().expect("a copy");
    let written = write_words(&harness, &config, &old_room, "zephyrinequokka74921");
    let before = tables_with(&config, &written.word);
    for place in PLACES {
        assert!(
            before.contains_key(place),
            "nothing in `{place}`: {before:?}"
        );
    }
    assert_eq!(recalled(&harness, &written.word).len(), 2);

    retire(&harness, deployed);

    assert!(
        harness.runtime_state().fixture_session(&old_room).is_err(),
        "the old copy is gone from view"
    );
    assert_words_stay(&harness, &config, &old_room, &written, &before);

    // Nor does the next start take them.
    drop(harness);
    let harness = LocalRouterTestHarness::with_config(config.clone());
    assert!(harness.runtime_state().fixture_session(&old_room).is_err());
    assert_words_stay(&harness, &config, &old_room, &written, &before);

    // The owner themselves can still delete them, by naming that Room.
    harness
        .dispatch(LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: old_room.clone(),
            workspace_id: None,
        }))
        .unwrap();
    assert_words_gone(&harness, &config, &written);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_words_of_an_old_copy_stay_when_the_next_release_replaces_it() {
    check_old_copy_keeps_its_words("copy-words-release", |harness, deployed| {
        approve(harness, &deployed, "release-2");
        ensure_release(harness, &deployed, "release-2")
            .unwrap()
            .expect("the next copy");
    });
}

#[test]
fn the_words_of_an_old_copy_stay_when_a_release_without_apps_removes_it() {
    check_old_copy_keeps_its_words("copy-words-no-apps", |harness, deployed| {
        let empty = format!("sha256:{}", "e".repeat(64));
        harness.runtime_state().fixture_record_release_app_plan(
            &deployed.graph.session_id,
            deployed.publication.id(),
            &empty,
            serde_json::json!({"schema": "chariox.publication-apps.v1", "apps": []}),
        );
        let next = Deployed {
            graph: deployed.graph,
            publication: deployed.publication,
            digest: empty,
        };
        assert_eq!(ensure_release(harness, &next, "release-2").unwrap(), None);
    });
}

/// Control: what a person deletes on purpose still takes its words along, everywhere.
#[test]
fn a_room_or_project_the_person_deletes_still_takes_its_words_along() {
    let config = crate::DaemonConfig::for_tests();
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let room = |label: &str| {
        let LocalDaemonResponse::SessionCreated { session, .. } = harness
            .dispatch(LocalDaemonRequest::CreateSession(
                harness.fixture_session_request(label),
            ))
            .unwrap()
        else {
            panic!("a Room")
        };
        session
    };
    let (alone, in_project) = (room("deleted-room"), room("deleted-project"));
    assert_ne!(alone.project_id(), in_project.project_id());
    let written = [
        (&alone, "cobaltalbatross88314"),
        (&in_project, "ambernarwhal51209"),
    ]
    .map(|(session, word)| write_words(&harness, &config, session.id(), word));
    for one in &written {
        let before = tables_with(&config, &one.word);
        for place in PLACES {
            assert!(
                before.contains_key(place),
                "nothing in `{place}`: {before:?}"
            );
        }
    }

    harness
        .dispatch(LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: alone.id().into(),
            workspace_id: None,
        }))
        .unwrap();
    assert_words_gone(&harness, &config, &written[0]);
    assert!(!tables_with(&config, &written[1].word).is_empty());
    harness
        .dispatch(LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
            project_id: in_project.project_id().to_string(),
        }))
        .unwrap();
    assert_words_gone(&harness, &config, &written[1]);
}

fn assert_words_gone(
    harness: &LocalRouterTestHarness,
    config: &crate::DaemonConfig,
    written: &Written,
) {
    assert_eq!(tables_with(config, &written.word), BTreeMap::new());
    assert!(recalled(harness, &written.word).is_empty());
    assert!(!written.artifact.exists() && !written.legacy.exists());
}
