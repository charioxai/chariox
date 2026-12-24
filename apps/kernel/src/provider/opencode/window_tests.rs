use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::mpsc;

use super::*;
use crate::provider::opencode::server_access;
use crate::provider::{LaunchProviderRequest, ProviderLaunchResult};

/// A server that logs every request and sends the events the test hands it.
struct WindowServer {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
    events: mpsc::Sender<Option<Vec<u8>>>,
}

impl WindowServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (events, to_send) = mpsc::channel::<Option<Vec<u8>>>();
        std::thread::spawn({
            let requests = Arc::clone(&requests);
            move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let request = read_request(&mut stream);
                    let route = request.lines().next().unwrap_or_default().to_string();
                    requests.lock().unwrap().push(request);
                    if route.starts_with("GET /api/event ") {
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
                        stream.write_all(head.as_bytes()).unwrap();
                        while let Ok(Some(bytes)) = to_send.recv() {
                            stream.write_all(&bytes).unwrap();
                            stream.flush().unwrap();
                        }
                        continue;
                    }
                    let large = "x".repeat(MAX_BODY_BYTES + 1);
                    let (status, body) = match route.split(' ').nth(1).unwrap_or_default() {
                        "/api/session/ses_1" => (200, r#"{"data":{"id":"ses_1"}}"#),
                        "/api/session/ses_1/view" => (204, ""),
                        "/api/session/ses_1/message" => (200, large.as_str()),
                        "/api/config" | "/api/config?location=x" => (200, CONFIG),
                        "/api/integration" => (200, INTEGRATIONS),
                        "/api/provider" => (200, PROVIDERS),
                        "/api/model" => (200, MODELS),
                        _ => (404, r#"{"message":"unknown"}"#),
                    };
                    let length = body.len();
                    let head = format!("HTTP/1.1 {status} Reply\r\nContent-Length: {length}\r\n");
                    stream
                        .write_all(format!("{head}\r\n{body}").as_bytes())
                        .unwrap();
                }
            }
        });
        Self {
            address,
            requests,
            events,
        }
    }

    fn send(&self, text: impl AsRef<[u8]>) {
        self.events.send(Some(text.as_ref().to_vec())).unwrap();
    }

    fn end_events(&self) {
        self.events.send(None).unwrap();
    }
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let size = stream.read(&mut chunk).unwrap();
        request.extend_from_slice(&chunk[..size]);
        let text = String::from_utf8_lossy(&request).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            assert!(size > 0, "a whole request");
            continue;
        };
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .map_or(0, |length| length.parse::<usize>().unwrap());
        if body.len() >= length {
            return text;
        }
    }
}

/// A run of `adapter` whose server answers at `address`.
fn run_at(
    run_id: &str,
    session_id: &str,
    agent_id: &str,
    adapter: &str,
    address: &str,
) -> RuntimeProviderRun {
    let launch = LaunchProviderRequest::new(session_id, adapter, adapter, "default", "a/b")
        .with_agent_id(agent_id);
    let mut run = RuntimeProviderRun::new(
        run_id,
        &launch,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "opencode:serve".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(address.into()),
        },
    );
    run.set_provider_session_id(Some("ses_1".into()));
    run.mark_running();
    run
}

fn request(method: &str, path: &str, body: Option<serde_json::Value>) -> NativeServerOperation {
    NativeServerOperation::Request {
        method: method.into(),
        path: path.into(),
        body,
    }
}

async fn read(run: &RuntimeProviderRun, stream_id: &str, after: u64) -> (Vec<String>, u64, bool) {
    let operation = NativeServerOperation::ReadEvents {
        stream_id: stream_id.into(),
        after,
        wait_ms: 5_000,
    };
    match ask_opencode_server(run, operation).await.unwrap() {
        NativeServerResult::Events {
            events,
            next,
            ended,
        } => (events, next, ended),
        other => panic!("a read of events: {other:?}"),
    }
}

async fn open(run: &RuntimeProviderRun) -> String {
    match ask_opencode_server(run, NativeServerOperation::OpenEvents)
        .await
        .unwrap()
    {
        NativeServerResult::EventsOpened { stream_id } => stream_id,
        other => panic!("an opened stream: {other:?}"),
    }
}

