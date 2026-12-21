//! Row 1144: Headless Archived Rooms (`ListArchivedSessions`, `RestoreSession`, and the
//! `archived-rooms` room command, found through chariox.commands.docs/search rather than listed).
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{
    ArchiveProjectRequest, CreateProjectRequest, EndSessionRequest, ListArchivedSessionsRequest,
    ListSessionsRequest, LocalDaemonRequest, LocalDaemonResponse, RestoreSessionRequest,
};
use crate::provider::{
    AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
    ProviderClientInterface, ProviderLaunchResult, RuntimeMcpBinding, RuntimeProviderRun,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::session::{CreateSessionRequest, SessionProjectSelection, SessionStatus};
use crate::test_support::TestTempDir;
use crate::transport::runtime_tools::RuntimeToolResult;

struct ArchivedRoomsFixture {
    _temp: TestTempDir,
    workspace: std::path::PathBuf,
    router: Arc<CommandRouter>,
    auth: String,
    session_id: String,
    agent_id: String,
}

fn fixture(label: &str) -> ArchivedRoomsFixture {
    let temp = TestTempDir::new(&format!("archived-rooms-{label}"));
    let root = temp.path().to_path_buf();
    let home = root.join("home");
    let chariox_home = root.join("chariox-home");
    let workspace = home.join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&chariox_home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", &chariox_home);
    std::env::remove_var("XDG_DATA_HOME");

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let token = format!("archived-rooms-token-{label}");
    let launch = LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "archived-rooms-model",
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
    let mut run = RuntimeProviderRun::new("run-archived-rooms-1", &launch, launch_result);
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());

    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    router.provider_run_projection.update(run);
    ArchivedRoomsFixture {
        _temp: temp,
        workspace,
        router,
        auth: token,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
    }
}

impl ArchivedRoomsFixture {
    async fn call_tool(
        &self,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        self.router
            .dispatch_authenticated_runtime_tool_call(&self.auth, tool, arguments)
            .await
    }

    /// Runs `archived-rooms <action> '<json>'` through chariox.room.run_command; a refusal is its
    /// error text.
    async fn run(&self, arguments: serde_json::Value) -> Result<RuntimeToolResult, String> {
        let mut arguments = arguments.as_object().cloned().unwrap_or_default();
        let action = arguments
            .remove("action")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap();
        let command = format!(
            "archived-rooms {action} '{}'",
            serde_json::Value::Object(arguments)
        );
        let result = self
            .call_tool(
                "chariox.room.run_command",
                serde_json::json!({ "command": command }),
            )
            .await
            .map_err(|error| error.to_string())?;
        if result.ok {
            Ok(result)
        } else {
            Err(result.payload["error"]
                .as_str()
                .unwrap_or_default()
                .to_owned())
        }
    }

    async fn person_request(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let command = KernelCommand::from_local_request("person-ar", None, None, &request);
        self.router.dispatch(command, request).await
    }

    async fn request_as_user(
        &self,
        user_id: &str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli);
        caller.user_id = Some(user_id.to_string());
        let command = KernelCommand::from_local_request_with_caller(
            format!("user-{user_id}"),
            KernelCommandSource::LocalCli,
            caller,
            None,
            None,
            &request,
        );
        self.router.dispatch(command, request).await
    }
}

