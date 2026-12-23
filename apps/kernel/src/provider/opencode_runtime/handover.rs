//! Live hot-reload handover for an in-flight OpenCode turn.
//! The OpenCode HTTP server stays running in its handed-over PTY across `exec`;
//! the next kernel reconnects to `base_url` and continues draining `session_id`
//! without calling `abort_session` or re-submitting `prompt_async`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::provider::ModelTurnUsage;

use super::OpenCodeRuntimeState;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct OpenCodeHandover {
    base_url: String,
    session_id: String,
    emitted_text_by_part: BTreeMap<String, String>,
    finalized_text_part_ids: BTreeSet<String>,
    streamed_text_by_part: BTreeMap<String, String>,
    emitted_tool_summaries: BTreeMap<String, String>,
    live_text_from_start: bool,
    message_roles: BTreeMap<String, String>,
    part_kinds: BTreeMap<String, String>,
    part_message_ids: BTreeMap<String, String>,
    message_parent_ids: BTreeMap<String, Option<String>>,
    preexisting_message_ids: BTreeSet<String>,
    completed_assistant_message_ids: BTreeSet<String>,
    active_terminal_assistant_message_id: Option<String>,
    active_user_message_id: Option<String>,
    steered_user_message_ids: BTreeSet<String>,
    session_errors_require_prompt_match: bool,
    active_prompt_message_usage: BTreeMap<String, ModelTurnUsage>,
    active_prompt_usage_dirty: bool,
    #[serde(default)]
    session_allowed: Vec<serde_json::Value>,
    #[serde(default)]
    version_2: bool,
    // The server's password. Passed through memory, never through the handover file.
    #[serde(skip)]
    credentials: crate::provider::ProviderCredentialEnvironment,
}

impl OpenCodeHandover {
    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Whether the server speaks the interface of OpenCode 2.
    pub(crate) fn version_2(&self) -> bool {
        self.version_2
    }

    /// The password the running server was started with.
    pub(crate) fn credentials(&self) -> &crate::provider::ProviderCredentialEnvironment {
        &self.credentials
    }

    pub(crate) fn set_credentials(
        &mut self,
        credentials: crate::provider::ProviderCredentialEnvironment,
    ) {
        self.credentials = credentials;
    }
}

/// Hands an active OpenCode turn over without aborting its server session.
/// Returns `Err(state)` when no turn is in flight.
pub(crate) fn hand_over_opencode_turn(
    mut state: OpenCodeRuntimeState,
) -> Result<OpenCodeHandover, Box<OpenCodeRuntimeState>> {
    if !state.has_active_prompt() {
        return Err(Box::new(state));
    }
    let handover = OpenCodeHandover {
        base_url: state.base_url.clone(),
        session_id: state.session_id.clone(),
        emitted_text_by_part: std::mem::take(&mut state.emitted_text_by_part),
        finalized_text_part_ids: std::mem::take(&mut state.finalized_text_part_ids),
        streamed_text_by_part: std::mem::take(&mut state.streamed_text_by_part),
        emitted_tool_summaries: std::mem::take(&mut state.emitted_tool_summaries),
        live_text_from_start: state.live_text_from_start,
        message_roles: std::mem::take(&mut state.message_roles),
        part_kinds: std::mem::take(&mut state.part_kinds),
        part_message_ids: std::mem::take(&mut state.part_message_ids),
        message_parent_ids: std::mem::take(&mut state.message_parent_ids),
        preexisting_message_ids: std::mem::take(&mut state.preexisting_message_ids),
        completed_assistant_message_ids: std::mem::take(&mut state.completed_assistant_message_ids),
        active_terminal_assistant_message_id: state.active_terminal_assistant_message_id.take(),
        active_user_message_id: state.active_user_message_id.take(),
        steered_user_message_ids: state.take_steered_user_message_ids(),
        session_errors_require_prompt_match: state.session_errors_require_prompt_match,
        active_prompt_message_usage: std::mem::take(&mut state.active_prompt_message_usage),
        active_prompt_usage_dirty: state.active_prompt_usage_dirty,
        session_allowed: std::mem::take(&mut state.session_allowed),
        version_2: crate::provider::opencode::server_access::is_version_2(&state.base_url),
        credentials: crate::provider::opencode::server_access::credentials(&state.base_url),
    };
    // Close only the old SSE client reader; never abort the OpenCode server session.
    state.stop();
    Ok(handover)
}

