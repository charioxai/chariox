//! Codex prompt turn start, interruption, and turn-id extraction.

use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::{CodexClient, CodexNotification, RuntimeProviderRun};

use super::input::codex_input;
#[cfg(test)]
use super::interrupt::{
    abort_codex_turn, codex_turn_interrupt_is_waiting_for_task_start, codex_turn_is_terminal,
    note_codex_turn_interrupt_accepted,
};
use super::run_config::{codex_client_for_run, normalize_codex_model, normalize_variant};
use super::turn::CodexTurnTracker;
use super::CodexRuntimeState;

#[cfg(test)]
#[path = "prompt/compaction_tests.rs"]
mod compaction_tests;

const CODEX_MCP_THREAD_INIT_RETRY_TIMEOUT: Duration = Duration::from_secs(150);
const CODEX_MCP_THREAD_INIT_RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// Row 1274: the running turn's whole hidden context, kept so a compaction during the turn can
/// re-deliver it. A steer continues the same turn and keeps its ids; a new turn replaces them.
fn remember_running_turn_context(state: &mut CodexRuntimeState, envelope: &PromptEnvelope) {
    if envelope.steering {
        return;
    }
    let full = envelope.hidden_system_context.trim();
    // Same trimmed base `delivered_hidden_base` is compared against.
    let base = hidden_context_for_provider(&envelope.hidden_base).unwrap_or_default();
    state.running_turn_hidden_context =
        (!full.is_empty()).then(|| (base.to_string(), full.to_string()));
    state.running_turn_context_redelivery_due = false;
}