#[tokio::test]
async fn row_1144_archived_rooms_headless_list_and_restore_match_person_state() {
    crate::test_support::isolated_env_test!();
    let f = fixture("headless");

    // Create a second Room headlessly (no UI attached) with its own agent and alias.
    let create_req = LocalDaemonRequest::CreateSession(
        CreateSessionRequest::new(f.workspace.to_string_lossy(), f.workspace.to_string_lossy())
            .with_alias("archived-target"),
    );
    let (room_b_id, room_b_agent_id) = match f.person_request(create_req).await.unwrap() {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session.id().to_string(), agent.id().to_string()),
        other => panic!("unexpected create response: {other:?}"),
    };

    // End Room B headlessly.
    let end_resp = f
        .person_request(LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_b_id.clone(),
        }))
        .await
        .unwrap();
    assert!(matches!(end_resp, LocalDaemonResponse::SessionEnded { .. }));

    // Person's ListArchivedSessions lists Room B.
    let person_listed = match f
        .person_request(LocalDaemonRequest::ListArchivedSessions(
            ListArchivedSessionsRequest,
        ))
        .await
        .unwrap()
    {
        LocalDaemonResponse::ArchivedSessionsListed { sessions } => sessions,
        other => panic!("unexpected list archived response: {other:?}"),
    };
    assert_eq!(person_listed.len(), 1);
    assert_eq!(person_listed[0].id, room_b_id);
    assert_eq!(person_listed[0].alias.as_deref(), Some("archived-target"));

    // Real Room A agent runs `archived-rooms list` -> matches person view exactly.
    let agent_list = f
        .run(serde_json::json!({ "action": "list" }))
        .await
        .unwrap();
    assert!(agent_list.ok);
    assert_eq!(agent_list.payload["machine"], "local");
    assert_eq!(
        agent_list.payload["rooms"],
        serde_json::to_value(&person_listed).unwrap()
    );

    // Agent restores Room B headlessly via `archived-rooms restore`.
    let restored = f
        .run(serde_json::json!({ "action": "restore", "session_id": room_b_id }))
        .await
        .unwrap();
    assert!(restored.ok);
    assert_eq!(restored.payload["restored"], true);
    assert_eq!(restored.payload["session"]["id"], room_b_id);
    assert_eq!(restored.payload["session"]["status"], "Parked");

    // Person's ListArchivedSessions is now empty.
    let after_archived = match f
        .person_request(LocalDaemonRequest::ListArchivedSessions(
            ListArchivedSessionsRequest,
        ))
        .await
        .unwrap()
    {
        LocalDaemonResponse::ArchivedSessionsListed { sessions } => sessions,
        other => panic!("unexpected list archived response: {other:?}"),
    };
    assert!(after_archived.is_empty());

    // Person's ListSessions shows Room B back active/parked with its original agent preserved.
    let active_sessions = match f
        .person_request(LocalDaemonRequest::ListSessions(ListSessionsRequest))
        .await
        .unwrap()
    {
        LocalDaemonResponse::SessionsListed { sessions } => sessions,
        other => panic!("unexpected list sessions response: {other:?}"),
    };
    let restored_session = active_sessions
        .iter()
        .find(|s| s.id() == room_b_id)
        .expect("restored Room must appear in ListSessions");
    assert_ne!(restored_session.status(), SessionStatus::Ended);
    assert!(
        restored_session
            .agents()
            .iter()
            .any(|a| a.id() == room_b_agent_id),
        "restored Room must preserve its original agent"
    );
}

#[tokio::test]
async fn row_1144_archived_project_room_excluded_and_restore_refused() {
    crate::test_support::isolated_env_test!();
    let f = fixture("archived-project");

    let project_id = match f
        .person_request(LocalDaemonRequest::CreateProject(CreateProjectRequest {
            name: "Archive Me".into(),
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::ProjectCreated { project } => project.id().to_string(),
        other => panic!("unexpected create project response: {other:?}"),
    };

    let mut create_room =
        CreateSessionRequest::new(f.workspace.to_string_lossy(), f.workspace.to_string_lossy())
            .with_alias("in-archived-project");
    create_room.project_selection = SessionProjectSelection::Existing {
        project_id: project_id.clone(),
    };
    let room_c_id = match f
        .person_request(LocalDaemonRequest::CreateSession(create_room))
        .await
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
        other => panic!("unexpected create session response: {other:?}"),
    };

    let archived = f
        .person_request(LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: project_id.clone(),
        }))
        .await
        .unwrap();
    assert!(matches!(
        archived,
        LocalDaemonResponse::ProjectArchived { .. }
    ));

    // Agent list excludes Room C because its Project is archived.
    let list = f
        .run(serde_json::json!({ "action": "list" }))
        .await
        .unwrap();
    assert_eq!(list.payload["rooms"].as_array().unwrap().len(), 0);

    // Agent restore refuses Room C and directs caller to restore the Project.
    let err = f
        .run(serde_json::json!({ "action": "restore", "session_id": room_c_id }))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("archived Project"),
        "expected archived Project refusal, got: {err}"
    );
}