pub(in crate::provider) fn adopt_opencode_state(
    handover: OpenCodeHandover,
    event_subscription: crate::provider::OpenCodeEventSubscription,
) -> OpenCodeRuntimeState {
    let mut state =
        OpenCodeRuntimeState::new(handover.base_url, handover.session_id, event_subscription);
    state.emitted_text_by_part = handover.emitted_text_by_part;
    state.finalized_text_part_ids = handover.finalized_text_part_ids;
    // The reconnected SSE subscription does not start from prompt offset zero;
    // the initial snapshot catch-up and next cumulative part update establish it.
    state.streamed_text_by_part.clear();
    state.emitted_tool_summaries = handover.emitted_tool_summaries;
    state.live_text_from_start = false;
    state.message_roles = handover.message_roles;
    state.part_kinds = handover.part_kinds;
    state.part_message_ids = handover.part_message_ids;
    state.message_parent_ids = handover.message_parent_ids;
    state.preexisting_message_ids = handover.preexisting_message_ids;
    state.completed_assistant_message_ids = handover.completed_assistant_message_ids;
    state.active_terminal_assistant_message_id = handover.active_terminal_assistant_message_id;
    state.restore_adopted_prompt(
        handover.active_user_message_id,
        handover.steered_user_message_ids,
    );
    state.session_errors_require_prompt_match = handover.session_errors_require_prompt_match;
    state.active_prompt_message_usage = handover.active_prompt_message_usage;
    state.active_prompt_usage_dirty = handover.active_prompt_usage_dirty;
    state.session_allowed = handover.session_allowed;
    state
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use crate::prompt_assembly::PromptEnvelope;
    use crate::provider::opencode_binding::{initialize_opencode_runtime, submit_opencode_prompt};
    use crate::provider::opencode_client::OpenCodeEventSubscription;
    use crate::provider::opencode_runtime::{drain_opencode_events, OpenCodeRuntimeState};
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };
    use crate::terminal::TerminalOutputKind;

    use super::{hand_over_opencode_turn, OpenCodeHandover};

    fn test_opencode_run(run_id: &str, base_url: &str) -> RuntimeProviderRun {
        test_opencode_run_with_env(run_id, base_url, Default::default())
    }

    fn test_opencode_run_with_env(
        run_id: &str,
        base_url: &str,
        pty_env: std::collections::BTreeMap<String, String>,
    ) -> RuntimeProviderRun {
        let request =
            LaunchProviderRequest::new("session-oc-hr", "opencode", "opencode", "default", "m1");
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "opencode:serve".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env,
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(base_url.to_string()),
        };
        RuntimeProviderRun::new(run_id, &request, launch)
    }

    #[test]
    fn opencode_idle_runtime_is_not_handed_over() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let state = OpenCodeRuntimeState::new(
            "http://127.0.0.1:1".into(),
            "sess-idle".into(),
            OpenCodeEventSubscription::for_tests(rx),
        );
        assert!(hand_over_opencode_turn(state).is_err());
    }

    #[test]
    fn a_replaced_kernel_reads_the_events_of_the_version_2_server_it_takes_over() {
        use crate::provider::opencode::server_access;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let length = stream.read(&mut request).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            String::from_utf8_lossy(&request[..length]).into_owned()
        });
        server_access::remember_password(&base_url, "made-up");
        server_access::note_version_2(&base_url, true);
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut before = OpenCodeRuntimeState::new(
            base_url.clone(),
            "sess-1".into(),
            OpenCodeEventSubscription::for_tests(rx),
        );
        before.note_prompt_submitted("user-1".into());
        let handover = hand_over_opencode_turn(before).unwrap();
        assert!(!format!("{handover:?}").contains("made-up"));
        // The next kernel plans the run anew, with a password the running server does not know.
        server_access::remember_password(&base_url, "another");
        let run_id = format!("run-oc-v2-{}", rand::random::<u32>());
        let file = crate::hot_reload::adopt_opencode_for_tests(&run_id, handover);
        assert!(file.contains("sess-1") && !file.contains("made-up"));
        let env = [(
            server_access::PASSWORD_ENV.to_string(),
            "another".to_string(),
        )];
        let run = test_opencode_run_with_env(&run_id, &base_url, env.into());

        let _binding = initialize_opencode_runtime(&run).unwrap();

        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api/event "), "{request}");
        // "opencode:made-up", the password the server was started with.
        assert!(
            request.contains("Authorization: Basic b3BlbmNvZGU6bWFkZS11cA==\r\n"),
            "{request}"
        );
    }

    #[test]
    fn opencode_mid_turn_handover_reconciles_swap_output_without_abort_or_duplicate_prompt() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock opencode");
        listener.set_nonblocking(true).expect("nonblocking");
        let base_url = format!("http://{}", listener.local_addr().unwrap());

        let stop = Arc::new(AtomicBool::new(false));
        let phase = Arc::new(AtomicUsize::new(0));
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));

        let server_stop = Arc::clone(&stop);
        let server_phase = Arc::clone(&phase);
        let server_paths = Arc::clone(&seen_paths);
        let server = thread::spawn(move || {
            let mut sse_streams = Vec::new();
            while !server_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = match stream.read(&mut buf) {
                            Ok(n) if n > 0 => n,
                            _ => continue,
                        };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or_default().to_string();
                        server_paths.lock().unwrap().push(first_line.clone());

                        if first_line.starts_with("GET /event ") {
                            let _ = write!(
                                stream,
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n: ok\n\n"
                            );
                            let _ = stream.flush();
                            sse_streams.push(stream);
                            continue;
                        }

                        let cur_phase = server_phase.load(Ordering::Acquire);
                        let body = if first_line.starts_with("GET /session/status ") {
                            if cur_phase == 0 {
                                r#"{"sess-1":{"type":"busy"}}"#.to_string()
                            } else {
                                r#"{"sess-1":{"type":"idle"}}"#.to_string()
                            }
                        } else if first_line.starts_with("GET /session/sess-1/message") {
                            if cur_phase == 0 {
                                serde_json::json!([
                                    {"info":{"id":"user-1","sessionID":"sess-1","role":"user","time":{}},"parts":[]},
                                    {
                                        "info":{"id":"asst-1","sessionID":"sess-1","parentID":"user-1","role":"assistant","time":{}},
                                        "parts":[{"id":"part-1","sessionID":"sess-1","messageID":"asst-1","type":"text","text":"BEFORE_SWAP DURING_SWAP"}]
                                    }
                                ]).to_string()
                            } else {
                                serde_json::json!([
                                    {"info":{"id":"user-1","sessionID":"sess-1","role":"user","time":{}},"parts":[]},
                                    {
                                        "info":{"id":"asst-1","sessionID":"sess-1","parentID":"user-1","role":"assistant","finish":"stop","time":{"completed":1700000001}},
                                        "parts":[{"id":"part-1","sessionID":"sess-1","messageID":"asst-1","type":"text","text":"BEFORE_SWAP DURING_SWAP AFTER_SWAP"}]
                                    }
                                ]).to_string()
                            }
                        } else {
                            "{}".to_string()
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            drop(sse_streams);
        });

        let (_tx, rx) = std::sync::mpsc::channel();
        let mut before = OpenCodeRuntimeState::new(
            base_url.clone(),
            "sess-1".into(),
            OpenCodeEventSubscription::for_tests(rx),
        );
        before.note_prompt_submitted("user-1".into());
        before
            .emitted_text_by_part
            .insert("part-1".into(), "BEFORE_SWAP ".into());

        let handover = hand_over_opencode_turn(before).expect("active turn hands over");
        let round_tripped: OpenCodeHandover =
            serde_json::from_slice(&serde_json::to_vec(&handover).expect("serialize"))
                .expect("deserialize");
        let run_id = format!("run-oc-hr-{}", rand::random::<u32>());
        crate::hot_reload::adopt_opencode_for_tests(&run_id, round_tripped);

        let run = test_opencode_run(&run_id, &base_url);
        let mut binding = initialize_opencode_runtime(&run).expect("adopt opencode runtime");
        let envelope = PromptEnvelope::new("turn one", "", Vec::new(), Default::default());
        submit_opencode_prompt(&run, &mut binding.state, &envelope)
            .expect("submit adopts without prompt_async");

        // Poll 1: catches up text emitted during exec without duplicating BEFORE_SWAP.
        let first = drain_opencode_events(&run, &mut binding.state, None).expect("first drain");
        let first_text: String = first
            .chunks
            .iter()
            .filter(|c| c.kind == TerminalOutputKind::ProviderOutput)
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(first_text, "DURING_SWAP");
        assert!(!first.prompt_completed, "turn is still busy");

        // Poll 2: server goes idle with final suffix; turn completes cleanly.
        phase.store(1, Ordering::Release);
        let second = drain_opencode_events(&run, &mut binding.state, None).expect("second drain");
        let second_text: String = second
            .chunks
            .iter()
            .filter(|c| c.kind == TerminalOutputKind::ProviderOutput)
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(second_text, " AFTER_SWAP");
        assert!(second.prompt_completed, "turn must complete on idle");
        assert!(second.terminal_failure.is_none());

        drop(binding);
        stop.store(true, Ordering::Release);
        server.join().unwrap();

        let paths = seen_paths.lock().unwrap();
        assert!(
            !paths.iter().any(|p| p.contains("/abort")),
            "hot reload must never call OpenCode abort_session: {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.contains("prompt_async")),
            "adopted OpenCode turn must never re-submit prompt_async: {paths:?}"
        );
    }
}
