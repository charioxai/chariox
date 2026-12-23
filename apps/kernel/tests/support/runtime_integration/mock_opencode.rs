use super::*;

pub struct MockOpenCodeServer {
    port: u16,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<MockOpenCodeState>>,
    thread: Option<thread::JoinHandle<()>>,
}

struct MockOpenCodeState {
    abort_count: u64,
    disconnect_next_event_stream: bool,
    emit_idle_before_completion: bool,
    emit_tool_call_before_completion: bool,
    fail_next_event_stream_attempts: u64,
    event_subscribers: Vec<mpsc::Sender<String>>,
    next_prompt_error: Option<String>,
    prompt_response_delay: Duration,
    abort_response_delay: Duration,
    connected_mcp_servers: BTreeSet<String>,
    message_response_delay: Duration,
    response_delay: Duration,
    omit_session_status: bool,
    prompt_requests: Vec<(String, String)>,
    sessions: BTreeMap<String, MockOpenCodeSessionState>,
    next_session_number: u64,
    next_message_number: u64,
}

struct MockOpenCodeSessionState {
    permission: Option<Value>,
    status: String,
    messages: Vec<Value>,
}

impl MockOpenCodeServer {
    pub fn start(response_delay: Duration) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("mock server should bind");
        listener
            .set_nonblocking(true)
            .expect("mock server should become non-blocking");
        let port = listener
            .local_addr()
            .expect("mock server should have local addr")
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let state = Arc::new(Mutex::new(MockOpenCodeState {
            abort_count: 0,
            disconnect_next_event_stream: false,
            emit_idle_before_completion: false,
            emit_tool_call_before_completion: false,
            fail_next_event_stream_attempts: 0,
            event_subscribers: Vec::new(),
            next_prompt_error: None,
            prompt_response_delay: Duration::ZERO,
            abort_response_delay: Duration::ZERO,
            connected_mcp_servers: BTreeSet::new(),
            message_response_delay: Duration::ZERO,
            response_delay,
            omit_session_status: false,
            prompt_requests: Vec::new(),
            sessions: BTreeMap::new(),
            next_session_number: 0,
            next_message_number: 0,
        }));
        let state_for_thread = state.clone();
        let stop_for_thread_loop = stop_flag.clone();
        let thread = thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state_for_connection = state_for_thread.clone();
                        let stop_for_connection = stop_for_thread_loop.clone();
                        thread::spawn(move || {
                            handle_mock_opencode_request(
                                stream,
                                &state_for_connection,
                                &stop_for_connection,
                            );
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            state,
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn set_omit_session_status(&self, omit_session_status: bool) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .omit_session_status = omit_session_status;
    }

    pub fn abort_count(&self) -> u64 {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .abort_count
    }

    pub fn prompt_requests(&self) -> Vec<(String, String)> {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .prompt_requests
            .clone()
    }

    pub fn session_response_text(&self) -> BTreeMap<String, Vec<String>> {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .sessions
            .iter()
            .map(|(session_id, session)| {
                let responses = session
                    .messages
                    .iter()
                    .filter(|message| message["type"] == "assistant")
                    .flat_map(|message| {
                        message
                            .get("content")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                    })
                    .filter_map(|part| part.get("text").and_then(Value::as_str).map(str::to_string))
                    .collect();
                (session_id.clone(), responses)
            })
            .collect()
    }

    pub fn disconnect_next_event_stream(&self) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .disconnect_next_event_stream = true;
    }