/// An agent finds the command by what it wants to do and reads its actions in the docs; no
/// catalog lists a tool for it, and the executor's guardrails hold.
#[tokio::test]
async fn row_1144_found_through_command_search_and_docs_with_guardrails() {
    crate::test_support::isolated_env_test!();
    let f = fixture("discovery");

    let found = f
        .call_tool(
            "chariox.commands.search",
            serde_json::json!({ "query": "restore an ended room" }),
        )
        .await
        .unwrap();
    let names: Vec<&str> = found.payload["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|doc| doc["name"].as_str())
        .collect();
    assert!(names.contains(&"archived-rooms"), "{names:?}");
    let docs = f
        .call_tool(
            "chariox.commands.docs",
            serde_json::json!({ "command": "archived-rooms" }),
        )
        .await
        .unwrap();
    assert!(docs.ok, "{:?}", docs.payload);
    assert!(
        docs.payload["description"]
            .as_str()
            .unwrap()
            .contains("restore {session_id}"),
        "{:?}",
        docs.payload
    );
    let specs = f.router.runtime_tool_specs_for_auth_token(&f.auth);
    assert!(!specs.iter().any(|s| s.name == "chariox.rooms.archived"));
    let called = f
        .call_tool(
            "chariox.rooms.archived",
            serde_json::json!({ "action": "list" }),
        )
        .await;
    assert!(
        called.as_ref().map_or(true, |result| !result.ok),
        "chariox.rooms.archived still runs as a tool: {called:?}"
    );

    // Missing session_id on restore refused.
    let missing_id = f
        .run(serde_json::json!({ "action": "restore" }))
        .await
        .unwrap_err();
    assert!(missing_id.to_string().contains("session_id"));

    // A field of another action is refused instead of ignored.
    let list_with_id = f
        .run(serde_json::json!({ "action": "list", "session_id": f.session_id }))
        .await
        .unwrap_err();
    assert!(
        list_with_id.contains("unknown field") && list_with_id.contains("session_id"),
        "{list_with_id}"
    );

    // Unknown field refused (deny_unknown_fields).
    let unknown_field = f
        .run(serde_json::json!({ "action": "list", "extra": true }))
        .await
        .unwrap_err();
    assert!(unknown_field.to_string().contains("invalid arguments"));

    // Active (non-ended) Room restore refused.
    let active_err = f
        .run(serde_json::json!({ "action": "restore", "session_id": f.session_id }))
        .await
        .unwrap_err();
    assert!(
        active_err.to_string().contains("session.restore")
            || active_err.to_string().contains("not allowed"),
        "unexpected error for restoring active room: {active_err}"
    );

    // A completion check cannot run `archived-rooms`.
    f.router
        .runtime_state()
        .start_completion_check_for_test(&f.session_id, &f.agent_id);
    let refused = f
        .run(serde_json::json!({ "action": "list" }))
        .await
        .unwrap_err();
    assert!(refused.contains("completion_check"), "{refused}");
}

#[tokio::test]
async fn row_1144_non_owner_cannot_list_or_restore_owners_archived_room() {
    crate::test_support::isolated_env_test!();
    let f = fixture("ownership");

    let room_b_id = match f
        .person_request(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(f.workspace.to_string_lossy(), f.workspace.to_string_lossy())
                .with_alias("private-room"),
        ))
        .await
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
        other => panic!("unexpected create response: {other:?}"),
    };
    f.person_request(LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: room_b_id.clone(),
    }))
    .await
    .unwrap();

    // Non-owner sees empty list.
    let other_list = match f
        .request_as_user(
            "other-user",
            LocalDaemonRequest::ListArchivedSessions(ListArchivedSessionsRequest),
        )
        .await
        .unwrap()
    {
        LocalDaemonResponse::ArchivedSessionsListed { sessions } => sessions,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(other_list.is_empty());

    // Non-owner restore refused with OwnershipAccessDenied.
    let other_restore = f
        .request_as_user(
            "other-user",
            LocalDaemonRequest::RestoreSession(RestoreSessionRequest {
                session_id: room_b_id,
            }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(other_restore, DaemonError::OwnershipAccessDenied { .. }),
        "expected OwnershipAccessDenied, got: {other_restore:?}"
    );
}

/// Row 1460: `archived-rooms list` paginates by default and honors `limit` / `offset` so busy
/// machines never exceed the 64 KiB MCP response limit.
#[tokio::test]
async fn row_1460_archived_rooms_list_paginates_within_mcp_budget() {
    let f = fixture("row-1460-pagination");
    let mut created_ids = Vec::new();
    for i in 0..60 {
        let room_id = match f
            .person_request(LocalDaemonRequest::CreateSession(
                CreateSessionRequest::new(
                    f.workspace.to_string_lossy(),
                    f.workspace.to_string_lossy(),
                )
                .with_alias(format!("archived-room-{i:03}")),
            ))
            .await
            .unwrap()
        {
            LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
            other => panic!("unexpected create response: {other:?}"),
        };
        f.person_request(LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_id.clone(),
        }))
        .await
        .unwrap();
        created_ids.push(room_id);
    }

    // 1. Default page bounds count and stays well below the 64 KiB MCP ceiling.
    let first = f
        .run(serde_json::json!({ "action": "list" }))
        .await
        .expect("default archived-rooms list succeeds");
    assert_eq!(first.payload["total"], 60);
    assert_eq!(first.payload["offset"], 0);
    assert_eq!(first.payload["has_more"], true);
    let first_rooms = first.payload["rooms"].as_array().unwrap();
    assert!(!first_rooms.is_empty() && first_rooms.len() <= 50);
    let next_offset = first.payload["next_offset"]
        .as_u64()
        .expect("next_offset present when has_more is true");
    assert_eq!(next_offset as usize, first_rooms.len());
    assert!(
        serde_json::to_string(&first.payload).unwrap().len() < 60_000,
        "default page must stay under the 64 KiB MCP ceiling"
    );

    // 2. Walking explicit limit/offset pages recovers every archived room exactly once.
    let mut seen = std::collections::BTreeSet::new();
    let mut offset = 0usize;
    loop {
        let page = f
            .run(serde_json::json!({ "action": "list", "limit": 20, "offset": offset }))
            .await
            .expect("paginated archived-rooms list succeeds");
        assert_eq!(page.payload["total"], 60);
        assert_eq!(page.payload["offset"], offset);
        let rooms = page.payload["rooms"].as_array().unwrap();
        assert!(rooms.len() <= 20);
        for room in rooms {
            assert!(
                seen.insert(room["id"].as_str().unwrap().to_owned()),
                "duplicate room across pages"
            );
        }
        if page.payload["has_more"] == false {
            assert!(page.payload["next_offset"].is_null());
            break;
        }
        offset = page.payload["next_offset"].as_u64().unwrap() as usize;
    }
    assert_eq!(seen.len(), 60);
    for id in &created_ids {
        assert!(seen.contains(id), "missing archived room {id}");
    }

    // 3. Invalid limit=0 is refused clearly.
    let zero_err = f
        .run(serde_json::json!({ "action": "list", "limit": 0 }))
        .await
        .unwrap_err();
    assert!(
        zero_err.contains("limit"),
        "limit=0 error should name limit: {zero_err}"
    );
}
