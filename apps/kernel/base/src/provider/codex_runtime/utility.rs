// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Codex utility-prompt execution.

use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, ProviderUtilityExecutionPolicy,
    ProviderWriteAccessMode, RuntimeProviderRun,
};
use crate::terminal::TerminalOutputKind;

use super::input::codex_input;
use super::interrupt::abort_codex_turn;
use super::prompt::codex_turn_id_from_start_response;
use super::run_config::{codex_client_for_run, normalize_codex_model, normalize_variant};
use super::{drain_codex_events, CodexRuntimeState};

const CODEX_UTILITY_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[allow(clippy::too_many_arguments)]
pub fn run_codex_utility_prompt_with_admission(
    run: &RuntimeProviderRun,
    prompt: &str,
    hidden_system_context: &str,
    timeout: Duration,
    policy: ProviderUtilityExecutionPolicy,
    admission: Option<crate::provider::ProviderUtilityAdmission>,
    stop: Option<&crate::provider::UtilityStop>,
    native_interaction_bridge: Option<
        std::sync::Arc<dyn crate::provider::ProviderNativeInteractionBridge>,
    >,
) -> Result<String, DaemonError> {
    let endpoint = run
        .structured_endpoint()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "codex_utility_endpoint_missing",
            message: "codex utility requires a structured provider endpoint".to_string(),
        })?
        .to_string();
    let client = codex_client_for_run(run, &endpoint, native_interaction_bridge.clone())?;
    let client = if policy.is_read_only_discovery() {
        client
            .with_write_access_mode(ProviderWriteAccessMode::WorkspaceLiveSyncTracked)
            .with_read_only_discovery_permissions()
    } else {
        client
    };
    let client = if policy.is_metadata_only() {
        client.with_metadata_only_discovery()
    } else {
        client
    };
    let mut socket = client.connect_initialized()?;
    let mut next_request_id = 1;
    let cwd = run
        .working_directory()
        .map(|path| path.to_string_lossy().to_string());
    let model = normalize_codex_model(run.model());
    let effort = normalize_variant(run.variant());
    let (write_access_mode, execution_mode, permission_level) = if policy.is_read_only_discovery() {
        // Plan plus the tracked live-sync mode is Codex's enforced
        // read-only sandbox on every host platform, including macOS. Do
        // not inherit a provider run's ordinary build capability for discovery.
        // Native reads run without an approval round trip inside this sandbox;
        // the discovery client still declines command escalation, writes,
        // network grants, and MCP calls.
        (
            ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
            AgentExecutionMode::Plan,
            AgentPermissionLevel::Yolo,
        )
    } else {
        (
            run.write_access_mode(),
            run.execution_mode(),
            run.permission_level(),
        )
    };
    let thread = client.thread_start(
        &mut socket,
        &mut next_request_id,
        cwd.as_deref(),
        model.as_deref(),
        write_access_mode,
        execution_mode,
        permission_level,
        hidden_context_for_provider(hidden_system_context),
    )?;
    let mut state = CodexRuntimeState::new(endpoint, thread.thread.id, socket, next_request_id);
    if policy.is_read_only_discovery() {
        state.set_read_only_discovery_permissions(true);
    }
    state.ephemeral = policy.is_read_only_discovery();
    state.metadata_only_discovery = policy.is_metadata_only();
    // MP-08 / MP-10 / MP-11: A fresh utility thread settles through its own
    // notifications; it never needs durable history reconciliation.
    state.notification_only = true;
    let input = codex_input(prompt, &[], None);
    let thread_id = state.thread_id().to_string();
    let guard = admission
        .as_ref()
        .map(|check| check.acquire())
        .transpose()?;
    let response = client.turn_start(
        &mut state.socket,
        &mut state.next_request_id,
        &thread_id,
        cwd.as_deref(),
        model.as_deref(),
        effort.as_deref(),
        write_access_mode,
        execution_mode,
        permission_level,
        hidden_context_for_provider(hidden_system_context),
        input,
        &mut state.buffered_notifications,
    )?;
    drop(guard);
    if let Some(turn_id) = codex_turn_id_from_start_response(&response) {
        state.last_completed_turn = None;
        state.active_turn_id = Some(turn_id);
    }
    // The person's approvals of this turn belong to the run, like the kernel's own questions:
    // the turn is not a queued prompt, so nothing else names what the card is about.
    state.native_approval_origin = native_interaction_bridge
        .as_deref()
        .map(|bridge| crate::provider::setup_turn_origin(bridge, run));

    let deadline = Instant::now() + timeout;
    let mut output = String::new();
    let mut last_message: Option<String> = None;
    let mut completed = false;
    while Instant::now() < deadline {
        // Interrupts only this utility's own thread; the agent's conversation is untouched.
        if stop.is_some_and(|stop| stop.is_stopped()) {
            let _ = abort_codex_turn(run.id(), &mut state);
            return Err(stopped_utility(run, "codex_utility_stopped"));
        }
        let poll = drain_codex_events(run, &mut state, native_interaction_bridge.clone())?;
        for chunk in poll.chunks {
            if chunk.kind == TerminalOutputKind::ProviderOutput {
                // Messages are separate lines: a progress message must not swallow the one that follows.
                if policy.returns_whole_answer()
                    && chunk.merge_key != last_message
                    && !output.is_empty()
                    && !output.ends_with('\n')
                {
                    output.push('\n');
                }
                last_message = chunk.merge_key.clone();
                output.push_str(&String::from_utf8_lossy(&chunk.bytes));
            }
        }
        if let Some(failure) = poll.terminal_failure {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "codex_utility_failed",
                message: failure,
            });
        }
        if poll.prompt_completed {
            completed = true;
            break;
        }
        sleep(CODEX_UTILITY_POLL_INTERVAL);
    }
    if !completed {
        let _ = abort_codex_turn(run.id(), &mut state);
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "codex_utility_timeout",
            message: format!(
                "codex utility did not complete within {} ms",
                timeout.as_millis()
            ),
        });
    }
    let output = codex_utility_output(&output, policy);
    if output.is_empty() {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "codex_utility_empty_output",
            message: "codex utility returned no assistant text".to_string(),
        });
    }
    Ok(output)
}

