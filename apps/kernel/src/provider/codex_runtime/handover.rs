//! Hot reload: a running Codex turn continues in the next kernel program on
//! the same app-server connection. The app-server keeps running the turn, and
//! what it streams during the swap waits in the connection, so every delta
//! arrives once and in order.

use std::collections::BTreeMap;
use std::os::fd::{FromRawFd, IntoRawFd};

use serde::{Deserialize, Serialize};

use crate::provider::codex_client::{
    continue_codex_socket, UnavailableWorkspaceSandbox, WorkspaceApprovalState,
};
use crate::provider::CodexNotification;

use super::transcript::{CodexTextTranscriptState, CodexToolTranscriptState};
use super::turn::CodexTurnTracker;
use super::CodexRuntimeState;

/// What the next kernel program needs to continue a Codex turn; the
/// app-server process itself is handed over as a PTY.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CodexHandover {
    endpoint: String,
    thread_id: String,
    turn_id: String,
    // The inherited app-server connection, and the bytes of a message the
    // previous program had read only in part.
    connection: i32,
    unread: Vec<u8>,
    next_request_id: u64,
    // Notifications already read from the connection, not yet applied.
    buffered_notifications: Vec<CodexNotification>,
    text_items: BTreeMap<String, CodexTextTranscriptState>,
    // Running tools keep their input, the output so far and an unfinished
    // UTF-8 character: the next delta extends them instead of starting over.
    tool_items: BTreeMap<String, CodexToolTranscriptState>,
    // The completion evidence already applied: a turn whose last item came
    // before the swap is settled from it when no `turn/completed` follows.
    turn_tracker: CodexTurnTracker,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_approval: Option<WorkspaceApprovalState>,
    // A predecessor program (L12) tracked no usage baseline; the adopted turn starts one.
    #[serde(default)]
    usage_tracker: super::model_usage::CodexUsageTracker,
    selected_model: Option<String>,
    // Row 1274: Codex compacted this turn's conversation and the turn's context is still owed
    // to it; the next program delivers it on its first quiet read. A predecessor owed none.
    #[serde(default)]
    context_owed_after_compaction: bool,
}

impl CodexHandover {
    pub(crate) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(crate) fn connection(&self) -> i32 {
        self.connection
    }

    pub(crate) fn pending_goal_approval(&self) -> Option<&crate::provider::NativeApprovalGoal> {
        self.workspace_approval.as_ref()?.pending_goal_approval()
    }
}

/// The run's turn with its connection, when one is running on a thread the
/// app-server keeps; otherwise the state back.
pub(crate) fn hand_over_codex_turn(
    mut state: CodexRuntimeState,
) -> Result<CodexHandover, Box<CodexRuntimeState>> {
    let Some(turn_id) = state.active_turn_id.clone() else {
        return Err(Box::new(state));
    };
    if !state.thread_ready() || state.ephemeral || state.notification_only {
        return Err(Box::new(state));
    }
    // A pong the socket owes goes out before the connection changes hands.
    let parts = state
        .socket
        .flush()
        .map_err(std::io::Error::other)
        .and_then(|()| state.socket.get_mut().hand_over());
    let (tcp, unread) = match parts {
        Ok(parts) => parts,
        Err(error) => {
            crate::logging::warn_with_fields(
                "hot_reload.codex",
                "the Codex connection could not be handed over; the turn stops as for a restart",
                serde_json::json!({ "thread_id": state.thread_id(), "error": error.to_string() }),
            );
            return Err(Box::new(state));
        }
    };
    let endpoint = state.endpoint().to_string();
    let thread_id = state.thread_id().to_string();
    let next_request_id = state.next_request_id;
    let buffered_notifications = std::mem::take(&mut state.buffered_notifications);
    let text_items = std::mem::take(&mut state.text_items);
    let tool_items = std::mem::take(&mut state.tool_items);
    let turn_tracker = std::mem::take(&mut state.turn_tracker);
    let workspace_approval = state
        .unavailable_workspace_sandbox
        .take()
        .map(|sandbox| sandbox.hand_over());
    let usage_tracker = std::mem::take(&mut state.usage_tracker);
    let selected_model = state.selected_model.take();
    let context_owed_after_compaction = state.running_turn_context_redelivery_due;
    // This program's descriptor closes; the connection stays open in `tcp`.
    drop(state);
    Ok(CodexHandover {
        endpoint,
        thread_id,
        turn_id,
        connection: tcp.into_raw_fd(),
        unread,
        next_request_id,
        buffered_notifications,
        text_items,
        tool_items,
        turn_tracker,
        workspace_approval,
        usage_tracker,
        selected_model,
        context_owed_after_compaction,
    })
}