pub fn submit_codex_prompt(
    run: &RuntimeProviderRun,
    state: &mut CodexRuntimeState,
    envelope: &PromptEnvelope,
) -> Result<(), DaemonError> {
    // A steering command can wait in the provider actor mailbox while the
    // original turn is cancelled or completes. Never reinterpret it as a new
    // turn once that target has gone away.
    if envelope.steering && state.active_turn_id.is_none() {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "turn/steer",
            message: "active Codex turn settled before steering delivery".to_string(),
        }
        .steer_not_submitted(true));
    }
    #[cfg(unix)]
    if let Some(turn) = state.adopted_turn.take() {
        // A hot reload handed this prompt's running turn over: the app-server
        // still runs it, so continue reading it instead of starting it again.
        crate::logging::info_with_fields(
            "hot_reload.codex",
            "continuing a handed-over Codex turn",
            serde_json::json!({ "provider_run_id": run.id(), "thread_id": state.thread_id() }),
        );
        // Row 1274: the continued turn is this prompt's, so its context is the one a compaction
        // after the swap re-delivers. The handover then restores whether it is still owed.
        remember_running_turn_context(state, envelope);
        super::handover::continue_turn(state, turn);
        return Ok(());
    }
    // Instruction delivery may settle only after the official harness RPC
    // accepts it. An empty delivery can mark home-built leased instructions
    // already present in hidden_system_context; it keeps the same strict contract.
    let requires_skill_ack = envelope.skill_delivery.is_some();
    let client = codex_client_for_run(run, state.endpoint(), None)
        .map_err(|error| error.steer_not_submitted(envelope.steering))?;
    let client = if state.read_only_discovery_permissions() || run.read_only_discovery() {
        client.with_read_only_discovery_permissions()
    } else {
        client
    };
    let cwd = run
        .working_directory()
        .map(|path| path.to_string_lossy().to_string());
    let model = normalize_codex_model(run.model());
    if !envelope.steering {
        // A different turn selection needs new provider confirmation, even if
        // a later prompt switches back to the earlier requested alias.
        state.retain_reported_model_for(model.as_deref());
    }
    let effort = normalize_variant(run.variant());
    state.observe_buffered_context_compactions();
    let thread_was_ready = state.thread_ready();
    let resuming_thread = !thread_was_ready && state.pending_thread_id().is_some();
    let hidden_base = hidden_context_for_provider(&envelope.hidden_base);
    // Thread-level `developerInstructions` persists across turns and compactions
    // in Codex, so only the conversation-stable `hidden_base` belongs there —
    // never per-turn `<chariox-work-context>` / `<chariox-agent-message-origin>`
    // IDs. On resume without a base, pass an empty string to clear any stale
    // instructions persisted by an earlier rollout.
    let thread_developer_instructions = if resuming_thread {
        Some(hidden_base.unwrap_or(""))
    } else {
        hidden_base
    };
    // Durable steering settles only on an RPC acknowledgement, never a buffered error.
    if let Err(error) = ensure_codex_thread_ready(
        &client,
        run,
        state,
        cwd.as_deref(),
        model.as_deref(),
        thread_developer_instructions,
    ) {
        if run.resume_state().required_native_session().is_some() {
            let error = match error {
                DaemonError::NativeProviderCheckpoint { .. } => error,
                _ => crate::provider::NativeCheckpointFailure::ResumeFailed.into_daemon_error(),
            };
            return Err(error.steer_not_submitted(envelope.steering));
        }
        // A failed resume can close the socket. Settle dispatch here instead
        // of requiring another read to deliver a buffered failure.
        return Err(error.steer_not_submitted(envelope.steering));
    }
    let base_delivered_by_init = !thread_was_ready && hidden_base.is_some();
    let base_already_delivered = thread_was_ready
        && hidden_base.is_some()
        && state.delivered_hidden_base.as_deref() == hidden_base;
    let base_covered = base_delivered_by_init || base_already_delivered;
    let turn_context = if base_covered {
        envelope.hidden_turn_context()
    } else {
        envelope.hidden_system_context.trim()
    };
    // Every turn delivers its own work_id / origin_prompt_id and per-turn notes
    // through a turn-scoped developer item so they never stick to future turns.
    let thread_id = state.thread_id().to_string();
    if let Some(context) = hidden_context_for_provider(turn_context) {
        if let Err(error) = client.thread_inject_hidden_context(
            &mut state.socket,
            &mut state.next_request_id,
            &thread_id,
            context,
            &mut state.buffered_notifications,
        ) {
            return Err(error.steer_not_submitted(envelope.steering));
        }
        // The injection RPC can read a standalone compaction before its
        // acknowledgement. A suffix accepted after that event no longer
        // proves the base is present; restore it before starting the turn.
        let compacted = state.observe_buffered_context_compactions();
        let full_delivery_compacted = if base_covered && compacted {
            if let Err(error) = client.thread_inject_hidden_context(
                &mut state.socket,
                &mut state.next_request_id,
                &thread_id,
                envelope.hidden_system_context.trim(),
                &mut state.buffered_notifications,
            ) {
                return Err(error.steer_not_submitted(envelope.steering));
            }
            state.observe_buffered_context_compactions()
        } else {
            compacted
        };
        if full_delivery_compacted {
            // Do not erase a second invalidation or retry forever. A later
            // submission must acknowledge a full base before it can run.
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "thread/inject_items",
                message: "Codex compacted during hidden context delivery; retry the prompt"
                    .to_string(),
            }
            .steer_not_submitted(envelope.steering));
        }
    }
    // Only acknowledged thread initialization or injection delivers the base.
    // Turn-specific origins, grants and selected instructions still go every time.
    state.delivered_hidden_base = hidden_base.map(str::to_string);
    remember_running_turn_context(state, envelope);
    // The private directory the attachments were materialized in (o#2053 keeps it 0700).
    let attachment_root = run
        .agent_instance_id()
        .map(|agent_id| {
            crate::runtime::agent_actor::prompt_attachment_materialization::ensure_inline_prompt_attachment_root(
                run.session_id(),
                agent_id,
            )
        })
        .transpose()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "codex prompt attachments",
            message: error.to_string(),
        })?;
    let mut input = codex_input(
        &envelope.visible_user_prompt,
        &envelope.attachments,
        attachment_root.as_deref(),
    );
    if let Some(delivery) = &envelope.skill_delivery {
        input.extend(delivery.codex_input.iter().cloned());
    }
    let active_steering_turn_id = envelope.steering.then(|| {
        state
            .active_turn_id
            .clone()
            .expect("steering requires an active turn")
    });
    let response_result = match active_steering_turn_id.as_deref() {
        Some(active_turn_id) => client.turn_steer(
            &mut state.socket,
            &mut state.next_request_id,
            &thread_id,
            active_turn_id,
            input,
            &mut state.buffered_notifications,
        ),
        None => client.turn_start(
            &mut state.socket,
            &mut state.next_request_id,
            &thread_id,
            cwd.as_deref(),
            model.as_deref(),
            effort.as_deref(),
            run.write_access_mode(),
            run.execution_mode(),
            run.permission_level(),
            None,
            input,
            &mut state.buffered_notifications,
        ),
    };
    let response = match response_result {
        Ok(response) => response,
        Err(error) => {
            if envelope.steering || requires_skill_ack {
                return Err(error);
            }
            state.buffered_notifications.push(CodexNotification::Error {
                message: error.to_string(),
            });
            return Ok(());
        }
    };
    if requires_skill_ack && codex_turn_id_from_start_response(&response).is_none() {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().into(),
            operation: "skills.v2.delivery",
            message: "Codex did not acknowledge the selected skill turn".into(),
        });
    }
    note_codex_turn_start_response(
        &mut state.active_turn_id,
        &mut state.turn_tracker,
        &response,
        envelope.steering,
    );
    if active_steering_turn_id.is_none() {
        state.last_completed_turn = None;
        state.usage_baseline = state.usage_total;
        if model.is_some() {
            state.selected_model = model;
        }
        state.authoritative_backfill_gate.reset();
    }
    crate::logging::debug_with_fields(
        "daemon.provider.codex",
        "codex turn start response trace",
        json!({
            "provider_run_id": run.id(),
            "active_turn_id": state.active_turn_id,
            "response": response,
        }),
    );
    Ok(())
}

pub(super) fn note_codex_turn_start_response(
    active_turn_id: &mut Option<String>,
    turn_tracker: &mut CodexTurnTracker,
    response: &Value,
    steering: bool,
) {
    let preserve_active_turn = steering && active_turn_id.is_some();
    if let Some(turn_id) = codex_turn_id_from_start_response(response) {
        if !preserve_active_turn {
            *active_turn_id = Some(turn_id);
        }
    }
    if !preserve_active_turn {
        turn_tracker.reset_for_submitted();
    }
}

