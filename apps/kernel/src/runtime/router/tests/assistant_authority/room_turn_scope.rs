// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Turn-origin request and runtime-tool scoping for Room agents.
use super::*;
use serde_json::json;

const SHARED_GUEST_SENTENCE: &str = "A guest asked for this.";

async fn runtime_tool(
    router: &CommandRouter,
    token: &str,
    tool_name: &str,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
    router
        .dispatch_authenticated_runtime_tool_call(token, tool_name, arguments)
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| {
            if result.ok {
                Ok(result.payload)
            } else {
                Err(result.payload.to_string())
            }
        })
}

fn assert_guest_refused(result: Result<serde_json::Value, String>, label: &str) {
    match result {
        Err(message) => assert!(
            message.contains(SHARED_GUEST_SENTENCE),
            "{label}: expected shared guest refusal sentence, got: {message}"
        ),
        Ok(value) => panic!("{label}: expected guest-turn refusal, got ok: {value}"),
    }
}

struct TwoRoomFixture {
    _home: crate::test_support::TestWorktree,
    app: Arc<Mutex<DaemonApp>>,
    router: CommandRouter,
    own_dir: std::path::PathBuf,
    outside_dir: std::path::PathBuf,
    outside_file: std::path::PathBuf,
    own_room: String,
    other_room: String,
    own_agent_id: String,
    child_agent_id: String,
    other_agent_id: String,
    token: String,
    daemon_id: String,
}

