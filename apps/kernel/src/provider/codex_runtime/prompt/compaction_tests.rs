//! Compaction invalidates the thread's hidden base without admitting another turn's output.
#[path = "compaction_tests/injection_tests.rs"]
mod injection_tests;
#[path = "compaction_tests/midturn_tests.rs"]
mod midturn_tests;

use std::collections::BTreeMap;
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{accept, Message, WebSocket};

use crate::prompt_assembly::{PromptEnvelope, PromptManifest};
use crate::provider::test_codex_connect as connect;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};

use super::super::drain::drain_codex_events;
use super::super::interrupt::abort_codex_turn;
use super::super::state::CodexRuntimeState;
use super::submit_codex_prompt;

fn request(socket: &mut WebSocket<TcpStream>, method: &str) -> Value {
    let message = socket.read().expect("read provider request");
    let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(value["method"], method);
    value
}

fn reply(socket: &mut WebSocket<TcpStream>, request: &Value, result: Value) {
    socket
        .send(Message::Text(
            json!({"id": request["id"], "result": result})
                .to_string()
                .into(),
        ))
        .unwrap();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactionPath {
    Drain,
    Stop,
    IdleStop,
    Backfill,
}

fn assert_compaction_followup(path: CompactionPath, compacted_thread: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let compacted_thread = compacted_thread.to_string();
    let matching_thread = compacted_thread == "owned-thread";
    let (ready_tx, ready_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut socket = accept(stream).unwrap();
        let first_context = request(&mut socket, "thread/inject_items");
        reply(&mut socket, &first_context, json!({}));
        let first = request(&mut socket, "turn/start");
        reply(&mut socket, &first, json!({"turn": {"id": "original"}}));

        let completed = json!({"method": "turn/completed", "params": {
            "turn": {"id": "original", "status": "completed", "items": []}
        }});
        let pending = match path {
            CompactionPath::Drain => None,
            CompactionPath::Stop => Some(request(&mut socket, "turn/interrupt")),
            CompactionPath::IdleStop => {
                socket
                    .send(Message::Text(completed.to_string().into()))
                    .unwrap();
                ready_tx.send(()).unwrap();
                Some(request(&mut socket, "thread/backgroundTerminals/clean"))
            }
            CompactionPath::Backfill => {
                ready_tx.send(()).unwrap();
                Some(request(&mut socket, "thread/turns/list"))
            }
        };
        socket
            .send(Message::Text(
                json!({
                    "method": "item/completed",
                    "params": {
                        "threadId": compacted_thread,
                        "turnId": "standalone-compaction",
                        "item": {"type": "contextCompaction", "id": "compaction"}
                    }
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        match path {
            CompactionPath::Drain => {
                socket
                    .send(Message::Text(completed.to_string().into()))
                    .unwrap();
                ready_tx.send(()).unwrap();
            }
            CompactionPath::Stop => {
                let interrupt = pending.unwrap();
                assert_eq!(interrupt["params"]["turnId"], "original");
                reply(&mut socket, &interrupt, json!({}));
                let clean = request(&mut socket, "thread/backgroundTerminals/clean");
                assert_eq!(clean["params"]["threadId"], "owned-thread");
                reply(&mut socket, &clean, json!({}));
            }
            CompactionPath::IdleStop => {
                let clean = pending.unwrap();
                assert_eq!(clean["params"]["threadId"], "owned-thread");
                reply(&mut socket, &clean, json!({}));
            }
            CompactionPath::Backfill => {
                let list = pending.unwrap();
                assert_eq!(list["params"]["threadId"], "owned-thread");
                reply(
                    &mut socket,
                    &list,
                    json!({"data": [{
                        "id": "original", "status": "completed", "items": [{
                            "type": "agentMessage", "id": "final", "phase": "final_answer", "text": "finished"
                        }]
                    }]}),
                );
            }
        }
        let second_context = request(&mut socket, "thread/inject_items");
        reply(&mut socket, &second_context, json!({}));
        let second = request(&mut socket, "turn/start");
        assert_eq!(second["params"]["threadId"], "owned-thread");
        assert_eq!(
            second["params"]["input"],
            json!([{"type": "text", "text": "second"}])
        );
        reply(&mut socket, &second, json!({"turn": {"id": "successor"}}));
        (first_context, second_context)
    });
    let (socket, _) = connect(&endpoint).unwrap();
    let run = RuntimeProviderRun::new(
        "compaction-run",
        &LaunchProviderRequest::new("session", "codex", "codex", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "compaction fixture".into(),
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
    state.ephemeral = path != CompactionPath::Backfill;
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
    assert_eq!(state.delivered_hidden_base.as_deref(), Some("STABLE_BASE"));
    if path == CompactionPath::Stop {
        abort_codex_turn(run.id(), &mut state).unwrap();
        assert!(state.buffered_notifications.is_empty());
    } else {
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut completed = false;
        while Instant::now() < deadline {
            let poll = drain_codex_events(&run, &mut state, None).unwrap();
            if path == CompactionPath::Backfill {
                assert_eq!(
                    poll.chunks
                        .iter()
                        .flat_map(|chunk| chunk.bytes.clone())
                        .collect::<Vec<_>>(),
                    b"finished"
                );
            } else {
                assert!(poll.chunks.is_empty());
            }
            if poll.prompt_completed {
                completed = true;
                break;
            }
            thread::yield_now();
        }
        assert!(
            completed,
            "provider completion must arrive before the socket deadline"
        );
        if path == CompactionPath::IdleStop {
            assert!(state.active_turn_id.is_none());
            abort_codex_turn(run.id(), &mut state).unwrap();
            assert!(state.buffered_notifications.is_empty());
        }
    }
    assert!(state.active_turn_id.is_none());
    submit_codex_prompt(&run, &mut state, &envelope("second", "TURN_TWO")).unwrap();
    drop(state);
    let (first, second) = server.join().unwrap();
    let text = |context: &Value| {
        context["params"]["items"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(text(&first).contains("STABLE_BASE"));
    assert!(text(&second).contains("TURN_TWO"));
    assert_eq!(text(&second).contains("STABLE_BASE"), matching_thread);
}

#[test]
fn compaction_followup_reinjects_the_base_only_for_the_compacted_thread() {
    {
        // Standalone compaction reinjects the base on the same thread.
        assert_compaction_followup(CompactionPath::Drain, "owned-thread");
    }
    {
        // Accepted stop applies buffered compaction before reusing the thread.
        assert_compaction_followup(CompactionPath::Stop, "owned-thread");
    }
    {
        // Another threads compaction does not resend the base after drain.
        assert_compaction_followup(CompactionPath::Drain, "other-thread");
    }
    {
        // Another threads compaction does not resend the base after stop.
        assert_compaction_followup(CompactionPath::Stop, "other-thread");
    }
    {
        // Completion backfill compaction reinjects the base for the successor.
        assert_compaction_followup(CompactionPath::Backfill, "owned-thread");
    }
    {
        // Completion backfill from another thread keeps the delivered base.
        assert_compaction_followup(CompactionPath::Backfill, "other-thread");
    }
    {
        // Idle stop applies compaction buffered during terminal cleanup.
        assert_compaction_followup(CompactionPath::IdleStop, "owned-thread");
    }
    {
        // Idle stop ignores compaction from another thread.
        assert_compaction_followup(CompactionPath::IdleStop, "other-thread");
    }
}