fn ensure_codex_thread_ready(
    client: &CodexClient,
    run: &RuntimeProviderRun,
    state: &mut CodexRuntimeState,
    cwd: Option<&str>,
    model: Option<&str>,
    developer_instructions: Option<&str>,
) -> Result<(), DaemonError> {
    if state.thread_ready() {
        if let Some(required) = run.resume_state().required_native_session() {
            required
                .confirm_session(state.thread_id())
                .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
        }
        return Ok(());
    }
    if let Some(required) = run.resume_state().required_native_session() {
        required
            .verify_run(run, client)
            .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
        if state.pending_thread_id() != Some(required.session_id.as_str()) {
            return Err(
                crate::provider::NativeCheckpointFailure::MissingSession.into_daemon_error()
            );
        }
    }
    let deadline = Instant::now() + CODEX_MCP_THREAD_INIT_RETRY_TIMEOUT;
    loop {
        let result = if let Some(thread_id) = state.pending_thread_id().map(str::to_string) {
            // No new turn has been submitted yet. Resume may replay old item
            // deltas and uncorrelated legacy abort/error events; they must not
            // enter the buffer later drained for the newly admitted prompt.
            // turn/start and turn/steer retain their own interleaved events.
            client.thread_resume(
                &mut state.socket,
                &mut state.next_request_id,
                &thread_id,
                cwd,
                model,
                run.write_access_mode(),
                run.execution_mode(),
                run.permission_level(),
                developer_instructions,
                &mut Vec::new(),
            )
        } else {
            client.thread_start(
                &mut state.socket,
                &mut state.next_request_id,
                cwd,
                model,
                run.write_access_mode(),
                run.execution_mode(),
                run.permission_level(),
                developer_instructions,
            )
        };
        match result {
            Ok(thread) => {
                if let Some(required) = run.resume_state().required_native_session() {
                    required
                        .confirm_session(&thread.thread.id)
                        .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
                    required
                        .confirm_model(&thread.model)
                        .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
                }
                state.note_reported_model(model, &thread.model);
                state.selected_model = Some(thread.model);
                state.mark_thread_ready(thread.thread.id);
                if let Some(path) = thread.thread.path {
                    state.bind_rollout_path(path);
                }
                return Ok(());
            }
            Err(error) if is_codex_mcp_handshake_timeout(&error) && Instant::now() < deadline => {
                crate::logging::warn_with_fields(
                    "daemon.provider.codex",
                    "retrying codex thread init after MCP handshake timeout",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "error": error.to_string(),
                    }),
                );
                sleep(CODEX_MCP_THREAD_INIT_RETRY_INTERVAL);
            }
            Err(error) => return Err(error),
        }
    }
}