#[tokio::test]
async fn the_kernel_adds_the_password_and_no_answer_carries_it() {
    let server = WindowServer::start();
    server_access::remember_password(&server.address, "made-up-password");
    let run = run_at("run-1", "room", "agent", "opencode", &server.address);
    for (operation, status, body) in [
        (
            request("GET", "/api/session/ses_1", None),
            200,
            r#"{"data":{"id":"ses_1"}}"#,
        ),
        (
            request(
                "POST",
                "/api/session/ses_1/view",
                Some(serde_json::json!({"a": 1})),
            ),
            204,
            "",
        ),
        // The server's own refusal is an answer, not a failure.
        (
            request("GET", "/api/vcs?location%5Bdirectory%5D=%2Fwork", None),
            404,
            r#"{"message":"unknown"}"#,
        ),
    ] {
        assert_eq!(
            ask_opencode_server(&run, operation).await.unwrap(),
            NativeServerResult::Response {
                status,
                body: body.into()
            }
        );
    }
    open(&run).await;
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 4);
    for request in &requests {
        // base64("opencode:made-up-password")
        assert!(
            request.contains("Authorization: Basic b3BlbmNvZGU6bWFkZS11cC1wYXNzd29yZA==\r\n"),
            "{request}"
        );
    }
    assert!(requests[0].contains("X-OpenCode-Capabilities: experimental-media-uri\r\n"));
    assert!(requests[1].ends_with("{\"a\":1}"), "{}", requests[1]);
    assert!(requests[3].starts_with("GET /api/event HTTP/1.0\r\n"));
}

#[test]
fn only_what_the_window_needs_is_passed_on() {
    for (method, path) in [
        ("GET", "/api/session/ses_1/message?limit=10&cursor=a%2Fb"),
        ("GET", "/api/session?parentID=ses_1"),
        ("GET", "/api/session/active"),
        ("GET", "/api/session/ses_child/message/msg_1"),
        ("GET", "/api/agent?location%5Bdirectory%5D=%2Fwork"),
        ("GET", "/api/session/ses_1/permission"),
        ("GET", "/api/experimental/session/ses_1/terminal"),
        ("POST", "/api/session/ses_1/view"),
        ("POST", "/api/session/ses_1/command"),
        ("POST", "/api/session/ses_1/form/frm_1/reply"),
        ("POST", "/api/rpc/opencode.goal/get"),
    ] {
        assert_eq!(
            passed_on(method, path, Some("ses_1")).unwrap(),
            method,
            "{path}"
        );
    }
    for (method, path) in [
        // The kernel's own.
        ("POST", "/api/session/ses_1/prompt"),
        ("POST", "/api/session/ses_1/PROMPT"),
        ("POST", "/api/session/ses_1/prompt/"),
        ("POST", "/api/session/ses_1/promp%74"),
        ("POST", "/api/session/ses_1/view/../prompt"),
        ("POST", "/api//session/ses_1/prompt"),
        ("POST", "/api/session/ses_1/model"),
        ("POST", "/api/session/ses_1/agent"),
        ("POST", "/api/session/ses_1/interrupt"),
        ("POST", "/api/session/ses_1/permission/per_1/reply"),
        ("GET", "/api/event"),
        // Another conversation.
        ("POST", "/api/session/ses_2/command"),
        // Sign-ins, shells, files and everything else the server can do.
        ("POST", "/api/integration/openai/connect/key"),
        ("POST", "/api/permission/saved"),
        ("POST", "/api/session"),
        ("POST", "/api/session/ses_1/shell"),
        ("DELETE", "/api/session/ses_1"),
        ("POST", "/api/shell"),
        ("GET", "/api/pty/pty_1"),
        ("GET", "/api/fs/read/etc/passwd"),
        ("GET", "/"),
        ("GET", "http://127.0.0.1:1/api/info"),
        ("GET", "/api/info HTTP/1.1\r\nX: y"),
        ("GET", "/api/info?a=1 HTTP/1.1\r\nX: y"),
        ("GET", "/api/info#x"),
        ("get", "/api/info"),
    ] {
        passed_on(method, path, Some("ses_1")).expect_err(path);
    }
    // Before the conversation is known, nothing of it is changed.
    passed_on("POST", "/api/session/ses_1/view", None).unwrap_err();
}

