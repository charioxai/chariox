// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2397: `ListSessions`, `ListArchivedSessions`, and `ListRoomListSessions` through
//! `chariox_kernel_request` stay under the 64 KiB MCP text limit and page cleanly across every
//! Room with no duplicates or omissions.
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::Mutex;

use serde_json::{json, Value};

use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::local::{EndSessionRequest, LocalDaemonRequest, LocalDaemonResponse, SpawnAgentRequest};
use crate::provider::{
    AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
    ProviderClientInterface, ProviderLaunchResult, RuntimeMcpBinding, RuntimeProviderRun,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::session::CreateSessionRequest;
use crate::test_support::TestTempDir;
use crate::transport::runtime_tools::RuntimeToolResult;

struct RoomsPagingFixture {
    _temp: TestTempDir,
    workspace: std::path::PathBuf,
    router: Arc<CommandRouter>,
    auth: String,
    initial_room_id: String,
}

fn fixture(label: &str) -> RoomsPagingFixture {
    let temp = TestTempDir::new(&format!("row2397-{label}"));
    let root = temp.path().to_path_buf();
    let workspace = root.join("work");
    std::fs::create_dir_all(&workspace).unwrap();

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                .with_alias("initial-room"),
        )
        .unwrap();
    let token = format!("row2397-token-{label}");
    let launch = LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "row2397-model",
    )
    .with_agent_id(agent.id())
    .with_client_interface(ProviderClientInterface::Chariox)
    .with_execution_mode(AgentExecutionMode::Build)
    .with_permission_level(AgentPermissionLevel::Required)
    .with_runtime_mcp_binding(RuntimeMcpBinding::new("http://127.0.0.1:1/mcp", &token));
    let launch_result = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::External,
        process_label: "dev-stub".into(),
        pty_target: None,
        pty_program: None,
        pty_args: Vec::new(),
        pty_env: std::collections::BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: Some("stdio://dev-stub".into()),
    };
    let mut run = RuntimeProviderRun::new("run-row2397-1", &launch, launch_result);
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());

    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    router.provider_run_projection.update(run);
    RoomsPagingFixture {
        _temp: temp,
        workspace,
        router,
        auth: token,
        initial_room_id: session.id().to_string(),
    }
}

impl RoomsPagingFixture {
    async fn person_request(&self, request: LocalDaemonRequest) -> LocalDaemonResponse {
        let mut command = KernelCommand::from_local_request("person-row2397", None, None, &request);
        command.caller = KernelCaller::for_source(&KernelCommandSource::LocalIpc);
        self.router
            .dispatch(command, request)
            .await
            .expect("person request succeeds")
    }

    async fn kernel_request(&self, arguments: Value) -> Result<RuntimeToolResult, String> {
        self.router
            .dispatch_authenticated_runtime_tool_call(
                &self.auth,
                "chariox_kernel_request",
                arguments,
            )
            .await
            .map_err(|error| error.to_string())
    }
}

fn mcp_json(result: RuntimeToolResult) -> (Value, usize) {
    assert!(result.ok, "{}", result.payload);
    let (content, _) = crate::transport::mcp_server::runtime_tool_content_for_test(result.payload);
    let text = content[0]["text"].as_str().unwrap();
    assert!(
        text.len() < 64 * 1024 && !text.contains("Result exceeded the 64 KiB MCP text limit"),
        "MCP tool output exceeded 64 KiB limit ({} bytes): {}",
        text.len(),
        &text[..text.len().min(300)]
    );
    (serde_json::from_str(text).unwrap(), text.len())
}