fn hidden_context_for_provider(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn is_codex_mcp_handshake_timeout(error: &DaemonError) -> bool {
    let DaemonError::ProviderProtocol {
        operation, message, ..
    } = error
    else {
        return false;
    };

    matches!(*operation, "thread/start" | "thread/resume")
        && message.contains("required MCP servers failed to initialize")
        && message.contains("timed out handshaking with MCP server")
}

pub(super) fn codex_turn_id_from_start_response(response: &Value) -> Option<String> {
    response
        .get("turn")
        .and_then(|turn| turn.get("id"))
        .and_then(Value::as_str)
        .or_else(|| response.get("turnId").and_then(Value::as_str))
        .or_else(|| response.get("id").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod cancellation_tests;

#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod turn_attribution_tests;

#[cfg(test)]
mod interrupt_backlog_tests;
#[cfg(test)]
mod interrupt_interleaving_tests;
#[cfg(test)]
mod interrupt_race_tests;

#[cfg(test)]
mod prompt_tests {
    use super::{
        codex_turn_interrupt_is_waiting_for_task_start, codex_turn_is_terminal,
        note_codex_turn_interrupt_accepted, CodexNotification, CodexTurnTracker,
    };
    use crate::error::DaemonError;
    use crate::prompt_assembly::{PromptEnvelope, PromptManifest};
    use crate::provider::test_codex_connect as connect;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };
    use crate::session::PromptAttachment;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::thread;
    use tokio_tungstenite::tungstenite::{accept, Message};

    #[test]
    fn codex_hidden_context_reaches_each_turn_without_losing_the_conversation() {
        {
            // Managed codex sends stable base once and turn context each time.
            assert_codex_hidden_context_continuity(true, false, false, false, true);
        }
        {
            // Resumed codex sends stable base in developerInstructions and turn context per turn.
            assert_codex_hidden_context_continuity(true, true, false, false, true);
        }
        {
            // Attached codex sends stable base once and turn context each time.
            assert_codex_hidden_context_continuity(false, false, false, false, true);
        }
        {
            // MP-08/MP-10: native input and Chariox-origin input share this provider seam.
            // Native codex turns keep hidden context out of user input.
            assert_codex_hidden_context_continuity(false, false, false, false, false);
        }
        {
            // MP-08/MP-10: managed initialization and resume must keep the first
            // conversation when a later prompt refreshes hidden runtime context.
            // Managed codex hidden context refresh preserves conversation.
            assert_codex_hidden_context_continuity(true, false, false, false, false);
        }
        {
            // Resumed codex hidden context refresh preserves conversation.
            assert_codex_hidden_context_continuity(true, true, false, false, false);
        }
        {
            // MP-08 / MP-10 / MP-11: an unavailable hidden channel is not Loaded.
            // Skill codex context failure is not a successful delivery.
            assert_codex_hidden_context_continuity(false, false, true, false, false);
            assert_codex_hidden_context_continuity(true, true, true, false, false);
        }
        {
            // Leased skill existing hidden context failure is not a delivery.
            assert_codex_hidden_context_continuity(false, false, true, true, false);
            assert_codex_hidden_context_continuity(true, true, true, true, false);
        }
    }

    fn assert_codex_hidden_context_continuity(
        managed: bool,
        resumed: bool,
        selected: bool,
        existing_context_only: bool,
        base_once: bool,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let address = listener.local_addr().expect("fixture address");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept fixture");
            let mut socket = accept(stream).expect("upgrade fixture");
            let mut requests = Vec::new();
            if managed {
                let init = read_json_request(
                    &mut socket,
                    if resumed {
                        "thread/resume"
                    } else {
                        "thread/start"
                    },
                );
                let dev = init["params"]["developerInstructions"].as_str();
                if base_once {
                    assert_eq!(dev, Some("STABLE RUNTIME"));
                } else if resumed {
                    assert_eq!(dev, Some(""));
                } else {
                    assert_eq!(dev, None);
                }
                if resumed {
                    assert_eq!(init["params"]["threadId"], "native-thread");
                }
                socket
                    .send(Message::Text(
                        json!({"id": init["id"], "result": {
                            "thread": {"id": "native-thread"}, "model": "gpt-6.1-sol"
                        }})
                        .to_string()
                        .into(),
                    ))
                    .expect("initialize thread");
            }
            for index in 0..if base_once { 3 } else { 2 } {
                let context = read_json_request(&mut socket, "thread/inject_items");
                socket
                    .send(Message::Text(
                        json!({"id": context["id"], "result": {}})
                            .to_string()
                            .into(),
                    ))
                    .expect("inject context");
                let request = read_json_request(&mut socket, "turn/start");
                socket
                    .send(Message::Text(
                        json!({
                            "id": request["id"],
                            "result": {"turn": {"id": format!("turn-{index}")}}
                        })
                        .to_string()
                        .into(),
                    ))
                    .expect("admit turn");
                requests.push((context, request));
            }
            let rejected = read_json_request(&mut socket, "thread/inject_items");
            socket
                .send(Message::Text(
                    json!({
                        "id": rejected["id"],
                        "error": {"code": -32601, "message": "context injection unavailable"}
                    })
                    .to_string()
                    .into(),
                ))
                .expect("reject context");
            // A rejected bridge must not fall back to a visible turn.
            assert!(!matches!(socket.read(), Ok(Message::Text(_))));
            requests
        });
        let endpoint = format!("ws://{address}");
        let (socket, _) = connect(&endpoint).expect("connect fixture");
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "default")
            .with_agent_id("agent");
        let run = RuntimeProviderRun::new(
            "run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "fixture".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let mut state = if managed {
            super::super::state::CodexRuntimeState::pending(
                endpoint,
                resumed.then(|| "native-thread".to_string()),
                socket,
                1,
            )
        } else {
            super::super::state::CodexRuntimeState::new(
                endpoint,
                "native-thread".to_string(),
                socket,
                1,
            )
        };
        let mut turns = vec![
            "<runtime-instructions>FIRST</runtime-instructions>",
            "<native-permission-instructions>SECOND</native-permission-instructions>",
        ];
        if base_once {
            turns.push("<runtime-instructions>THIRD</runtime-instructions>");
        }
        for hidden in turns {
            let base = if hidden.contains("THIRD") {
                "CHANGED RUNTIME"
            } else {
                "STABLE RUNTIME"
            };
            state.active_turn_id = None;
            let mut envelope = PromptEnvelope::new(
                "visible prompt",
                if base_once {
                    format!("{base}\n\n{hidden}")
                } else {
                    hidden.to_string()
                },
                vec![PromptAttachment::new(
                    "file:///tmp/native%20image.png",
                    "image/png",
                    None,
                )],
                PromptManifest::current(),
            );
            if base_once {
                envelope.hidden_base = base.into();
            }
            super::submit_codex_prompt(&run, &mut state, &envelope).expect("submit prompt");
        }
        state.active_turn_id = None;
        let mut rejected = PromptEnvelope::new(
            "must not submit",
            "hidden rejected",
            Vec::new(),
            PromptManifest::current(),
        );
        if selected {
            rejected = rejected.with_skill_delivery(
                crate::provider::skill_delivery::ProviderSkillDelivery {
                    visible_prompt: "must not submit".into(),
                    hidden_context: if existing_context_only {
                        String::new()
                    } else {
                        "selected instructions".into()
                    },
                    codex_input: vec![],
                    requires_native_load_ack: vec![],
                    typed_leased_loads: vec![],
                    leased_names: None,
                },
            );
        }
        let error = super::submit_codex_prompt(&run, &mut state, &rejected)
            .expect_err("context rejection must settle prompt dispatch directly");
        assert!(state.active_turn_id.is_none());
        assert!(error.to_string().contains("context injection unavailable"));
        drop(state);
        let requests = server.join().expect("join fixture");
        assert_eq!(requests.len(), if base_once { 3 } else { 2 });
        for ((context, request), marker) in requests.iter().zip(["FIRST", "SECOND", "THIRD"]) {
            assert_eq!(request["params"]["threadId"], "native-thread");
            assert_eq!(
                request["params"]["input"],
                json!([
                    {"type": "text", "text": "visible prompt"},
                    {"type": "localImage", "path": "/tmp/native image.png"}
                ])
            );
            if context.is_null() {
                continue;
            }
            assert_eq!(context["params"]["threadId"], "native-thread");
            assert_eq!(context["params"]["items"][0]["role"], "developer");
            let text = context["params"]["items"][0]["content"][0]["text"]
                .as_str()
                .expect("hidden channel");
            assert!(text.contains(marker));
            if base_once {
                assert_eq!(
                    text.contains("STABLE RUNTIME"),
                    !managed && marker == "FIRST"
                );
                assert_eq!(text.contains("CHANGED RUNTIME"), marker == "THIRD");
            }
        }
    }

    #[test]
    fn skill_codex_ack_requires_a_nonempty_official_turn_identity() {
        for value in [json!({}), json!({"turn":{"id":" "}}), json!({"turnId":""})] {
            assert!(super::codex_turn_id_from_start_response(&value).is_none());
        }
        assert_eq!(
            super::codex_turn_id_from_start_response(&json!({"turnId":"steered"})).as_deref(),
            Some("steered")
        );
        assert_eq!(
            super::codex_turn_id_from_start_response(&json!({"turn":{"id":"started"}})).as_deref(),
            Some("started")
        );
    }

    // Row 990: a text file attached to a prompt reaches Codex as text, not
    // only as the name of a file it then has to open itself.
    #[test]
    fn codex_turn_carries_the_text_of_an_attached_text_file() {
        use base64::Engine as _;
        let session_id = format!(
            "session-text-attachment-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        );
        let attachments = crate::runtime::agent_actor::prompt_attachment_materialization::materialize_inline_prompt_attachments(
            &session_id,
            "agent-text-attachment",
            vec![PromptAttachment::new(
                "data:text/plain;base64,",
                "text/plain",
                Some("token.txt".to_string()),
            )
            .with_contents_base64(
                base64::engine::general_purpose::STANDARD.encode("token: ATTACH_TXT_990\n"),
            )],
        )
        .expect("prompt admission materializes the inline attachment");
        let _cleanup = crate::test_support::TestTempPath::in_shared_directory(
            crate::runtime::agent_actor::prompt_attachment_materialization::inline_prompt_attachment_root(
                &session_id,
                "agent-text-attachment",
            )
            .parent()
            .expect("attachment root should have a session parent")
            .to_path_buf(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let address = listener.local_addr().expect("fixture address");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept fixture client");
            let mut socket = accept(stream).expect("upgrade fixture client");
            let request = read_json_request(&mut socket, "turn/start");
            socket
                .send(Message::Text(
                    json!({"id": request["id"], "result": {"turn": {"id": "turn-attachment"}}})
                        .to_string()
                        .into(),
                ))
                .expect("admit turn");
            request
        });
        let endpoint = format!("ws://{address}");
        let (socket, _) = connect(&endpoint).expect("connect fixture");
        let request =
            LaunchProviderRequest::new(&session_id, "codex", "codex", "default", "default")
                .with_agent_id("agent-text-attachment");
        let run = RuntimeProviderRun::new(
            "provider-run-text-attachment",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "codex-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let mut state = super::super::state::CodexRuntimeState::new(
            endpoint,
            "thread-attachment".to_string(),
            socket,
            1,
        );

        super::submit_codex_prompt(
            &run,
            &mut state,
            &PromptEnvelope::new(
                "What is the token in token.txt?",
                "",
                attachments,
                PromptManifest::current(),
            ),
        )
        .expect("submit prompt");

        let request = server.join().expect("join fixture");
        let texts: Vec<&str> = request["params"]["input"]
            .as_array()
            .expect("turn input items")
            .iter()
            .filter(|item| item["type"] == "text")
            .filter_map(|item| item["text"].as_str())
            .collect();
        assert_eq!(texts[0], "What is the token in token.txt?");
        assert!(
            texts.iter().any(|text| text
                .starts_with("Attachment: token.txt (text/plain) at file://")
                && text.ends_with("\n\ntoken: ATTACH_TXT_990\n")),
            "Codex must receive the attached file's text: {texts:?}"
        );
    }

    #[test]
    fn late_steering_cannot_start_a_new_codex_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let address = listener.local_addr().expect("fixture address");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept fixture client");
            stream
                .set_read_timeout(Some(std::time::Duration::from_millis(500)))
                .expect("bound fixture read");
            let mut socket = accept(stream).expect("upgrade fixture client");
            socket.read().ok()
        });
        let endpoint = format!("ws://{address}");
        let (socket, _) = connect(&endpoint).expect("connect fixture");
        let request = LaunchProviderRequest::new(
            "session-late-steer",
            "codex",
            "codex",
            "default",
            "default",
        )
        .with_agent_id("agent-late-steer");
        let run = RuntimeProviderRun::new(
            "provider-run-late-steer",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "codex-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let mut state = super::super::state::CodexRuntimeState::new(
            endpoint,
            "thread-settled".to_string(),
            socket,
            1,
        );
        let error = super::submit_codex_prompt(
            &run,
            &mut state,
            &PromptEnvelope::new("late message", "", Vec::new(), PromptManifest::current())
                .with_steering(true),
        )
        .expect_err("steering after cancellation must fail closed");
        assert!(error.to_string().contains("active Codex turn settled"));
        assert!(state.active_turn_id.is_none());
        drop(state);
        assert!(server.join().expect("join fixture").is_none());
    }

    #[test]
    fn accepted_interrupt_releases_runtime_for_the_next_fifo_prompt() {
        let mut active_turn_id = Some("turn-cancelled".to_string());
        let mut turn_tracker = CodexTurnTracker::default();
        turn_tracker.note_tool_started("tool-still-active");
        let mut buffered_notifications = vec![CodexNotification::TurnCompleted {
            turn_id: "turn-cancelled".to_string(),
            status: "interrupted".to_string(),
            error_message: None,
            items: Vec::new(),
        }];

        note_codex_turn_interrupt_accepted(
            &mut active_turn_id,
            &mut turn_tracker,
            &mut buffered_notifications,
        );

        assert_eq!(active_turn_id, None);
        assert_eq!(turn_tracker.active_tool_count(), 0);
        assert!(!turn_tracker.has_pending_terminal());
        assert!(buffered_notifications.is_empty());
    }

    #[test]
    fn abort_retries_only_the_codex_task_start_race() {
        assert!(codex_turn_interrupt_is_waiting_for_task_start(
            &DaemonError::ProviderProtocol {
                provider_run_id: "provider-run-codex".to_string(),
                operation: "turn/interrupt",
                message: "no active turn to interrupt".to_string(),
            }
        ));
        assert!(!codex_turn_interrupt_is_waiting_for_task_start(
            &DaemonError::ProviderProtocol {
                provider_run_id: "provider-run-codex".to_string(),
                operation: "turn/interrupt",
                message: "thread was not found".to_string(),
            }
        ));
    }

    #[test]
    fn terminal_turns_make_an_already_settled_interrupt_successful() {
        for status in ["completed", "failed", "cancelled", "canceled"] {
            assert!(codex_turn_is_terminal(
                &json!({
                    "data": [
                        {"id": "turn-other", "status": "completed"},
                        {"id": "turn-target", "status": status}
                    ]
                }),
                "turn-target"
            ));
        }
        assert!(!codex_turn_is_terminal(
            &json!({"data": [{"id": "turn-target", "status": "inProgress"}]}),
            "turn-target"
        ));
        assert!(!codex_turn_is_terminal(
            &json!({"data": [{"id": "turn-other", "status": "completed"}]}),
            "turn-target"
        ));
    }

    #[test]
    fn resumed_prompt_drains_large_response_and_preserves_admission_notification() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind Codex websocket fixture");
        let address = listener
            .local_addr()
            .expect("resolve Codex websocket fixture");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept Codex websocket client");
            let mut socket = accept(stream).expect("upgrade Codex websocket fixture");

            let resume_request = read_json_request(&mut socket, "thread/resume");
            // Keep the response large enough to exercise tungstenite frame growth and the
            // kernel's read loop before the next turn can be admitted.
            let large_history = "resume-history".repeat(220_000);
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "id": resume_request["id"],
                        "result": {
                            "thread": {"id": "thread-reused"},
                            "model": "gpt-5.5",
                            "history": large_history
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send large resume response");

            let context = read_json_request(&mut socket, "thread/inject_items");
            assert_eq!(context["params"]["items"][0]["role"], "developer");
            assert_eq!(
                context["params"]["items"][0]["content"][0]["text"],
                "resumed hidden context"
            );
            socket
                .send(Message::Text(
                    json!({"id": context["id"], "result": {}})
                        .to_string()
                        .into(),
                ))
                .expect("inject resumed context");
            let turn_request = read_json_request(&mut socket, "turn/start");
            assert_eq!(
                turn_request["params"]["input"],
                json!([{"type": "text", "text": "continue after the failed prompt"}])
            );
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/tokenUsage/updated",
                        "params": {
                            "threadId": "thread-reused",
                            "turnId": "turn-after-resume",
                            "tokenUsage": {
                                "total": {"totalTokens": 42},
                                "last": {"totalTokens": 7},
                                "modelContextWindow": 100
                            }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send interleaved current-turn notification");
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "id": turn_request["id"],
                        "result": {"turn": {"id": "turn-after-resume"}}
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send turn admission response");
        });

        let endpoint = format!("ws://{address}");
        let (socket, _) = connect(&endpoint).expect("connect Codex websocket client");
        let request = LaunchProviderRequest::new(
            "session-resume-submit",
            "codex",
            "codex",
            "default",
            "default",
        )
        .with_agent_id("agent-resume-submit");
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex-test".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let run = RuntimeProviderRun::new("provider-run-resume-submit", &request, launch_result);
        let mut state = super::super::state::CodexRuntimeState::pending(
            endpoint,
            Some("thread-reused".to_string()),
            socket,
            1,
        );

        super::super::prompt::submit_codex_prompt(
            &run,
            &mut state,
            &PromptEnvelope::new(
                "continue after the failed prompt",
                "resumed hidden context",
                Vec::new(),
                PromptManifest::current(),
            ),
        )
        .expect("resumed prompt should admit the next turn");

        assert_eq!(state.thread_id(), "thread-reused");
        assert_eq!(state.active_turn_id.as_deref(), Some("turn-after-resume"));
        assert!(state.buffered_notifications.iter().any(|notification| {
            matches!(
                notification,
                CodexNotification::TokenUsageUpdated {
                    thread_id,
                    turn_id,
                    ..
                } if thread_id == "thread-reused" && turn_id == "turn-after-resume"
            )
        }));

        drop(state);
        server.join().expect("join Codex websocket fixture");
    }

    #[test]
    fn resumed_prompt_does_not_apply_previous_turn_events_to_new_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind Codex websocket fixture");
        let address = listener.local_addr().expect("resolve fixture address");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept Codex websocket client");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("bound fixture reads");
            let mut socket = accept(stream).expect("upgrade Codex websocket fixture");
            let resume = read_json_request(&mut socket, "thread/resume");
            for notification in [
                json!({"method": "item/agentMessage/delta", "params": {
                    "itemId": "old-item", "delta": "previous turn output"
                }}),
                json!({"method": "codex/event/turn_aborted", "params": {
                    "msg": {"reason": "previous turn interrupted"}
                }}),
                json!({"method": "error", "params": {
                    "error": {"message": "previous turn failed"}
                }}),
            ] {
                socket
                    .send(Message::Text(notification.to_string().into()))
                    .expect("send old resume-phase notification");
            }
            socket
                .send(Message::Text(
                    json!({
                        "id": resume["id"],
                        "result": {"thread": {"id": "thread-reused"}, "model": "gpt-5.5"}
                    })
                    .to_string()
                    .into(),
                ))
                .expect("acknowledge resume");
            let start = read_json_request(&mut socket, "turn/start");
            // New-turn output may precede the admission response and must survive.
            socket
                .send(Message::Text(
                    json!({
                        "method": "item/agentMessage/delta",
                        "params": {"itemId": "new-item", "delta": "current turn output"}
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send current turn notification");
            socket
                .send(Message::Text(
                    json!({
                        "id": start["id"], "result": {"turn": {"id": "turn-new"}}
                    })
                    .to_string()
                    .into(),
                ))
                .expect("acknowledge current turn");
            // Serve the runtime's authoritative recovery check, if requested.
            // Keep the socket open until the client has observed its poll result.
            while let Ok(Message::Text(text)) = socket.read() {
                let request: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(request["method"], "thread/turns/list");
                socket
                    .send(Message::Text(
                        json!({
                            "id": request["id"],
                            "result": {"data": [{"id": "turn-new", "status": "inProgress"}]}
                        })
                        .to_string()
                        .into(),
                    ))
                    .expect("return current authoritative turn");
            }
        });
        let endpoint = format!("ws://{address}");
        let (socket, _) = connect(&endpoint).expect("connect Codex websocket client");
        let request = LaunchProviderRequest::new(
            "session-resume-phase",
            "codex",
            "codex",
            "default",
            "default",
        )
        .with_agent_id("agent-resume-phase");
        let run = RuntimeProviderRun::new(
            "provider-run-resume-phase",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "codex-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let mut state = super::super::state::CodexRuntimeState::pending(
            endpoint,
            Some("thread-reused".to_string()),
            socket,
            1,
        );
        super::submit_codex_prompt(
            &run,
            &mut state,
            &PromptEnvelope::new("continue", "", Vec::new(), PromptManifest::current()),
        )
        .expect("admit new prompt");
        let result = super::super::drain::drain_codex_events(&run, &mut state, None);
        drop(state);
        server.join().expect("join Codex websocket fixture");
        let result = result.expect("poll current turn");
        assert!(
            !result.prompt_completed,
            "old resume events settled the new turn: {result:?}"
        );
        assert_eq!(result.terminal_failure, None);
        assert!(result.completions.is_empty());
        assert!(result.notices.is_empty());
        assert_eq!(
            result
                .chunks
                .iter()
                .flat_map(|chunk| chunk.bytes.iter().copied())
                .collect::<Vec<_>>(),
            b"current turn output",
            "only current-turn output may be projected after resume"
        );
    }

    #[test]
    fn row1108_codex_init_and_resume_never_pin_per_turn_work_ids_in_developer_instructions() {
        for (resumed, base, first_id, second_id) in [
            (
                true,
                Some("STABLE ROOM INSTRUCTIONS"),
                "agent-event-agent-a-332018",
                "agent-event-agent-a-334283",
            ),
            (
                false,
                Some("STABLE ROOM INSTRUCTIONS"),
                "agent-event-agent-b-333537",
                "agent-event-agent-b-334569",
            ),
            (
                true,
                None,
                "agent-event-agent-c-332018",
                "agent-event-agent-c-334592",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
            let address = listener.local_addr().expect("fixture address");
            let server = thread::spawn(move || {
                let (stream, _) = listener.accept().expect("accept fixture");
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .expect("bound fixture reads");
                let mut socket = accept(stream).expect("upgrade fixture");
                let init = read_json_request(
                    &mut socket,
                    if resumed {
                        "thread/resume"
                    } else {
                        "thread/start"
                    },
                );
                let init_dev = init["params"]["developerInstructions"]
                    .as_str()
                    .map(str::to_string);
                socket
                    .send(Message::Text(
                        json!({"id": init["id"], "result": {
                            "thread": {"id": "row1108-thread"}, "model": "gpt-6.1-sol"
                        }})
                        .to_string()
                        .into(),
                    ))
                    .expect("init reply");

                let mut injected = Vec::new();
                for turn_idx in 0..2 {
                    let ctx = read_json_request(&mut socket, "thread/inject_items");
                    let text = ctx["params"]["items"][0]["content"][0]["text"]
                        .as_str()
                        .expect("developer item text")
                        .to_string();
                    injected.push(text);
                    socket
                        .send(Message::Text(
                            json!({"id": ctx["id"], "result": {}}).to_string().into(),
                        ))
                        .expect("inject reply");
                    let turn = read_json_request(&mut socket, "turn/start");
                    socket
                        .send(Message::Text(
                            json!({"id": turn["id"], "result": {"turn": {"id": format!("t-{turn_idx}")}}})
                                .to_string()
                                .into(),
                        ))
                        .expect("turn reply");
                }
                (init_dev, injected)
            });

            let endpoint = format!("ws://{address}");
            let (socket, _) = connect(&endpoint).expect("connect fixture");
            let request =
                LaunchProviderRequest::new("session-r1108", "codex", "codex", "default", "default")
                    .with_agent_id("agent-r1108");
            let run = RuntimeProviderRun::new(
                "run-r1108",
                &request,
                ProviderLaunchResult {
                    endpoint_mode: AgentEndpointMode::Managed,
                    process_label: "r1108-fixture".into(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: BTreeMap::new(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            let mut state = super::super::state::CodexRuntimeState::pending(
                endpoint,
                resumed.then(|| "row1108-thread".to_string()),
                socket,
                1,
            );
            for (visible, id) in [("turn 1", first_id), ("turn 2", second_id)] {
                state.active_turn_id = None;
                let turn_tags = format!(
                    "<chariox-work-context>For chariox.events and chariox.jobs tools use work_id `{id}` and origin_prompt_id `{id}`.</chariox-work-context>\n\n{}",
                    crate::prompt_assembly::agent_message_origin_context(id)
                );
                let full_hidden = match base {
                    Some(stable) => format!("{stable}\n\n{turn_tags}"),
                    None => turn_tags,
                };
                let mut envelope = PromptEnvelope::new(
                    visible,
                    full_hidden,
                    Vec::new(),
                    PromptManifest::current(),
                );
                if let Some(stable) = base {
                    envelope.hidden_base = stable.into();
                }
                super::submit_codex_prompt(&run, &mut state, &envelope).expect("submit prompt");
                // Simulate a compaction between turn 1 and turn 2 on the resumed thread:
                // turn 2 must re-deliver only the stable base + turn 2's IDs, never turn 1's.
                if resumed && base.is_some() && id == first_id {
                    state.observe_context_compaction(&CodexNotification::ContextCompacted {
                        thread_id: "row1108-thread".into(),
                    });
                }
            }
            drop(state);
            let (init_dev, injected) = server.join().expect("join fixture");
            match base {
                Some(stable) => {
                    assert_eq!(
                        init_dev.as_deref(),
                        Some(stable),
                        "resumed={resumed}: developerInstructions must contain ONLY stable hidden_base"
                    );
                }
                None => {
                    assert_eq!(
                        init_dev.as_deref(),
                        Some(""),
                        "resumed without hidden_base must clear stale developerInstructions"
                    );
                }
            }
            let dev_str = init_dev.as_deref().unwrap_or("");
            assert!(
                !dev_str.contains(first_id)
                    && !dev_str.contains("<chariox-work-context>")
                    && !dev_str.contains("<chariox-agent-message-origin>"),
                "per-turn work/origin IDs must never be pinned in developerInstructions: {dev_str}"
            );
            assert_eq!(injected.len(), 2);
            assert!(injected[0].contains(first_id) && !injected[0].contains(second_id));
            assert!(injected[1].contains(second_id) && !injected[1].contains(first_id));
            if let Some(stable) = base {
                assert!(
                    !injected[0].contains(stable),
                    "stable hidden_base already sent via developerInstructions should not be duplicated on turn 1"
                );
                assert_eq!(
                    injected[1].contains(stable),
                    resumed,
                    "resumed compacted turn 2 must re-include stable base; uncompacted turn 2 omits it"
                );
            }
        }
    }

    fn read_json_request(
        socket: &mut tokio_tungstenite::tungstenite::WebSocket<std::net::TcpStream>,
        expected_method: &str,
    ) -> serde_json::Value {
        let message = socket.read().expect("read Codex request");
        let Message::Text(text) = message else {
            panic!("expected text Codex request");
        };
        let request: serde_json::Value =
            serde_json::from_str(&text).expect("parse Codex request payload");
        assert_eq!(request["method"], expected_method);
        request
    }
}

#[cfg(test)]
#[path = "prompt/terminal_cleanup_tests.rs"]
mod terminal_cleanup_tests;