#[tokio::test]
async fn an_answer_that_is_too_large_is_refused_with_the_reason() {
    let server = WindowServer::start();
    let run = run_at("run-large", "room", "agent", "opencode", &server.address);
    let large = request("GET", "/api/session/ses_1/message", None);
    let refused = ask_opencode_server(&run, large)
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("larger than 8 MB"), "{refused}");
}

// Shapes of OpenCode 2.6.7.
const CONFIG: &str = r#"[{"type":"directory","path":"/home/a/.config/opencode"},
    {"type":"document","info":{"model":"made/m1","providers":{"made":{"settings":{"apiKey":"key-1"}}}}},
    {"type":"document","info":{"mcp":{"servers":{"chariox":{"headers":{"Authorization":"Bearer key-2"}}}}}}]"#;
const PROVIDERS: &str = r#"{"data":[{"id":"made","name":"Made","settings":{"apiKey":"key-3"},
    "headers":{"x-key":"key-4"},"body":{"key":"key-5"}},{"id":"chariox-model-list-end","name":"Chariox"}]}"#;
const INTEGRATIONS: &str = r#"{"data":[{"id":"made","name":"Made","methods":[{"type":"key"}]},
    {"id":"chariox-model-list-end","name":"Chariox","methods":[{"type":"key"}]}]}"#;
const MODELS: &str = r#"{"data":[{"id":"m1","providerID":"made","settings":{"apiKey":"key-6"},
    "variants":[{"id":"high","settings":{"reasoningEffort":"high"},"headers":{"x-key":"key-7"}}]}]}"#;

// MP-08 / MP-11: OpenCode's settings hold the token for Chariox's tools and the person's keys.
#[tokio::test]
async fn no_answer_carries_a_key_from_opencodes_settings() {
    let server = WindowServer::start();
    let run = run_at("run-keys", "room", "agent", "opencode", &server.address);
    let config = serde_json::json!([{"type": "document", "info": {"model": "made/m1"}}]);
    for (path, expected) in [
        ("/api/config", config.clone()),
        ("/api/config?location=x", config),
        (
            "/api/integration",
            serde_json::json!({"data": [{"id": "made", "name": "Made", "methods": [{"type": "key"}]}]}),
        ),
        (
            "/api/provider",
            serde_json::json!({"data": [{"id": "made", "name": "Made", "settings": {},
                "headers": {}, "body": {}}]}),
        ),
        (
            "/api/model",
            serde_json::json!({"data": [{"id": "m1", "providerID": "made", "settings": {},
                "variants": [{"id": "high", "settings": {}, "headers": {}}]}]}),
        ),
    ] {
        let answer = ask_opencode_server(&run, request("GET", path, None)).await;
        let NativeServerResult::Response { status: 200, body } = answer.unwrap() else {
            panic!("an answer to {path}");
        };
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body, expected, "{path}");
    }
}

