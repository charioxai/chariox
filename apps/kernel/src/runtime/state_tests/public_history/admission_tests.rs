// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
#[test]
fn public_history_turn_selects_older_turn_before_event_limit() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let _tmp = crate::test_support::TestTempDir::new("am9-turn");
                    let root =
                        _tmp.join(format!("chariox-am9-turn-{:016x}", rand::random::<u64>()));
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(root.join("history"));
                    config.room_agent_tools = true;
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    )
                    .runtime_state();
                    let append = |turn: &str, text: &str| {
                        state
                            .owned
                            .operational_history_store
                            .append_operational_event(
                                HistoryEventKind::UserPrompt,
                                Some(crate::history::HistoryEventRole::User),
                                Some(text.into()),
                                Default::default(),
                                crate::history::HistoryEventTurnContext {
                                    session_id: Some(room.id().into()),
                                    agent_id: Some(actor.id().into()),
                                    turn_id: Some(turn.into()),
                                    public_history_owner_user_id: Some(room.owner_user_id().into()),
                                    ..Default::default()
                                },
                            )
                            .unwrap()
                    };
                    let first = append("previous", "previous first");
                    let second = append("previous", "previous second");
                    for index in 0..225 {
                        append("newest", &format!("newest {index}"));
                    }
                    for args in [
                        serde_json::json!({"turns_back":1}),
                        serde_json::json!({"turn_ref":"previous"}),
                    ] {
                        let result = state
                            .dispatch_meta_runtime_tool_call_for_agent(
                                room.id(),
                                actor.id(),
                                "chariox.history.turn",
                                args,
                            )
                            .await
                            .unwrap();
                        assert!(result.ok);
                        let events = result.payload["events"].as_array().unwrap();
                        assert_eq!(
                            events.len(),
                            2,
                            "newest turn must not hide the requested retained turn"
                        );
                        assert_eq!(events[0]["event_ref"], first.event_id);
                        assert_eq!(events[1]["event_ref"], second.event_id);
                    }
                    let bounded = state
                        .dispatch_meta_runtime_tool_call_for_agent(
                            room.id(),
                            actor.id(),
                            "chariox.history.turn",
                            serde_json::json!({"turn_ref":"previous", "limit":1}),
                        )
                        .await
                        .unwrap();
                    assert_eq!(bounded.payload["events"].as_array().unwrap().len(), 1);
                    assert_eq!(bounded.payload["events"][0]["event_ref"], second.event_id);
                    let newest = state
                        .dispatch_meta_runtime_tool_call_for_agent(
                            room.id(),
                            actor.id(),
                            "chariox.history.turn",
                            serde_json::json!({"turns_back":0}),
                        )
                        .await
                        .unwrap();
                    assert_eq!(newest.payload["events"].as_array().unwrap().len(), 200);
                    let missing = state
                        .dispatch_meta_runtime_tool_call_for_agent(
                            room.id(),
                            actor.id(),
                            "chariox.history.turn",
                            serde_json::json!({"turn_ref":"missing"}),
                        )
                        .await
                        .unwrap();
                    assert!(!missing.ok);
                    assert!(missing.payload["error"]
                        .as_str()
                        .unwrap()
                        .contains("event_ref"));
                    drop(state);
                    std::fs::remove_dir_all(root).unwrap();
                })
        })
        .unwrap()
        .join()
        .unwrap();
}