    pub fn set_emit_tool_call_before_completion(&self, emit_tool_call_before_completion: bool) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .emit_tool_call_before_completion = emit_tool_call_before_completion;
    }

    pub fn set_prompt_response_delay(&self, delay: Duration) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .prompt_response_delay = delay;
    }

    pub fn set_abort_response_delay(&self, delay: Duration) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .abort_response_delay = delay;
    }

    fn event_subscriber_count(&self) -> usize {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .event_subscribers
            .len()
    }

    pub fn fail_next_event_stream_attempts(&self, count: u64) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .fail_next_event_stream_attempts = count;
    }

    pub fn fail_next_prompt(&self, message: impl Into<String>) {
        self.state
            .lock()
            .expect("mock state should not be poisoned")
            .next_prompt_error = Some(message.into());
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn wait_for_mock_opencode_event_subscription(mock_server: &MockOpenCodeServer) {
    let deadline = Instant::now() + Duration::from_millis(output_timeout_ms().max(4_000));
    while mock_server.event_subscriber_count() == 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for mock OpenCode event subscription"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn handle_mock_opencode_request(
    mut stream: std::net::TcpStream,
    state: &Arc<Mutex<MockOpenCodeState>>,
    stop: &Arc<AtomicBool>,
) {
    let request = read_http_request(&mut stream);
    let Some(request) = request else {
        return;
    };
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));

    if request.method == "GET" && path == "/api/event" {
        handle_mock_opencode_event_stream(stream, state, stop);
        return;
    }

    let response = match (request.method.as_str(), path) {
        ("GET", "/api/info") => json!({ "version": "2.6.7", "pid": 1 }),
        // Asked at the start of a run: no settings and no agents of its own.
        ("GET", "/api/config") => json!([]),
        ("GET", "/api/agent") => json!({ "data": [] }),
        ("POST", "/api/session") => {
            let session_id = {
                let mut state = state.lock().expect("mock state should not be poisoned");
                state.next_session_number += 1;
                let session_id = format!("mock-session-{}", state.next_session_number);
                state.sessions.insert(
                    session_id.clone(),
                    MockOpenCodeSessionState {
                        permission: None,
                        status: "idle".to_string(),
                        messages: Vec::new(),
                    },
                );
                session_id
            };
            json!({ "data": { "id": session_id } })
        }
        ("PATCH", path) if session_action(path).is_some_and(|(_, action)| action.is_empty()) => {
            let session_id = session_action(path).unwrap().0;
            let payload: Value = serde_json::from_slice(&request.body)
                .expect("session permission patch should be JSON");
            assert!(
                payload["permissions"].is_array(),
                "permission rules must be an array"
            );
            let mut state = state.lock().expect("mock state should not be poisoned");
            let session = state
                .sessions
                .get_mut(session_id)
                .expect("permission patch must target an existing native session");
            session.permission = Some(payload["permissions"].clone());
            drop(state);
            write_http_empty_response(&mut stream, 204);
            return;
        }
        ("GET", "/api/session/active") => {
            let state = state.lock().expect("mock state should not be poisoned");
            let active = state
                .sessions
                .iter()
                .filter(|(_, session)| session.status != "idle" && !state.omit_session_status)
                .map(|(session_id, _)| (session_id.clone(), json!({ "type": "running" })))
                .collect::<serde_json::Map<String, Value>>();
            json!({ "data": active })
        }
        ("POST", path)
            if path.starts_with("/api/experimental/mcp/") && path.ends_with("/connect") =>
        {
            let name = path
                .strip_prefix("/api/experimental/mcp/")
                .and_then(|value| value.strip_suffix("/connect"))
                .expect("MCP connect path should include a server name");
            state
                .lock()
                .expect("mock state should not be poisoned")
                .connected_mcp_servers
                .insert(name.to_string());
            write_http_empty_response(&mut stream, 204);
            return;
        }
        ("GET", "/api/mcp") => {
            let state = state.lock().expect("mock state should not be poisoned");
            let servers = state
                .connected_mcp_servers
                .iter()
                .map(|name| json!({ "name": name, "status": { "status": "connected" } }))
                .collect::<Vec<_>>();
            json!({ "data": servers })
        }
        ("GET", path) if session_action(path).is_some_and(|(_, action)| action == "message") => {
            let response_delay = state
                .lock()
                .expect("mock state should not be poisoned")
                .message_response_delay;
            thread::sleep(response_delay);
            let state = state.lock().expect("mock state should not be poisoned");
            let (session_id, _) = session_action(path).unwrap();
            let limit = query
                .strip_prefix("limit=")
                .and_then(|query| query.strip_suffix("&order=desc"))
                .and_then(|limit| limit.parse::<usize>().ok())
                .expect("history requests name a limit and want the newest first");
            let messages = state
                .sessions
                .get(session_id)
                .map(|session| session.messages.clone())
                .unwrap_or_default();
            let newest = messages.into_iter().rev().take(limit).collect::<Vec<_>>();
            json!({ "data": newest })
        }
        // What is set before a prompt: the agent, the model and the hidden context.
        ("POST", path)
            if session_action(path)
                .is_some_and(|(_, action)| action == "agent" || action == "model") =>
        {
            write_http_empty_response(&mut stream, 204);
            return;
        }
        ("PUT" | "DELETE", path) if path.starts_with("/api/experimental/session/") => {
            write_http_empty_response(&mut stream, 204);
            return;
        }
        ("POST", path) if session_action(path).is_some_and(|(_, action)| action == "prompt") => {
            let payload: Value =
                serde_json::from_slice(&request.body).expect("prompt body should parse");
            let prompt = payload["text"]
                .as_str()
                .expect("prompt should have a text")
                .trim_end_matches('\n')
                .to_string();
            let user_message_id = payload["id"]
                .as_str()
                .expect("prompt should include a user message id")
                .to_string();
            let session_id = session_action(path).unwrap().0.to_string();
            assert!(
                state
                    .lock()
                    .expect("mock state should not be poisoned")
                    .sessions
                    .get(&session_id)
                    .and_then(|session| session.permission.as_ref())
                    .is_some(),
                "native session permissions must be synchronized before a prompt"
            );
            state
                .lock()
                .expect("mock state should not be poisoned")
                .prompt_requests
                .push((session_id.clone(), prompt.clone()));
            let response = json!({ "data": { "id": user_message_id } });
            schedule_mock_response(state.clone(), session_id, user_message_id, prompt);
            let response_delay = state
                .lock()
                .expect("mock state should not be poisoned")
                .prompt_response_delay;
            thread::sleep(response_delay);
            response
        }
        ("POST", path) if session_action(path).is_some_and(|(_, action)| action == "interrupt") => {
            let response_delay = {
                let mut state = state.lock().expect("mock state should not be poisoned");
                state.abort_count += 1;
                state.abort_response_delay
            };
            thread::sleep(response_delay);
            let mut state = state.lock().expect("mock state should not be poisoned");
            let session_id = session_action(path).unwrap().0.to_string();
            if let Some(session_state) = state.sessions.get_mut(&session_id) {
                session_state.status = "idle".to_string();
                publish_mock_event(
                    &mut state,
                    "session.execution.interrupted",
                    json!({ "sessionID": session_id }),
                );
            }
            json!({ "data": null })
        }
        _ => {
            write_http_response(&mut stream, 404, json!({ "error": "not found" }));
            return;
        }
    };

    write_http_response(&mut stream, 200, response);
}