/// The running turn of an adopted connection, until its prompt is submitted.
#[derive(Debug)]
pub(super) struct AdoptedTurn {
    turn_id: String,
    buffered_notifications: Vec<CodexNotification>,
    text_items: BTreeMap<String, CodexTextTranscriptState>,
    tool_items: BTreeMap<String, CodexToolTranscriptState>,
    turn_tracker: CodexTurnTracker,
    usage_tracker: super::model_usage::CodexUsageTracker,
    selected_model: Option<String>,
    context_owed_after_compaction: bool,
}

/// The runtime of a handed-over turn, reading on where the previous program
/// stopped.
pub(super) fn adopt(turn: CodexHandover) -> CodexRuntimeState {
    // SAFETY: the handover names this inherited descriptor for this run only,
    // and the hot reload gives each handover to one claim.
    let tcp = unsafe { std::net::TcpStream::from_raw_fd(turn.connection) };
    let socket = continue_codex_socket(tcp, turn.unread);
    let mut state =
        CodexRuntimeState::new(turn.endpoint, turn.thread_id, socket, turn.next_request_id);
    state.unavailable_workspace_sandbox = turn
        .workspace_approval
        .map(UnavailableWorkspaceSandbox::adopt);
    state.adopted_turn = Some(AdoptedTurn {
        turn_id: turn.turn_id,
        buffered_notifications: turn.buffered_notifications,
        text_items: turn.text_items,
        tool_items: turn.tool_items,
        turn_tracker: turn.turn_tracker,
        usage_tracker: turn.usage_tracker,
        selected_model: turn.selected_model,
        context_owed_after_compaction: turn.context_owed_after_compaction,
    });
    state
}