async fn two_room_fixture(name: &str) -> TwoRoomFixture {
    let home = crate::test_support::TestWorktree::new(name);
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let own_dir = home.path().join("room-own");
    let other_dir = home.path().join("room-other");
    let outside_dir = home.path().join("outside-host");
    std::fs::create_dir_all(&own_dir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();
    for dir in [&own_dir, &outside_dir] {
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success(),
            "git init {}",
            dir.display()
        );
    }
    let outside_file = outside_dir.join("owner-note.txt");
    std::fs::write(&outside_file, "host-only-data").unwrap();
    std::fs::write(own_dir.join("readme.txt"), "own-room-data").unwrap();

    let (own_room, other_room, own_agent_id, child_agent_id, other_agent_id, token, daemon_id) = {
        let mut locked = app.lock().await;
        let own_path = own_dir.to_string_lossy().into_owned();
        let other_path = other_dir.to_string_lossy().into_owned();
        let (own_session, own_agent) = crate::app::KernelSessionService::new(&mut locked)
            .create_session(
                CreateSessionRequest::new(own_path.clone(), own_path).with_alias("room-own"),
            )
            .unwrap();
        let (other_session, other_agent) = crate::app::KernelSessionService::new(&mut locked)
            .create_session(
                CreateSessionRequest::new(other_path.clone(), other_path).with_alias("room-other"),
            )
            .unwrap();
        let run = launch_test_provider(
            &mut locked,
            own_session.id(),
            own_agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        );
        let child = crate::app::KernelSessionService::new(&mut locked)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(own_session.id(), "dev-stub")
                    .with_alias("helper")
                    .with_model("model")
                    .with_parent_agent_id(own_agent.id())
                    .with_execution_mode_override(crate::provider::AgentExecutionMode::Plan)
                    .with_permission_level_override(
                        crate::provider::AgentPermissionLevel::Required,
                    ),
            )
            .unwrap();
        let token = run.runtime_mcp_auth_token().unwrap().to_string();
        let daemon_id = locked.config().daemon_id.clone();
        (
            own_session.id().to_string(),
            other_session.id().to_string(),
            own_agent.id().to_string(),
            child.id().to_string(),
            other_agent.id().to_string(),
            token,
            daemon_id,
        )
    };

    TwoRoomFixture {
        _home: home,
        app,
        router,
        own_dir,
        outside_dir,
        outside_file,
        own_room,
        other_room,
        own_agent_id,
        child_agent_id,
        other_agent_id,
        token,
        daemon_id,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_event_subscriptions_confined_to_own_room() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_events").await;
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "SubscribeEvents": {
                    "targets": [{
                        "kernel": f.daemon_id,
                        "session_id": f.other_room,
                        "agent_id": f.other_agent_id
                    }]
                }
            }),
        )
        .await,
        "SubscribeEvents other room",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "SubscribeEvents": {
                    "targets": [{
                        "kernel": f.daemon_id,
                        "session_id": f.own_room
                    }],
                    "sources": ["outside-source-1"]
                }
            }),
        )
        .await,
        "SubscribeEvents notification source",
    );
    // Own-Room subscription stays allowed.
    kernel_request(
        &f.router,
        &f.token,
        json!({
            "SubscribeEvents": {
                "targets": [{
                    "kernel": f.daemon_id,
                    "session_id": f.own_room,
                    "agent_id": f.own_agent_id
                }]
            }
        }),
    )
    .await
    .expect("own-Room SubscribeEvents must stay open on a guest turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_resolve_session_only_answers_own_room() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_resolve").await;
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    let other_err = kernel_request(
        &f.router,
        &f.token,
        json!({"ResolveSession": {"session_ref": "room-other", "workspace_id": null}}),
    )
    .await;
    let missing_err = kernel_request(
        &f.router,
        &f.token,
        json!({"ResolveSession": {"session_ref": "no-such-room", "workspace_id": null}}),
    )
    .await;
    assert_guest_refused(other_err.clone(), "ResolveSession other room");
    assert_guest_refused(missing_err.clone(), "ResolveSession missing room");
    assert_eq!(
        other_err.unwrap_err(),
        missing_err.unwrap_err(),
        "ResolveSession must not distinguish an existing other Room from a missing Room"
    );
    // Resolving the own Room stays allowed.
    let own = kernel_request(
        &f.router,
        &f.token,
        json!({"ResolveSession": {"session_ref": "room-own", "workspace_id": null}}),
    )
    .await
    .expect("own-Room ResolveSession must stay open");
    assert_eq!(own["SessionResolved"]["session"]["id"], f.own_room);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_workspace_link_refuses_outside_folder() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_link").await;
    owner(
        &f.router,
        json!({"CreateWorkspaceLink": {"session_id": f.own_room, "name": "extra-link"}}),
    )
    .await
    .unwrap();
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "AttachWorkspaceLink": {
                    "session_id": f.own_room,
                    "link_ref": "extra-link",
                    "repo_root": f.outside_dir.to_string_lossy()
                }
            }),
        )
        .await,
        "AttachWorkspaceLink outside folder",
    );
    // Attaching a folder inside the own Room stays allowed.
    kernel_request(
        &f.router,
        &f.token,
        json!({
            "AttachWorkspaceLink": {
                "session_id": f.own_room,
                "link_ref": "extra-link",
                "repo_root": f.own_dir.to_string_lossy()
            }
        }),
    )
    .await
    .expect("AttachWorkspaceLink inside own Room must stay open");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_bind_room_environment_slice_refuses_foreign_slice() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_slice").await;
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "BindRoomEnvironmentSlice": {
                    "session_id": f.own_room,
                    "slice_ref": "other-owner-slice"
                }
            }),
        )
        .await,
        "BindRoomEnvironmentSlice foreign slice",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_machine_acquisition_isolates_other_rooms_allocations() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_machine").await;
    let other_alloc_ref = "alloc-other-room-1";
    {
        use crate::durable_state::acquired_machines::{
            AcquiredMachine, AcquiredMachineWrite, AcquiredState, AcquisitionKey,
        };
        let state = f.router.runtime_state();
        let store = state.durable_state_store();
        let key = AcquisitionKey::Request {
            agent_id: f.other_agent_id.clone(),
            request_id: "req-other-room-1".into(),
        };
        store
            .admit_attempt(
                AcquiredMachine {
                    agent_id: f.other_agent_id.clone(),
                    request_id: "req-other-room-1".into(),
                    job_ref: None,
                    room_id: f.other_room.clone(),
                    class_id: "agent-vm-m".into(),
                    rate_micros: 1000,
                    currency: "USD".into(),
                    started_ms: crate::session::unix_epoch_ms(),
                    state: AcquiredState::Pending,
                },
                u32::MAX,
                None,
                0,
            )
            .unwrap();
        store
            .write_acquired_machine(AcquiredMachineWrite::Accept {
                key,
                allocation_ref: other_alloc_ref.into(),
            })
            .unwrap();
    }
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({"MachineAcquisition": {"action": "release", "allocation_ref": other_alloc_ref}}),
        )
        .await,
        "MachineAcquisition release other room allocation",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({"MachineAcquisition": {"action": "status", "allocation_ref": other_alloc_ref}}),
        )
        .await,
        "MachineAcquisition status other room allocation",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({"MachineAcquisition": {"action": "set_limits", "scope": "account", "machines_at_once": 1}}),
        )
        .await,
        "MachineAcquisition set_limits",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_agent_controls_refuse_widening_and_extending() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_widen").await;
    let existing_deadline = crate::session::unix_epoch_ms() + 120_000;
    owner(
        &f.router,
        json!({
            "SetAgentDeadline": {
                "session_id": f.own_room,
                "agent_id": f.child_agent_id,
                "deadline_ms": existing_deadline
            }
        }),
    )
    .await
    .unwrap();
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "UpdateAgentConfig": {
                    "session_id": f.own_room,
                    "agent_id": f.child_agent_id,
                    "permission_level": "yolo"
                }
            }),
        )
        .await,
        "UpdateAgentConfig widen permission_level",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "UpdateAgentConfig": {
                    "session_id": f.own_room,
                    "agent_id": f.child_agent_id,
                    "execution_mode": "build"
                }
            }),
        )
        .await,
        "UpdateAgentConfig widen execution_mode",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "SetAgentParent": {
                    "session_id": f.own_room,
                    "agent_id": f.child_agent_id,
                    "parent_agent_id": null
                }
            }),
        )
        .await,
        "SetAgentParent clear parent",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "SetAgentDeadline": {
                    "session_id": f.own_room,
                    "agent_id": f.child_agent_id,
                    "deadline_ms": existing_deadline + 300_000
                }
            }),
        )
        .await,
        "SetAgentDeadline extend deadline",
    );
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "SetAgentDeadline": {
                    "session_id": f.own_room,
                    "agent_id": f.child_agent_id,
                    "deadline_ms": null
                }
            }),
        )
        .await,
        "SetAgentDeadline clear deadline",
    );
    // Shortening an existing deadline stays allowed.
    kernel_request(
        &f.router,
        &f.token,
        json!({
            "SetAgentDeadline": {
                "session_id": f.own_room,
                "agent_id": f.child_agent_id,
                "deadline_ms": existing_deadline - 30_000
            }
        }),
    )
    .await
    .expect("shortening a child deadline must stay allowed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_refuses_owner_requests_file_escapes_and_tools_on_guest_turn() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_rest").await;
    #[cfg(unix)]
    let escape_link = {
        let link = f.own_dir.join("escape-link.txt");
        std::os::unix::fs::symlink(&f.outside_file, &link).unwrap();
        link
    };
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({"ReadKernelFile": {"path": f.outside_file.to_string_lossy(), "offset": 0, "length": 64}}),
        )
        .await,
        "ReadKernelFile outside fence",
    );
    #[cfg(unix)]
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({"ReadKernelFile": {"path": escape_link.to_string_lossy(), "offset": 0, "length": 64}}),
        )
        .await,
        "ReadKernelFile symlink escape",
    );

    for (label, req) in [
        ("ListSessions", json!({"ListSessions": null})),
        ("ListProjects", json!({"ListProjects": {}})),
        ("GetUserConfig", json!({"GetUserConfig": null})),
        ("GetPersonInbox", json!({"GetPersonInbox": null})),
        (
            "ListKernelAccessGrants",
            json!({"ListKernelAccessGrants": {}}),
        ),
        (
            "ListOwnerInteractions",
            json!({"ListOwnerInteractions": {}}),
        ),
        ("ListGatewayKernels", json!({"ListGatewayKernels": {}})),
        ("ListSlices", json!({"ListSlices": null})),
        ("ReadLocalUiState", json!({"ReadLocalUiState": {}})),
        (
            "Assistants list",
            serde_json::to_value(LocalDaemonRequest::Assistants(
                crate::local::AssistantsRequest::List,
            ))
            .unwrap(),
        ),
        (
            "Device areas",
            serde_json::to_value(LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command: crate::local::DeviceCommand::Areas,
            }))
            .unwrap(),
        ),
        (
            "ListAgents other room",
            json!({"ListAgents": {"session_id": f.other_room}}),
        ),
        (
            "QueryRecall all rooms",
            json!({"QueryRecall": {"limit": 5}}),
        ),
        (
            "ReportPaneSettings",
            json!({"ReportPaneSettings": {"session_id": f.own_room, "agent_id": f.own_agent_id}}),
        ),
        (
            "RecordPromptInputHistory",
            serde_json::to_value(LocalDaemonRequest::RecordPromptInputHistory(
                crate::local::RecordPromptInputHistoryRequest {
                    session_id: f.own_room.clone(),
                    attachment_id: None,
                    kind: crate::local::PromptInputHistoryEntryKind::Prompt,
                    text: "hello".into(),
                },
            ))
            .unwrap(),
        ),
        (
            "DeleteWorkflowRegistryEntry",
            json!({"DeleteWorkflowRegistryEntry": {"session_id": f.own_room, "name": "shared-wf", "scope": "workspace"}}),
        ),
    ] {
        assert_guest_refused(kernel_request(&f.router, &f.token, req).await, label);
    }

    assert_guest_refused(
        runtime_tool(
            &f.router,
            &f.token,
            "chariox.files.read",
            json!({"path": f.outside_file.to_string_lossy()}),
        )
        .await,
        "chariox.files.read outside fence",
    );
    let msg_err = runtime_tool(
        &f.router,
        &f.token,
        "chariox.send_agent_message",
        json!({"agent": f.other_agent_id, "room": f.other_room, "message": "hello", "origin_prompt_id": "prompt-1"}),
    )
    .await
    .expect_err("chariox.send_agent_message other room must be refused");
    assert!(
        msg_err.contains("a guest of this room") || msg_err.contains("A guest asked for this."),
        "chariox.send_agent_message other room: {msg_err}"
    );
    assert_guest_refused(
        runtime_tool(&f.router, &f.token, "chariox.kernels.restart", json!({})).await,
        "chariox.kernels.restart",
    );
    assert_guest_refused(
        runtime_tool(&f.router, &f.token, "chariox.store.list", json!({})).await,
        "chariox.store.list",
    );
    assert_guest_refused(
        runtime_tool(
            &f.router,
            &f.token,
            "chariox.room.run_command",
            json!({"command": format!("agent usage {} --room {}", f.other_agent_id, f.other_room)}),
        )
        .await,
        "chariox.room.run_command --room other",
    );
    // `room list` stays working on a guest turn and returns only the own Room (never another Room).
    let room_list = runtime_tool(
        &f.router,
        &f.token,
        "chariox.room.run_command",
        json!({"command": "room list"}),
    )
    .await
    .expect("room list stays scoped to own Room on a guest turn");
    let room_list_text = room_list.to_string();
    assert!(room_list_text.contains(&f.own_room), "{room_list_text}");
    assert!(!room_list_text.contains(&f.other_room), "{room_list_text}");

    assert_guest_refused(
        runtime_tool(
            &f.router,
            &f.token,
            "chariox.room.run_command",
            json!({"command": "room create other"}),
        )
        .await,
        "chariox.room.run_command room create",
    );
    assert_guest_refused(
        runtime_tool(
            &f.router,
            &f.token,
            "chariox.tools.find",
            json!({"call": {"name": "chariox.notify_person", "arguments": {"message": "hi"}}}),
        )
        .await,
        "chariox.tools.find call refused tool",
    );
    assert_guest_refused(
        runtime_tool(
            &f.router,
            &f.token,
            "chariox.history.turn",
            json!({"agent_ref": f.other_agent_id, "turn_ref": "turn-1"}),
        )
        .await,
        "chariox.history.turn other room agent",
    );
    assert_guest_refused(
        runtime_tool(
            &f.router,
            &f.token,
            "request_popup",
            json!({
                "title": "Action",
                "message": "Run action",
                "choices": [{"id": "ok", "label": "OK"}],
                "action": {"kind": "kernel_request", "request": {"ListSessions": null}}
            }),
        )
        .await,
        "request_popup with action",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_own_room_work_stays_open_on_guest_turn() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_stays").await;
    // Create an attachment in own Room and one in other Room to test Point 4.
    let LocalDaemonResponse::SessionAttached {
        attachment: own_att,
    } = owner(
        &f.router,
        serde_json::to_value(LocalDaemonRequest::AttachToSession(
            crate::local::AttachToSessionRequest {
                session_id: f.own_room.clone(),
                client_id: "cli-own".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::InteractiveStructured,
            },
        ))
        .unwrap(),
    )
    .await
    .unwrap()
    else {
        panic!("expected SessionAttached");
    };
    let LocalDaemonResponse::SessionAttached {
        attachment: other_att,
    } = owner(
        &f.router,
        serde_json::to_value(LocalDaemonRequest::AttachToSession(
            crate::local::AttachToSessionRequest {
                session_id: f.other_room.clone(),
                client_id: "cli-other".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::InteractiveStructured,
            },
        ))
        .unwrap(),
    )
    .await
    .unwrap()
    else {
        panic!("expected SessionAttached");
    };
    let own_project_id = {
        let locked = f.app.lock().await;
        locked
            .sessions()
            .get_session(&f.own_room)
            .unwrap()
            .project_id()
            .to_string()
    };
    let other_project_id = {
        let locked = f.app.lock().await;
        locked
            .sessions()
            .get_session(&f.other_room)
            .unwrap()
            .project_id()
            .to_string()
    };
    // Prepare a temp file inside this agent's own $TMPDIR (Point 15).
    let agent_tmp = crate::agent_temp::dir(&f.own_room, &f.own_agent_id).unwrap();
    std::fs::create_dir_all(&agent_tmp).unwrap();
    let tmp_file = agent_tmp.join("scratch.txt");
    std::fs::write(&tmp_file, "agent-tmp-data").unwrap();

    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    // Own-Room requests that must stay open on a guest turn.
    kernel_request(&f.router, &f.token, json!({"GetDaemonHealth": null}))
        .await
        .expect("GetDaemonHealth stays open");
    kernel_request(&f.router, &f.token, json!({"GetAgentReleaseNotes": {}}))
        .await
        .expect("GetAgentReleaseNotes stays open");
    kernel_request(
        &f.router,
        &f.token,
        json!({"GetSessionState": {"session_id": f.own_room}}),
    )
    .await
    .expect("own-Room GetSessionState stays open");
    kernel_request(
        &f.router,
        &f.token,
        json!({"ListAgents": {"session_id": f.own_room}}),
    )
    .await
    .expect("own-Room ListAgents stays open");
    kernel_request(
        &f.router,
        &f.token,
        json!({"AliasSession": {"session_id": f.own_room, "alias": "room-own-renamed"}}),
    )
    .await
    .expect("own-Room AliasSession stays open");
    kernel_request(
        &f.router,
        &f.token,
        json!({"GetSessionUsage": {"session_id": f.own_room}}),
    )
    .await
    .expect("own-Room GetSessionUsage stays open");
    kernel_request(
        &f.router,
        &f.token,
        json!({"QueryRecall": {"session_id": f.own_room, "limit": 5}}),
    )
    .await
    .expect("own-Room QueryRecall stays open");
    kernel_request(
        &f.router,
        &f.token,
        json!({"ListWorkflowRegistry": {"session_id": f.own_room}}),
    )
    .await
    .expect("own-Room ListWorkflowRegistry stays open");
    kernel_request(
        &f.router,
        &f.token,
        serde_json::to_value(LocalDaemonRequest::AttachSessionView(
            crate::local::AttachSessionViewRequest {
                session_id: f.own_room.clone(),
                client_id: "cli-view".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::InteractiveStructured,
                preferred_agent_id: None,
                latest_prompt_count: None,
            },
        ))
        .unwrap(),
    )
    .await
    .expect("own-Room AttachSessionView stays open");

    // Point 4: HeartbeatAttachments stays for own Room, refused for other Room.
    kernel_request(
        &f.router,
        &f.token,
        json!({
            "HeartbeatAttachments": {
                "attachments": [{
                    "session_id": f.own_room,
                    "attachment_id": own_att.id()
                }]
            }
        }),
    )
    .await
    .expect("own-Room HeartbeatAttachments stays open");
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({
                "HeartbeatAttachments": {
                    "attachments": [{
                        "session_id": f.other_room,
                        "attachment_id": other_att.id()
                    }]
                }
            }),
        )
        .await,
        "HeartbeatAttachments other room",
    );

    // Point 7: own-Project environment read stays open, other Project refused.
    kernel_request(
        &f.router,
        &f.token,
        serde_json::to_value(LocalDaemonRequest::GetProjectEnvironment(
            crate::local::GetProjectEnvironmentRequest {
                project_id: own_project_id.clone(),
                checkout_path: None,
            },
        ))
        .unwrap(),
    )
    .await
    .expect("own-Project GetProjectEnvironment stays open");
    if other_project_id != own_project_id {
        assert_guest_refused(
            kernel_request(
                &f.router,
                &f.token,
                serde_json::to_value(LocalDaemonRequest::GetProjectEnvironment(
                    crate::local::GetProjectEnvironmentRequest {
                        project_id: other_project_id,
                        checkout_path: None,
                    },
                ))
                .unwrap(),
            )
            .await,
            "GetProjectEnvironment other project",
        );
    }

    // Point 15: own workspace stays readable end-to-end, and agent $TMPDIR is inside the fence.
    kernel_request(
        &f.router,
        &f.token,
        json!({"ReadKernelFile": {"path": f.own_dir.join("readme.txt").to_string_lossy(), "offset": 0, "length": 64}}),
    )
    .await
    .expect("own workspace ReadKernelFile stays open");
    f.router
        .runtime_state()
        .authorize_guest_file_path(
            &f.own_room,
            Some(&f.own_agent_id),
            &tmp_file.to_string_lossy(),
        )
        .expect("agent $TMPDIR must sit inside the Room file fence");
    let read_res = runtime_tool(
        &f.router,
        &f.token,
        "chariox.files.read",
        json!({"path": f.own_dir.join("readme.txt").to_string_lossy()}),
    )
    .await
    .expect("own workspace chariox.files.read stays open");
    assert_eq!(read_res["text"], "own-room-data");

    // Own-Room MCP tools stay open.
    runtime_tool(&f.router, &f.token, "chariox.room.overview", json!({}))
        .await
        .expect("chariox.room.overview stays open");
    runtime_tool(
        &f.router,
        &f.token,
        "chariox.list_session_agents",
        json!({}),
    )
    .await
    .expect("chariox.list_session_agents stays open");
    runtime_tool(&f.router, &f.token, "chariox.list_extensions", json!({}))
        .await
        .expect("chariox.list_extensions stays open");
    runtime_tool(
        &f.router,
        &f.token,
        "chariox.room.run_command",
        json!({"command": "agent list"}),
    )
    .await
    .expect("own-Room chariox.room.run_command agent list stays open");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_strips_account_identity_and_other_room_usage_on_guest_turn() {
    use crate::account_profile::{
        ProviderAccountAuthState, ProviderAccountProfile, ProviderAccountProfileOrigin,
        ProviderAccountUsageSnapshot,
    };
    use crate::local::{
        AccountAgentUsageShare, AccountUsageSummary, ProviderUsageAccount, UsageUnitKind,
    };
    use crate::provider::ProviderAuthStatus;
    use crate::runtime::response_redaction::{redact_response_for_caller, AnswerReader};

    let profile = ProviderAccountProfile {
        owner_user_id: "owner".into(),
        provider: "codex".into(),
        profile_id: "default".into(),
        label: "Work".into(),
        origin: ProviderAccountProfileOrigin::CharioxCreated,
        is_default: true,
        auth_state: ProviderAccountAuthState::Authenticated,
        auth_error: None,
        credential_kind: None,
        credential_kind_not_reported_reason: None,
        identity_summary: Some("owner@example.test".into()),
        plan: Some("team-billing".into()),
        detected_provider_version: None,
        last_validated_at_ms: None,
        services: Vec::new(),
        usage: ProviderAccountUsageSnapshot::unavailable("default", "codex"),
        materializations: Vec::new(),
        context_transfer: Default::default(),
        preferred_login_method: None,
    };
    let usage = LocalDaemonResponse::ProviderUsageSnapshot {
        accounts: vec![ProviderUsageAccount {
            account_id: "acc-1".into(),
            auth_state: ProviderAccountAuthState::Authenticated,
            services: Vec::new(),
            provider: "codex".into(),
            profile_id: "default".into(),
            label: "Work".into(),
            identity_summary: Some("owner@example.test".into()),
            usage: ProviderAccountUsageSnapshot::unavailable("default", "codex"),
            summary: Some(AccountUsageSummary {
                unit_kind: UsageUnitKind::Subscription,
                meter_id: None,
                meter_label: None,
                used_percent: Some(12.0),
                percent_per_hour: None,
                currency: None,
                spend_nanodollars: None,
                spend_nanodollars_per_hour: None,
                total_tokens: 1000,
                tokens_per_hour: 100,
                rate_window_secs: 3600,
                top_agents: vec![
                    AccountAgentUsageShare {
                        session_id: "room-own".into(),
                        session_alias: Some("own".into()),
                        agent_id: "agent-own".into(),
                        agent_label: None,
                        share_percent: 40.0,
                        window_percent: None,
                        spend_nanodollars: None,
                        total_tokens: 400,
                        tokens_per_hour: 40,
                    },
                    AccountAgentUsageShare {
                        session_id: "room-other".into(),
                        session_alias: Some("other".into()),
                        agent_id: "agent-other".into(),
                        agent_label: None,
                        share_percent: 60.0,
                        window_percent: None,
                        spend_nanodollars: None,
                        total_tokens: 600,
                        tokens_per_hour: 60,
                    },
                ],
            }),
            alert: None,
        }],
    };
    let guest_reader = AnswerReader {
        for_agent: true,
        room_members: None,
        guest_room_scope: Some("room-own".into()),
    };
    let owner_reader = AnswerReader {
        for_agent: true,
        room_members: None,
        guest_room_scope: None,
    };
    let runs = crate::runtime::projection::ProviderRunProjectionStore::default();

    // Guest turn strips identity_summary, plan, and other-Room top_agents.
    let redacted_profiles = redact_response_for_caller(
        LocalDaemonResponse::ProviderAccountProfilesListed {
            profiles: vec![profile.clone()],
            copies: vec![
                crate::provider_account_copy::ProviderAccountCopyProgress::Failed {
                    operation_id: "op-secret-copy".into(),
                    code: "busy".into(),
                },
            ],
        },
        "owner",
        "owner",
        guest_reader.clone(),
        &runs,
        None,
        None,
    )
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfilesListed { profiles, copies } = redacted_profiles
    else {
        panic!("expected ProviderAccountProfilesListed");
    };
    assert_eq!(profiles[0].identity_summary, None);
    assert_eq!(profiles[0].plan, None);
    assert!(
        copies.is_empty(),
        "account copy progress must be cleared on guest turn"
    );

    let redacted_auth = redact_response_for_caller(
        LocalDaemonResponse::ProviderAuthStatus {
            status: ProviderAuthStatus {
                provider: "codex".into(),
                auth_state: "authenticated".into(),
                account_profile: "default".into(),
                identity_summary: Some("owner@example.test".into()),
                plan: Some("team-billing".into()),
                login_hint: None,
                detected_version: None,
            },
        },
        "owner",
        "owner",
        guest_reader.clone(),
        &runs,
        None,
        None,
    )
    .unwrap();
    let LocalDaemonResponse::ProviderAuthStatus { status } = redacted_auth else {
        panic!("expected ProviderAuthStatus");
    };
    assert_eq!(status.identity_summary, None);
    assert_eq!(status.plan, None);

    let redacted_usage = redact_response_for_caller(
        usage.clone(),
        "owner",
        "owner",
        guest_reader,
        &runs,
        None,
        None,
    )
    .unwrap();
    let LocalDaemonResponse::ProviderUsageSnapshot { accounts } = redacted_usage else {
        panic!("expected ProviderUsageSnapshot");
    };
    assert_eq!(accounts[0].identity_summary, None);
    let top = &accounts[0].summary.as_ref().unwrap().top_agents;
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].session_id, "room-own");

    // Owner turn preserves identity_summary, plan, and all top_agents.
    let kept_usage =
        redact_response_for_caller(usage, "owner", "owner", owner_reader, &runs, None, None)
            .unwrap();
    let LocalDaemonResponse::ProviderUsageSnapshot { accounts } = kept_usage else {
        panic!("expected ProviderUsageSnapshot");
    };
    assert_eq!(
        accounts[0].identity_summary.as_deref(),
        Some("owner@example.test")
    );
    assert_eq!(accounts[0].summary.as_ref().unwrap().top_agents.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_machine_acquire_skips_no_ask_on_guest_turn() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_noask").await;
    // Enable offload_without_asking with a generous daily budget.
    owner(
        &f.router,
        json!({"SetUserConfigValue": {"path": "agents.offload_without_asking", "value": "true"}}),
    )
    .await
    .unwrap();
    owner(
        &f.router,
        json!({"SetUserConfigValue": {"path": "agents.offload_daily_cap_micros", "value": "10000000"}}),
    )
    .await
    .unwrap();

    let run_id = {
        let locked = f.app.lock().await;
        locked
            .providers()
            .list_runs()
            .into_iter()
            .find(|r| r.runtime_mcp_auth_token() == Some(f.token.as_str()))
            .unwrap()
            .id()
            .to_string()
    };
    let reach = f
        .router
        .runtime_state()
        .reach_caller_for_run(&run_id)
        .unwrap();
    let cap = crate::local::MachineAllocationCapability {
        revision: "rev-1".into(),
        actions: vec!["acquire".into(), "status".into(), "release".into()],
        offer: None,
        offers: vec![crate::local::MachineOption {
            class_id: "agent-vm-s".into(),
            region: "eu".into(),
            vcpu: 4,
            ram_gb: 8.0,
            disk_gb: 40,
            architecture: Some("x86_64".into()),
            rate_per_minute: crate::local::JobMachineRate {
                amount_micros: 100,
                currency: "USD".into(),
            },
            available: true,
            note: None,
        }],
        job_offers: Vec::new(),
        job_default_class_id: None,
        account_machines: None,
        account_spend: None,
    };

    // On an owner turn, approve_machine_acquisition admits without asking.
    let owner_req = crate::local::ControlPlaneRequest::Acquire {
        capability_revision: "rev-1".into(),
        request_id: "req-owner-1".into(),
        class_id: Some("agent-vm-s".into()),
        region: Some("eu".into()),
        timeout_s: Some(300),
        logins: Vec::new(),
    };
    let mut owner_cmd = KernelCommand::from_local_request(
        "cmd-owner-acq",
        None,
        None,
        &LocalDaemonRequest::ControlPlane(owner_req.clone()),
    );
    f.router.runtime_state().act_as_owner_agent(
        &reach,
        &mut owner_cmd,
        &LocalDaemonRequest::ControlPlane(owner_req.clone()),
    );
    let owner_approval = f
        .router
        .runtime_state()
        .approve_machine_acquisition(&owner_cmd, &owner_req, Some(&cap))
        .await
        .expect("owner turn should admit without asking");
    assert!(
        matches!(
            owner_approval,
            crate::runtime::state::Approval::WithoutAsking(_)
        ),
        "expected WithoutAsking on owner turn, got {owner_approval:?}"
    );

    // On a guest turn, approve_machine_acquisition must NEVER return WithoutAsking; it raises
    // the existing owner payment card instead.
    a_guest_writes_to(&f.app, &f.router, &f.token).await;
    let guest_req = crate::local::ControlPlaneRequest::Acquire {
        capability_revision: "rev-1".into(),
        request_id: "req-guest-1".into(),
        class_id: Some("agent-vm-s".into()),
        region: Some("eu".into()),
        timeout_s: Some(300),
        logins: Vec::new(),
    };
    let mut guest_cmd = KernelCommand::from_local_request(
        "cmd-guest-acq",
        None,
        None,
        &LocalDaemonRequest::ControlPlane(guest_req.clone()),
    );
    f.router.runtime_state().act_as_owner_agent(
        &reach,
        &mut guest_cmd,
        &LocalDaemonRequest::ControlPlane(guest_req.clone()),
    );
    let state = f.router.runtime_state();
    let approve_task = tokio::spawn({
        let state = state.clone();
        async move {
            state
                .approve_machine_acquisition(&guest_cmd, &guest_req, Some(&cap))
                .await
        }
    });
    // Wait briefly for the owner payment card to appear in pending interactions, then deny it.
    let card_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let found = state
                .list_owner_interactions_for(&reach.owner_user_id, &owner_cmd)
                .into_iter()
                .find(|i| i.interaction_id.starts_with("machine-acquisition-"));
            if let Some(card) = found {
                break card.interaction_id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("guest-turn machine acquire must open an owner payment card instead of using no-ask");
    owner(
        &f.router,
        json!({
            "RespondToInteraction": {
                "session_id": f.own_room,
                "interaction_id": card_id,
                "choice_id": "deny"
            }
        }),
    )
    .await
    .unwrap();
    let guest_res = approve_task.await.unwrap();
    assert!(
        guest_res.is_err(),
        "denied guest-turn machine card must not admit allocation"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_follows_turn_transitions_and_work_origin() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_trans").await;

    // 1. Before any guest turn, the owner's agent can read ListSessions.
    kernel_request(&f.router, &f.token, json!({"ListSessions": null}))
        .await
        .expect("owner turn allows ListSessions");

    // 2. Guest writes -> ListSessions refused, own-Room GetSessionState stays open.
    a_guest_writes_to(&f.app, &f.router, &f.token).await;
    assert_guest_refused(
        kernel_request(&f.router, &f.token, json!({"ListSessions": null})).await,
        "guest turn refuses ListSessions",
    );
    kernel_request(
        &f.router,
        &f.token,
        json!({"GetSessionState": {"session_id": f.own_room}}),
    )
    .await
    .expect("guest turn allows own-Room GetSessionState");

    // 3. Guest-started background job stays scoped even after the agent finishes the guest turn.
    let job_caller = crate::runtime::command::KernelCaller {
        caller_id: format!(
            "reach:{}",
            f.app
                .lock()
                .await
                .providers()
                .list_runs()
                .into_iter()
                .find(|r| r.runtime_mcp_auth_token() == Some(f.token.as_str()))
                .unwrap()
                .id()
        ),
        metaagent_id: Some(f.own_agent_id.clone()),
        background_work: Some("guest-job-unknown-or-ended".into()),
        ..Default::default()
    };
    let list_req: LocalDaemonRequest =
        serde_json::from_value(json!({"ListSessions": null})).unwrap();
    let err = f
        .router
        .runtime_state()
        .refuse_owners_rights_to_guests_work(&job_caller, &list_req)
        .expect_err("guest-marked background work must be refused ListSessions");
    assert!(err.to_string().contains(SHARED_GUEST_SENTENCE), "{err}");

    // 4. Adding owner words into the SAME guest turn (mixed turn) keeps guest scope.
    f.router
        .runtime_state()
        .note_someone_writes(
            &f.own_room,
            &f.own_agent_id,
            Ok((crate::session::PromptWriter::Person, None)),
        )
        .unwrap();
    assert_guest_refused(
        kernel_request(&f.router, &f.token, json!({"ListSessions": null})).await,
        "mixed guest+owner turn still refuses ListSessions",
    );

    // 5. Completing the guest turn and starting a fresh owner turn restores ListSessions.
    {
        let mut locked = f.app.lock().await;
        locked
            .complete_active_prompt(&f.own_room, &f.own_agent_id, None)
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut locked, &f.own_room, &f.own_agent_id);
    }
    f.router
        .runtime_state()
        .note_someone_writes(
            &f.own_room,
            &f.own_agent_id,
            Ok((crate::session::PromptWriter::Person, None)),
        )
        .unwrap();
    kernel_request(&f.router, &f.token, json!({"ListSessions": null}))
        .await
        .expect("subsequent owner turn allows ListSessions again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_borrowed_agent_keeps_home_room_and_blocks_other_rooms() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_borrowed").await;
    let leased_agent = {
        let mut locked = f.app.lock().await;
        let agent = crate::app::KernelSessionService::new(&mut locked)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&f.own_room, "dev-stub")
                    .with_alias("borrowed")
                    .with_model("model"),
            )
            .unwrap();
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker-owned-1".into(),
            worker_machine_id: "worker-machine-1".into(),
            execution_lease_id: "lease-borrowed-1".into(),
            leased_agent_id: "leased-borrowed-1".into(),
            active_worker_provider_run_id: Some("worker-run-1".into()),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        locked
            .agents()
            .bind_remote_execution(agent.id(), binding)
            .unwrap();
        agent
    };
    let context = crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
        home_kernel_id: f.daemon_id.clone(),
        home_session_id: f.own_room.clone(),
        home_agent_id: leased_agent.id().to_string(),
        home_prompt_id: None,
        leased_agent_id: "leased-borrowed-1".into(),
        worker_kernel_id: "worker-owned-1".into(),
        worker_machine_id: "worker-machine-1".into(),
        worker_provider_run_id: "worker-run-1".into(),
        worker_worktree_path: f.own_dir.to_string_lossy().into_owned(),
        worker_workspace_identity: crate::io::WorkspaceIdentity::local("fp-borrowed-1"),
    };
    let forwarded_router = f.router.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::RelayPeerAuthority {
            kernel_id: "worker-owned-1".into(),
            public_key: "pub-worker-1".into(),
            sender_bound: true,
            owners_kernel: true,
        },
    );

    // Owner turn: borrowed agent can reach ListSessions on home.
    forwarded_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox_kernel_request".into(),
            json!({"request": {"ListSessions": null}}),
        )
        .await
        .expect("borrowed agent on owner turn allows ListSessions on home");

    // Put the borrowed agent into a guest turn on its home Room without launching a local provider.
    {
        let mut locked = f.app.lock().await;
        let owner_id = locked
            .sessions()
            .get_session(&f.own_room)
            .unwrap()
            .owner_user_id()
            .to_string();
        let att = crate::app::KernelSessionService::new(&mut locked)
            .attach(crate::attachment::AttachRequest::for_user(
                &f.own_room,
                "borrowed-turn-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                owner_id,
            ))
            .unwrap();
        locked
            .submit_prompt(
                &f.own_room,
                att.id(),
                Some(leased_agent.id()),
                "guest asks borrowed agent",
                Vec::new(),
            )
            .unwrap();
    }
    f.router
        .runtime_state()
        .note_someone_writes(
            &f.own_room,
            leased_agent.id(),
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .unwrap();

    // Own home Room stays open in both directions on a guest turn.
    forwarded_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox_kernel_request".into(),
            json!({"request": {"GetSessionState": {"session_id": f.own_room}}}),
        )
        .await
        .expect("borrowed agent on guest turn keeps own home Room");
    let room_cmd = forwarded_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            json!({"command": "agent list"}),
        )
        .await
        .expect("borrowed agent on guest turn keeps own-Room commands");
    assert!(
        room_cmd.ok,
        "expected ok room command: {}",
        room_cmd.payload
    );

    // Other Room on home, ListSessions, and forwarding to a third kernel are all refused.
    for (label, tool, args) in [
        (
            "borrowed ListSessions",
            "chariox_kernel_request",
            json!({"request": {"ListSessions": null}}),
        ),
        (
            "borrowed other Room on home",
            "chariox_kernel_request",
            json!({"request": {"GetSessionState": {"session_id": f.other_room}}}),
        ),
        (
            "borrowed third kernel forward",
            "chariox_kernel_request",
            json!({"kernel": "third-kernel", "request": {"GetDaemonHealth": null}}),
        ),
        (
            "borrowed room create command",
            "chariox.room.run_command",
            json!({"command": "room create other"}),
        ),
    ] {
        let res = forwarded_router
            .dispatch_forwarded_meta_runtime_tool_call(context.clone(), tool.into(), args)
            .await
            .map(|r| {
                if r.ok {
                    Ok(r.payload)
                } else {
                    Err(r.payload.to_string())
                }
            })
            .map_err(|e| e.to_string())
            .and_then(|inner| inner);
        assert_guest_refused(res, label);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_spawn_agent_enforces_local_kernel_no_slice_fence_and_authority_bounds() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_spawn_bounds").await;
    // Confine caller agent to Plan + Required + a 120k context cap so widening attempts fail.
    owner(
        &f.router,
        json!({
            "UpdateAgentConfig": {
                "session_id": f.own_room,
                "agent_id": f.own_agent_id,
                "execution_mode": "plan",
                "permission_level": "required"
            }
        }),
    )
    .await
    .unwrap();
    {
        let mut agent = f
            .router
            .runtime_state()
            .owned
            .agent_store
            .get_agent(&f.own_agent_id)
            .unwrap();
        agent.set_max_context_tokens(Some(120_000));
        f.router
            .runtime_state()
            .owned
            .agent_store
            .write()
            .restore_agent(agent);
    }
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    let outside_dir = f.outside_dir.display().to_string();
    for (label, req) in [
        (
            "SpawnAgent remote kernel_ref",
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "remote-worker",
                "kernel_ref": "other-machine-kernel",
                "max_context_tokens": 100000,
                "execution_mode": "plan",
                "permission_level": "required"
            }}),
        ),
        (
            "SpawnAgent slice_ref",
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "slice-worker",
                "slice_ref": "slice-owner-1",
                "max_context_tokens": 100000,
                "execution_mode": "plan",
                "permission_level": "required"
            }}),
        ),
        (
            "SpawnAgent outside worktree_id",
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "escape-worker",
                "worktree_id": outside_dir,
                "max_context_tokens": 100000,
                "execution_mode": "plan",
                "permission_level": "required"
            }}),
        ),
        (
            "SpawnAgent widen execution_mode to build",
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "widen-mode",
                "max_context_tokens": 100000,
                "execution_mode": "build",
                "permission_level": "required"
            }}),
        ),
        (
            "SpawnAgent widen permission_level to yolo",
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "widen-perm",
                "max_context_tokens": 100000,
                "execution_mode": "plan",
                "permission_level": "yolo"
            }}),
        ),
        (
            "SpawnAgent widen max_context_tokens",
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "widen-ctx",
                "max_context_tokens": 500000,
                "execution_mode": "plan",
                "permission_level": "required"
            }}),
        ),
        (
            "SpawnAgents with slice_ref item",
            json!({"SpawnAgents": {
                "session_id": f.own_room,
                "agents": [{
                    "alias": "batch-slice",
                    "slice_ref": "slice-owner-1",
                    "max_context_tokens": 100000,
                    "execution_mode": "plan",
                    "permission_level": "required"
                }]
            }}),
        ),
    ] {
        assert_guest_refused(kernel_request(&f.router, &f.token, req).await, label);
    }

    // Omitting max_context_tokens while caller has a cap is also refused as a widening attempt.
    assert_guest_refused(
        kernel_request(
            &f.router,
            &f.token,
            json!({"SpawnAgent": {
                "session_id": f.own_room,
                "alias": "uncapped-helper",
                "provider": "dev-stub",
                "model": "model",
                "execution_mode": "plan",
                "permission_level": "required"
            }}),
        )
        .await,
        "SpawnAgent omit max_context_tokens while caller capped",
    );

    // Clear the synthetic max_context_tokens cap (unsupported by dev-stub) so bounded local
    // own-Room spawn stays allowed.
    {
        let mut agent = f
            .router
            .runtime_state()
            .owned
            .agent_store
            .get_agent(&f.own_agent_id)
            .unwrap();
        agent.set_max_context_tokens(None);
        f.router
            .runtime_state()
            .owned
            .agent_store
            .write()
            .restore_agent(agent);
    }

    // Valid local own-Room spawn within caller's bounds stays allowed.
    let ok_spawn = kernel_request(
        &f.router,
        &f.token,
        json!({"SpawnAgent": {
            "session_id": f.own_room,
            "alias": "bounded-helper",
            "provider": "dev-stub",
            "model": "model",
            "execution_mode": "plan",
            "permission_level": "required"
        }}),
    )
    .await;
    assert!(
        ok_spawn.is_ok(),
        "bounded local own-Room spawn must stay allowed: {ok_spawn:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_control_plane_jobs_and_room_command_allowlist() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("rts_cp_jobs_allow").await;
    a_guest_writes_to(&f.app, &f.router, &f.token).await;

    // Foreign or unknown ControlPlane job refs are refused on a guest turn.
    for (label, req) in [
        (
            "ControlPlane GetJob foreign",
            json!({"ControlPlane": {"action": "get_job", "job_ref": "job-other-room-1"}}),
        ),
        (
            "ControlPlane CancelJob foreign",
            json!({"ControlPlane": {"action": "cancel_job", "job_ref": "job-other-room-1"}}),
        ),
        (
            "ControlPlane AcquireJob foreign",
            json!({"ControlPlane": {
                "action": "acquire_job",
                "capability_revision": "rev-1",
                "request_id": "req-job-foreign-1",
                "job_ref": "job-other-room-1",
                "needs": {"cpus": 2, "memory_gib": 4},
                "timeout_s": 300
            }}),
        ),
    ] {
        assert_guest_refused(kernel_request(&f.router, &f.token, req).await, label);
    }

    // room.run_command allowlist refuses plural aliases, session/recents/inbox/vault, spawn
    // remote/slice flags, and unknown commands by default.
    for command in [
        "extensions grant app mail",
        "extensions revoke app mail",
        "session overview",
        "session create other",
        "session new other",
        "recents list",
        "inbox list",
        "vault uses list",
        "agent spawn helper --kernel remote-box",
        "agent spawn helper --slice owner-slice",
        "future_unknown_command foo",
    ] {
        assert_guest_refused(
            runtime_tool(
                &f.router,
                &f.token,
                "chariox.room.run_command",
                json!({"command": command}),
            )
            .await,
            command,
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_turn_scope_workflow_registry_withholds_user_scope_on_guest_turn() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("rts_wf_reg_scope");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = false;
    let user_root = config.workflow_registry_root();
    let limits = config.workflow_code_limits();
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let own_dir = home.path().join("own-workspace");
    std::fs::create_dir_all(&own_dir).unwrap();
    let (own_room, own_agent_id, token) = {
        let mut locked = app.lock().await;
        let own_path = own_dir.to_string_lossy().to_string();
        let (own_session, own_agent) = crate::app::KernelSessionService::new(&mut locked)
            .create_session(CreateSessionRequest::new(own_path.clone(), own_path))
            .unwrap();
        let run = launch_test_provider(
            &mut locked,
            own_session.id(),
            own_agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        );
        (
            own_session.id().to_string(),
            own_agent.id().to_string(),
            run.runtime_mcp_auth_token().unwrap().to_string(),
        )
    };

    let ws_root = crate::workflow_code::WorkflowRegistry::workspace_root(own_dir.to_str().unwrap());
    let source = format!(
        "workflow.define({{alias:'reg-test'}});\nconst n = workflow.node({{handle:'self',agent:workflow.existingAgent('{}'),canCompleteWorkflowRun:true}});\nworkflow.endpoint(n,{{handle:'entry'}});\n",
        own_agent_id
    );
    let registry = crate::workflow_code::WorkflowRegistry::new(Some(ws_root), Some(user_root));
    registry
        .add(
            "owner-private-wf",
            crate::workflow_code::WorkflowRegistrySourceScope::User,
            crate::workflow_code::WorkflowRegistrySourceInput::SingleFile {
                source: source.clone(),
                source_path: None,
            },
            "node",
            &limits,
        )
        .expect("add user workflow");
    registry
        .add(
            "own-workspace-wf",
            crate::workflow_code::WorkflowRegistrySourceScope::Workspace,
            crate::workflow_code::WorkflowRegistrySourceInput::SingleFile {
                source,
                source_path: None,
            },
            "node",
            &limits,
        )
        .expect("add workspace workflow");

    // On an owner turn (before any guest writes), both owner-private-wf and own-workspace-wf are visible.
    let owner_listed = kernel_request(
        &router,
        &token,
        json!({"ListWorkflowRegistry": {"session_id": own_room}}),
    )
    .await
    .expect("owner ListWorkflowRegistry");
    assert!(
        owner_listed.to_string().contains("owner-private-wf"),
        "owner turn sees user-scoped workflow: {owner_listed}"
    );

    // On a guest turn, ListWorkflowRegistry hides owner-private-wf and keeps own-workspace-wf;
    // GetWorkflowRegistryEntry on owner-private-wf fails.
    a_guest_writes_to(&app, &router, &token).await;
    let listed = kernel_request(
        &router,
        &token,
        json!({"ListWorkflowRegistry": {"session_id": own_room}}),
    )
    .await
    .expect("guest ListWorkflowRegistry");
    let listed_text = listed.to_string();
    assert!(
        listed_text.contains("own-workspace-wf"),
        "workspace workflow stays visible on guest turn: {listed_text}"
    );
    assert!(
        !listed_text.contains("owner-private-wf"),
        "user-scoped workflow must be withheld on guest turn: {listed_text}"
    );
    assert!(
        kernel_request(
            &router,
            &token,
            json!({"GetWorkflowRegistryEntry": {
                "session_id": own_room,
                "name": "owner-private-wf"
            }}),
        )
        .await
        .is_err(),
        "user-scoped GetWorkflowRegistryEntry must not resolve on guest turn"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ended_reach_in_room_without_guest_returns_reach_ended_not_guest_sentence() {
    crate::test_support::isolated_env_test!();
    let f = two_room_fixture("ended_reach_msg").await;
    let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cmd-ended-reach",
        crate::runtime::command::KernelCommandSource::LocalSocket,
        &serde_json::from_value(json!({"ListSessions": null})).unwrap(),
    );
    cmd.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    cmd.caller.caller_id = "reach:ended-run-in-owner-room".into();

    let state = f.router.runtime_state();
    // Guest-turn gate must NOT intercept an ended reach with the guest refusal sentence;
    // policy returns main's own "reach ended" message.
    let gate_res = state.authorize_guest_turn_command(
        &cmd,
        &serde_json::from_value(json!({"ListSessions": null})).unwrap(),
    );
    assert!(
        gate_res.is_ok(),
        "ended reach must fall through to reach policy: {gate_res:?}"
    );
    let policy_err = state
        .authorize_reach_request(
            &cmd.caller.caller_id,
            None,
            &serde_json::from_value(json!({"ListSessions": null})).unwrap(),
        )
        .expect_err("ended reach must be refused by policy");
    let msg = policy_err.to_string();
    assert!(
        msg.contains("reach ended"),
        "ended reach must report reach ended, not guest refusal: {msg}"
    );
    assert!(
        !msg.contains("A guest asked for this"),
        "ended reach must not blame a guest: {msg}"
    );
}
