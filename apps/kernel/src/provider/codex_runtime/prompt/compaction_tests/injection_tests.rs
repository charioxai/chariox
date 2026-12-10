//! A compaction can arrive while the context-injection RPC waits for its acknowledgement.
use super::*;

fn context_text(context: &Value) -> &str {
    context["params"]["items"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
}

fn assert_compaction_during_injection(
    compacted_thread: &str,
    reject_repair: bool,
    repair_compaction: Option<&str>,
) {
    let matching_thread = compacted_thread == "owned-thread";
    let repair_invalidated = repair_compaction == Some("owned-thread");
    let repair_compaction = repair_compaction.map(str::to_owned);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let compacted_thread = compacted_thread.to_owned();
    let (ready_tx, ready_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut socket = accept(stream).unwrap();
        let initial_context = request(&mut socket, "thread/inject_items");
        reply(&mut socket, &initial_context, json!({}));
        let first_turn = request(&mut socket, "turn/start");
        reply(&mut socket, &first_turn, json!({"turn":{"id":"original"}}));
        socket
            .send(Message::Text(
                json!({"method":"turn/completed","params":{
                    "turn":{"id":"original","status":"completed","items":[]}
                }})
                .to_string()
                .into(),
            ))
            .unwrap();
        ready_tx.send(()).unwrap();

        let suffix = request(&mut socket, "thread/inject_items");
        assert_eq!(context_text(&suffix), "TURN_TWO");
        // This ordering forces send_request_buffering_notifications to read the
        // compaction after context selection but before injection acknowledgement.
        socket
            .send(Message::Text(
                json!({"method":"item/completed","params":{
                    "threadId":compacted_thread,"turnId":"standalone-compaction",
                    "item":{"type":"contextCompaction","id":"compaction"}
                }})
                .to_string()
                .into(),
            ))
            .unwrap();
        reply(&mut socket, &suffix, json!({}));
        let read_next = |socket: &mut WebSocket<TcpStream>| -> Option<Value> {
            match socket.read() {
                Ok(Message::Text(text)) => Some(serde_json::from_str(&text).unwrap()),
                Ok(Message::Close(_)) | Err(_) => None,
                other => panic!("expected a provider request, got {other:?}"),
            }
        };
        let mut next = read_next(&mut socket).unwrap();
        let repaired_context = if next["method"] == "thread/inject_items" {
            assert_eq!(next["params"]["threadId"], "owned-thread");
            let repaired = context_text(&next).to_owned();
            if reject_repair {
                socket
                    .send(Message::Text(
                        json!({"id":next["id"],"error":{
                            "code":-32601,"message":"repair refused"
                        }})
                        .to_string()
                        .into(),
                    ))
                    .unwrap();
                assert!(!matches!(socket.read(), Ok(Message::Text(_))));
                return (initial_context, Some(repaired), false);
            }
            if let Some(thread_id) = repair_compaction {
                socket
                    .send(Message::Text(
                        json!({"method":"item/completed","params":{
                            "threadId":thread_id,"turnId":"second-compaction",
                            "item":{"type":"contextCompaction","id":"second-compaction"}
                        }})
                        .to_string()
                        .into(),
                    ))
                    .unwrap();
            }
            reply(&mut socket, &next, json!({}));
            let Some(request) = read_next(&mut socket) else {
                return (initial_context, Some(repaired), false);
            };
            next = request;
            Some(repaired)
        } else {
            None
        };
        assert_eq!(next["method"], "turn/start");
        assert_eq!(next["params"]["threadId"], "owned-thread");
        assert_eq!(
            next["params"]["input"],
            json!([{"type":"text","text":"second"}])
        );
        reply(&mut socket, &next, json!({"turn":{"id":"successor"}}));
        (initial_context, repaired_context, true)
    });
    let (socket, _) = connect(&endpoint).unwrap();
    let run = RuntimeProviderRun::new(
        "injection-compaction-run",
        &LaunchProviderRequest::new("session", "codex", "codex", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "injection compaction fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let mut state = CodexRuntimeState::new(endpoint, "owned-thread".into(), socket, 1);
    state.ephemeral = true;
    let envelope = |visible: &str, turn: &str| {
        let mut envelope = PromptEnvelope::new(
            visible,
            format!("STABLE_BASE\n\n{turn}"),
            Vec::new(),
            PromptManifest::current(),
        );
        envelope.hidden_base = "STABLE_BASE".into();
        envelope
    };
    submit_codex_prompt(&run, &mut state, &envelope("first", "TURN_ONE")).unwrap();
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut completed = false;
    while Instant::now() < deadline {
        let poll = drain_codex_events(&run, &mut state, None).unwrap();
        assert!(poll.chunks.is_empty());
        if poll.prompt_completed {
            completed = true;
            break;
        }
        thread::yield_now();
    }
    assert!(completed);
    assert!(state.active_turn_id.is_none());
    assert_eq!(state.delivered_hidden_base.as_deref(), Some("STABLE_BASE"));
    let result = submit_codex_prompt(&run, &mut state, &envelope("second", "TURN_TWO"));
    let active_turn = state.active_turn_id.clone();
    let delivered_base = state.delivered_hidden_base.clone();
    let compaction_retired = !state.buffered_notifications.iter().any(|notification| {
        matches!(
            notification,
            crate::provider::CodexNotification::ContextCompacted { .. }
        )
    });
    drop(state);
    let (initial_context, repaired_context, successor_started) = server.join().unwrap();
    assert!(context_text(&initial_context).contains("STABLE_BASE"));
    assert_eq!(repaired_context.is_some(), matching_thread);
    if let Some(repaired) = repaired_context {
        assert_eq!(repaired, "STABLE_BASE\n\nTURN_TWO");
    }
    if matching_thread {
        assert!(compaction_retired);
    }
    if reject_repair || repair_invalidated {
        assert!(result.unwrap_err().to_string().contains(if reject_repair {
            "repair refused"
        } else {
            "compacted during hidden context delivery"
        }));
        assert!(!successor_started);
        assert!(active_turn.is_none());
        assert!(delivered_base.is_none());
    } else {
        result.unwrap();
        assert!(successor_started);
        assert_eq!(active_turn.as_deref(), Some("successor"));
        assert_eq!(delivered_base.as_deref(), Some("STABLE_BASE"));
    }
}

#[test]
fn compaction_during_injection_or_repair_ack_settles_by_thread() {
    {
        // Compaction before injection ack restores the base before successor.
        assert_compaction_during_injection("owned-thread", false, None);
    }
    {
        // Foreign compaction before injection ack keeps the suffix.
        assert_compaction_during_injection("other-thread", false, None);
    }
    {
        // Rejected base repair does not start the successor.
        assert_compaction_during_injection("owned-thread", true, None);
    }
    {
        // Compaction before repair ack does not start the successor.
        assert_compaction_during_injection("owned-thread", false, Some("owned-thread"));
    }
    {
        // Foreign compaction before repair ack keeps the repaired base.
        assert_compaction_during_injection("owned-thread", false, Some("other-thread"));
    }
}

fn assert_compaction_during_full_injection(compacted_thread: &str) {
    let matching_thread = compacted_thread == "owned-thread";
    let compacted_thread = compacted_thread.to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut socket = accept(stream).unwrap();
        let context = request(&mut socket, "thread/inject_items");
        assert_eq!(context_text(&context), "STABLE_BASE\n\nTURN_ONE");
        socket
            .send(Message::Text(
                json!({"method":"item/completed","params":{
                    "threadId":compacted_thread,"turnId":"standalone-compaction",
                    "item":{"type":"contextCompaction","id":"compaction"}
                }})
                .to_string()
                .into(),
            ))
            .unwrap();
        reply(&mut socket, &context, json!({}));
        match socket.read() {
            Ok(Message::Text(text)) => {
                let turn: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(turn["method"], "turn/start");
                assert_eq!(turn["params"]["threadId"], "owned-thread");
                assert_eq!(
                    turn["params"]["input"],
                    json!([{"type":"text","text":"first"}])
                );
                reply(&mut socket, &turn, json!({"turn":{"id":"original"}}));
                true
            }
            Ok(Message::Close(_)) | Err(_) => false,
            other => panic!("expected a provider request, got {other:?}"),
        }
    });
    let (socket, _) = connect(&endpoint).unwrap();
    let run = RuntimeProviderRun::new(
        "full-injection-compaction-run",
        &LaunchProviderRequest::new("session", "codex", "codex", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "full injection compaction fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let mut state = CodexRuntimeState::new(endpoint, "owned-thread".into(), socket, 1);
    let mut envelope = PromptEnvelope::new(
        "first",
        "STABLE_BASE\n\nTURN_ONE",
        Vec::new(),
        PromptManifest::current(),
    );
    envelope.hidden_base = "STABLE_BASE".into();
    let result = submit_codex_prompt(&run, &mut state, &envelope);
    let delivered_base = state.delivered_hidden_base.clone();
    let active_turn = state.active_turn_id.clone();
    drop(state);
    let started = server.join().unwrap();
    if matching_thread {
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("compacted during hidden context delivery"));
        assert!(!started);
        assert!(active_turn.is_none());
        assert!(delivered_base.is_none());
    } else {
        result.unwrap();
        assert!(started);
        assert_eq!(active_turn.as_deref(), Some("original"));
        assert_eq!(delivered_base.as_deref(), Some("STABLE_BASE"));
    }
}

#[test]
fn compaction_before_full_injection_ack_settles_by_thread() {
    {
        // Compaction before full injection ack does not start the turn.
        assert_compaction_during_full_injection("owned-thread");
    }
    {
        // Foreign compaction before full injection ack keeps the base.
        assert_compaction_during_full_injection("other-thread");
    }
}
