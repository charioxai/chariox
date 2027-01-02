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
    let ended = harness
        .runtime_state()
        .fixture_session(old_room)
        .expect("retired hidden copy stays recorded as Ended");
    assert_eq!(ended.status(), crate::session::SessionStatus::Ended);
    assert!(ended.is_hidden());
    let LocalDaemonResponse::SessionsListed { sessions } = harness
        .dispatch(LocalDaemonRequest::ListSessions(
            crate::local::ListSessionsRequest,
        ))
        .unwrap()
    else {
        panic!("expected SessionsListed")
    };
    assert!(
        sessions.iter().all(|session| session.id() != old_room),
        "retired hidden copy must stay out of the Room list"
    );
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: old_room.to_owned(),
                agent_ids: None,
                latest_prompt_count: Some(10),
                cursor: None,
                after_sequence: None,
                include_prefetched_content: true,
            },
        ))
        .unwrap()
    else {
        panic!("expected SessionHistoryOutline")
    };
    let outline_json = serde_json::to_string(&agents).unwrap();
    assert!(
        outline_json.contains(word),
        "retired hidden copy must remain readable via GetSessionHistoryOutline: {outline_json}"
    );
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
        assert!(
            after.get(table).copied().unwrap_or(0) >= *rows,
            "`{table}` lost words of the old copy: {before:?} -> {after:?}"
        );
    }
    assert!(written.artifact.exists(), "the file of the old copy stays");
    assert!(written.legacy.exists(), "the old transcript stays");
    // Its retired record says what the Room was, not only that there was one.
    let record: String = Connection::open(config.durable_state_path())
        .unwrap()
        .query_row(
            "SELECT payload FROM retired_sessions WHERE session_id=?1",
            [old_room],
            |row| row.get(0),
        )
        .unwrap();
    let record: serde_json::Value = serde_json::from_str(&record).unwrap();
    assert!(
        record["workflows"]
            .as_array()
            .is_some_and(|workflows| !workflows.is_empty()),
        "the retired record of the old copy lost its workflow: {record}"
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

    assert_words_stay(&harness, &config, &old_room, &written, &before);

    // Nor does the next start take them.
    drop(harness);
    let harness = LocalRouterTestHarness::with_config(config.clone());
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

#[test]
fn deleting_the_workflow_removes_its_live_and_retired_hidden_copies_and_words() {
    let root = temp_root("copy-words-del-wf");
    let mut config = crate::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    let harness = harness_with_app_config(&root, config.clone());
    let deployed = deployed(&harness, "copy-words-del-wf", true);
    copy_installed(&harness);

    let first_copy = ensure(&harness, &deployed).unwrap().expect("first copy");
    let written_first = write_words(&harness, &config, &first_copy, "saffronibis28361");
    let before_first = tables_with(&config, &written_first.word);

    approve(&harness, &deployed, "release-2");
    let second_copy = ensure_release(&harness, &deployed, "release-2")
        .unwrap()
        .expect("second copy");
    let written_second = write_words(&harness, &config, &second_copy, "indigootter28362");

    // First copy is retired (`Ended`) and keeps its words; second copy is live.
    assert_words_stay(
        &harness,
        &config,
        &first_copy,
        &written_first,
        &before_first,
    );
    assert_ne!(
        harness
            .runtime_state()
            .fixture_session(&second_copy)
            .unwrap()
            .status(),
        crate::session::SessionStatus::Ended
    );

    // Deleting the workflow purges BOTH the retired hidden copy and the live hidden copy.
    harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: deployed.graph.session_id.clone(),
                origin_client_id: "owner-client".into(),
                op_id: "remove-wf-2836".into(),
                op: crate::local::WorkflowDesignOp::WorkflowRemove {
                    workflow_id: deployed.graph.workflow_id.clone(),
                },
            },
        ))
        .unwrap();

    assert!(harness
        .runtime_state()
        .fixture_session(&first_copy)
        .is_err());
    assert!(harness
        .runtime_state()
        .fixture_session(&second_copy)
        .is_err());
    assert_words_gone(&harness, &config, &written_first);
    assert_words_gone(&harness, &config, &written_second);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deleting_the_source_room_removes_its_live_and_retired_hidden_copies_and_words() {
    let root = temp_root("copy-words-del-room");
    let mut config = crate::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    let harness = harness_with_app_config(&root, config.clone());
    let deployed = deployed(&harness, "copy-words-del-room", true);
    copy_installed(&harness);

    let first_copy = ensure(&harness, &deployed).unwrap().expect("first copy");
    let written_first = write_words(&harness, &config, &first_copy, "vermilionwren28363");
    let before_first = tables_with(&config, &written_first.word);

    approve(&harness, &deployed, "release-2");
    let second_copy = ensure_release(&harness, &deployed, "release-2")
        .unwrap()
        .expect("second copy");
    let written_second = write_words(&harness, &config, &second_copy, "ceruleanlynx28364");

    assert_words_stay(
        &harness,
        &config,
        &first_copy,
        &written_first,
        &before_first,
    );

    // Deleting the source Room purges BOTH the retired and live hidden deployment copies.
    harness
        .dispatch(LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: deployed.graph.session_id.clone(),
            workspace_id: None,
        }))
        .unwrap();

    assert!(harness
        .runtime_state()
        .fixture_session(&first_copy)
        .is_err());
    assert!(harness
        .runtime_state()
        .fixture_session(&second_copy)
        .is_err());
    assert_words_gone(&harness, &config, &written_first);
    assert_words_gone(&harness, &config, &written_second);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn retiring_twice_and_restarting_mid_retire_end_in_the_same_ended_state_keeping_words() {
    let root = temp_root("copy-words-idempotent");
    let mut config = crate::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    let harness = harness_with_app_config(&root, config.clone());
    let deployed = deployed(&harness, "copy-words-idempotent", true);
    copy_installed(&harness);

    let first_copy = ensure(&harness, &deployed).unwrap().expect("first copy");
    let written_first = write_words(&harness, &config, &first_copy, "ochrefalcon28365");
    let before_first = tables_with(&config, &written_first.word);

    // Retire once, then retire a second time: idempotent, same Ended state and words kept.
    {
        let runtime = harness.runtime_state();
        harness
            .block_on_test_task(
                runtime.remove_deployment_app_copy(DEFAULT_LOCAL_USER_ID, DEPLOYMENT),
            )
            .unwrap();
        harness
            .block_on_test_task(
                runtime.remove_deployment_app_copy(DEFAULT_LOCAL_USER_ID, DEPLOYMENT),
            )
            .unwrap();
    }
    assert_words_stay(
        &harness,
        &config,
        &first_copy,
        &written_first,
        &before_first,
    );

    // Re-install a fresh copy App and materialize a second copy for release-2, then simulate a
    // restart mid-retire: the source publication is marked stopped, before the copy session is ended.
    harness.with_app(|app| {
        crate::durable_state::app_state::fixture_copy_installation(
            &app.durable_state_store(),
            DEFAULT_LOCAL_USER_ID,
            "copy-2",
            DEPLOYMENT,
            crate::durable_state::app_state::fixture_inbox_package(),
        )
    });
    approve(&harness, &deployed, "release-2");
    let second_copy = ensure_release(&harness, &deployed, "release-2")
        .unwrap()
        .expect("second copy");
    let written_second = write_words(&harness, &config, &second_copy, "jadeheron28366");
    let before_second = tables_with(&config, &written_second.word);
    harness.runtime_state().fixture_mark_publication_deployment(
        &deployed.graph.session_id,
        deployed.publication.id(),
        serde_json::json!({
            "kind": "local_runtime",
            "status": "stopped",
            "desired_state": "stopped",
        }),
    );
    crate::runtime::state::workflow_publication_runtime_lifecycle::persist_publication_deployment(
        &harness.runtime_state(),
        &deployed.graph.session_id,
    )
    .unwrap();

    // Restart the kernel while `second_copy` is still live and let orphan reconcile finish retiring.
    drop(harness);
    let harness = LocalRouterTestHarness::with_config(config.clone());
    harness.runtime_state().app_control().fixture_app_storage();
    let restarted_runtime = harness.runtime_state();
    harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &restarted_runtime,
        ),
    );
    // Running reconcile a second time stays idempotent.
    harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &restarted_runtime,
        ),
    );

    assert_words_stay(
        &harness,
        &config,
        &first_copy,
        &written_first,
        &before_first,
    );
    assert_words_stay(
        &harness,
        &config,
        &second_copy,
        &written_second,
        &before_second,
    );
    drop(restarted_runtime);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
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

