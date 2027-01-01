use std::time::Duration;

use crate::support::kernel_websocket::*;
use chariox_kernel::attachment::ClientCapabilityLevel;
use chariox_kernel::local::{
    AttachToSessionRequest, CommandTarget, GetProviderCatalogRequest,
    GetSessionHistoryOutlineRequest, GetSessionStateRequest, LaunchProviderRunRequest,
    ListProviderProcessesRequest, LocalDaemonRequest, RunCommandOperation as Op, RunCommandRequest,
    SubmitPromptRequest,
};
use chariox_kernel::runtime_transport::run_kernel_websocket_server_on_listener;
use chariox_kernel::{DaemonApp, DaemonConfig};
use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::sleep;

#[test]
fn kernel_websocket_prompt_submit_acks_while_history_read_is_slow() {
    chariox_kernel::register_upper_app_bootstrap();
    crate::run_kernel_websocket_runtime_test(async {
        let workspace = ExecutionWorkspace::new();
        let mut config = DaemonConfig::for_tests();
        let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
        config.kernel_websocket_port = kernel_websocket_port;
        config.runtime_mcp_port = unused_tcp_port();
        config.operational_history_read_delay_ms = 2_000;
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
        let session = &response_variant(&create_response, "SessionCreated")["session"];
        let session_id = session["id"]
            .as_str()
            .expect("session id should be present")
            .to_string();
        let agent_id = session["agents"][0]["id"]
            .as_str()
            .expect("agent id should be present")
            .to_string();

        let attach_response = send_request(
            &mut socket,
            "attach-session",
            LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "ws-history-responsive-client".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            }),
        )
        .await;
        let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]
            ["id"]
            .as_str()
            .expect("attachment id should be present")
            .to_string();

        let provider_response = send_request(
            &mut socket,
            "launch-provider",
            LocalDaemonRequest::LaunchProviderRun(LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(agent_id.clone()),
                adapter_key: "dev-stub".to_string(),
                provider: "claude-code".to_string(),
                account_profile: "default".to_string(),
                model: "sonnet".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_checkpoint_binding: None,
                native_tui: false,
            }),
        )
        .await;
        let provider_run_id = provider_run_id_from_launch_response(&provider_response);
        wait_for_provider_run_state(&mut socket, &provider_run_id, "Running").await;

        send_frame(
        &mut socket,
        json!({
            "type": "request",
            "request_id": "slow-history",
            "request": LocalDaemonRequest::GetSessionHistoryOutline(GetSessionHistoryOutlineRequest {
                include_prefetched_content: false,
                session_id: session_id.clone(),
                agent_ids: Some(vec![agent_id.clone()]),
                latest_prompt_count: Some(1),
                after_sequence: None,
                cursor: None,
            }),
        }),
    )
    .await;

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "submit-prompt",
                "request": LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    notify: None,
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    prompt: "prompt should ack while history is still loading".to_string(),
                    attachments: Vec::new(),
                }),
            }),
        )
        .await;
        let submit_response = wait_for_first_response(
            &mut socket,
            &["submit-prompt", "slow-history"],
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(
            submit_response["request_id"].as_str(),
            Some("submit-prompt"),
            "prompt should respond before the delayed history read completes: {submit_response}"
        );
        assert!(
            response_variant(&submit_response, "PromptSubmitted")["outcome"]["Started"].is_object(),
            "prompt should start before the delayed history read completes: {submit_response}"
        );

        let history_response =
            wait_for_response_with_timeout(&mut socket, "slow-history", Duration::from_secs(10))
                .await;
        assert!(
            response_variant(&history_response, "SessionHistoryOutline")["agents"].is_array(),
            "history response should still complete: {history_response}"
        );

        let _ = shutdown_tx.send(());
        server
            .await
            .expect("kernel websocket task should join")
            .expect("kernel websocket server should shut down cleanly");
    });
}