#[tokio::test]
async fn only_a_server_this_kernel_started_for_opencode_is_asked() {
    let server = WindowServer::start();
    for run in [
        run_at("run-1", "room", "agent", "codex", &server.address),
        run_at("run-1", "room", "agent", "opencode", "http://192.0.2.1:80"),
    ] {
        let info = request("GET", "/api/info", None);
        ask_opencode_server(&run, info).await.unwrap_err();
        ask_opencode_server(&run, NativeServerOperation::OpenEvents)
            .await
            .unwrap_err();
    }
    assert!(server.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn events_arrive_in_order_once_and_a_repeated_read_gets_the_same() {
    let server = WindowServer::start();
    let run = run_at("run-events", "room", "agent", "opencode", &server.address);
    let stream = open(&run).await;
    server.send(b"data: {\"a\":1}\n\n: heartbeat\n\ndata: {\"b\":\"\xc3");
    let (first, next, ended) = read(&run, &stream, 0).await;
    assert!(!ended && next >= 1);
    assert_eq!(first[0], "data: {\"a\":1}");
    // An event that arrives in pieces, with a pause longer than one wait for the server between
    // them, and with a letter cut in two.
    std::thread::sleep(Duration::from_millis(700));
    let mut seen = first;
    let mut next = next;
    server.send(b"\xa4\"}\r\n\r\ndata: one\ndata: two\n\n");
    while seen.len() < 4 {
        let (events, after, ended) = read(&run, &stream, next).await;
        let again = read(&run, &stream, next).await;
        assert!(!ended && again.0.starts_with(&events), "{again:?}");
        seen.extend(events);
        next = after;
    }
    assert_eq!(
        seen,
        [
            "data: {\"a\":1}",
            ": heartbeat",
            "data: {\"b\":\"ä\"}",
            "data: one\ndata: two"
        ]
    );
    // Events that are gone are not passed over in silence.
    assert_eq!(read(&run, &stream, 0).await, (Vec::new(), 0, true));

    server.send("data: last\n\n");
    server.end_events();
    let mut last = Vec::new();
    loop {
        let (events, after, ended) = read(&run, &stream, next).await;
        last.extend(events);
        next = after;
        if ended {
            break;
        }
    }
    assert_eq!(last, ["data: last"]);
}

#[tokio::test]
async fn a_quiet_read_waits_and_a_new_event_ends_the_wait() {
    let server = WindowServer::start();
    let run = run_at("run-quiet", "room", "agent", "opencode", &server.address);
    let stream = open(&run).await;
    let quiet = NativeServerOperation::ReadEvents {
        stream_id: stream.clone(),
        after: 0,
        wait_ms: 50,
    };
    assert_eq!(
        ask_opencode_server(&run, quiet).await.unwrap(),
        NativeServerResult::Events {
            events: Vec::new(),
            next: 0,
            ended: false
        }
    );
    let (answer, ()) = tokio::join!(read(&run, &stream, 0), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        server.send("data: now\n\n");
    });
    assert_eq!(answer, (vec!["data: now".to_string()], 1, false));
}

/// A restarted kernel knows no stream from before. That one, a closed one and one of another run
/// read as ended, which makes the window open a new one.
#[tokio::test]
async fn a_stream_that_is_not_there_reads_as_ended() {
    let server = WindowServer::start();
    let run = run_at("run-mine", "room", "agent", "opencode", &server.address);
    let other = run_at("run-other", "room", "agent-2", "opencode", &server.address);
    let stream = open(&run).await;
    server.send("data: mine\n\n");
    assert_eq!(read(&other, &stream, 0).await, (Vec::new(), 0, true));
    let close = |stream_id: &str| NativeServerOperation::CloseEvents {
        stream_id: stream_id.into(),
    };
    // Another run cannot close it either.
    ask_opencode_server(&other, close(&stream)).await.unwrap();
    assert_eq!(read(&run, &stream, 0).await.0, ["data: mine"]);
    ask_opencode_server(&run, close(&stream)).await.unwrap();
    assert!(read(&run, &stream, 1).await.2);
    assert_eq!(read(&run, "never", 7).await, (Vec::new(), 7, true));
}

#[tokio::test]
async fn a_flood_nobody_reads_ends_the_stream() {
    let event = format!("data: {}\n\n", "x".repeat(1024 * 1024));
    let stream = EventStream::start(
        "run-flood".into(),
        std::io::Cursor::new(event.repeat(10).into_bytes()),
    );
    let run = run_at(
        "run-flood",
        "room",
        "agent",
        "opencode",
        "http://127.0.0.1:1",
    );
    while !find_stream(&stream, "run-flood").unwrap().kept().ended {
        std::thread::sleep(Duration::from_millis(10));
    }
    let (mut next, mut count) = (0, 0);
    loop {
        let (events, after, ended) = read(&run, &stream, next).await;
        assert!(events.len() <= 1, "one answer stays small");
        count += events.len();
        next = after;
        if ended {
            break;
        }
    }
    assert!((1..10).contains(&count), "{count}");
}