// A09-S01: a search hit names an event of any agent in the room; opening its
// turn returns that agent's turn, not the caller's (empty) one.
#[test]
fn a09_turn_opens_a_peer_search_hit_by_its_event_ref() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let _tmp = crate::test_support::TestTempDir::new("a09-peer-turn");
                    let root = _tmp.join(format!(
                        "chariox-a09-peer-turn-{:016x}",
                        rand::random::<u64>()
                    ));
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(root.join("history"));
                    config.room_agent_tools = true;
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let peer = crate::app::KernelSessionService::new(&mut app)
                        .spawn_agent(crate::agent::CreateAgentRequest::new(room.id(), "dev-stub"))
                        .unwrap();
                    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    )
                    .runtime_state();
                    let append = |agent: &str, turn: &str, text: &str| {
                        state
                            .owned
                            .operational_history_store
                            .append_operational_event(
                                HistoryEventKind::UserPrompt,
                                Some(crate::history::HistoryEventRole::User),
                                Some(text.into()),
                                Default::default(),
                                crate::history::HistoryEventTurnContext {
                                    session_id: Some(room.id().into()),
                                    agent_id: Some(agent.into()),
                                    turn_id: Some(turn.into()),
                                    public_history_owner_user_id: Some(room.owner_user_id().into()),
                                    ..Default::default()
                                },
                            )
                            .unwrap()
                    };
                    let first = append(peer.id(), "peer-turn", "peer committed the notes");
                    let second = append(peer.id(), "peer-turn", "peer ran the tests");
                    append(actor.id(), "actor-turn", "actor searches");
                    let result = state
                        .dispatch_meta_runtime_tool_call_for_agent(
                            room.id(),
                            actor.id(),
                            "chariox.history.turn",
                            serde_json::json!({"turn_ref":first.event_id}),
                        )
                        .await
                        .unwrap();
                    assert!(result.ok, "{:?}", result.payload);
                    assert_eq!(result.payload["agent_id"], peer.id());
                    let events = result.payload["events"].as_array().unwrap();
                    assert_eq!(events.len(), 2, "{:?}", result.payload);
                    assert_eq!(events[0]["event_ref"], first.event_id);
                    assert_eq!(events[1]["event_ref"], second.event_id);
                    drop(state);
                    std::fs::remove_dir_all(root).unwrap();
                })
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn public_history_runtime_denies_foreign_scope_refs_and_stale_runs() {
    std::thread::Builder::new().stack_size(64*1024*1024).spawn(|| {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
                let _tmp = crate::test_support::TestTempDir::new("am9-admission");
                let root = _tmp.join(format!("chariox-am9-admission-{:016x}",rand::random::<u64>()));
                std::fs::create_dir(&root).unwrap();
                let mut config=crate::config::DaemonConfig::for_tests().with_session_history_root(root.join("history"));
                config.room_agent_tools=true;
                let mut app=crate::DaemonApp::bootstrap(config).unwrap();
                let (room,actor)=crate::app::KernelSessionService::new(&mut app).create_session(crate::session::CreateSessionRequest::new(root.to_string_lossy(),root.to_string_lossy())).unwrap();
                let peer=crate::app::KernelSessionService::new(&mut app).spawn_agent(crate::agent::CreateAgentRequest::new(room.id(),"dev-stub")).unwrap();
                let (foreign,foreign_actor)=crate::app::KernelSessionService::new(&mut app).create_session(crate::session::CreateSessionRequest::new(root.to_string_lossy(),root.to_string_lossy())).unwrap();
                let state=crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)),1).runtime_state();
                let append=|session:&str,agent:&str,text:&str|state.owned.operational_history_store.append_operational_event(HistoryEventKind::UserPrompt,Some(crate::history::HistoryEventRole::User),Some(text.into()),Default::default(),crate::history::HistoryEventTurnContext {session_id:Some(session.into()),agent_id:Some(agent.into()),public_history_owner_user_id:state.owned.session_store.get_session(session).ok().map(|s|s.owner_user_id().to_owned()),..Default::default()}).unwrap();
                // No canonical session lock may be acquired by the projector.
                let locked_sessions = state.owned.session_store.write();
                let history = state.owned.operational_history_store.clone();
                let session_id = room.id().to_owned();
                let agent_id = actor.id().to_owned();
                let owner = room.owner_user_id().to_owned();
                let (sent, received) = std::sync::mpsc::channel();
                let writer = std::thread::spawn(move || {
                    let result = history.append_operational_event(HistoryEventKind::UserPrompt,Some(crate::history::HistoryEventRole::User),Some("writer_lock_public_task".into()),Default::default(),crate::history::HistoryEventTurnContext {session_id:Some(session_id),agent_id:Some(agent_id),public_history_owner_user_id:Some(owner),..Default::default()});
                    sent.send(result.is_ok()).unwrap();
                });
                let completed_while_locked = received.recv_timeout(Duration::from_secs(1)).unwrap_or(false);
                drop(locked_sessions);
                writer.join().unwrap();
                assert!(completed_while_locked,"public history producer inverted the session/history lock order");
                append(room.id(),peer.id(),"authorized_peer_task");
                let foreign_event=append(foreign.id(),foreign_actor.id(),"foreign_private_marker");
                let invoke=|args|state.dispatch_meta_runtime_tool_call_for_agent(room.id(),actor.id(),"chariox.history.search",args);
                let result=invoke(serde_json::json!({"query":"authorized_peer_task"})).await.unwrap();assert!(result.ok);assert_eq!(result.payload["hits"].as_array().unwrap().len(),1);
                assert!(invoke(serde_json::json!({"query":"foreign_private_marker","session_id":foreign.id()})).await.is_err());
                assert!(invoke(serde_json::json!({"query":"foreign_private_marker","owner_user_id":foreign_actor.owner_user_id()})).await.is_err());
                let result=invoke(serde_json::json!({"query":"foreign_private_marker"})).await.unwrap();assert!(result.payload["hits"].as_array().unwrap().is_empty());
                let foreign_read=state.read_room_history(&room,&actor,foreign_event.event_id,None,0).await.unwrap();
                let guessed_read=state.read_room_history(&room,&actor,"evt_guessed".into(),None,0).await.unwrap();
                assert!(!foreign_read.ok);assert_eq!(foreign_read.payload,guessed_read.payload);
                let stale=state.with_room_provider_origin(Some(actor.id()),Some("retired-provider-run"));
                assert!(stale.search_room_history(&room,&actor,serde_json::from_value(serde_json::json!({"query":"authorized_peer_task"})).unwrap()).await.is_err());
                drop(stale);drop(state);let _=std::fs::remove_dir_all(root);
            })
        }).unwrap().join().unwrap();
}