/// Cleans the `opencode` directory that `GetProviderCatalog` causes the host
/// OpenCode helper to create under `TMPDIR`, once this test's server has shut
/// down its OpenCode account endpoints.
struct OpenCodeCatalogTempCleanup {
    path: std::path::PathBuf,
    existed_before: bool,
}

impl OpenCodeCatalogTempCleanup {
    fn for_root(root: &std::path::Path) -> Self {
        let path = root.join("opencode");
        let existed_before = std::fs::symlink_metadata(&path).is_ok();
        Self {
            path,
            existed_before,
        }
    }
}

impl Drop for OpenCodeCatalogTempCleanup {
    fn drop(&mut self) {
        if self.existed_before || std::env::var_os("CHARIOX_KEEP_TEST_TEMP").is_some() {
            return;
        }
        if std::fs::symlink_metadata(&self.path).is_ok_and(|metadata| metadata.file_type().is_dir())
        {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[test]
fn opencode_catalog_temp_cleanup_removes_only_fixture_created_directory() {
    let created_root = ExecutionWorkspace::directory("opencode-temp-created");
    let created_dir = std::path::Path::new(created_root.path()).join("opencode");
    {
        let _cleanup =
            OpenCodeCatalogTempCleanup::for_root(std::path::Path::new(created_root.path()));
        std::fs::create_dir(&created_dir).expect("fixture should create opencode temp dir");
        std::fs::write(created_dir.join("marker"), b"temp").expect("fixture should write marker");
    }
    assert!(
        !created_dir.exists(),
        "fixture-owned opencode temp directory should be removed on drop"
    );

    let existing_root = ExecutionWorkspace::directory("opencode-temp-existing");
    let existing_dir = std::path::Path::new(existing_root.path()).join("opencode");
    std::fs::create_dir(&existing_dir).expect("pre-existing opencode temp dir should create");
    {
        let _cleanup =
            OpenCodeCatalogTempCleanup::for_root(std::path::Path::new(existing_root.path()));
    }
    assert!(
        existing_dir.is_dir(),
        "pre-existing opencode directory must not be removed"
    );
}

#[test]
fn kernel_websocket_prompt_submit_acks_while_provider_catalog_is_slow() {
    chariox_kernel::register_upper_app_bootstrap();
    crate::run_kernel_websocket_runtime_test(async {
        let _opencode_temp_cleanup = OpenCodeCatalogTempCleanup::for_root(&std::env::temp_dir());
        let workspace = ExecutionWorkspace::new();
        let mut config = DaemonConfig::for_tests();
        let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
        config.kernel_websocket_port = kernel_websocket_port;
        config.runtime_mcp_port = unused_tcp_port();
        config.provider_catalog_read_delay_ms = 2_000;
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
        let session = &response_variant(&create_response, "SessionCreated")["session"];
        let session_id = session["id"]
            .as_str()
            .expect("session id should be present")
            .to_string();
        let agent_id = session["agents"][0]["id"]
            .as_str()
            .expect("agent id should be present")
            .to_string();

        let attach_response = send_request(
            &mut socket,
            "attach-session",
            LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "ws-catalog-responsive-client".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            }),
        )
        .await;
        let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]
            ["id"]
            .as_str()
            .expect("attachment id should be present")
            .to_string();

        let provider_response = send_request(
            &mut socket,
            "launch-provider",
            LocalDaemonRequest::LaunchProviderRun(LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(agent_id.clone()),
                adapter_key: "dev-stub".to_string(),
                provider: "claude-code".to_string(),
                account_profile: "default".to_string(),
                model: "sonnet".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_checkpoint_binding: None,
                native_tui: false,
            }),
        )
        .await;
        let provider_run_id = provider_run_id_from_launch_response(&provider_response);
        wait_for_provider_run_state(&mut socket, &provider_run_id, "Running").await;

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "slow-provider-catalog",
                "request": LocalDaemonRequest::GetProviderCatalog(GetProviderCatalogRequest::default()),
            }),
        )
        .await;

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "submit-prompt",
                "request": LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    notify: None,
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    prompt: "prompt should ack while provider catalog is still loading".to_string(),
                    attachments: Vec::new(),
                }),
            }),
        )
        .await;
        let submit_response = wait_for_first_response(
            &mut socket,
            &["submit-prompt", "slow-provider-catalog"],
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(
            submit_response["request_id"].as_str(),
            Some("submit-prompt"),
            "prompt should respond before the delayed provider catalog completes: {submit_response}"
        );
        assert!(
            response_variant(&submit_response, "PromptSubmitted")["outcome"]["Started"].is_object(),
            "prompt should start before the delayed provider catalog completes: {submit_response}"
        );

        let _catalog_response = wait_for_response_with_timeout(
            &mut socket,
            "slow-provider-catalog",
            Duration::from_secs(120),
        )
        .await;

        let _ = shutdown_tx.send(());
        server
            .await
            .expect("kernel websocket task should join")
            .expect("kernel websocket server should shut down cleanly");
    });
}

