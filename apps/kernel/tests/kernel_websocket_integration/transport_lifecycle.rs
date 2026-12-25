use crate::support::kernel_websocket::*;
use chariox_kernel::attachment::ClientCapabilityLevel;
use chariox_kernel::local::{
    AttachToSessionRequest, CommandTarget, GetDaemonHealthRequest, GetSessionStateRequest,
    LocalDaemonRequest, RunCommandOperation as Op, RunCommandRequest,
};
use chariox_kernel::runtime_transport::{
    run_kernel_websocket_server_on_listener, CONNECTION_INBOUND_REQUEST_LIMIT,
    KERNEL_RUNTIME_THREAD_STACK_SIZE,
};
use chariox_kernel::session::CreateSessionRequest;
use chariox_kernel::{DaemonApp, DaemonConfig};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout, Duration};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kernel_websocket_replies_to_client_ping() {
    chariox_kernel::register_upper_app_bootstrap();
    let mut config = DaemonConfig::for_tests();
    let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
    config.kernel_websocket_port = kernel_websocket_port;
    config.runtime_mcp_port = unused_tcp_port();
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        run_kernel_websocket_server_on_listener(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            kernel_websocket_listener,
            async {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    let mut socket = connect_with_retry(&config.kernel_websocket_url()).await;
    socket
        .send(Message::Ping(Vec::new().into()))
        .await
        .expect("kernel websocket ping should send");

    let pong = timeout(Duration::from_millis(250), async {
        loop {
            let message = socket
                .next()
                .await
                .expect("kernel websocket should yield a frame")
                .expect("kernel websocket frame should decode");
            if matches!(message, Message::Pong(_)) {
                break;
            }
        }
    })
    .await;
    assert!(
        pong.is_ok(),
        "kernel websocket should reply to client pings"
    );

    let _ = shutdown_tx.send(());
    server
        .await
        .expect("kernel websocket task should join")
        .expect("kernel websocket server should shut down cleanly");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kernel_websocket_pongs_while_event_writer_is_delayed() {
    chariox_kernel::register_upper_app_bootstrap();
    let workspace = ExecutionWorkspace::directory("delayed-pong");
    let mut config = DaemonConfig::for_tests();
    let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
    config.kernel_websocket_port = kernel_websocket_port;
    config.runtime_mcp_port = unused_tcp_port();
    config.kernel_websocket_queue_capacity = 16;
    config.kernel_websocket_write_delay_ms = 800;
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        run_kernel_websocket_server_on_listener(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            kernel_websocket_listener,
            async {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    let mut socket = connect_with_retry(&config.kernel_websocket_url()).await;
    let create_response = send_request(
        &mut socket,
        "create-session-before-delayed-ping",
        LocalDaemonRequest::CreateSession(workspace.session_request()),
    )
    .await;
    let session_id = response_variant(&create_response, "SessionCreated")["session"]["id"]
        .as_str()
        .expect("session id should be present")
        .to_string();
    let attach_response = send_request(
        &mut socket,
        "attach-session-before-delayed-ping",
        LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: session_id.clone(),
            client_id: "ws-delayed-pong-client".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        }),
    )
    .await;
    let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]["id"]
        .as_str()
        .expect("attachment id should be present")
        .to_string();

    send_frame(
        &mut socket,
        json!({
            "type": "subscribe",
            "request_id": "subscribe-before-delayed-ping",
            "session_id": session_id,
            "attachment_id": attachment_id,
        }),
    )
    .await;
    let _subscribe_response = wait_for_response(&mut socket, "subscribe-before-delayed-ping").await;
    sleep(Duration::from_millis(100)).await;

    socket
        .send(Message::Ping(Vec::from("probe").into()))
        .await
        .expect("kernel websocket ping should send");
    let pong = timeout(Duration::from_millis(250), async {
        loop {
            let message = socket
                .next()
                .await
                .expect("kernel websocket should yield a frame")
                .expect("kernel websocket frame should decode");
            if matches!(message, Message::Pong(_)) {
                break;
            }
        }
    })
    .await;
    assert!(
        pong.is_ok(),
        "kernel websocket should answer pings while event output is delayed"
    );

    let _ = shutdown_tx.send(());
    server
        .await
        .expect("kernel websocket task should join")
        .expect("kernel websocket server should shut down cleanly");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kernel_websocket_detaches_terminal_attachment_on_connection_close() {
    chariox_kernel::register_upper_app_bootstrap();
    let workspace = ExecutionWorkspace::directory("close-detach");
    let mut config = DaemonConfig::for_tests();
    let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
    config.kernel_websocket_port = kernel_websocket_port;
    config.runtime_mcp_port = unused_tcp_port();
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        run_kernel_websocket_server_on_listener(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            kernel_websocket_listener,
            async {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    let mut socket = connect_with_retry(&config.kernel_websocket_url()).await;
    let create_response = send_request(
        &mut socket,
        "create-session",
        LocalDaemonRequest::CreateSession(workspace.session_request()),
    )
    .await;
    let session_id = response_variant(&create_response, "SessionCreated")["session"]["id"]
        .as_str()
        .expect("session id should be present")
        .to_string();
    let attach_response = send_request(
        &mut socket,
        "attach-session",
        LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: session_id.clone(),
            client_id: "ws-close-detach-client".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        }),
    )
    .await;
    let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]["id"]
        .as_str()
        .expect("attachment id should be present")
        .to_string();

    send_frame(
        &mut socket,
        json!({
            "type": "subscribe",
            "request_id": "subscribe-session",
            "session_id": session_id.clone(),
            "attachment_id": attachment_id.clone(),
        }),
    )
    .await;
    let subscribe_response = wait_for_response(&mut socket, "subscribe-session").await;
    assert_eq!(subscribe_response["response"]["ok"].as_bool(), Some(true));

    let state_before_close = send_request(
        &mut socket,
        "session-state-before-close",
        LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        }),
    )
    .await;
    assert_eq!(
        response_variant(&state_before_close, "SessionState")["session"]["connected_cli_count"]
            .as_u64(),
        Some(1),
    );

    socket
        .close(None)
        .await
        .expect("kernel websocket should close");
    sleep(Duration::from_millis(100)).await;

    let mut probe = connect_with_retry(&config.kernel_websocket_url()).await;
    let state_response = send_request(
        &mut probe,
        "session-state-after-close",
        LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        }),
    )
    .await;
    let session = &response_variant(&state_response, "SessionState")["session"];
    assert!(session.get("attachment_ids").is_none());
    assert_eq!(
        session["connected_cli_count"].as_u64(),
        Some(0),
        "the closed WebSocket should no longer count as a connected CLI: {state_response}"
    );

    let _ = shutdown_tx.send(());
    server
        .await
        .expect("kernel websocket task should join")
        .expect("kernel websocket server should shut down cleanly");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kernel_websocket_closes_slow_consumers_when_the_outgoing_queue_overflows() {
    chariox_kernel::register_upper_app_bootstrap();
    let workspace = ExecutionWorkspace::directory("kernel-overflow");
    let mut config = DaemonConfig::for_tests();
    let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
    config.kernel_websocket_port = kernel_websocket_port;
    config.runtime_mcp_port = unused_tcp_port();
    config.kernel_websocket_queue_capacity = 2;
    config.kernel_websocket_write_delay_ms = 400;
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        run_kernel_websocket_server_on_listener(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            kernel_websocket_listener,
            async {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    let mut socket = connect_with_retry(&config.kernel_websocket_url()).await;

    let create_response = send_request(
        &mut socket,
        "create-session",
        LocalDaemonRequest::CreateSession(workspace.session_request()),
    )
    .await;
    let session_id = response_variant(&create_response, "SessionCreated")["session"]["id"]
        .as_str()
        .expect("session id should be present")
        .to_string();

    let attach_response = send_request(
        &mut socket,
        "attach-session",
        LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: session_id.clone(),
            client_id: "ws-overflow-client".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        }),
    )
    .await;
    let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]["id"]
        .as_str()
        .expect("attachment id should be present")
        .to_string();

    send_frame(
        &mut socket,
        json!({
            "type": "subscribe",
            "request_id": "subscribe-session",
            "session_id": session_id,
            "attachment_id": attachment_id,
        }),
    )
    .await;
    let _subscribe_response = wait_for_response(&mut socket, "subscribe-session").await;

    for index in 0..64 {
        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": format!("state-{index}"),
                "request": LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
                    session_id: session_id.clone(),
                }),
            }),
        )
        .await;
    }

    let close_frame = wait_for_close(&mut socket).await;
    assert_eq!(close_frame.0, Some(1008));
    assert_eq!(
        close_frame.1.as_deref(),
        Some("kernel transport overloaded; reconnecting")
    );

    let mut health_socket = connect_with_retry(&config.kernel_websocket_url()).await;
    let health = send_request(
        &mut health_socket,
        "daemon-health-after-slow-consumer",
        LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest),
    )
    .await;
    let transport = &response_variant(&health, "DaemonHealth")["projection"]["transport"];
    assert!(
        transport["outgoing_queue_overflows"]
            .as_u64()
            .unwrap_or_default()
            >= 1,
        "transport health should report outgoing queue pressure: {health}"
    );
    assert!(
        transport["slow_consumer_closes"]
            .as_u64()
            .unwrap_or_default()
            >= 1,
        "transport health should report slow-consumer closes: {health}"
    );

    let _ = shutdown_tx.send(());
    server
        .await
        .expect("kernel websocket task should join")
        .expect("kernel websocket server should shut down cleanly");
}