fn stopped_utility(run: &RuntimeProviderRun, operation: &'static str) -> DaemonError {
    DaemonError::ProviderProtocol {
        provider_run_id: run.id().to_string(),
        operation,
        message: "the utility was stopped before it answered".to_string(),
    }
}

fn hidden_context_for_provider(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn clean_codex_utility_output(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string()
}

fn codex_utility_output(output: &str, policy: ProviderUtilityExecutionPolicy) -> String {
    if policy.is_read_only_discovery() || policy.returns_whole_answer() {
        output.trim().to_string()
    } else {
        clean_codex_utility_output(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};
    use serde_json::{json, Value};
    use std::{collections::BTreeMap, net::TcpListener, thread};
    use tokio_tungstenite::tungstenite::{accept, Message};

    #[test]
    fn mp08_mp11_discovery_preserves_multiline_json() {
        let output = "\n{\n  \"definition\": null,\n  \"missing_user_inputs\": []\n}\n";
        assert_eq!(
            codex_utility_output(
                output,
                ProviderUtilityExecutionPolicy::MetadataOnlyDiscovery
            ),
            output.trim()
        );
        assert_eq!(
            codex_utility_output(
                output,
                ProviderUtilityExecutionPolicy::MetadataOnlyDiscovery
            ),
            output.trim()
        );
    }

    #[test]
    fn mp08_mp11_existing_title_utility_keeps_single_line_cleanup() {
        assert_eq!(
            codex_utility_output(
                "\n\"Short title\"\nExtra explanation",
                ProviderUtilityExecutionPolicy::ExistingRun
            ),
            "Short title"
        );
    }

    #[test]
    fn mp08_mp10_mp11_fresh_read_only_utility_uses_notifications_and_preserves_json() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let expected = "{\n  \"schema_version\": 1,\n  \"validation_commands\": []\n}";
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut socket = accept(stream).unwrap();
            let mut methods = Vec::new();
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else {
                    continue;
                };
                let request: Value = serde_json::from_str(&text).unwrap();
                let method = request["method"].as_str().unwrap_or("");
                if method == "initialized" {
                    continue;
                }
                methods.push(method.to_string());
                let result = match method {
                    "initialize" => json!({"userAgent":"fixture"}),
                    "thread/start" => json!({"thread":{"id":"utility-thread"},"model":"fixture"}),
                    "turn/start" => json!({"turn":{"id":"utility-turn"}}),
                    // Fail explicitly like the official harness, rather than hanging.
                    "thread/turns/list" => {
                        socket.send(Message::Text(json!({"id": request["id"], "error":{"code":-32600,"message":"list_turns is not supported yet"}}).to_string().into())).unwrap();
                        break;
                    }
                    _ => panic!("unexpected utility method {method}"),
                };
                socket
                    .send(Message::Text(
                        json!({"id":request["id"],"result":result})
                            .to_string()
                            .into(),
                    ))
                    .unwrap();
                if method == "turn/start" {
                    for notification in [
                        json!({"method":"item/completed","params":{"threadId":"utility-thread","turnId":"utility-turn","item":{"id":"output","type":"agentMessage","text":expected}}}),
                        json!({"method":"turn/completed","params":{"threadId":"utility-thread","turn":{"id":"utility-turn","status":"completed","items":[]}}}),
                    ] {
                        socket
                            .send(Message::Text(notification.to_string().into()))
                            .unwrap();
                    }
                }
            }
            methods
        });
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "fixture");
        let run = RuntimeProviderRun::new(
            "utility-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint),
            },
        );
        let output = run_codex_utility_prompt_with_admission(
            &run,
            "Generate definition",
            "",
            Duration::from_secs(3),
            ProviderUtilityExecutionPolicy::MetadataOnlyDiscovery,
            None,
            None,
            None,
        );
        let methods = server.join().unwrap();
        assert_eq!(methods, ["initialize", "thread/start", "turn/start"]);
        assert_eq!(output.unwrap(), expected);
    }

    /// What the fixture server saw: the approval answer the client sent, and the turn's notifications it replayed.
    struct RoomCommandsFixture {
        decision: Option<Value>,
    }

    struct AllowingBridge(std::sync::Mutex<Vec<String>>);

    impl crate::provider::ProviderNativeInteractionBridge for AllowingBridge {
        fn request_blocking(
            &self,
            _session_id: &str,
            interaction: crate::session::RuntimeInteraction,
        ) -> Result<crate::provider::ProviderNativeInteractionResolution, DaemonError> {
            self.0
                .lock()
                .unwrap()
                .push(interaction.message().to_string());
            // The kernel's bridge cannot show a card that names no origin; it answers as if nobody did.
            if interaction.native_origin().is_none() {
                return Ok(crate::provider::ProviderNativeInteractionResolution {
                    status: "timed_out".into(),
                    choice_id: None,
                    reply: None,
                    withdrawn: false,
                    files: Vec::new(),
                    site_login: false,
                });
            }
            Ok(crate::provider::ProviderNativeInteractionResolution {
                status: "answered".into(),
                choice_id: Some("allow_once".into()),
                reply: Some("allow".into()),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            })
        }
    }

    /// Runs a Room-commands utility turn against a fixture Codex that first asks to run `gh repo create`,
    /// then says "working" and ends with the verdict in a second message.
    fn run_room_commands_turn(
        bridge: Option<std::sync::Arc<dyn crate::provider::ProviderNativeInteractionBridge>>,
    ) -> (Result<String, DaemonError>, RoomCommandsFixture) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut socket = accept(stream).unwrap();
            let mut fixture = RoomCommandsFixture { decision: None };
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else {
                    continue;
                };
                let message: Value = serde_json::from_str(&text).unwrap();
                if message.get("method").is_none() {
                    if message["id"] == 77 {
                        fixture.decision = Some(message["result"].clone());
                        for notification in [
                            json!({"method":"item/completed","params":{"threadId":"utility-thread","turnId":"utility-turn","item":{"id":"progress","type":"agentMessage","text":"Working on it."}}}),
                            json!({"method":"item/completed","params":{"threadId":"utility-thread","turnId":"utility-turn","item":{"id":"verdict","type":"agentMessage","text":"PUBLISHED https://github.com/me/x"}}}),
                            json!({"method":"turn/completed","params":{"threadId":"utility-thread","turn":{"id":"utility-turn","status":"completed","items":[]}}}),
                        ] {
                            socket
                                .send(Message::Text(notification.to_string().into()))
                                .unwrap();
                        }
                        break;
                    }
                    continue;
                }
                let method = message["method"].as_str().unwrap_or("").to_string();
                if method == "initialized" {
                    continue;
                }
                let result = match method.as_str() {
                    "initialize" => json!({"userAgent":"fixture"}),
                    "thread/start" => json!({"thread":{"id":"utility-thread"},"model":"fixture"}),
                    "turn/start" => json!({"turn":{"id":"utility-turn"}}),
                    other => panic!("unexpected utility method {other}"),
                };
                socket
                    .send(Message::Text(
                        json!({"id":message["id"],"result":result})
                            .to_string()
                            .into(),
                    ))
                    .unwrap();
                if method == "turn/start" {
                    socket
                        .send(Message::Text(
                            json!({"id":77,"method":"item/commandExecution/requestApproval","params":{"threadId":"utility-thread","turnId":"utility-turn","itemId":"command","command":"gh repo create my-folder --private"}})
                                .to_string()
                                .into(),
                        ))
                        .unwrap();
                }
            }
            fixture
        });
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "fixture")
            .with_agent_id("agent-1");
        let run = RuntimeProviderRun::new(
            "utility-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint),
            },
        );
        let output = run_codex_utility_prompt_with_admission(
            &run,
            "Publish this folder",
            "",
            Duration::from_secs(5),
            ProviderUtilityExecutionPolicy::RoomCommands,
            None,
            None,
            bridge,
        );
        (output, server.join().unwrap())
    }

    #[test]
    fn a_room_commands_turn_asks_the_person_through_the_kernel_bridge() {
        let bridge = std::sync::Arc::new(AllowingBridge(Default::default()));
        let (output, fixture) = run_room_commands_turn(Some(bridge.clone()));
        output.unwrap();
        let asked = bridge.0.lock().unwrap().clone();
        assert_eq!(
            asked.len(),
            1,
            "one interaction reaches the person: {asked:?}"
        );
        assert!(asked[0].contains("gh repo create my-folder --private"));
        assert_eq!(fixture.decision.unwrap()["decision"], "accept");
    }

    #[test]
    fn a_room_commands_turn_without_the_bridge_still_declines() {
        let (_, fixture) = run_room_commands_turn(None);
        assert_eq!(fixture.decision.unwrap()["decision"], "decline");
    }

    #[test]
    fn a_room_commands_answer_keeps_the_progress_line_and_the_verdict() {
        let (output, _) = run_room_commands_turn(Some(std::sync::Arc::new(AllowingBridge(
            Default::default(),
        ))));
        let output = output.unwrap();
        assert!(output.contains("Working on it."), "{output:?}");
        assert_eq!(
            output.lines().last(),
            Some("PUBLISHED https://github.com/me/x"),
            "{output:?}"
        );
    }

    #[test]
    fn a_stop_after_submission_interrupts_only_the_utility_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (submitted_tx, submitted_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut socket = accept(stream).unwrap();
            let mut methods = Vec::new();
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else {
                    continue;
                };
                let request: Value = serde_json::from_str(&text).unwrap();
                let method = request["method"].as_str().unwrap_or("").to_string();
                if method == "initialized" || request.get("id").is_none() {
                    continue;
                }
                methods.push(method.clone());
                let result = match method.as_str() {
                    "initialize" => json!({"userAgent":"fixture"}),
                    "thread/start" => json!({"thread":{"id":"utility-thread"},"model":"fixture"}),
                    "turn/start" => json!({"turn":{"id":"utility-turn"}}),
                    _ => json!({}),
                };
                socket
                    .send(Message::Text(
                        json!({"id":request["id"],"result":result})
                            .to_string()
                            .into(),
                    ))
                    .unwrap();
                match method.as_str() {
                    // The model keeps working: no completion until it is interrupted.
                    "turn/start" => submitted_tx.send(()).unwrap(),
                    "turn/interrupt" => socket
                        .send(Message::Text(
                            json!({"method":"turn/completed","params":{"threadId":"utility-thread","turn":{"id":"utility-turn","status":"interrupted","items":[]}}})
                                .to_string()
                                .into(),
                        ))
                        .unwrap(),
                    "thread/backgroundTerminals/clean" => break,
                    _ => {}
                }
            }
            methods
        });
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "fixture");
        let run = RuntimeProviderRun::new(
            "utility-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint),
            },
        );
        let stop = crate::provider::UtilityStop::default();
        let stopper = {
            let stop = stop.clone();
            thread::spawn(move || {
                submitted_rx.recv().unwrap();
                stop.stop();
            })
        };
        let started = Instant::now();
        let output = run_codex_utility_prompt_with_admission(
            &run,
            "Draft the Environment",
            "",
            Duration::from_secs(30),
            ProviderUtilityExecutionPolicy::MetadataOnlyDiscovery,
            None,
            Some(&stop),
            None,
        );
        stopper.join().unwrap();
        let methods = server.join().unwrap();
        assert!(
            methods.iter().any(|method| method == "turn/interrupt"),
            "the provider turn was not interrupted: {methods:?}"
        );
        assert!(matches!(
            output,
            Err(DaemonError::ProviderProtocol {
                operation: "codex_utility_stopped",
                ..
            })
        ));
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}

#[cfg(test)]
#[path = "utility/terminal_connection_tests.rs"]
mod terminal_connection_tests;