#[test]
fn kernel_websocket_prompt_submit_acks_while_provider_process_list_is_slow() {
    chariox_kernel::register_upper_app_bootstrap();
    crate::run_kernel_websocket_runtime_test(async {
        let workspace = ExecutionWorkspace::new();
        let mut config = DaemonConfig::for_tests();
        let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
        config.kernel_websocket_port = kernel_websocket_port;
        config.runtime_mcp_port = unused_tcp_port();
        config.provider_process_list_delay_ms = 2_000;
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
        let session = &response_variant(&create_response, "SessionCreated")["session"];
        let session_id = session["id"]
            .as_str()
            .expect("session id should be present")
            .to_string();
        let agent_id = session["agents"][0]["id"]
            .as_str()
            .expect("agent id should be present")
            .to_string();

        let attach_response = send_request(
            &mut socket,
            "attach-session",
            LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "ws-provider-process-responsive-client".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            }),
        )
        .await;
        let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]
            ["id"]
            .as_str()
            .expect("attachment id should be present")
            .to_string();

        let provider_response = send_request(
            &mut socket,
            "launch-provider",
            LocalDaemonRequest::LaunchProviderRun(LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(agent_id.clone()),
                adapter_key: "dev-stub".to_string(),
                provider: "claude-code".to_string(),
                account_profile: "default".to_string(),
                model: "sonnet".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_checkpoint_binding: None,
                native_tui: false,
            }),
        )
        .await;
        let provider_run_id = provider_run_id_from_launch_response(&provider_response);
        wait_for_provider_run_state(&mut socket, &provider_run_id, "Running").await;

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "slow-provider-process-list",
                "request": LocalDaemonRequest::ListProviderProcesses(ListProviderProcessesRequest {
                    provider: None,
                }),
            }),
        )
        .await;

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "submit-prompt",
                "request": LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    notify: None,
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    prompt: "prompt should ack while provider process list is delayed".to_string(),
                    attachments: Vec::new(),
                }),
            }),
        )
        .await;
        let submit_response = wait_for_first_response(
            &mut socket,
            &["submit-prompt", "slow-provider-process-list"],
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(
            submit_response["request_id"].as_str(),
            Some("submit-prompt"),
            "prompt should respond before the delayed provider process list completes: {submit_response}"
        );
        assert!(
            response_variant(&submit_response, "PromptSubmitted")["outcome"]["Started"].is_object(),
            "prompt should start before the delayed provider process list completes: {submit_response}"
        );

        let _process_response = wait_for_response_with_timeout(
            &mut socket,
            "slow-provider-process-list",
            Duration::from_secs(10),
        )
        .await;

        let _ = shutdown_tx.send(());
        server
            .await
            .expect("kernel websocket task should join")
            .expect("kernel websocket server should shut down cleanly");
    });
}

