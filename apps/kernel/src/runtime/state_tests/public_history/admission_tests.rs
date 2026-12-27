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
fn row2615_read_a_two_mib_public_answer_to_its_last_character() {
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
                    let text = format!(
                        "{}{}最終",
                        "abcd ".repeat(420_000),
                        "標題\\\"\n".repeat(12_000)
                    );
                    let event = state
                        .owned
                        .operational_history_store
                        .append_operational_event(
                            HistoryEventKind::ProviderOutput,
                            Some(crate::history::HistoryEventRole::Assistant),
                            Some(text.clone()),
                            Default::default(),
                            crate::history::HistoryEventTurnContext {
                                session_id: Some(room.id().into()),
                                agent_id: Some(actor.id().into()),
                                public_history_owner_user_id: Some(room.owner_user_id().into()),
                                ..Default::default()
                            },
                        )
                        .unwrap();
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
                            assert_eq!(payload["event"]["truncated"], false);
                            break;
                        }
                    }
                    assert_eq!(assembled.len(), text.len());
                    assert!(assembled == text);
                });
        })
        .unwrap()
        .join()
        .unwrap();
}