fn handle_mock_opencode_event_stream(
    mut stream: std::net::TcpStream,
    state: &Arc<Mutex<MockOpenCodeState>>,
    stop: &Arc<AtomicBool>,
) {
    let (tx, rx) = mpsc::channel();
    let (disconnect_immediately, fail_with_http_error) = {
        let mut state = state.lock().expect("mock state should not be poisoned");
        if state.fail_next_event_stream_attempts > 0 {
            state.fail_next_event_stream_attempts -= 1;
            (false, true)
        } else {
            state.event_subscribers.push(tx);
            let disconnect = state.disconnect_next_event_stream;
            state.disconnect_next_event_stream = false;
            (disconnect, false)
        }
    };

    if fail_with_http_error {
        let response = "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    if write_sse_connected_response(&mut stream, disconnect_immediately).is_err() {
        return;
    }

    if disconnect_immediately {
        return;
    }

    while !stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(payload) => {
                if write_sse_event(&mut stream, &payload).is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// The conversation a path names and what it asks of it: `/api/session/<id>[/<action>]`.
fn session_action(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/session/")?;
    Some(rest.split_once('/').unwrap_or((rest, "")))
}

fn publish_mock_event(state: &mut MockOpenCodeState, kind: &str, data: Value) {
    let payload = json!({ "type": kind, "created": 1, "data": data }).to_string();
    state
        .event_subscribers
        .retain(|subscriber| subscriber.send(payload.clone()).is_ok());
}

fn write_sse_headers(stream: &mut std::net::TcpStream) {
    let response = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n";
    stream
        .write_all(response.as_bytes())
        .expect("mock SSE headers should write");
    let _ = stream.flush();
}

fn write_sse_connected_response(
    stream: &mut std::net::TcpStream,
    include_event_with_headers: bool,
) -> std::io::Result<()> {
    let connected = json!({
        "type": "server.connected",
        "data": {}
    })
    .to_string();
    if include_event_with_headers {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\ndata: {connected}\n\n"
        );
        stream.write_all(response.as_bytes())?;
        return stream.flush();
    }

    write_sse_headers(stream);
    write_sse_event(stream, &connected)
}

fn write_sse_event(stream: &mut std::net::TcpStream, payload: &str) -> std::io::Result<()> {
    stream.write_all(format!("data: {payload}\n\n").as_bytes())?;
    stream.flush()
}

fn mock_user_prompt_text(prompt: &str) -> &str {
    prompt
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or_else(|| prompt.trim())
}

fn schedule_mock_response(
    state: Arc<Mutex<MockOpenCodeState>>,
    session_id: String,
    user_message_id: String,
    prompt: String,
) {
    {
        let mut state = state.lock().expect("mock state should not be poisoned");
        if let Some(session_state) = state.sessions.get_mut(&session_id) {
            session_state.status = "busy".to_string();
            session_state
                .messages
                .push(json!({ "id": user_message_id, "type": "user", "time": { "created": 1 } }));
        }
        publish_mock_event(
            &mut state,
            "session.inbox.delivered",
            json!({ "sessionID": session_id, "inboxID": user_message_id }),
        );
        publish_mock_event(
            &mut state,
            "session.execution.started",
            json!({ "sessionID": session_id }),
        );
    }

    thread::spawn(move || {
        let (response_delay, emit_idle_before_completion, emit_tool_call_before_completion) = {
            let state = state.lock().expect("mock state should not be poisoned");
            (
                state.response_delay,
                state.emit_idle_before_completion,
                state.emit_tool_call_before_completion,
            )
        };
        thread::sleep(response_delay);

        if emit_tool_call_before_completion {
            let mut state = state.lock().expect("mock state should not be poisoned");
            state.next_message_number += 1;
            let message_id = format!("assistant-tool-message-{}", state.next_message_number);
            let call = json!({ "sessionID": session_id, "assistantMessageID": message_id, "id": "call-1" });
            let input = json!({ "filePath": "./.chariox/mock-instructions.md" });
            let output = json!([{ "type": "text", "text": "<content>mock tool output</content>" }]);
            let with = |fields: Value| {
                let mut data = call.clone();
                for (name, value) in fields.as_object().unwrap() {
                    data[name] = value.clone();
                }
                data
            };
            if let Some(session_state) = state.sessions.get_mut(&session_id) {
                session_state.messages.push(json!({
                    "id": message_id, "type": "assistant", "finish": "tool-calls",
                    "time": { "created": 1, "completed": 1 },
                    "content": [{ "type": "tool", "id": "call-1", "name": "read",
                        "state": { "status": "completed", "input": input, "content": output } }]
                }));
            }
            for (kind, data) in [
                ("session.step.started", with(json!({}))),
                (
                    "session.tool.input.started",
                    with(json!({ "name": "read" })),
                ),
                ("session.tool.called", with(json!({ "input": input }))),
                ("session.tool.success", with(json!({ "content": output }))),
                (
                    "session.step.ended",
                    with(json!({ "finish": "tool-calls" })),
                ),
            ] {
                publish_mock_event(&mut state, kind, data);
            }
            drop(state);
            thread::sleep(response_delay);
        }

        if emit_idle_before_completion {
            let mut state = state.lock().expect("mock state should not be poisoned");
            if let Some(session_state) = state.sessions.get_mut(&session_id) {
                session_state.status = "idle".to_string();
            }
            publish_mock_event(
                &mut state,
                "session.execution.succeeded",
                json!({ "sessionID": session_id }),
            );
            drop(state);
            thread::sleep(response_delay);
        }

        let mut state = state.lock().expect("mock state should not be poisoned");
        if let Some(error_message) = state.next_prompt_error.take() {
            if let Some(session_state) = state.sessions.get_mut(&session_id) {
                session_state.status = "idle".to_string();
            }
            publish_mock_event(
                &mut state,
                "session.execution.failed",
                json!({ "sessionID": session_id,
                    "error": { "type": "unknown", "message": error_message } }),
            );
            return;
        }

        state.next_message_number += 1;
        let message_id = format!("assistant-message-{}", state.next_message_number);
        let response_text = format!("fixture response: {}\n", mock_user_prompt_text(&prompt));
        if let Some(session_state) = state.sessions.get_mut(&session_id) {
            session_state.messages.push(json!({
                "id": message_id, "type": "assistant", "finish": "stop",
                "time": { "created": 1, "completed": 1 },
                "content": [{ "type": "text", "text": response_text }]
            }));
            session_state.status = "idle".to_string();
        }
        let reply =
            json!({ "sessionID": session_id, "assistantMessageID": message_id, "ordinal": 0 });
        for (kind, name, value) in [
            ("session.step.started", "ordinal", json!(0)),
            ("session.text.started", "text", json!("")),
            ("session.text.delta", "delta", json!(response_text)),
            ("session.text.ended", "text", json!(response_text)),
            ("session.step.ended", "finish", json!("stop")),
            ("session.execution.succeeded", "ordinal", json!(0)),
        ] {
            let mut data = reply.clone();
            data[name] = value;
            publish_mock_event(&mut state, kind, data);
        }
    });
}

struct HttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<HttpRequest> {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("mock request stream should accept timeout");
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 1024];
    let header_end;
    loop {
        let size = stream.read(&mut chunk).ok()?;
        if size == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..size]);
        if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            header_end = index + 4;
            break;
        }
    }

    let header_text = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = header_text.lines();
    let request_line = lines.next()?;
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next()?.to_string();
    let path = request_parts.next()?.to_string();
    let content_length = lines
        .find_map(|line| {
            let mut parts = line.splitn(2, ':');
            let name = parts.next()?.trim();
            let value = parts.next()?.trim();
            (name.eq_ignore_ascii_case("content-length")).then_some(value)
        })
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);

    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let size = stream.read(&mut chunk).ok()?;
        if size == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..size]);
    }

    Some(HttpRequest { method, path, body })
}

fn write_http_response(stream: &mut std::net::TcpStream, status: u16, body: Value) {
    let body = serde_json::to_vec(&body).expect("mock response should encode");
    let status_text = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .expect("mock response header should write");
    stream
        .write_all(&body)
        .expect("mock response body should write");
    let _ = stream.flush();
}

fn write_http_empty_response(stream: &mut std::net::TcpStream, status: u16) {
    let status_text = match status {
        204 => "No Content",
        200 => "OK",
        404 => "Not Found",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(response.as_bytes())
        .expect("mock empty response should write");
    let _ = stream.flush();
}