/// Continues the handed-over turn on this program.
pub(super) fn continue_turn(state: &mut CodexRuntimeState, turn: AdoptedTurn) {
    state.turn_tracker = turn.turn_tracker;
    state.usage_tracker = turn.usage_tracker;
    state.selected_model = turn.selected_model;
    // The turn's context goes out on its first quiet read when a compaction left it owed.
    state.running_turn_context_redelivery_due = turn.context_owed_after_compaction;
    state.turn_tracker.note_activity();
    state.last_completed_turn = None;
    state.active_turn_id = Some(turn.turn_id);
    state.buffered_notifications = turn.buffered_notifications;
    state.text_items = turn.text_items;
    state.tool_items = turn.tool_items;
    // Everything the turn streamed meanwhile waits in the connection: a turn
    // that ended during the swap must not settle before it is read. Only
    // completion evidence, handed over or new, asks the server again.
    state.authoritative_backfill_gate =
        super::backfill::CodexAuthoritativeBackfillGate::started_reconciled(
            std::time::Instant::now(),
        );
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::time::Duration;

    use tokio_tungstenite::tungstenite::{accept, Message};

    use super::*;
    use crate::provider::{test_codex_connect, ProviderRuntimeBinding};

    /// A poll that did not drain to quiet reads one notification ahead: the
    /// turn goes over with it, and the next program applies it first.
    #[test]
    fn a_handover_carries_the_notifications_already_read() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            socket.send(Message::text("after the swap")).unwrap();
            // Keep the connection open until the test drops its end.
            while socket.read().is_ok() {}
        });
        let (socket, ()) = test_codex_connect(&endpoint).unwrap();
        let ProviderRuntimeBinding::Codex(binding) =
            CodexRuntimeState::active_turn_binding_fixture(endpoint, socket)
        else {
            unreachable!("a Codex fixture")
        };
        let mut state = binding.state;
        let read_ahead = CodexNotification::AgentMessageDelta {
            item_id: "msg-1".into(),
            delta: "read ahead".into(),
        };
        state.buffered_notifications.push(read_ahead.clone());

        let handover =
            hand_over_codex_turn(state).unwrap_or_else(|_| panic!("a running turn is handed over"));
        // Through the handover file, as the next program reads it.
        let handover: CodexHandover =
            serde_json::from_slice(&serde_json::to_vec(&handover).unwrap()).unwrap();
        let mut adopted = adopt(handover);
        let turn = adopted.adopted_turn.take().unwrap();
        continue_turn(&mut adopted, turn);
        adopted
            .socket
            .get_ref()
            .tcp()
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();

        assert_eq!(adopted.buffered_notifications, [read_ahead]);
        assert_eq!(adopted.active_turn_id.as_deref(), Some("notification-turn"));
        assert_eq!(
            adopted.socket.read().unwrap(),
            Message::text("after the swap")
        );
        drop(adopted);
        server.join().unwrap();
    }

    /// A Stop can arrive before the turn's prompt is submitted here. It must reach the turn, and
    /// the next prompt must not be taken for its continuation.
    #[test]
    fn a_stop_before_the_turn_continues_here_interrupts_it() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            let mut asked = Vec::new();
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else {
                    continue;
                };
                let request: serde_json::Value = serde_json::from_str(&text).unwrap();
                asked.push((
                    request["method"].as_str().unwrap_or_default().to_string(),
                    request["params"]["turnId"].as_str().map(str::to_string),
                ));
                let answer = serde_json::json!({ "id": request["id"], "result": {} });
                socket.send(Message::text(answer.to_string())).unwrap();
            }
            asked
        });
        let (socket, ()) = test_codex_connect(&endpoint).unwrap();
        let ProviderRuntimeBinding::Codex(binding) =
            CodexRuntimeState::active_turn_binding_fixture(endpoint, socket)
        else {
            unreachable!("a Codex fixture")
        };
        let mut adopted = adopt(
            hand_over_codex_turn(binding.state)
                .unwrap_or_else(|_| panic!("a running turn is handed over")),
        );

        super::super::interrupt::abort_codex_turn("stopped-after-swap", &mut adopted).unwrap();

        assert!(adopted.adopted_turn.is_none());
        assert_eq!(adopted.active_turn_id, None);
        drop(adopted);
        assert!(server
            .join()
            .unwrap()
            .contains(&("turn/interrupt".into(), Some("notification-turn".into()))));
    }

    /// A hot reload from L12 hands over no usage baseline: the turn is still adopted.
    #[test]
    fn a_predecessor_handover_without_a_usage_baseline_is_adopted() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            while socket.read().is_ok() {}
        });
        let (socket, ()) = test_codex_connect(&endpoint).unwrap();
        let ProviderRuntimeBinding::Codex(binding) =
            CodexRuntimeState::active_turn_binding_fixture(endpoint, socket)
        else {
            unreachable!("a Codex fixture")
        };
        let handover = hand_over_codex_turn(binding.state)
            .unwrap_or_else(|_| panic!("a running turn is handed over"));
        let mut written = serde_json::to_value(&handover).unwrap();
        assert!(written
            .as_object_mut()
            .unwrap()
            .remove("usage_tracker")
            .is_some());

        let handover: CodexHandover =
            serde_json::from_value(written).expect("an L12 handover is read");
        drop(adopt(handover));
        server.join().unwrap();
    }

    /// The answer was applied before the swap and no `turn/completed`
    /// follows: the next program still asks the server for the turn's record.
    #[test]
    fn a_turn_answered_before_the_swap_still_settles() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            while socket.read().is_ok() {}
        });
        let (socket, ()) = test_codex_connect(&endpoint).unwrap();
        let ProviderRuntimeBinding::Codex(binding) =
            CodexRuntimeState::active_turn_binding_fixture(endpoint, socket)
        else {
            unreachable!("a Codex fixture")
        };
        let mut state = binding.state;
        state.turn_tracker.note_assistant_content();
        state.turn_tracker.note_assistant_item_completed();

        let handover =
            hand_over_codex_turn(state).unwrap_or_else(|_| panic!("a running turn is handed over"));
        let handover: CodexHandover =
            serde_json::from_slice(&serde_json::to_vec(&handover).unwrap()).unwrap();
        let mut adopted = adopt(handover);
        let turn = adopted.adopted_turn.take().unwrap();
        continue_turn(&mut adopted, turn);

        // The connection stays quiet past the grace.
        adopted
            .turn_tracker
            .force_assistant_evidence_quiet_for_tests(Duration::from_secs(1));
        let evidence = super::super::drain::codex_turn_recovery_evidence(
            crate::provider::AgentEndpointMode::Managed,
            true,
            &adopted.turn_tracker,
            true,
        );
        assert!(
            adopted.authoritative_backfill_gate.is_due(
                true,
                evidence,
                std::time::Instant::now() + Duration::from_secs(1)
            ),
            "the adopted turn never asks for its record: {:?}",
            adopted.turn_tracker
        );
        drop(adopted);
        server.join().unwrap();
    }

    /// A tool still running at the swap keeps its command, the output so far
    /// and the half of a character it had read: the next delta extends them.
    #[test]
    fn a_running_tool_continues_its_transcript_after_the_swap() {
        use base64::Engine as _;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            while socket.read().is_ok() {}
        });
        let (socket, ()) = test_codex_connect(&endpoint).unwrap();
        let ProviderRuntimeBinding::Codex(binding) =
            CodexRuntimeState::active_turn_binding_fixture(endpoint, socket)
        else {
            unreachable!("a Codex fixture")
        };
        let mut state = binding.state;
        let exec_delta = |bytes: &[u8]| CodexNotification::ExecCommandOutputDelta {
            call_id: "cmd-1".into(),
            chunk: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        let mut chunks = Vec::new();
        for notification in [
            CodexNotification::ItemStarted {
                item: serde_json::json!({
                    "type": "commandExecution",
                    "id": "cmd-1",
                    "command": "ls -la",
                    "status": "inProgress",
                }),
            },
            CodexNotification::McpToolCallProgress {
                item_id: "mcp-1".into(),
                message: "step one".into(),
            },
            // "é" is 0xC3 0xA9: the swap falls between its bytes.
            exec_delta(b"alpha \xc3"),
        ] {
            apply_to_state(&mut state, notification, &mut chunks);
        }

        let handover =
            hand_over_codex_turn(state).unwrap_or_else(|_| panic!("a running turn is handed over"));
        let handover: CodexHandover =
            serde_json::from_slice(&serde_json::to_vec(&handover).unwrap()).unwrap();
        let mut adopted = adopt(handover);
        let turn = adopted.adopted_turn.take().unwrap();
        continue_turn(&mut adopted, turn);

        chunks.clear();
        for notification in [
            exec_delta(b"\xa9 beta\n"),
            CodexNotification::McpToolCallProgress {
                item_id: "mcp-1".into(),
                message: "step two".into(),
            },
        ] {
            apply_to_state(&mut adopted, notification, &mut chunks);
        }

        let snapshot = |key: &str| -> serde_json::Value {
            let chunk = chunks
                .iter()
                .rev()
                .find(|chunk| chunk.merge_key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("no update for {key}: {chunks:?}"));
            serde_json::from_slice(&chunk.bytes).unwrap()
        };
        let command = snapshot("cmd-1");
        assert_eq!(command["output"], "alpha \u{e9} beta");
        assert_eq!(command["input"]["command"], "ls -la", "{command}");
        let progress = snapshot("mcp-1").to_string();
        assert!(
            progress.contains("step one") && progress.contains("step two"),
            "progress lost across the swap: {progress}"
        );
        drop(adopted);
        server.join().unwrap();
    }

    fn apply_to_state(
        state: &mut CodexRuntimeState,
        notification: CodexNotification,
        chunks: &mut Vec<super::super::CodexOutputChunk>,
    ) {
        super::super::events::apply_notification(
            notification,
            &mut state.active_turn_id,
            &mut state.turn_tracker,
            &mut state.text_items,
            &mut state.tool_items,
            chunks,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut false,
            &mut None,
            &mut None,
        );
    }
}