#[test]
fn kernel_websocket_prompt_submit_acks_while_provider_launch_is_initializing() {
    chariox_kernel::register_upper_app_bootstrap();
    crate::run_kernel_websocket_runtime_test_with_paused_clock(async {
        let paused_at = tokio::time::Instant::now();
        let workspace = ExecutionWorkspace::new();
        let mut config = DaemonConfig::for_tests();
        let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
        config.kernel_websocket_port = kernel_websocket_port;
        config.runtime_mcp_port = unused_tcp_port();
        config.provider_runtime_init_delay_ms = 500;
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
        let session = &response_variant(&create_response, "SessionCreated")["session"];
        let session_id = session["id"]
            .as_str()
            .expect("session id should be present")
            .to_string();
        let agent_id = session["agents"][0]["id"]
            .as_str()
            .expect("agent id should be present")
            .to_string();

        let attach_response = send_request(
            &mut socket,
            "attach-session",
            LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "ws-provider-launch-responsive-client".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            }),
        )
        .await;
        let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]
            ["id"]
            .as_str()
            .expect("attachment id should be present")
            .to_string();

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "slow-provider-launch",
                "request": LocalDaemonRequest::LaunchProviderRun(LaunchProviderRunRequest {
                    session_id: session_id.clone(),
                    agent_id: Some(agent_id.clone()),
                    adapter_key: "dev-stub".to_string(),
                    provider: "slow-structured".to_string(),
                    account_profile: "default".to_string(),
                    model: "sonnet".to_string(),
                    variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_checkpoint_binding: None,
                native_tui: false,
                }),
            }),
        )
        .await;
        let launch_response = wait_for_response_with_timeout(
            &mut socket,
            "slow-provider-launch",
            Duration::from_millis(250),
        )
        .await;
        let accepted_run =
            &response_variant(&launch_response, "ProviderRunLaunchAccepted")["provider_run"];
        assert_eq!(
            accepted_run["state"], "Starting",
            "launch should ack with a starting provider run before runtime initialization completes: {launch_response}"
        );

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "submit-prompt",
                "request": LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    notify: None,
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    prompt: "prompt should ack while provider launch is initializing".to_string(),
                    attachments: Vec::new(),
                }),
            }),
        )
        .await;
        let submit_response = wait_for_response_with_timeout(
            &mut socket,
            "submit-prompt",
            Duration::from_millis(250),
        )
        .await;
        assert!(
            response_variant(&submit_response, "PromptSubmitted")["outcome"]["Queued"].is_object(),
            "prompt should queue while the accepted provider launch is still starting: {submit_response}"
        );

        assert_eq!(tokio::time::Instant::now(), paused_at);
        send_frame(
            &mut socket,
            json!({
                "type": "subscribe",
                "request_id": "observe-provider-initialization",
                "session_id": session_id,
                "attachment_id": attachment_id,
            }),
        )
        .await;
        let (_, initial_snapshot) = wait_for_response_and_event(
            &mut socket,
            "observe-provider-initialization",
            "session_snapshot",
        )
        .await;
        assert_eq!(
            initial_snapshot["event"]["provider_run"]["state"],
            "Starting"
        );
        assert_eq!(
            initial_snapshot["event"]["agent_activity"][&agent_id]["queued_prompt_count"],
            1
        );

        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let frame = next_json_frame(&mut socket).await;
                if matches!(
                    frame["event"]["event"].as_str(),
                    Some("session_snapshot" | "agent_activity_changed")
                ) && frame["event"]["agent_activity"][&agent_id]["active_prompt_count"] == 1
                {
                    break;
                }
            }
        })
        .await
        .expect("the queued prompt should become active after initialization resumes");
        let state_response = send_request(
            &mut socket,
            "session-state-after-launch",
            LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
                session_id: session_id.clone(),
            }),
        )
        .await;
        assert!(
            response_variant(&state_response, "SessionState")["session"]["prompt_states"]
                [&agent_id]["active_prompt"]
                .is_object(),
            "queued prompt should start after provider launch finishes: {state_response}"
        );

        let _ = shutdown_tx.send(());
        server
            .await
            .expect("kernel websocket task should join")
            .expect("kernel websocket server should shut down cleanly");
    });
}