#[test]
fn kernel_websocket_rejects_requests_when_inbound_admission_is_full() {
    chariox_kernel::register_upper_app_bootstrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_stack_size(KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .enable_all()
        .build()
        .expect("production-equivalent kernel runtime should build");
    runtime.block_on(async {
        let mut config = DaemonConfig::for_tests();
        let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
        config.kernel_websocket_port = kernel_websocket_port;
        config.runtime_mcp_port = unused_tcp_port();
        config.kernel_websocket_queue_capacity = 64;
        let app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
        // MP-11: production startup materializes the terminal credential.
        drop(kernel_websocket_listener);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            chariox_kernel::runtime_transport::run_kernel_websocket_server(
                std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                async {
                    let _ = shutdown_rx.await;
                },
            )
            .await
        });

        let mut socket = connect_terminal_with_retry(&config.kernel_websocket_url()).await;
        let cwd = std::env::current_dir()
            .expect("current directory should be available")
            .to_string_lossy()
            .to_string();

        let create_response = send_request(
            &mut socket,
            "create-session",
            LocalDaemonRequest::CreateSession(CreateSessionRequest::new(
                cwd.as_str(),
                cwd.as_str(),
            )),
        )
        .await;
        let session_id = response_variant(&create_response, "SessionCreated")["session"]["id"]
            .as_str()
            .expect("session id should be present")
            .to_string();

        let command = |operation| {
            LocalDaemonRequest::RunCommand(RunCommandRequest {
                target: CommandTarget::RoomWorkspace {
                    session_id: session_id.clone(),
                },
                acting_agent: None,
                operation,
            })
        };
        let opened = send_request(
            &mut socket,
            "open-command",
            command(Op::ExecOpen {
                command: vec!["sh".into(), "-c".into(), "sleep 4".into()],
                directory: None,
                timeout_ms: Some(5_000),
                deadline_unix_ms: None,
                stdin_file: None,
            }),
        )
        .await;
        let exec_id = response_variant(&opened, "RunCommand")["result"]["exec_id"]
            .as_str()
            .expect("expected a command ID")
            .to_string();
        for index in 0..=CONNECTION_INBOUND_REQUEST_LIMIT {
            send_frame(
                &mut socket,
                json!({
                    "type": "request",
                    "request_id": format!("slow-shell-{index}"),
                    "request": command(Op::ExecRead {
                        exec_id: exec_id.clone(), after_cursor: 0, wait_ms: 1_000,
                    }),
                }),
            )
            .await;
        }

        let overload_response = wait_for_error_code(&mut socket, "kernel_request_overloaded").await;
        assert_eq!(
            overload_response["error"]["retryable"].as_bool(),
            Some(true)
        );

        let mut health_socket = connect_terminal_with_retry(&config.kernel_websocket_url()).await;
        // The saturated connection's shell commands are still running; its
        // load must not refuse another connection's health request.
        let health = send_request(
            &mut health_socket,
            "daemon-health-during-inbound-overload",
            LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest),
        )
        .await;
        let transport = &response_variant(&health, "DaemonHealth")["projection"]["transport"];
        assert!(
            transport["inbound_overload_rejections"]
                .as_u64()
                .unwrap_or_default()
                >= 1,
            "transport health should report inbound overload rejections: {health}"
        );

        let _ = shutdown_tx.send(());
        server
            .await
            .expect("kernel websocket task should join")
            .expect("kernel websocket server should shut down cleanly");
    });
}