fn approve_for(
    harness: &LocalRouterTestHarness,
    session_id: &str,
    publication_id: &str,
    deployment_id: &str,
    release_id: &str,
    package_digest: &str,
) {
    let request_id = format!("consent-{deployment_id}-{release_id}");
    let request = || match harness
        .dispatch(LocalDaemonRequest::PrepareDeploymentApps(
            crate::local::PrepareDeploymentAppsRequest {
                session_id: session_id.to_owned(),
                request_id: request_id.clone(),
                publication_ref: publication_id.to_owned(),
                deployment_id: deployment_id.to_owned(),
                release_id: release_id.to_owned(),
                package_digest: package_digest.to_owned(),
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::DeploymentAppsConsent { consent } => consent,
        response => panic!("unexpected response: {response:?}"),
    };
    let asked = request();
    if asked.status == crate::local::DeploymentAppsConsentStatus::Approved {
        return;
    }
    harness
        .dispatch(LocalDaemonRequest::RespondToInteraction(
            crate::local::RespondToInteractionRequest {
                session_id: session_id.to_owned(),
                interaction_id: asked.interaction_id,
                choice_id: "approve".into(),
                custom_reply: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
                username: None,
            },
        ))
        .unwrap();
    for _ in 0..200 {
        if request().status == crate::local::DeploymentAppsConsentStatus::Approved {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the consent was not recorded for {deployment_id}");
}

struct RetiredAndLiveCopies {
    root: PathBuf,
    config: crate::DaemonConfig,
    harness: LocalRouterTestHarness,
    source_session_id: String,
    project_id: String,
    workflow_id: String,
    retired_pub_id: String,
    live_pub_id: String,
    retired_copy_id: String,
    live_copy_id: String,
    written_retired: Written,
    written_live: Written,
}

/// Sets up a source Room + workflow that owns TWO App-bound publications:
/// 1) `pub1` materialized, given real words, disabled, retired across a REAL kernel restart (so
///    `retired_copy_id` lives only in `retired_sessions` with `SessionStatus::Ended`);
/// 2) `pub2` published on the same workflow after restart, materialized as a live hidden copy, and
///    given real words.
fn setup_retired_after_restart_and_live_copies(
    label: &str,
    word_retired: &str,
    word_live: &str,
) -> RetiredAndLiveCopies {
    let root = temp_root(label);
    let mut config = crate::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    let harness = harness_with_app_config(&root, config.clone());
    let dep1 = deployed(&harness, label, true);
    copy_installed(&harness);

    let retired_copy_id = ensure(&harness, &dep1).unwrap().expect("first copy");
    let written_retired = write_words(&harness, &config, &retired_copy_id, word_retired);
    let before_retired = tables_with(&config, &written_retired.word);
    for place in PLACES {
        assert!(
            before_retired.contains_key(place),
            "nothing in `{place}`: {before_retired:?}"
        );
    }

    // Disable pub1 and pump so its copy retires as `Ended` while keeping all words.
    harness
        .dispatch(LocalDaemonRequest::DisableWorkflowPublication(
            crate::local::DisableWorkflowPublicationRequest {
                session_id: dep1.graph.session_id.clone(),
                publication_ref: dep1.publication.id().into(),
            },
        ))
        .expect("disable pub1");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while harness
        .runtime_state()
        .fixture_session(&retired_copy_id)
        .is_ok_and(|session| session.status() != crate::session::SessionStatus::Ended)
        && std::time::Instant::now() < deadline
    {
        harness.pump_transport_runtime();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_words_stay(
        &harness,
        &config,
        &retired_copy_id,
        &written_retired,
        &before_retired,
    );

    let source_session_id = dep1.graph.session_id.clone();
    let project_id = harness
        .runtime_state()
        .fixture_session(&source_session_id)
        .unwrap()
        .project_id()
        .to_owned();
    let workflow_id = dep1.graph.workflow_id.clone();
    let retired_pub_id = dep1.publication.id().to_owned();
    let graph = dep1.graph;

    // Real kernel restart: `retired_copy_id` now lives solely in `retired_sessions` (`Ended`).
    drop(harness);
    let harness = LocalRouterTestHarness::with_config(config.clone());
    harness.runtime_state().app_control().fixture_app_storage();
    assert_words_stay(
        &harness,
        &config,
        &retired_copy_id,
        &written_retired,
        &before_retired,
    );

    // Publish a second App-bound publication on the same workflow and materialize a live copy.
    let pub2 = publish(&harness, &graph, &format!("{label}-pub2"), "event_based");
    harness
        .dispatch(LocalDaemonRequest::ConfigureAppAutomation(
            ConfigureAppAutomationRequest {
                installation_id: "installed".into(),
                automation_id: "reminders-2".into(),
                expected_revision: 0,
                event_name: "changed".into(),
                session_id: source_session_id.clone(),
                publication_ref: pub2.id().into(),
                queue_ref: None,
                scheduled: false,
            },
        ))
        .expect("configure automation for pub2");
    let (digest2, _) = export(&harness, &graph, pub2.id()).expect("export pub2");
    let dep2 = "deployment-2";
    approve_for(
        &harness,
        &source_session_id,
        pub2.id(),
        dep2,
        RELEASE,
        &digest2,
    );
    harness.with_app(|app| {
        crate::durable_state::app_state::fixture_copy_installation(
            &app.durable_state_store(),
            DEFAULT_LOCAL_USER_ID,
            "copy-2",
            dep2,
            crate::durable_state::app_state::fixture_inbox_package(),
        )
    });
    let runtime = harness.runtime_state();
    let live_copy_id = harness
        .block_on_test_task(runtime.fixture_ensure_deployment_app_copy(
            &source_session_id,
            pub2.id(),
            dep2,
            RELEASE,
            &digest2,
        ))
        .unwrap()
        .expect("live copy");
    drop(runtime);

    let written_live = write_words(&harness, &config, &live_copy_id, word_live);
    let before_live = tables_with(&config, &written_live.word);
    for place in PLACES {
        assert!(
            before_live.contains_key(place),
            "nothing in `{place}`: {before_live:?}"
        );
    }
    assert_ne!(
        harness
            .runtime_state()
            .fixture_session(&live_copy_id)
            .unwrap()
            .status(),
        crate::session::SessionStatus::Ended
    );

    RetiredAndLiveCopies {
        root,
        config,
        harness,
        source_session_id,
        project_id,
        workflow_id,
        retired_pub_id,
        live_pub_id: pub2.id().to_owned(),
        retired_copy_id,
        live_copy_id,
        written_retired,
        written_live,
    }
}

fn dispatch_under_live_pump(
    harness: &LocalRouterTestHarness,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, crate::DaemonError> {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pump_stop = std::sync::Arc::clone(&stop);
    let pump_runtime = harness.runtime_state();
    let pumper = harness.spawn_test_task(async move {
        while !pump_stop.load(std::sync::atomic::Ordering::Acquire) {
            pump_runtime.pump_transport_runtime().await;
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    });
    let result = harness.dispatch(request);
    stop.store(true, std::sync::atomic::Ordering::Release);
    harness.block_on_test_task(pumper).unwrap();
    result
}

fn verify_explicit_delete_with_failure_and_next_start_recovery(
    label: &str,
    word_retired: &str,
    word_live: &str,
    delete_request: impl Fn(&RetiredAndLiveCopies) -> LocalDaemonRequest,
) {
    // Part 1: Normal delete under an active maintenance pump (reconciling orphaned copies
    // concurrently) succeeds cleanly and purges BOTH retired and live copies and all their words.
    {
        let setup = setup_retired_after_restart_and_live_copies(
            &format!("{label}-race"),
            &format!("{word_retired}a"),
            &format!("{word_live}a"),
        );
        let req = delete_request(&setup);
        dispatch_under_live_pump(&setup.harness, req)
            .expect("explicit delete with retired + live copies must succeed under live pump");
        assert!(setup
            .harness
            .runtime_state()
            .fixture_session(&setup.retired_copy_id)
            .is_err());
        assert!(setup
            .harness
            .runtime_state()
            .fixture_session(&setup.live_copy_id)
            .is_err());
        assert_words_gone(&setup.harness, &setup.config, &setup.written_retired);
        assert_words_gone(&setup.harness, &setup.config, &setup.written_live);
        let root = setup.root;
        drop(setup.harness);
        let _ = std::fs::remove_dir_all(root);
    }

    // Part 2: If the retired copy really cannot be deleted right now (blocking directory at its
    // legacy history path), the delete must still purge the live sibling copy and its words,
    // must NOT report "done" (returns Err), and the next kernel start must finish purging the
    // failed retired copy once the obstacle clears.
    {
        let setup = setup_retired_after_restart_and_live_copies(
            &format!("{label}-fail"),
            &format!("{word_retired}b"),
            &format!("{word_live}b"),
        );
        let blocker = setup
            .config
            .session_history_root()
            .join(format!("{}.jsonl", setup.retired_copy_id));
        std::fs::create_dir_all(&blocker).unwrap();

        let req = delete_request(&setup);
        let err = setup
            .harness
            .dispatch(req)
            .expect_err("explicit delete must fail when a copy cannot be deleted");
        assert!(
            !matches!(err, crate::DaemonError::SessionNotFound { .. }),
            "real delete failure must not be misreported as SessionNotFound: {err:?}"
        );
        // The sibling live copy MUST NOT be skipped when the retired copy fails mid-loop.
        assert!(
            setup
                .harness
                .runtime_state()
                .fixture_session(&setup.live_copy_id)
                .is_err(),
            "live sibling copy must still be deleted when retired copy fails"
        );
        assert_words_gone(&setup.harness, &setup.config, &setup.written_live);

        // Clear the obstacle, leave a real leftover file for the failed retired copy, and restart
        // the kernel: the next start must detect the incomplete deployment-copy purge and erase it.
        std::fs::remove_dir(&blocker).unwrap();
        let leftover = setup
            .config
            .session_history_root()
            .join(format!("{}-leftover.jsonl", setup.retired_copy_id));
        std::fs::write(
            &leftover,
            format!(
                "{{\"text\":\"Leftover: {}\"}}\n",
                setup.written_retired.word
            ),
        )
        .unwrap();
        assert!(leftover.exists());
        let config = setup.config;
        let written_retired = setup.written_retired;
        let written_live = setup.written_live;
        let root = setup.root;
        drop(setup.harness);

        let restarted = LocalRouterTestHarness::with_config(config.clone());
        restarted
            .runtime_state()
            .app_control()
            .fixture_app_storage();
        restarted.pump_transport_runtime();
        assert!(
            !leftover.exists(),
            "next kernel start must finish purging the failed deployment copy's leftover words"
        );
        assert_words_gone(&restarted, &config, &written_retired);
        assert_words_gone(&restarted, &config, &written_live);
        drop(restarted);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn deleting_workflow_with_post_restart_retired_and_live_copies_purges_all_and_recovers() {
    verify_explicit_delete_with_failure_and_next_start_recovery(
        "copy-del-wf-postrestart",
        "crimsonibis49441",
        "cobaltotter49442",
        |setup| {
            LocalDaemonRequest::ApplyWorkflowDesignOp(crate::local::ApplyWorkflowDesignOpRequest {
                session_id: setup.source_session_id.clone(),
                origin_client_id: "owner-client".into(),
                op_id: "remove-wf-4944".into(),
                op: crate::local::WorkflowDesignOp::WorkflowRemove {
                    workflow_id: setup.workflow_id.clone(),
                },
            })
        },
    );
}

#[test]
fn deleting_source_room_with_post_restart_retired_and_live_copies_purges_all_and_recovers() {
    verify_explicit_delete_with_failure_and_next_start_recovery(
        "copy-del-room-postrestart",
        "vermilionjay49443",
        "ceruleankite49444",
        |setup| {
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: setup.source_session_id.clone(),
                workspace_id: None,
            })
        },
    );
}

#[test]
fn deleting_project_with_post_restart_retired_and_live_copies_purges_all_and_recovers() {
    verify_explicit_delete_with_failure_and_next_start_recovery(
        "copy-del-proj-postrestart",
        "ambercrane49445",
        "jadeheron49446",
        |setup| {
            LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
                project_id: setup.project_id.clone(),
            })
        },
    );
}

#[test]
fn concurrent_delete_deployment_copies_ignores_already_gone_copy_and_deletes_live_sibling() {
    let setup = setup_retired_after_restart_and_live_copies(
        "copy-del-concurrent",
        "ochrelark49447",
        "indigowren49448",
    );
    // Remove the workflow from the source Room so orphan reconciliation also targets both copies.
    setup
        .harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: setup.source_session_id.clone(),
                origin_client_id: "owner-client".into(),
                op_id: "remove-wf-4944-conc".into(),
                op: crate::local::WorkflowDesignOp::WorkflowRemove {
                    workflow_id: setup.workflow_id.clone(),
                },
            },
        ))
        .expect("workflow remove succeeds");
    // Re-running delete_deployment_copies_for_publications after copies are already gone is no error.
    let pubs = vec![
        (
            DEFAULT_LOCAL_USER_ID.to_owned(),
            setup.retired_pub_id.clone(),
        ),
        (DEFAULT_LOCAL_USER_ID.to_owned(), setup.live_pub_id.clone()),
    ];
    let runtime = setup.harness.runtime_state();
    setup
        .harness
        .block_on_test_task(runtime.delete_deployment_copies_for_publications(&pubs))
        .expect("deleting already-gone copies must not fail");
    drop(runtime);

    // Also test a live concurrent race directly between `delete_deployment_copies_for_publications`
    // and `remove_orphaned_deployment_copies` on a fresh retired+live pair.
    let root1 = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root1);

    let setup2 = setup_retired_after_restart_and_live_copies(
        "copy-del-join",
        "saffrondove49449",
        "tealsparrow49440",
    );
    let pubs2 = vec![
        (
            DEFAULT_LOCAL_USER_ID.to_owned(),
            setup2.retired_pub_id.clone(),
        ),
        (DEFAULT_LOCAL_USER_ID.to_owned(), setup2.live_pub_id.clone()),
    ];
    let r1 = setup2.harness.runtime_state();
    let r2 = setup2.harness.runtime_state();
    let (res1, res2) = setup2.harness.block_on_test_task(async move {
        tokio::join!(
            r1.delete_deployment_copies_for_publications(&pubs2),
            r2.delete_deployment_copies_for_publications(&pubs2),
        )
    });
    res1.expect("first concurrent copy delete must succeed without SessionNotFound");
    res2.expect("second concurrent copy delete must succeed without SessionNotFound");
    assert_words_gone(&setup2.harness, &setup2.config, &setup2.written_retired);
    assert_words_gone(&setup2.harness, &setup2.config, &setup2.written_live);
    let root2 = setup2.root;
    drop(setup2.harness);
    let _ = std::fs::remove_dir_all(root2);
}

#[test]
fn failed_app_uninstall_retains_copy_session_for_retry_while_deleting_independent_copy() {
    let setup = setup_retired_after_restart_and_live_copies(
        "copy-del-uninstall-retry",
        "coralhawk49441",
        "amberfinch49442",
    );
    let pubs = vec![
        (
            DEFAULT_LOCAL_USER_ID.to_owned(),
            setup.retired_pub_id.clone(),
        ),
        (DEFAULT_LOCAL_USER_ID.to_owned(), setup.live_pub_id.clone()),
    ];

    // Inject a transient SQLite failure when uninstalling the live deployment's App copy
    // installation, while the already-retired copy has no App installation left to uninstall.
    let db = rusqlite::Connection::open(setup.config.durable_state_path()).expect("open state db");
    let live_installations: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM app_installation_deployments",
            [],
            |r| r.get(0),
        )
        .expect("count live deployment app copies");
    assert!(
        live_installations > 0,
        "live deployment must have at least one App copy installation to exercise uninstall failure"
    );
    db.execute_batch(
        "CREATE TRIGGER test_fail_live_copy_uninstall_del
         BEFORE DELETE ON app_installations
         WHEN EXISTS (SELECT 1 FROM app_installation_deployments d WHERE d.installation_id = OLD.installation_id)
         BEGIN SELECT RAISE(ABORT, 'simulated app uninstall failure'); END;
         CREATE TRIGGER test_fail_live_copy_uninstall_upd
         BEFORE UPDATE ON app_installations
         WHEN EXISTS (SELECT 1 FROM app_installation_deployments d WHERE d.installation_id = OLD.installation_id)
         BEGIN SELECT RAISE(ABORT, 'simulated app uninstall failure'); END;",
    )
    .expect("install uninstall-failure triggers");
    drop(db);

    let runtime = setup.harness.runtime_state();
    let first = setup
        .harness
        .block_on_test_task(runtime.delete_deployment_copies_for_publications(&pubs));
    assert!(
        first.is_err(),
        "copy deletion must report an error when App uninstall fails"
    );
    // Independent retired copy (no App left to uninstall) was deleted cleanly,
    // while the live copy whose App uninstall failed MUST remain as a retry target.
    assert!(
        runtime.fixture_session(&setup.retired_copy_id).is_err(),
        "independent copy whose uninstall succeeded must still be deleted"
    );
    assert!(
        runtime.fixture_session(&setup.live_copy_id).is_ok(),
        "copy session whose App uninstall failed must stay retained for retry"
    );
    drop(runtime);

    // Clear the injected failure and retry: the retained copy now completes uninstall and deletion.
    let db = rusqlite::Connection::open(setup.config.durable_state_path()).expect("open state db");
    db.execute_batch(
        "DROP TRIGGER test_fail_live_copy_uninstall_del;
         DROP TRIGGER test_fail_live_copy_uninstall_upd;",
    )
    .expect("drop uninstall-failure triggers");
    drop(db);
    let runtime = setup.harness.runtime_state();
    setup
        .harness
        .block_on_test_task(runtime.delete_deployment_copies_for_publications(&pubs))
        .expect("retry after App uninstall recovers must succeed");
    assert!(
        runtime.fixture_session(&setup.live_copy_id).is_err(),
        "retained copy session must be deleted once App uninstall succeeds"
    );
    drop(runtime);
    assert_words_gone(&setup.harness, &setup.config, &setup.written_retired);
    assert_words_gone(&setup.harness, &setup.config, &setup.written_live);

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reconcile_without_delete_mark_keeps_words_when_source_room_is_absent_or_restored() {
    // Simulates both:
    // - a Room set aside at start by #5057 (absent from open and closed session stores, with NO
    //   durable `session.deleted` mark), and
    // - a Room brought back (`restore_ended_room`) between two unlocked open/closed reads.
    // Without a positive `session.deleted` or removed-publication mark, background reconcile must
    // NEVER delete any copy's words for good (retired copies stay untouched; live copies are at
    // most retired keeping all words).
    let setup = setup_retired_after_restart_and_live_copies(
        "row2836-setaside-or-restore",
        "setasideretiredword",
        "setasideliveword",
    );
    let before_retired = tables_with(&setup.config, &setup.written_retired.word);
    let before_live = tables_with(&setup.config, &setup.written_live.word);
    let runtime = setup.harness.runtime_state();
    // Remove the source Room from the in-memory store WITHOUT writing `session.deleted` (and it
    // is not in `retired_sessions`), exactly matching a set-aside Room or a restore race window.
    let _ = runtime
        .owned
        .session_store
        .remove_restored_session(&setup.source_session_id);
    setup.harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &runtime,
        ),
    );
    drop(runtime);

    // Neither copy's words may be deleted without a positive delete mark.
    assert_words_stay(
        &setup.harness,
        &setup.config,
        &setup.retired_copy_id,
        &setup.written_retired,
        &before_retired,
    );
    assert_words_stay(
        &setup.harness,
        &setup.config,
        &setup.live_copy_id,
        &setup.written_live,
        &before_live,
    );

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reconcile_hard_stop_after_session_deleted_mark_finishes_copy_deletion_on_restart() {
    // Simulates a hard stop immediately after `session.deleted` is durably written for the source
    // Room, BEFORE `delete_deployment_copies_for_publications_locked` could run. On restart, the
    // stored `session.deleted` mark provides positive proof and finishes deleting both retired and
    // live copies with all their words.
    let setup = setup_retired_after_restart_and_live_copies(
        "row2836-hardstop-after-delete-mark",
        "hardstopretiredword",
        "hardstopliveword",
    );
    let runtime = setup.harness.runtime_state();
    let source_snapshot = runtime
        .owned
        .session_store
        .get_session(&setup.source_session_id)
        .expect("source session present before simulated hard stop");
    runtime
        .owned
        .durable_state_store
        .persist_session_deleted(&source_snapshot, "user_delete_session")
        .expect("write durable session.deleted mark for source Room");
    let _ = runtime
        .owned
        .session_store
        .remove_restored_session(&setup.source_session_id);
    // Simulate fresh kernel boot where `deleted_deployment_copy_purge_pending` starts true.
    runtime
        .owned
        .deleted_deployment_copy_purge_pending
        .store(true, std::sync::atomic::Ordering::Release);
    setup.harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &runtime,
        ),
    );
    assert!(
        runtime.fixture_session(&setup.retired_copy_id).is_err(),
        "retired copy of deleted source Room must be deleted on recovery"
    );
    assert!(
        runtime.fixture_session(&setup.live_copy_id).is_err(),
        "live copy of deleted source Room must be deleted on recovery"
    );
    drop(runtime);

    assert_words_gone(&setup.harness, &setup.config, &setup.written_retired);
    assert_words_gone(&setup.harness, &setup.config, &setup.written_live);

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reconcile_pump_does_not_decode_500_closed_rooms() {
    // With 500 closed Rooms in `retired_sessions`, the steady-state background reconcile pump
    // (every 0.5-5 s) must NOT call `ended_sessions()` or touch SQLite to decode archived Rooms.
    let setup = setup_retired_after_restart_and_live_copies(
        "row2836-500-closed-rooms",
        "perf500retiredword",
        "perf500liveword",
    );
    let runtime = setup.harness.runtime_state();
    let template = runtime
        .owned
        .session_store
        .get_session(&setup.source_session_id)
        .expect("template session");
    let host_daemon_id = template.host_daemon_id().to_owned();
    let db = rusqlite::Connection::open(setup.config.durable_state_path()).expect("open state db");
    let tx = db.unchecked_transaction().expect("begin tx");
    let template_json = serde_json::to_value(template.durable_runtime_snapshot()).unwrap();
    for i in 0..500 {
        let sid = format!("closed-room-{i:04}");
        let mut obj = template_json.clone();
        obj["id"] = serde_json::Value::String(sid.clone());
        obj["status"] = serde_json::Value::String("Ended".into());
        let payload = serde_json::to_string(&obj).unwrap();
        tx.execute(
            "INSERT INTO retired_sessions(owner_id, session_id, project_id, payload) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![&host_daemon_id, &sid, "proj-closed", &payload],
        )
        .expect("insert closed room");
    }
    tx.commit().expect("commit 500 closed rooms");
    drop(db);

    // Clear the startup-only purge flag so we measure the steady-state 0.5-5 s background pump.
    runtime
        .owned
        .deleted_deployment_copy_purge_pending
        .store(false, std::sync::atomic::Ordering::Release);

    let reads_before = crate::durable_state::DurableKernelStateStore::lock_read_count();
    let started = std::time::Instant::now();
    setup.harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &runtime,
        ),
    );
    let elapsed = started.elapsed();
    let reads_after = crate::durable_state::DurableKernelStateStore::lock_read_count();
    assert_eq!(
        reads_after.saturating_sub(reads_before),
        0,
        "steady-state background reconcile pump must not read/decode 500 closed Rooms from SQLite (elapsed={elapsed:?})"
    );
    drop(runtime);

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reconcile_hard_stop_after_workflow_remove_mark_finishes_copy_deletion_on_restart() {
    // Simulates a hard stop right after `WorkflowRemove` writes its durable
    // `workflow.publications_deleted` mark, BEFORE `delete_deployment_copies_for_publications_locked`
    // completes. On restart, the stored mark provides positive proof and deletes both retired and
    // live copies with all their words.
    let setup = setup_retired_after_restart_and_live_copies(
        "row2836-hardstop-after-wf-remove",
        "wfremovehardstopretiredword",
        "wfremovehardstopliveword",
    );
    let runtime = setup.harness.runtime_state();
    let owner_id = runtime
        .owned
        .session_store
        .get_session(&setup.source_session_id)
        .expect("source session")
        .owner_user_id()
        .to_owned();
    runtime
        .owned
        .durable_state_store
        .persist_workflow_publications_deleted(
            &setup.source_session_id,
            &[
                (owner_id.clone(), setup.retired_pub_id.clone()),
                (owner_id, setup.live_pub_id.clone()),
            ],
        )
        .expect("write durable workflow.publications_deleted mark");
    runtime
        .owned
        .deleted_deployment_copy_purge_pending
        .store(true, std::sync::atomic::Ordering::Release);
    setup.harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &runtime,
        ),
    );
    assert!(
        runtime.fixture_session(&setup.retired_copy_id).is_err(),
        "retired copy of removed workflow must be deleted on recovery"
    );
    assert!(
        runtime.fixture_session(&setup.live_copy_id).is_err(),
        "live copy of removed workflow must be deleted on recovery"
    );
    drop(runtime);

    assert_words_gone(&setup.harness, &setup.config, &setup.written_retired);
    assert_words_gone(&setup.harness, &setup.config, &setup.written_live);

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn has_session_files_fails_closed_on_non_utf8_legacy_entry() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = crate::test_support::TestTempDir::new("row2836-non-utf8-history");
    let store =
        crate::history::SessionHistoryStore::new(dir.path().to_path_buf()).expect("history store");
    let bad_name = OsStr::from_bytes(b"unreadable-\xff.jsonl");
    std::fs::write(dir.path().join(bad_name), b"{}\n").expect("write non-utf8 legacy file");
    assert!(
        store
            .has_session_files("some-session")
            .expect("has_session_files should succeed"),
        "non-UTF-8 legacy history entry must fail closed (never count as removed)"
    );
}