#[test]
fn public_history_revision_change_is_a_retryable_error() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let _tmp = crate::test_support::TestTempDir::new("am9-revision");
            let root = _tmp.join(format!(
                "chariox-am9-revision-{:016x}",
                rand::random::<u64>()
            ));
            std::fs::create_dir(&root).unwrap();
            let mut config = crate::config::DaemonConfig::for_tests()
                .with_session_history_root(root.join("history"));
            config.room_agent_tools = true;
            let mut app = crate::DaemonApp::bootstrap(config).unwrap();
            let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                .create_session(crate::session::CreateSessionRequest::new(
                    root.to_string_lossy(),
                    root.to_string_lossy(),
                ))
                .unwrap();
            let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                Arc::new(Mutex::new(app)),
                1,
            )
            .runtime_state();
            let changed =
                match state.finish_public_history_snapshot(&room, &actor, &room, None, u64::MAX) {
                    Err(error) => error,
                    Ok(_) => panic!("a revision nobody read must not validate"),
                };
            assert!(
                crate::transport::kernel_protocol::map_kernel_error(&changed).retryable,
                "{changed}"
            );
            drop(state);
            let _ = std::fs::remove_dir_all(root);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_two_mib_answer_is_whole_for_the_person_and_marked_cut_for_an_agent() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let dir = crate::test_support::TestTempDir::new("long-public-answer");
                    let root = dir.join("work");
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(dir.join("history"));
                    config.room_agent_tools = true;
                    let db_path = config.operational_history_path();
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    );
                    let state = router.runtime_state();
                    let text = format!(
                        "{}{}最終",
                        "abcd ".repeat(420_000),
                        "標題\\\"\n".repeat(12_000)
                    );
                    // It arrives the way a provider streams it: one message in 200 pieces.
                    let context = || crate::history::HistoryEventTurnContext {
                        session_id: Some(room.id().into()),
                        agent_id: Some(actor.id().into()),
                        provider_run_id: Some("run".into()),
                        prompt_id: Some("prompt".into()),
                        turn_id: Some("prompt".into()),
                        public_history_owner_user_id: Some(room.owner_user_id().into()),
                        ..Default::default()
                    };
                    let store = &state.owned.operational_history_store;
                    let mut prompt = crate::history::SessionHistoryEntry::user_prompt(
                        room.id(),
                        "attachment",
                        actor.id(),
                        "write a long answer",
                    );
                    prompt.merge_key = Some("prompt:prompt".into());
                    store.append_transcript(&prompt, context()).unwrap();
                    let characters = text.chars().collect::<Vec<_>>();
                    let mut event = None;
                    for piece in characters.chunks(characters.len().div_ceil(200)) {
                        let entry = crate::history::SessionHistoryEntry::provider_output(
                            room.id(),
                            "run",
                            Some(actor.id()),
                            crate::terminal::TerminalOutputKind::ProviderOutput,
                            Some("message".into()),
                            piece.iter().collect::<String>(),
                        );
                        event = Some(store.append_transcript(&entry, context()).unwrap());
                    }
                    let event = event.unwrap();

                    // The person's page asks for the outline and opens what it lists.
                    let ask = |request: crate::local::LocalDaemonRequest| {
                        let command = crate::runtime::command::KernelCommand::from_local_request(
                            "page", None, None, &request,
                        );
                        router.dispatch(command, request)
                    };
                    let outline = ask(crate::local::LocalDaemonRequest::GetSessionHistoryOutline(
                        crate::local::GetSessionHistoryOutlineRequest {
                            session_id: room.id().into(),
                            agent_ids: Some(vec![actor.id().into()]),
                            latest_prompt_count: None,
                            cursor: None,
                            after_sequence: None,
                            include_prefetched_content: false,
                        },
                    ))
                    .await
                    .unwrap();
                    let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
                        outline
                    else {
                        panic!("no outline")
                    };
                    let turn = agents[0].turns.last().unwrap();
                    let mut shown = turn
                        .entries
                        .iter()
                        .chain(&turn.summary)
                        .map(|entry| entry.entry.text.clone())
                        .filter(|entry| entry.len() > 1_000)
                        .collect::<Vec<_>>();
                    for blob in turn.blobs.iter().filter(|blob| blob.total_chars > 1_000) {
                        let opened = ask(
                            crate::local::LocalDaemonRequest::GetSessionHistoryBlobContent(
                                crate::local::GetSessionHistoryBlobContentRequest {
                                    session_id: room.id().into(),
                                    agent_id: actor.id().into(),
                                    blob_id: blob.blob_id.clone(),
                                },
                            ),
                        )
                        .await
                        .unwrap();
                        let crate::local::LocalDaemonResponse::SessionHistoryBlobContent {
                            entries,
                            ..
                        } = opened
                        else {
                            panic!("no content")
                        };
                        shown.push(entries.iter().map(|e| e.entry.text.as_str()).collect());
                    }
                    let shown_lengths = shown.iter().map(String::len).collect::<Vec<_>>();
                    assert!(
                        shown.contains(&text),
                        "the person sees {shown_lengths:?} of {}",
                        text.len()
                    );

                    let mut args = serde_json::json!({"event_ref":event.event_id});
                    let mut assembled = String::new();
                    for _ in 0..100 {
                        let read = state
                            .dispatch_meta_runtime_tool_call_for_agent(
                                room.id(),
                                actor.id(),
                                "chariox.history.read",
                                args.clone(),
                            )
                            .await
                            .unwrap();
                        assert!(read.ok);
                        let (content, payload) =
                            crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(
                                read.payload,
                                &[],
                            );
                        assert_ne!(
                            payload["chariox_truncated"], true,
                            "history must fit the MCP result including the event metadata"
                        );
                        assert_eq!(
                            serde_json::from_str::<serde_json::Value>(
                                content[0]["text"].as_str().unwrap()
                            )
                            .unwrap(),
                            payload
                        );
                        let part = payload["event"]["text"].as_str().unwrap();
                        assert!(!part.is_empty() && part.chars().count() <= 65536);
                        assembled.push_str(part);
                        if let Some(next) = payload["next_offset"].as_u64() {
                            assert_eq!(next, assembled.chars().count() as u64);
                            args["offset"] = next.into();
                        } else {
                            assert_eq!(
                                payload["event"]["truncated"], false,
                                "the last page must show the whole answer was read to its end"
                            );
                            break;
                        }
                    }
                    assert_eq!(assembled.len(), text.len());
                    assert_eq!(assembled, text);
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn row2763_secret_across_chunk_edge_and_page_edge_is_scrubbed_before_paging() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let dir = crate::test_support::TestTempDir::new("row2763-secret-edges");
                    let root = dir.join("work");
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(dir.join("history"));
                    config.room_agent_tools = true;
                    let db_path = config.operational_history_path();
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    )
                    .runtime_state();
                    let secret = "cx_row2763_edge_secret_9f8e7d6c5b4a";
                    state
                        .owned
                        .room_secret_observations
                        .register(room.id(), secret)
                        .unwrap();
                    let context = || crate::history::HistoryEventTurnContext {
                        session_id: Some(room.id().into()),
                        agent_id: Some(actor.id().into()),
                        provider_run_id: Some("run-secret".into()),
                        prompt_id: Some("prompt-secret".into()),
                        turn_id: Some("prompt-secret".into()),
                        public_history_owner_user_id: Some(room.owner_user_id().into()),
                        ..Default::default()
                    };
                    let store = &state.owned.operational_history_store;
                    let append = |chunk: String| {
                        let entry = crate::history::SessionHistoryEntry::provider_output(
                            room.id(),
                            "run-secret",
                            Some(actor.id()),
                            crate::terminal::TerminalOutputKind::ProviderOutput,
                            Some("secret-msg".into()),
                            chunk,
                        );
                        store.append_transcript(&entry, context()).unwrap()
                    };
                    let (secret_a, secret_b) = secret.split_at(secret.len() / 2);
                    // 1. Place one copy right across the ~65,270-byte JSON page-1 edge AND one
                    //    across the 65,536-char PUBLIC_HISTORY_PAGE_CHARS boundary.
                    let first = append(format!(
                        "{}{}{}{}",
                        "x".repeat(65_255),
                        secret,
                        "w".repeat(220),
                        secret
                    ));
                    // 2. Place a third copy past 64K chars split right across two stored deltas.
                    append(format!("{}{}", "y".repeat(30_000), secret_a));
                    append(format!("{}{}TAIL-OK", secret_b, "z".repeat(40_000)));

                    let mut args = serde_json::json!({"event_ref": first.event_id});
                    let mut assembled = String::new();
                    let mut pages = 0usize;
                    for _ in 0..16 {
                        let read = state
                            .dispatch_meta_runtime_tool_call_for_agent(
                                room.id(),
                                actor.id(),
                                "chariox.history.read",
                                args.clone(),
                            )
                            .await
                            .unwrap();
                        assert!(read.ok);
                        let (_, payload) =
                            crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(
                                read.payload,
                                &[],
                            );
                        assert_ne!(payload["chariox_truncated"], true);
                        let part = payload["event"]["text"].as_str().unwrap();
                        assert!(
                            !part.contains(secret) && !part.contains(secret_a) && !part.contains(secret_b),
                            "page {pages} must not leak any piece of the secret"
                        );
                        assembled.push_str(part);
                        pages += 1;
                        if let Some(next) = payload["next_offset"].as_u64() {
                            args["offset"] = next.into();
                        } else {
                            assert_eq!(payload["event"]["truncated"], false);
                            break;
                        }
                    }
                    assert!(pages >= 3, "expected >=3 pages, got {pages}");
                    assert!(!assembled.contains(secret));
                    assert!(assembled.ends_with("TAIL-OK"));
                    assert_eq!(
                        assembled.matches("[redacted]").count(),
                        3,
                        "cross-page, 64K-char boundary, and cross-chunk secrets must all be redacted"
                    );
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn row2763_deleted_or_replaced_history_never_returns_from_raw_pieces() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let dir = crate::test_support::TestTempDir::new("row2763-deleted-replaced");
                    let root = dir.join("work");
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(dir.join("history"));
                    config.room_agent_tools = true;
                    let db_path = config.operational_history_path();
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    )
                    .runtime_state();
                    let store = &state.owned.operational_history_store;
                    let append_long = |msg_key: &str| {
                        let ctx = || crate::history::HistoryEventTurnContext {
                            session_id: Some(room.id().into()),
                            agent_id: Some(actor.id().into()),
                            provider_run_id: Some(format!("run-{msg_key}")),
                            prompt_id: Some(format!("prompt-{msg_key}")),
                            turn_id: Some(format!("prompt-{msg_key}")),
                            public_history_owner_user_id: Some(room.owner_user_id().into()),
                            ..Default::default()
                        };
                        let first = store
                            .append_transcript(
                                &crate::history::SessionHistoryEntry::provider_output(
                                    room.id(),
                                    &format!("run-{msg_key}"),
                                    Some(actor.id()),
                                    crate::terminal::TerminalOutputKind::ProviderOutput,
                                    Some(msg_key.into()),
                                    "a".repeat(50_000),
                                ),
                                ctx(),
                            )
                            .unwrap();
                        let second = store
                            .append_transcript(
                                &crate::history::SessionHistoryEntry::provider_output(
                                    room.id(),
                                    &format!("run-{msg_key}"),
                                    Some(actor.id()),
                                    crate::terminal::TerminalOutputKind::ProviderOutput,
                                    Some(msg_key.into()),
                                    "b".repeat(50_000),
                                ),
                                ctx(),
                            )
                            .unwrap();
                        (first, second)
                    };
                    let guessed = state
                        .read_room_history(&room, &actor, "evt_guessed".into(), None, 0)
                        .await
                        .unwrap();
                    assert!(!guessed.ok);

                    // 1. Delete a raw delta after page 1 was read (and cached): page 2 must be refused.
                    let (del_first, del_second) = append_long("deleted");
                    let page1 = state
                        .read_room_history(&room, &actor, del_first.event_id.clone(), None, 0)
                        .await
                        .unwrap();
                    assert!(page1.ok);
                    let next = page1.payload["next_offset"].as_u64().unwrap() as usize;
                    let conn = rusqlite::Connection::open(&db_path).unwrap();
                    conn.busy_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    conn.execute(
                        "DELETE FROM history_events WHERE event_id=?1",
                        [&del_second.event_id],
                    )
                    .unwrap();
                    for offset in [0, next] {
                        let after = state
                            .read_room_history(
                                &room,
                                &actor,
                                del_first.event_id.clone(),
                                None,
                                offset,
                            )
                            .await
                            .unwrap();
                        assert!(
                            !after.ok,
                            "deleted delta must withhold message at offset {offset}"
                        );
                        assert_eq!(after.payload, guessed.payload);
                    }

                    // 2. Replace/update a raw delta: message must be withheld, never returning old or raw text.
                    let (upd_first, upd_second) = append_long("replaced");
                    let upd_page1 = state
                        .read_room_history(&room, &actor, upd_first.event_id.clone(), None, 0)
                        .await
                        .unwrap();
                    assert!(upd_page1.ok);
                    let upd_next = upd_page1.payload["next_offset"].as_u64().unwrap() as usize;
                    conn.execute(
                        "UPDATE history_events SET content='tampered' WHERE event_id=?1",
                        [&upd_second.event_id],
                    )
                    .unwrap();
                    for offset in [0, upd_next] {
                        let after = state
                            .read_room_history(
                                &room,
                                &actor,
                                upd_first.event_id.clone(),
                                None,
                                offset,
                            )
                            .await
                            .unwrap();
                        assert!(
                            !after.ok,
                            "replaced delta must withhold message at offset {offset}"
                        );
                        assert_eq!(after.payload, guessed.payload);
                    }

                    // 3. Delete public_history row directly: raw history_events must never leak back.
                    let (ph_first, _ph_second) = append_long("ph-deleted");
                    let ph_page1 = state
                        .read_room_history(&room, &actor, ph_first.event_id.clone(), None, 0)
                        .await
                        .unwrap();
                    assert!(ph_page1.ok);
                    let ph_next = ph_page1.payload["next_offset"].as_u64().unwrap() as usize;
                    conn.execute(
                        "DELETE FROM public_history WHERE event_ref=?1",
                        [&ph_first.event_id],
                    )
                    .unwrap();
                    for offset in [0, ph_next] {
                        let after = state
                            .read_room_history(
                                &room,
                                &actor,
                                ph_first.event_id.clone(),
                                None,
                                offset,
                            )
                            .await
                            .unwrap();
                        assert!(
                            !after.ok,
                            "deleted public_history row must withhold at offset {offset}"
                        );
                        assert_eq!(after.payload, guessed.payload);
                    }

                    // 4. Real user-facing room purge clears both raw and public history; cached read must fail.
                    let (purge_first, _purge_second) = append_long("purged");
                    let purge_page1 = state
                        .read_room_history(&room, &actor, purge_first.event_id.clone(), None, 0)
                        .await
                        .unwrap();
                    assert!(purge_page1.ok);
                    let purge_next = purge_page1.payload["next_offset"].as_u64().unwrap() as usize;
                    drop(conn);
                    store
                        .purge_session_history(room.id(), &[actor.id().to_owned()])
                        .unwrap();
                    for offset in [0, purge_next] {
                        let after = state
                            .read_room_history(
                                &room,
                                &actor,
                                purge_first.event_id.clone(),
                                None,
                                offset,
                            )
                            .await
                            .unwrap();
                        assert!(
                            !after.ok,
                            "purged room history must withhold at offset {offset}"
                        );
                        assert_eq!(after.payload, guessed.payload);
                    }
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn row2763_two_mib_33_page_read_cost_and_cache_invalidation() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let dir = crate::test_support::TestTempDir::new("row2763-cost");
                    let root = dir.join("work");
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(dir.join("history"));
                    config.room_agent_tools = true;
                    let db_path = config.operational_history_path();
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    )
                    .runtime_state();
                    let tail_secret = "cx_row2763_tail_only_secret_1a2b3c4d";
                    let text = format!(
                        "{}{}{}{}最終",
                        "abcd ".repeat(20_000),
                        tail_secret,
                        "abcd ".repeat(400_000),
                        "標題\\\"\n".repeat(12_000)
                    );
                    let context = || crate::history::HistoryEventTurnContext {
                        session_id: Some(room.id().into()),
                        agent_id: Some(actor.id().into()),
                        provider_run_id: Some("run-cost".into()),
                        prompt_id: Some("prompt-cost".into()),
                        turn_id: Some("prompt-cost".into()),
                        public_history_owner_user_id: Some(room.owner_user_id().into()),
                        ..Default::default()
                    };
                    let store = &state.owned.operational_history_store;
                    let chars: Vec<char> = text.chars().collect();
                    let mut last_event = None;
                    for piece in chars.chunks(chars.len().div_ceil(200)) {
                        let entry = crate::history::SessionHistoryEntry::provider_output(
                            room.id(),
                            "run-cost",
                            Some(actor.id()),
                            crate::terminal::TerminalOutputKind::ProviderOutput,
                            Some("cost-msg".into()),
                            piece.iter().collect::<String>(),
                        );
                        last_event = Some(store.append_transcript(&entry, context()).unwrap());
                    }
                    let event_ref = last_event.unwrap().event_id;

                    // Before: clear cache before each page to measure full uncached 33-page cost.
                    let start_uncached = std::time::Instant::now();
                    let mut uncached_pages = 0usize;
                    let mut offset = 0usize;
                    let mut assembled_uncached = String::new();
                    for _ in 0..100 {
                        *state.owned.public_history_read_cache.lock().unwrap() = None;
                        let read = state
                            .read_room_history(&room, &actor, event_ref.clone(), None, offset)
                            .await
                            .unwrap();
                        assert!(read.ok);
                        assembled_uncached
                            .push_str(read.payload["event"]["text"].as_str().unwrap());
                        uncached_pages += 1;
                        if let Some(next) = read.payload["next_offset"].as_u64() {
                            offset = next as usize;
                        } else {
                            break;
                        }
                    }
                    let uncached_ms = start_uncached.elapsed().as_millis();
                    assert_eq!(assembled_uncached, text);

                    // After: normal cached reading across all pages, evicted after the last page.
                    let start_cached = std::time::Instant::now();
                    let mut cached_pages = 0usize;
                    let mut offset = 0usize;
                    let mut assembled_cached = String::new();
                    for _ in 0..100 {
                        let read = state
                            .read_room_history(&room, &actor, event_ref.clone(), None, offset)
                            .await
                            .unwrap();
                        assert!(read.ok);
                        assembled_cached.push_str(read.payload["event"]["text"].as_str().unwrap());
                        cached_pages += 1;
                        if let Some(next) = read.payload["next_offset"].as_u64() {
                            offset = next as usize;
                        } else {
                            break;
                        }
                    }
                    let cached_ms = start_cached.elapsed().as_millis();
                    assert_eq!(assembled_cached, text);
                    assert_eq!(uncached_pages, cached_pages);
                    assert!(
                        state
                            .owned
                            .public_history_read_cache
                            .lock()
                            .unwrap()
                            .is_none(),
                        "cache must be cleared once the last page is served"
                    );
                    eprintln!(
                        "row2763_cost bytes={} pages={} uncached_ms={} cached_ms={}",
                        text.len(),
                        cached_pages,
                        uncached_ms,
                        cached_ms
                    );

                    // Mid-read secret registration for a value ONLY in the >64K tail must
                    // invalidate the cache even if public_history.document_json never saw it.
                    let first_page = state
                        .read_room_history(&room, &actor, event_ref.clone(), None, 0)
                        .await
                        .unwrap();
                    assert!(first_page.ok);
                    let next_offset = first_page.payload["next_offset"].as_u64().unwrap() as usize;
                    assert!(state
                        .owned
                        .public_history_read_cache
                        .lock()
                        .unwrap()
                        .is_some());
                    state
                        .owned
                        .room_secret_observations
                        .register(room.id(), tail_secret)
                        .unwrap();
                    let after_secret = state
                        .read_room_history(&room, &actor, event_ref, None, next_offset)
                        .await
                        .unwrap();
                    if after_secret.ok {
                        let page_text = after_secret.payload["event"]["text"].as_str().unwrap();
                        assert!(
                            !page_text.contains(tail_secret),
                            "newly registered tail-only secret must never leak from cache"
                        );
                        assert!(
                            page_text.contains("[redacted]"),
                            "re-assembled page must redact newly registered tail-only secret"
                        );
                    }
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn row2763_in_flight_delete_and_zero_revision_purge_before_final_fence_are_withheld() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let dir = crate::test_support::TestTempDir::new("row2763-inflight-fence");
                    let root = dir.join("work");
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(dir.join("history"));
                    config.room_agent_tools = true;
                    let db_path = config.operational_history_path();
                    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                        .create_session(crate::session::CreateSessionRequest::new(
                            root.to_string_lossy(),
                            root.to_string_lossy(),
                        ))
                        .unwrap();
                    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app)),
                        1,
                    )
                    .runtime_state();
                    let store = state.owned.operational_history_store.clone();
                    let append_long = |msg_key: &str| {
                        let ctx = || crate::history::HistoryEventTurnContext {
                            session_id: Some(room.id().into()),
                            agent_id: Some(actor.id().into()),
                            provider_run_id: Some(format!("run-{msg_key}")),
                            prompt_id: Some(format!("prompt-{msg_key}")),
                            turn_id: Some(format!("prompt-{msg_key}")),
                            public_history_owner_user_id: Some(room.owner_user_id().into()),
                            ..Default::default()
                        };
                        let first = store
                            .append_transcript(
                                &crate::history::SessionHistoryEntry::provider_output(
                                    room.id(),
                                    &format!("run-{msg_key}"),
                                    Some(actor.id()),
                                    crate::terminal::TerminalOutputKind::ProviderOutput,
                                    Some(msg_key.into()),
                                    "a".repeat(50_000),
                                ),
                                ctx(),
                            )
                            .unwrap();
                        let _second = store
                            .append_transcript(
                                &crate::history::SessionHistoryEntry::provider_output(
                                    room.id(),
                                    &format!("run-{msg_key}"),
                                    Some(actor.id()),
                                    crate::terminal::TerminalOutputKind::ProviderOutput,
                                    Some(msg_key.into()),
                                    "b".repeat(50_000),
                                ),
                                ctx(),
                            )
                            .unwrap();
                        first
                    };
                    let guessed = state
                        .read_room_history(&room, &actor, "evt_guessed".into(), None, 0)
                        .await
                        .unwrap();
                    assert!(!guessed.ok);

                    // 1. Direct DELETE FROM public_history after load/cache lookup and before final fence
                    //    (does not increment public_history_revision): both cache miss and cache hit withheld.
                    for cache_hit in [false, true] {
                        let msg = append_long(if cache_hit {
                            "direct-hit"
                        } else {
                            "direct-miss"
                        });
                        let offset = if cache_hit {
                            let p1 = state
                                .read_room_history(&room, &actor, msg.event_id.clone(), None, 0)
                                .await
                                .unwrap();
                            assert!(p1.ok);
                            p1.payload["next_offset"].as_u64().unwrap() as usize
                        } else {
                            0
                        };
                        let db_for_hook = db_path.clone();
                        let ref_for_hook = msg.event_id.clone();
                        let res = state
                            .read_room_history_with_fence_hook(
                                &room,
                                &actor,
                                msg.event_id.clone(),
                                None,
                                offset,
                                move || {
                                    let conn = rusqlite::Connection::open(&db_for_hook).unwrap();
                                    conn.busy_timeout(std::time::Duration::from_secs(5))
                                        .unwrap();
                                    conn.execute(
                                        "DELETE FROM public_history WHERE event_ref=?1",
                                        [&ref_for_hook],
                                    )
                                    .unwrap();
                                },
                            )
                            .await
                            .unwrap();
                        assert!(
                            !res.ok,
                            "in-flight direct delete (cache_hit={cache_hit}) must be withheld"
                        );
                        assert_eq!(res.payload, guessed.payload);
                    }

                    // 2. Purge of a fresh room whose public_history_revision starts at 0 and returns to 0
                    //    after purge_session_history: both cache miss and cache hit must be withheld.
                    for cache_hit in [false, true] {
                        let pdir = crate::test_support::TestTempDir::new(if cache_hit {
                            "row2763-purge-rev0-hit"
                        } else {
                            "row2763-purge-rev0-miss"
                        });
                        let proot = pdir.join("work");
                        std::fs::create_dir(&proot).unwrap();
                        let mut pcfg = crate::config::DaemonConfig::for_tests()
                            .with_session_history_root(pdir.join("history"));
                        pcfg.room_agent_tools = true;
                        let mut papp = crate::DaemonApp::bootstrap(pcfg).unwrap();
                        let (proom, pactor) = crate::app::KernelSessionService::new(&mut papp)
                            .create_session(crate::session::CreateSessionRequest::new(
                                proot.to_string_lossy(),
                                proot.to_string_lossy(),
                            ))
                            .unwrap();
                        let pstate =
                            crate::runtime::router::CommandRouter::with_interactive_capacity(
                                Arc::new(Mutex::new(papp)),
                                1,
                            )
                            .runtime_state();
                        let pstore = pstate.owned.operational_history_store.clone();
                        let pctx = || crate::history::HistoryEventTurnContext {
                            session_id: Some(proom.id().into()),
                            agent_id: Some(pactor.id().into()),
                            provider_run_id: Some("run-rev0".into()),
                            prompt_id: Some("prompt-rev0".into()),
                            turn_id: Some("prompt-rev0".into()),
                            public_history_owner_user_id: Some(proom.owner_user_id().into()),
                            ..Default::default()
                        };
                        // Clear any session-creation events so this room starts with no
                        // per-room revision row (`public_history_revision_locked` returns
                        // `0 + public_history_build.epoch`). Capture that baseline and verify
                        // both the single 100k append and the in-flight purge keep it unchanged.
                        pstore
                            .purge_session_history(proom.id(), &[pactor.id().to_owned()])
                            .unwrap();
                        let baseline_rev = {
                            let _g = pstore.lock_public_history().unwrap();
                            pstore.public_history_revision_locked(proom.id()).unwrap()
                        };
                        let first = pstore
                            .append_transcript(
                                &crate::history::SessionHistoryEntry::provider_output(
                                    proom.id(),
                                    "run-rev0",
                                    Some(pactor.id()),
                                    crate::terminal::TerminalOutputKind::ProviderOutput,
                                    Some("rev0-msg".into()),
                                    format!("{}{}", "a".repeat(50_000), "b".repeat(50_000)),
                                ),
                                pctx(),
                            )
                            .unwrap();
                        {
                            let _g = pstore.lock_public_history().unwrap();
                            assert_eq!(
                                pstore.public_history_revision_locked(proom.id()).unwrap(),
                                baseline_rev,
                                "precondition: single append keeps per-room revision at baseline"
                            );
                        }
                        let offset = if cache_hit {
                            let p1 = pstate
                                .read_room_history(&proom, &pactor, first.event_id.clone(), None, 0)
                                .await
                                .unwrap();
                            assert!(p1.ok);
                            p1.payload["next_offset"].as_u64().unwrap() as usize
                        } else {
                            0
                        };
                        let store_for_hook = pstore.clone();
                        let room_for_hook = proom.id().to_owned();
                        let actor_for_hook = pactor.id().to_owned();
                        let res = pstate
                            .read_room_history_with_fence_hook(
                                &proom,
                                &pactor,
                                first.event_id.clone(),
                                None,
                                offset,
                                move || {
                                    store_for_hook
                                        .purge_session_history(&room_for_hook, &[actor_for_hook])
                                        .unwrap();
                                },
                            )
                            .await
                            .unwrap();
                        {
                            let _g = pstore.lock_public_history().unwrap();
                            assert_eq!(
                                pstore.public_history_revision_locked(proom.id()).unwrap(),
                                baseline_rev,
                                "purge deletes per-room revision row so effective revision returns to baseline"
                            );
                        }
                        assert!(
                            !res.ok,
                            "in-flight zero-revision purge (cache_hit={cache_hit}) must be withheld"
                        );
                        assert_eq!(res.payload, guessed.payload);
                    }
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn row2763_out_of_order_member_timestamp_before_cutoff_is_withheld() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let dir = crate::test_support::TestTempDir::new("row2763-cutoff-ts");
                    let root = dir.join("work");
                    std::fs::create_dir(&root).unwrap();
                    let mut config = crate::config::DaemonConfig::for_tests()
                        .with_session_history_root(dir.join("history"));
                    config.room_agent_tools = true;
                    let config_restarted = config.clone();
                    let (room, actor, straddling_ref, clean_ref, history_marker) = {
                        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
                        let (room, actor) = crate::app::KernelSessionService::new(&mut app)
                            .create_session(crate::session::CreateSessionRequest::new(
                                root.to_string_lossy(),
                                root.to_string_lossy(),
                            ))
                            .unwrap();
                        let state =
                            crate::runtime::router::CommandRouter::with_interactive_capacity(
                                Arc::new(Mutex::new(app)),
                                1,
                            )
                            .runtime_state();
                        let store = &state.owned.operational_history_store;
                        let append_pair = |msg_key: &str, ts1: u64, ts2: u64| {
                            let ctx = || crate::history::HistoryEventTurnContext {
                                session_id: Some(room.id().into()),
                                agent_id: Some(actor.id().into()),
                                provider_run_id: Some(format!("run-{msg_key}")),
                                prompt_id: Some(format!("prompt-{msg_key}")),
                                turn_id: Some(format!("prompt-{msg_key}")),
                                public_history_owner_user_id: Some(room.owner_user_id().into()),
                                ..Default::default()
                            };
                            let mut e1 = crate::history::SessionHistoryEntry::provider_output(
                                room.id(),
                                &format!("run-{msg_key}"),
                                Some(actor.id()),
                                crate::terminal::TerminalOutputKind::ProviderOutput,
                                Some(msg_key.into()),
                                "a".repeat(50_000),
                            );
                            e1.timestamp_ms = ts1;
                            let first = store.append_transcript(&e1, ctx()).unwrap();
                            let mut e2 = crate::history::SessionHistoryEntry::provider_output(
                                room.id(),
                                &format!("run-{msg_key}"),
                                Some(actor.id()),
                                crate::terminal::TerminalOutputKind::ProviderOutput,
                                Some(msg_key.into()),
                                "b".repeat(50_000),
                            );
                            e2.timestamp_ms = ts2;
                            store.append_transcript(&e2, ctx()).unwrap();
                            first.event_id
                        };
                        // First delta is AFTER cutoff (5_000_000), second delta predates cutoff (1_000).
                        let straddling_ref = append_pair("straddling", 5_000_000, 1_000);
                        let clean_ref = append_pair("clean", 5_000_000, 5_000_001);
                        let marker = state
                            .owned
                            .room_secret_observations
                            .registry_path(room.id())
                            .with_extension("history");
                        (room, actor, straddling_ref, clean_ref, marker)
                    };
                    if let Some(parent) = history_marker.parent() {
                        std::fs::create_dir_all(parent).unwrap();
                    }
                    std::fs::write(&history_marker, "2000000").unwrap();
                    let app2 = crate::DaemonApp::bootstrap(config_restarted).unwrap();
                    let state2 = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        Arc::new(Mutex::new(app2)),
                        1,
                    )
                    .runtime_state();
                    assert_eq!(
                        state2
                            .owned
                            .room_secret_observations
                            .legacy_history_cutoff(room.id())
                            .unwrap(),
                        Some(2_000_000)
                    );
                    let guessed = state2
                        .read_room_history(&room, &actor, "evt_guessed".into(), None, 0)
                        .await
                        .unwrap();
                    assert!(!guessed.ok);
                    let straddling = state2
                        .read_room_history(&room, &actor, straddling_ref, None, 0)
                        .await
                        .unwrap();
                    assert!(
                        !straddling.ok,
                        "later member predating recovered-history cutoff must withhold assembled message"
                    );
                    assert_eq!(straddling.payload, guessed.payload);
                    let clean = state2
                        .read_room_history(&room, &actor, clean_ref, None, 0)
                        .await
                        .unwrap();
                    assert!(
                        clean.ok,
                        "message whose members are all after the cutoff must stay readable"
                    );
                });
        })
        .unwrap()
        .join()
        .unwrap();
}