#[tokio::test]
async fn row2397_list_sessions_and_archived_sessions_via_kernel_request_page_within_mcp_limit() {
    let f = fixture("paging");

    // Create 90 active Rooms (each with 2 agents -> ~180+ agents, exceeding 64 KiB raw).
    let mut expected_active = BTreeSet::from([f.initial_room_id.clone()]);
    for i in 0..90 {
        let room_id = match f
            .person_request(LocalDaemonRequest::CreateSession(
                CreateSessionRequest::new(
                    f.workspace.to_string_lossy(),
                    f.workspace.to_string_lossy(),
                )
                .with_alias(format!("active-room-{i:03}")),
            ))
            .await
        {
            LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
            other => panic!("unexpected CreateSession response: {other:?}"),
        };
        let spawn_req: SpawnAgentRequest = serde_json::from_value(json!({
            "session_id": &room_id,
            "alias": format!("helper-{i:03}"),
            "provider": "dev-stub",
        }))
        .unwrap();
        let _ = f
            .person_request(LocalDaemonRequest::SpawnAgent(spawn_req))
            .await;
        expected_active.insert(room_id);
    }

    // Create 450 archived Rooms (> 64 KiB raw ArchivedSessionsListed).
    let mut expected_archived = BTreeSet::new();
    for i in 0..450 {
        let room_id = match f
            .person_request(LocalDaemonRequest::CreateSession(
                CreateSessionRequest::new(
                    f.workspace.to_string_lossy(),
                    f.workspace.to_string_lossy(),
                )
                .with_alias(format!("archived-room-with-long-readable-name-{i:04}")),
            ))
            .await
        {
            LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
            other => panic!("unexpected CreateSession response: {other:?}"),
        };
        let _ = f
            .person_request(LocalDaemonRequest::EndSession(EndSessionRequest {
                session_id: room_id.clone(),
            }))
            .await;
        expected_archived.insert(room_id);
    }

    // 1. Walk ListSessions via chariox_kernel_request: every page < 64 KiB, all 91 Rooms recovered.
    let mut seen_active = BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut active_pages = 0usize;
    loop {
        active_pages += 1;
        assert!(active_pages <= 50, "ListSessions cursor failed to advance");
        let args = match &cursor {
            Some(c) => json!({ "request": { "ListSessions": null }, "cursor": c }),
            None => json!({ "request": { "ListSessions": null } }),
        };
        let (payload, _) = mcp_json(f.kernel_request(args).await.expect("ListSessions succeeds"));
        let listed = payload["SessionsListed"]
            .as_object()
            .expect("SessionsListed object");
        assert_eq!(listed["total"].as_u64(), Some(expected_active.len() as u64));
        let sessions = listed["sessions"].as_array().expect("sessions array");
        assert!(!sessions.is_empty());
        for s in sessions {
            let id = s["id"].as_str().expect("session id").to_string();
            assert!(seen_active.insert(id.clone()), "duplicate active room {id}");
            assert!(s["project_id"].is_string(), "missing project_id");
            assert!(s["status"].is_string(), "missing status");
            assert!(s["agents"].is_array(), "missing compact agents overview");
        }
        let next = listed["next_cursor"].as_str().map(str::to_string);
        if listed["has_more"].as_bool() == Some(true) {
            assert!(next.is_some(), "has_more true requires next_cursor");
            cursor = next;
        } else {
            assert!(next.is_none(), "has_more false must not return next_cursor");
            break;
        }
    }
    assert_eq!(seen_active, expected_active);

    // 2. Explicit limit on ListSessions works and stays bounded.
    let (limited, _) = mcp_json(
        f.kernel_request(json!({ "request": { "ListSessions": null }, "limit": 10 }))
            .await
            .expect("limited ListSessions succeeds"),
    );
    assert_eq!(
        limited["SessionsListed"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(limited["SessionsListed"]["has_more"], true);
    assert!(limited["SessionsListed"]["next_cursor"].is_string());

    // 3. Walk ListArchivedSessions via chariox_kernel_request: every page < 64 KiB, all 450 recovered.
    let mut seen_archived = BTreeSet::new();
    let mut archived_cursor: Option<String> = None;
    let mut archived_pages = 0usize;
    loop {
        archived_pages += 1;
        assert!(
            archived_pages <= 50,
            "ListArchivedSessions cursor failed to advance"
        );
        let args = match &archived_cursor {
            Some(c) => json!({ "request": { "ListArchivedSessions": null }, "cursor": c }),
            None => json!({ "request": { "ListArchivedSessions": null } }),
        };
        let (payload, _) = mcp_json(
            f.kernel_request(args)
                .await
                .expect("ListArchivedSessions succeeds"),
        );
        let listed = payload["ArchivedSessionsListed"]
            .as_object()
            .expect("ArchivedSessionsListed object");
        assert_eq!(
            listed["total"].as_u64(),
            Some(expected_archived.len() as u64)
        );
        let sessions = listed["sessions"].as_array().expect("sessions array");
        assert!(!sessions.is_empty());
        for s in sessions {
            let id = s["id"].as_str().expect("archived id").to_string();
            assert!(
                seen_archived.insert(id.clone()),
                "duplicate archived room {id}"
            );
        }
        let next = listed["next_cursor"].as_str().map(str::to_string);
        if listed["has_more"].as_bool() == Some(true) {
            assert!(next.is_some());
            archived_cursor = next;
        } else {
            assert!(next.is_none());
            break;
        }
    }
    assert_eq!(seen_archived, expected_archived);
    assert!(
        archived_pages >= 2,
        "450 archived rooms should span multiple MCP pages"
    );

    // 4. Walk ListRoomListSessions via chariox_kernel_request: default limit=null still stays < 64 KiB.
    let mut seen_room_list = BTreeSet::new();
    let mut rl_cursor: Option<String> = None;
    let mut rl_pages = 0usize;
    loop {
        rl_pages += 1;
        assert!(
            rl_pages <= 50,
            "ListRoomListSessions cursor failed to advance"
        );
        let (payload, _) = mcp_json(
            f.kernel_request(json!({
                "request": {
                    "ListRoomListSessions": { "cursor": rl_cursor, "limit": null }
                }
            }))
            .await
            .expect("ListRoomListSessions succeeds"),
        );
        let page = payload["RoomListSessionsListed"]["page"]
            .as_object()
            .expect("RoomListSessionsListed.page");
        assert_eq!(page["total"].as_u64(), Some(expected_active.len() as u64));
        let sessions = page["sessions"].as_array().expect("page.sessions");
        assert!(!sessions.is_empty());
        for s in sessions {
            let id = s["id"].as_str().expect("room id").to_string();
            assert!(
                seen_room_list.insert(id.clone()),
                "duplicate room in ListRoomListSessions {id}"
            );
        }
        rl_cursor = page["next_cursor"].as_str().map(str::to_string);
        if rl_cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen_room_list, expected_active);

    // 5. Invalid paging inputs fail clearly.
    let zero_err = f
        .kernel_request(json!({ "request": { "ListSessions": null }, "limit": 0 }))
        .await
        .expect_err("limit 0 must be refused");
    assert!(zero_err.contains("limit"), "{zero_err}");
    let bad_cursor_err = f
        .kernel_request(
            json!({ "request": { "ListSessions": null }, "cursor": "not-valid-base64!!!" }),
        )
        .await
        .expect_err("invalid cursor must be refused");
    assert!(bad_cursor_err.contains("cursor"), "{bad_cursor_err}");
}