#[test]
fn workflow_remove_mark_survives_subsequent_source_room_delete_and_finishes_copy_cleanup() {
    // Regression for Fault 1: `workflow.publications_deleted` uses `subject_id = None` so
    // deleting and purging the source Room afterwards never wipes the pending workflow-remove
    // publication mark.
    let setup = setup_retired_after_restart_and_live_copies(
        "row2836-wfremove-then-room-delete",
        "wfremovethenroomretiredword",
        "wfremovethenroomliveword",
    );
    let runtime = setup.harness.runtime_state();
    // Apply WorkflowRemove atomically (writes `workflow.publications_deleted` in the same tx),
    // WITHOUT running copy deletion yet (simulating a hard stop or failed App uninstall).
    let (_, removed_pubs) = runtime
        .owned
        .workflow_apply_design_op_with_removed_publications(
            ApplyWorkflowDesignOpRequest {
                session_id: setup.source_session_id.clone(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-wf-remove-atomic".to_string(),
                op: WorkflowDesignOp::WorkflowRemove {
                    workflow_id: setup.workflow_id.clone(),
                },
            },
            "local",
            None,
        )
        .expect("atomic workflow remove");
    assert_eq!(removed_pubs.len(), 2);
    // Now delete the source Room itself (its publications are already gone, and its purge runs
    // `DELETE FROM durable_state_events WHERE subject_id = source_session_id`).
    setup
        .harness
        .block_on_test_task(runtime.delete_session_id(&setup.source_session_id))
        .expect("delete source room after workflow remove");
    // The `workflow.publications_deleted` mark must still be present and drive copy cleanup.
    let marks = runtime
        .owned
        .durable_state_store
        .deleted_publication_marks()
        .expect("read deleted publication marks");
    assert!(
        marks.iter().any(|(_, pid)| pid == &setup.retired_pub_id)
            && marks.iter().any(|(_, pid)| pid == &setup.live_pub_id),
        "workflow.publications_deleted mark must survive source Room delete+purge: {marks:?}"
    );
    runtime
        .owned
        .deleted_deployment_copy_purge_pending
        .store(true, std::sync::atomic::Ordering::Release);
    setup.harness.block_on_test_task(
        crate::runtime::state::workflow_publication_runtime_lifecycle::remove_orphaned_deployment_copies(
            &runtime,
        ),
    );
    assert!(runtime.fixture_session(&setup.retired_copy_id).is_err());
    assert!(runtime.fixture_session(&setup.live_copy_id).is_err());
    drop(runtime);

    assert_words_gone(&setup.harness, &setup.config, &setup.written_retired);
    assert_words_gone(&setup.harness, &setup.config, &setup.written_live);

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn retrying_delete_session_by_id_finishes_pending_deployment_copy_deletion() {
    // Regression for Fault 3: if DeleteSession(S) wrote `session.deleted` and purged S's own
    // storage before failing to delete its deployment copies, retrying DeleteSession(S) by ID
    // (through `purge_previously_deleted_session`) must finish deleting those copies and words.
    let setup = setup_retired_after_restart_and_live_copies(
        "row2836-retry-delete-session-copies",
        "retrydeletecopyretiredword",
        "retrydeletecopyliveword",
    );
    let runtime = setup.harness.runtime_state();
    let source_snapshot = runtime
        .owned
        .session_store
        .get_session(&setup.source_session_id)
        .expect("source session");
    runtime
        .owned
        .durable_state_store
        .persist_session_deleted(&source_snapshot, "user_delete_session")
        .expect("write durable session.deleted with deleted_publication_ids");
    let _ = runtime
        .owned
        .session_store
        .remove_restored_session(&setup.source_session_id);
    // Simulate S's own storage already purged, while its deployment copies still exist.
    let (tombstone, agent_ids) = runtime
        .owned
        .durable_state_store
        .deleted_session_tombstone(&setup.source_session_id)
        .expect("read tombstone")
        .expect("source tombstone exists");
    setup
        .harness
        .block_on_test_task(runtime.purge_previously_deleted_session(
            &setup.source_session_id,
            tombstone,
            &agent_ids,
        ))
        .expect("retry delete must finish deployment copy deletion");
    assert!(
        runtime.fixture_session(&setup.retired_copy_id).is_err(),
        "retired copy must be deleted on DeleteSession retry"
    );
    assert!(
        runtime.fixture_session(&setup.live_copy_id).is_err(),
        "live copy must be deleted on DeleteSession retry"
    );
    drop(runtime);

    assert_words_gone(&setup.harness, &setup.config, &setup.written_retired);
    assert_words_gone(&setup.harness, &setup.config, &setup.written_live);

    let root = setup.root;
    drop(setup.harness);
    let _ = std::fs::remove_dir_all(root);
}
