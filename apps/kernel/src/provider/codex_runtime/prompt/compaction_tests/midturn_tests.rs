//! Row 1274: Codex can compact a running turn's conversation. The compaction drops the hidden
//! developer item that named this turn's work_id and origin_prompt_id, so the kernel re-delivers
//! the running turn's context before the turn continues.
use super::*;

fn context_text(context: &Value) -> String {
    context["params"]["items"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The rest of a running turn, once the fixture sent what the test is about: wait up to two
/// seconds for the kernel's next input and answer it, complete the turn, then keep answering
/// requests until the kernel side closes. Returns the context the kernel re-delivered, if any.
fn serve_tail(socket: &mut WebSocket<TcpStream>, turn: &str, owned_thread: &str) -> Option<String> {
    // Peek the raw stream so waiting for the kernel's next input never leaves the websocket
    // mid-read.
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let pending = socket.get_ref().peek(&mut [0u8; 1]).is_ok_and(|n| n > 0);
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut redelivered: Option<Value> = None;
    let mut answer = |socket: &mut WebSocket<TcpStream>, message: Message| {
        let Ok(value) = serde_json::from_str::<Value>(message.to_text().unwrap_or("")) else {
            return;
        };
        if value["method"] == "thread/inject_items" {
            assert!(
                redelivered.is_none(),
                "the context must be re-delivered once: {value}"
            );
            redelivered = Some(value.clone());
        }
        // Answer every request: the context, the turn's record and the terminal cleanup.
        if value.get("id").is_some() && value.get("method").is_some() {
            let result = if value["method"] == "thread/turns/list" {
                json!({"data": [{"id": turn, "status": "completed", "items": []}]})
            } else {
                json!({})
            };
            reply(socket, &value, result);
        }
    };
    if pending {
        if let Ok(message) = socket.read() {
            answer(socket, message);
        }
    }
    socket
        .send(Message::Text(
            json!({"method": "turn/completed", "params": {
                "turn": {"id": turn, "status": "completed", "items": []}
            }})
            .to_string()
            .into(),
        ))
        .unwrap();
    // Keep serving until the kernel side closes, so the turn's completion never races a
    // closed connection.
    while let Ok(message) = socket.read() {
        answer(socket, message);
    }
    redelivered.map(|value| {
        assert_eq!(value["params"]["threadId"], owned_thread);
        context_text(&value)
    })
}

fn compaction(thread: &str, turn: &str) -> Message {
    Message::Text(
        json!({"method": "item/completed", "params": {
            "threadId": thread, "turnId": turn,
            "item": {"type": "contextCompaction", "id": "compaction"}
        }})
        .to_string()
        .into(),
    )
}

const RUNNING_CONTEXT: &str = "STABLE_BASE\n\n<chariox-work-context>work_id `work-now` origin_prompt_id `prompt-now`</chariox-work-context>";

fn running_envelope() -> PromptEnvelope {
    let mut envelope = PromptEnvelope::new(
        "work",
        RUNNING_CONTEXT.to_string(),
        Vec::new(),
        PromptManifest::current(),
    );
    envelope.hidden_base = "STABLE_BASE".into();
    envelope
}

fn fixture_run() -> RuntimeProviderRun {
    RuntimeProviderRun::new(
        "midturn-compaction-run",
        &LaunchProviderRequest::new("session", "codex", "codex", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "mid-turn compaction fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    )
}

/// Drain until the running turn completes; a turn that never completes fails the test.
fn drain_to_completion(run: &RuntimeProviderRun, state: &mut CodexRuntimeState) {
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut last_error = None;
    while Instant::now() < deadline {
        match drain_codex_events(run, state, None) {
            Ok(poll) if poll.prompt_completed => return,
            Ok(_) => {}
            Err(error) => last_error = Some(error.to_string()),
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("the running turn must still complete ({last_error:?})");
}

/// How the kernel holds the running turn when the compaction arrives.
#[derive(Clone, Copy)]
enum Fixture {
    /// The kernel started the turn on this connection.
    Started,
    /// A hot reload handed the running turn over; the next program continues it.
    #[cfg(unix)]
    HandedOver,
}

fn run_fixture(fixture: Fixture, compaction_thread: &'static str) -> Option<String> {
    let (owned_thread, turn) = match fixture {
        Fixture::Started => ("owned-thread", "running"),
        // The thread and turn of `active_turn_binding_fixture`.
        #[cfg(unix)]
        Fixture::HandedOver => ("notification-thread", "notification-turn"),
    };
    let compaction_thread = if compaction_thread == "owned-thread" {
        owned_thread
    } else {
        compaction_thread
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut socket = accept(stream).unwrap();
        if matches!(fixture, Fixture::Started) {
            let context = request(&mut socket, "thread/inject_items");
            reply(&mut socket, &context, json!({}));
            let start = request(&mut socket, "turn/start");
            reply(&mut socket, &start, json!({"turn": {"id": turn}}));
        }
        socket.send(compaction(compaction_thread, turn)).unwrap();
        serve_tail(&mut socket, turn, owned_thread)
    });
    let (socket, _) = connect(&endpoint).unwrap();
    let run = fixture_run();
    let mut state = match fixture {
        Fixture::Started => {
            let mut state = CodexRuntimeState::new(endpoint, owned_thread.into(), socket, 1);
            state.ephemeral = true;
            state
        }
        #[cfg(unix)]
        Fixture::HandedOver => handed_over(endpoint, socket),
    };
    // A handed-over turn's prompt is submitted again; the kernel continues the turn.
    submit_codex_prompt(&run, &mut state, &running_envelope()).unwrap();
    drain_to_completion(&run, &mut state);
    drop(state);
    server.join().unwrap()
}

/// The running turn as the next kernel program adopts it from a hot reload's handover file.
#[cfg(unix)]
fn handed_over(endpoint: String, socket: crate::provider::CodexSocket) -> CodexRuntimeState {
    hand_over(previous_program(endpoint, socket))
}

/// The previous kernel program's state of the running turn `notification-turn`.
#[cfg(unix)]
fn previous_program(endpoint: String, socket: crate::provider::CodexSocket) -> CodexRuntimeState {
    let crate::provider::ProviderRuntimeBinding::Codex(binding) =
        CodexRuntimeState::active_turn_binding_fixture(endpoint, socket)
    else {
        unreachable!("a Codex fixture")
    };
    binding.state
}

/// A hot reload: the previous program hands the turn over through the handover file.
#[cfg(unix)]
fn hand_over(state: CodexRuntimeState) -> CodexRuntimeState {
    use crate::provider::codex_runtime::handover::{adopt, hand_over_codex_turn, CodexHandover};
    let handover =
        hand_over_codex_turn(state).unwrap_or_else(|_| panic!("a running turn is handed over"));
    let handover: CodexHandover =
        serde_json::from_slice(&serde_json::to_vec(&handover).unwrap()).unwrap();
    adopt(handover)
}

fn assert_names_the_running_turn(redelivered: &str) {
    assert!(
        redelivered.contains("origin_prompt_id `prompt-now`")
            && redelivered.contains("work_id `work-now`"),
        "re-delivered context must name the running turn's ids: {redelivered}"
    );
    assert!(
        redelivered.contains("STABLE_BASE"),
        "compaction dropped the base too: {redelivered}"
    );
}

#[test]
fn a_compaction_during_a_running_turn_redelivers_that_turns_context() {
    let redelivered = run_fixture(Fixture::Started, "owned-thread")
        .expect("the kernel must re-send the running turn's context after the compaction");
    assert_names_the_running_turn(&redelivered);
}

#[test]
fn another_threads_compaction_does_not_redeliver_the_context() {
    assert_eq!(run_fixture(Fixture::Started, "other-thread"), None);
}

/// A turn continued across a hot reload is still this prompt's turn: a compaction after the
/// swap re-delivers its ids too.
#[cfg(unix)]
#[test]
fn a_compaction_after_a_hot_reload_redelivers_the_continued_turns_context() {
    let redelivered = run_fixture(Fixture::HandedOver, "owned-thread")
        .expect("the kernel must re-send the handed-over turn's context after the compaction");
    assert_names_the_running_turn(&redelivered);
}

/// Review P2: the previous program read the compaction in a poll that hit its read limit, so the
/// context was owed but not yet sent when the hot reload took the turn. The next program owes it
/// too and sends it once, on its first quiet read, without another compaction.
#[cfg(unix)]
#[test]
fn a_compaction_read_before_a_hot_reload_is_redelivered_after_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let (sent_tx, sent_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut socket = accept(stream).unwrap();
        socket
            .send(compaction("notification-thread", "notification-turn"))
            .unwrap();
        // More output than one poll reads, so the previous program is never quiet.
        for _ in 0..(2 * super::super::super::drain::CODEX_EVENT_DRAIN_MAX_LIVE_NOTIFICATIONS) {
            socket
                .send(Message::Text(
                    json!({"method": "item/agentMessage/delta", "params": {
                        "threadId": "notification-thread", "turnId": "notification-turn",
                        "itemId": "answer", "delta": "x"
                    }})
                    .to_string()
                    .into(),
                ))
                .unwrap();
        }
        sent_tx.send(()).unwrap();
        serve_tail(&mut socket, "notification-turn", "notification-thread")
    });
    let (socket, _) = connect(&endpoint).unwrap();
    let run = fixture_run();
    let mut previous = previous_program(endpoint, socket);
    sent_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(50));
    let poll = drain_codex_events(&run, &mut previous, None).unwrap();
    assert!(!poll.prompt_completed);
    assert!(
        previous.running_turn_context_redelivery_due,
        "the previous program read the compaction and owes the context"
    );
    let mut next = hand_over(previous);
    submit_codex_prompt(&run, &mut next, &running_envelope()).unwrap();
    drain_to_completion(&run, &mut next);
    drop(next);
    let redelivered = server
        .join()
        .unwrap()
        .expect("the next program must send the context the previous one owed");
    assert_names_the_running_turn(&redelivered);
}

/// Review P2: a steer's own context delivery can read the compaction before its
/// acknowledgement, so the drain never sees it. The steer's prompt names the running turn's
/// origin but carries none of its work context; the running turn's context goes again.
#[test]
fn a_compaction_read_by_a_steer_redelivers_the_running_turns_context() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut socket = accept(stream).unwrap();
        let context = request(&mut socket, "thread/inject_items");
        reply(&mut socket, &context, json!({}));
        let start = request(&mut socket, "turn/start");
        reply(&mut socket, &start, json!({"turn": {"id": "running"}}));
        // The steer's context: Codex compacts before acknowledging it.
        let steer_context = request(&mut socket, "thread/inject_items");
        socket.send(compaction("owned-thread", "running")).unwrap();
        reply(&mut socket, &steer_context, json!({}));
        // The steer repairs the base it can no longer count on, then steers.
        let repair = request(&mut socket, "thread/inject_items");
        assert!(!context_text(&repair).contains("work-now"));
        reply(&mut socket, &repair, json!({}));
        let steer = request(&mut socket, "turn/steer");
        reply(&mut socket, &steer, json!({"turnId": "running"}));
        serve_tail(&mut socket, "running", "owned-thread")
    });
    let (socket, _) = connect(&endpoint).unwrap();
    let run = fixture_run();
    let mut state = CodexRuntimeState::new(endpoint, "owned-thread".into(), socket, 1);
    submit_codex_prompt(&run, &mut state, &running_envelope()).unwrap();
    let mut steer = PromptEnvelope::new(
        "steer",
        "STABLE_BASE\n\n<chariox-agent-message-origin>use `prompt-now` in this turn</chariox-agent-message-origin>".to_string(),
        Vec::new(),
        PromptManifest::current(),
    )
    .with_steering(true);
    steer.hidden_base = "STABLE_BASE".into();
    submit_codex_prompt(&run, &mut state, &steer).unwrap();
    drain_to_completion(&run, &mut state);
    drop(state);
    let redelivered = server
        .join()
        .unwrap()
        .expect("the kernel must re-send the running turn's context after the steer's compaction");
    assert_names_the_running_turn(&redelivered);
}