#[test]
fn kernel_websocket_prompt_submit_acks_while_shell_capability_is_slow() {
    chariox_kernel::register_upper_app_bootstrap();
    crate::run_kernel_websocket_runtime_test(async {
        let workspace = ExecutionWorkspace::new();
        let mut config = DaemonConfig::for_tests();
        let (kernel_websocket_port, kernel_websocket_listener) = reserved_kernel_listener();
        config.kernel_websocket_port = kernel_websocket_port;
        config.runtime_mcp_port = unused_tcp_port();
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

        let create_response = send_request(
            &mut socket,
            "create-session",
            LocalDaemonRequest::CreateSession(workspace.session_request()),
        )
        .await;
        let session = &response_variant(&create_response, "SessionCreated")["session"];
        let session_id = session["id"]
            .as_str()
            .expect("session id should be present")
            .to_string();
        let agent_id = session["agents"][0]["id"]
            .as_str()
            .expect("agent id should be present")
            .to_string();

        let attach_response = send_request(
            &mut socket,
            "attach-session",
            LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "ws-shell-responsive-client".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            }),
        )
        .await;
        let attachment_id = response_variant(&attach_response, "SessionAttached")["attachment"]
            ["id"]
            .as_str()
            .expect("attachment id should be present")
            .to_string();

        let provider_response = send_request(
            &mut socket,
            "launch-provider",
            LocalDaemonRequest::LaunchProviderRun(LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(agent_id.clone()),
                adapter_key: "dev-stub".to_string(),
                provider: "claude-code".to_string(),
                account_profile: "default".to_string(),
                model: "sonnet".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_checkpoint_binding: None,
                native_tui: false,
            }),
        )
        .await;
        let provider_run_id = provider_run_id_from_launch_response(&provider_response);
        wait_for_provider_run_state(&mut socket, &provider_run_id, "Running").await;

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
                command: vec!["sh".into(), "-c".into(), "sleep 2".into()],
                directory: None,
                timeout_ms: Some(3_000),
                deadline_unix_ms: None,
                stdin_file: None,
            }),
        )
        .await;
        let exec_id = response_variant(&opened, "RunCommand")["result"]["exec_id"]
            .as_str()
            .expect("expected a command ID")
            .to_string();
        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "slow-shell",
                "request": command(Op::ExecRead {
                    exec_id: exec_id.clone(), after_cursor: 0, wait_ms: 1_000,
                }),
            }),
        )
        .await;
        sleep(Duration::from_millis(50)).await;

        send_frame(
            &mut socket,
            json!({
                "type": "request",
                "request_id": "submit-prompt",
                "request": LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    notify: None,
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    prompt: "prompt should ack while shell command is still running".to_string(),
                    attachments: Vec::new(),
                }),
            }),
        )
        .await;
        let submit_response = wait_for_first_response(
            &mut socket,
            &["submit-prompt", "slow-shell"],
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(
            submit_response["request_id"].as_str(),
            Some("submit-prompt"),
            "prompt should respond before the shell capability completes: {submit_response}"
        );
        assert!(
            response_variant(&submit_response, "PromptSubmitted")["outcome"]["Started"].is_object(),
            "prompt should start before the shell capability completes: {submit_response}"
        );

        let shell_response =
            wait_for_response_with_timeout(&mut socket, "slow-shell", Duration::from_secs(10))
                .await;
        assert!(
            response_variant(&shell_response, "RunCommand")["result"]["result"] == "exec_output",
            "command read should still complete: {shell_response}"
        );
        send_request(
            &mut socket,
            "close-command",
            command(Op::ExecClose { exec_id }),
        )
        .await;

        let _ = shutdown_tx.send(());
        server
            .await
            .expect("kernel websocket task should join")
            .expect("kernel websocket server should shut down cleanly");
    });
}
