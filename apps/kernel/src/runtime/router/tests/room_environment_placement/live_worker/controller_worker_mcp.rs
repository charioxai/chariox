// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::transport::relay_client::send_peer_request_via_temporary_connection;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use base64::Engine as _;
use chariox_relay::protocol::ClientTarget;
use futures_util::FutureExt;

mod app_views;
mod capability_request_grant;
mod capability_response_ordering;
#[path = "controller_artifacts.rs"]
mod controller_artifacts;
mod leased_archived_rooms;
mod leased_voice_slices;
mod meta_forwarding_lock;

fn install_room_pointer_screen_tool(
    worker_root: &std::path::Path,
) -> (ScopedEnvironment, std::path::PathBuf) {
    let screen_tool = worker_root.join("room-pointer-screen.sh");
    let screen_log = worker_root.join("room-pointer-screen.log");
    std::fs::write(
        &screen_tool,
        "#!/bin/sh\nset -eu\n[ \"$1\" = move ]\nprintf '%s\\n' \"$*\" >> \"$CHARIOX_TEST_ROOM_POINTER_LOG\"\n",
    )
    .expect("Room Computer screen helper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&screen_tool, std::fs::Permissions::from_mode(0o700))
            .expect("Room Computer screen helper permissions");
    }
    let environment = ScopedEnvironment::set([
        (
            "CHARIOX_SLICE_SCREEN_TOOL",
            screen_tool.as_os_str().to_os_string(),
        ),
        (
            "CHARIOX_TEST_ROOM_POINTER_LOG",
            screen_log.as_os_str().to_os_string(),
        ),
    ]);
    (environment, screen_log)
}

#[test]
fn home_room_agent_uses_remote_environment_worker_browser_and_web_view() {
    run_test(check_home_room_agent_uses_remote_environment_worker_browser_and_web_view);
}

async fn check_home_room_agent_uses_remote_environment_worker_browser_and_web_view() {
    let mut fixture = LiveWorker::start_configured(false, true).await;
    let (_screen_environment, screen_log) =
        install_room_pointer_screen_tool(&fixture._worker_state.root);
    let check = std::panic::AssertUnwindSafe(async {
        let (room, attachment_id, viewer_public_key) =
            prepare_cross_worker_room_display(&fixture).await;
        let started = dispatch_json(
            &fixture.home,
            json!({"StartRoomEnvironment": {
                "session_id": &room,
                "viewport": {
                    "css_width":1280, "css_height":800, "device_scale_factor":1,
                    "desktop_pixel_width":1280, "desktop_pixel_height":800
                }
            }}),
        )
        .await
        .expect("start the home-owned Room Environment on worker A");
        let started_environment = &started["RoomEnvironmentUpdated"]["environment"];
        assert_eq!(started_environment["session_id"], room);
        assert_eq!(started_environment["lifecycle"], "ready");
        let environment_id = started_environment["environment_id"]
            .as_str()
            .expect("Room Environment identity")
            .to_string();
        let initial_tab_id = started_environment["focused_tab_id"]
            .as_str()
            .expect("initial stable Room Tab")
            .to_string();

        let spawned = dispatch_json(
            &fixture.home,
            json!({"SpawnAgent": {
                "session_id": &room,
                "provider": "managed-dev-stub",
                "model": "runtime-mcp-idle"
            }}),
        )
        .await
        .expect("spawn the Room agent on the home kernel");
        let home_agent_id = spawned["AgentSpawned"]["agent"]["id"]
            .as_str()
            .expect("home Room agent identity")
            .to_string();
        assert!(
            spawned["AgentSpawned"]["agent"]["remote_execution"].is_null(),
            "the matrix row must keep the agent on the home kernel"
        );

        let launched = dispatch_json(
            &fixture.home,
            json!({"LaunchProviderRun": {
                "session_id": &room,
                "agent_id": &home_agent_id,
                "adapter_key": "managed-dev-stub",
                "provider": "managed-dev-stub",
                "account_profile": "default",
                "model": "runtime-mcp-idle",
                "variant": null,
                "structured_endpoint": null,
                "provider_session_id": null,
                "native_tui": false
            }}),
        )
        .await
        .expect("launch the local Room agent provider run");
        assert!(
            launched.get("ProviderRunLaunchAccepted").is_some(),
            "expected a home-kernel provider run acceptance: {launched}"
        );
        let provider_run_id = {
            let app = fixture.home.app.lock().await;
            let agent = app
                .agents()
                .get_agent(&home_agent_id)
                .expect("home Room agent remains kernel-owned");
            assert!(agent.remote_execution().is_none());
            app.providers()
                .get_latest_run_for_agent(&room, &home_agent_id)
                .expect("provider run attached to the home Room agent")
                .id()
                .to_string()
        };
        let token = fixture
            .home
            .runtime_state
            .runtime_mcp_auth_token_for_provider_run(&provider_run_id)
            .expect("home provider runtime tool token");
        let advertised = fixture
            .home
            .runtime_state
            .runtime_tool_specs_for_auth_token(&token)
            .into_iter()
            .map(|spec| spec.name)
            .collect::<std::collections::BTreeSet<_>>();
        for tool in ["slice_open_url", "slice_browser_status", "slice_mouse"] {
            assert!(
                advertised.contains(tool),
                "home Room agent is missing {tool}"
            );
        }

        let url = "https://home-agent.remote-environment.test/";
        let opened = fixture
            .home
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_open_url", json!({"url": url}))
            .await
            .expect("home agent Browser call must route to worker A through home admission");
        assert!(opened.ok, "{:?}", opened.payload);
        assert_eq!(opened.payload["session_id"], room);
        assert_eq!(opened.payload["agent_id"], home_agent_id);
        assert_eq!(opened.payload["actor_id"], format!("agent:{home_agent_id}"));
        assert_eq!(opened.payload["browser"]["url"], url);
        let browser_action_id = opened.payload["action_id"]
            .as_str()
            .expect("home-admitted Browser action ID")
            .to_string();

        let status = fixture
            .home
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_browser_status", json!({}))
            .await
            .expect("home agent must observe worker A's Browser state");
        assert!(status.ok, "{:?}", status.payload);
        assert_eq!(status.payload["environment_id"], environment_id);
        assert_eq!(status.payload["tab_id"], initial_tab_id);
        assert_eq!(status.payload["url"], url);

        let computer = fixture
            .home
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "slice_mouse",
                json!({"action":"move","x":8,"y":8}),
            )
            .await
            .expect("home agent Computer call must reach the same worker A Environment");
        assert!(computer.ok, "{:?}", computer.payload);
        assert_eq!(computer.payload["session_id"], room);
        assert_eq!(computer.payload["environment_id"], environment_id);
        assert_eq!(computer.payload["agent_id"], home_agent_id);
        assert_eq!(
            computer.payload["actor_id"],
            format!("agent:{home_agent_id}")
        );
        assert_eq!(computer.payload["action_kind"], "pointer_move");
        let computer_action_id = computer.payload["action_id"]
            .as_str()
            .expect("home-admitted Computer action ID")
            .to_string();
        assert_eq!(
            std::fs::read_to_string(&screen_log).expect("worker A Computer command log"),
            "move 8 8\n"
        );

        let environment = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("home Room retains its worker A Environment ledger");
        assert_eq!(environment.environment_id, environment_id);
        assert_eq!(
            environment.focused_tab_id.as_deref(),
            Some(initial_tab_id.as_str())
        );
        let action_count_before_denials = environment.actions.len();
        let tab = environment
            .tabs
            .iter()
            .find(|tab| tab.tab_id == initial_tab_id)
            .expect("same stable Room Tab after Browser and Computer calls");
        assert_eq!(tab.url, url);
        for (action_id, expected_kind) in [
            (&browser_action_id, "navigate"),
            (&computer_action_id, "pointer_move"),
        ] {
            let action = environment
                .actions
                .iter()
                .find(|action| &action.action_id == action_id)
                .expect("home Room action history records the provider call");
            assert_eq!(
                action.actor_id,
                crate::session::agent_environment_actor_id(&home_agent_id)
            );
            assert_eq!(action.kind, expected_kind);
            assert_eq!(
                action.state,
                crate::session::EnvironmentActionState::Completed
            );
        }

        let binding = dispatch_json(
            &fixture.home,
            json!({"GetRoomEnvironmentSlice":{"session_id": &room}}),
        )
        .await
        .expect("read the Room's authoritative worker A Environment binding");
        let binding = &binding["RoomEnvironmentSlice"]["binding"];
        assert_eq!(binding["session_id"], room);
        assert_eq!(binding["slice_id"], "slice-1");
        assert_eq!(
            binding["owner_kernel_id"],
            fixture.home_state.config.daemon_id
        );
        assert_eq!(binding["worker_kernel_ref"], "desktop-worker");
        let display = dispatch_json(
            &fixture.home,
            json!({"GetSliceDisplayEndpoint": {
                "slice_ref":"desktop",
                "session_id": &room,
                "attachment_id": attachment_id,
                "viewer_public_key": viewer_public_key
            }}),
        )
        .await
        .expect("Room Web View must route through its worker A binding");
        let endpoint = &display["SliceDisplayEndpoint"]["endpoint"];
        assert_eq!(endpoint["slice_id"], binding["slice_id"]);
        assert_eq!(endpoint["kind"], "selkies");
        assert_eq!(endpoint["stream_protocol"], "chariox-display-v1");
        assert_eq!(
            endpoint["peer_public_key"],
            fixture._worker_state.config.relay_public_key
        );
        let stream_id = endpoint["stream_id"].as_str().expect("Web View stream ID");
        assert_eq!(
            endpoint["url"],
            format!("ws://{}/display/{stream_id}/stream", fixture.address)
        );

        let environment_worker_kernel_id = fixture._worker_state.config.daemon_id.clone();
        let environment_worker_machine_id = fixture._worker_state.config.host_machine_id.clone();
        let forged_context = crate::transport::relay_peer::RemoteExtensionInvocationContext {
            home_kernel_id: fixture.home_state.config.daemon_id.clone(),
            home_session_id: room.clone(),
            home_agent_id: home_agent_id.clone(),
            leased_agent_id: "forged-lease-for-home-agent".to_string(),
            worker_provider_run_id: "forged-provider-run".to_string(),
            worker_kernel_id: Some(environment_worker_kernel_id),
            worker_machine_id: Some(environment_worker_machine_id),
        };
        let wrong_room = send_peer_request_via_temporary_connection(
            &fixture._worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_session_id: fixture.rooms[1].clone(),
                    ..forged_context.clone()
                },
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_open_url".to_string(),
                    arguments: json!({"url":"https://wrong-room.must-not-open/"}),
                },
            },
        )
        .await
        .expect_err("worker A must not substitute a different Room's browser");
        assert!(
            wrong_room
                .to_string()
                .contains("agent does not belong to invocation session"),
            "wrong-Room access must fail at home admission: {wrong_room}"
        );
        let forged_lease = send_peer_request_via_temporary_connection(
            &fixture._worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: forged_context,
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_open_url".to_string(),
                    arguments: json!({"url":"https://forged-lease.must-not-open/"}),
                },
            },
        )
        .await
        .expect_err("a fabricated lease must not authorize a home-local agent");
        assert!(
            forged_lease
                .to_string()
                .contains("agent is not remote-backed"),
            "forged lease must fail against the kernel-owned home agent: {forged_lease}"
        );

        let after_denials = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("denied relay substitutions leave the Room Environment intact");
        assert_eq!(after_denials.environment_id, environment_id);
        assert_eq!(
            after_denials.focused_tab_id.as_deref(),
            Some(initial_tab_id.as_str())
        );
        assert_eq!(
            after_denials.actions.len(),
            action_count_before_denials,
            "denied Room and forged-lease requests must not enter action history"
        );
        assert_eq!(
            after_denials
                .tabs
                .iter()
                .find(|tab| tab.tab_id == initial_tab_id)
                .expect("same Room Tab after denials")
                .url,
            url
        );
    })
    .catch_unwind()
    .await;
    let controller_cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    let provider_cleanup = fixture
        .home
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    controller_cleanup.expect("stop worker A's Browser Controller");
    provider_cleanup.expect("stop the home Room agent provider");
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn room_browser_on_environment_worker_serves_same_worker_agent_and_web_view() {
    run_test(check_room_browser_on_environment_worker_serves_same_worker_agent_and_web_view);
}

async fn check_room_browser_on_environment_worker_serves_same_worker_agent_and_web_view() {
    let mut fixture = LiveWorker::start_configured(false, true).await;
    let (_pointer_environment, pointer_log) =
        install_room_pointer_screen_tool(&fixture._worker_state.root);
    let check = std::panic::AssertUnwindSafe(async {
        let (room, attachment_id, viewer_public_key) =
            prepare_cross_worker_room_display(&fixture).await;
        let started = dispatch_json(
            &fixture.home,
            json!({"StartRoomEnvironment": {
                "session_id": &room,
                "viewport": {
                    "css_width":1280, "css_height":800, "device_scale_factor":1,
                    "desktop_pixel_width":1280, "desktop_pixel_height":800
                }
            }}),
        )
        .await
        .expect("start the headed Room Environment on worker A");
        let started_environment = &started["RoomEnvironmentUpdated"]["environment"];
        assert_eq!(started_environment["session_id"], room);
        assert_eq!(started_environment["lifecycle"], "ready");
        let environment_id = started_environment["environment_id"]
            .as_str()
            .expect("Room Environment identity")
            .to_string();
        let initial_tab_id = started_environment["focused_tab_id"]
            .as_str()
            .expect("initial stable Room Tab")
            .to_string();

        let leased = launch_leased_room_provider(
            &fixture,
            &fixture.worker,
            "launch the Room provider on the Environment worker",
        )
        .await;
        assert!(
            leased.remote_extension_manifest.room_browser_available,
            "the home builder must grant this worker agent the Room Browser tools"
        );
        let remote_execution = fixture
            .home
            .app
            .lock()
            .await
            .agents()
            .get_agent(&leased.home_agent_id)
            .expect("home Room agent")
            .remote_execution()
            .expect("Room agent is leased to worker A")
            .clone();
        let environment_worker_kernel_id = fixture._worker_state.config.daemon_id.clone();
        let environment_slice = fixture
            .home
            .runtime_state
            .resolve_slice("desktop")
            .expect("resolve the headed Environment on worker A");
        assert_eq!(
            remote_execution.worker_kernel_id, environment_worker_kernel_id,
            "the Room agent and headed Environment must use worker A"
        );
        assert_eq!(
            environment_slice.worker_kernel_id.as_deref(),
            Some(environment_worker_kernel_id.as_str())
        );
        assert_eq!(
            remote_execution.worker_machine_id,
            environment_slice
                .worker_machine_id
                .as_deref()
                .unwrap_or_default(),
            "the Room agent and headed Environment must share worker A's machine"
        );

        let token = fixture
            .worker
            .runtime_state
            .runtime_mcp_auth_token_for_provider_run(&leased.worker_provider_run_id)
            .expect("worker A provider runtime tool token");
        let advertised = fixture
            .worker
            .runtime_state
            .runtime_tool_specs_for_auth_token(&token)
            .into_iter()
            .map(|spec| spec.name)
            .collect::<std::collections::BTreeSet<_>>();
        for tool in ["slice_open_url", "slice_browser_status", "slice_mouse"] {
            assert!(
                advertised.contains(tool),
                "leased Room agent is missing {tool}"
            );
        }

        let url = "https://same-worker.room-agent.test/";
        let opened = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_open_url", json!({"url": url}))
            .await
            .expect("worker A Browser call must pass through home Room admission");
        assert!(opened.ok, "{:?}", opened.payload);
        assert_eq!(opened.payload["session_id"], room);
        assert_eq!(opened.payload["agent_id"], leased.home_agent_id);
        assert_eq!(
            opened.payload["actor_id"],
            crate::session::agent_environment_actor_id(&leased.home_agent_id)
        );
        assert_eq!(opened.payload["browser"]["url"], url);
        let browser_action_id = opened.payload["action_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .expect("home-admitted Browser action ID")
            .to_string();

        let computer = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "slice_mouse",
                json!({"action":"move","x":8,"y":8}),
            )
            .await
            .expect("worker A Computer call must pass through home Room admission");
        assert!(computer.ok, "{:?}", computer.payload);
        assert_eq!(computer.payload["source"], "computer_controller");
        assert_eq!(computer.payload["session_id"], room);
        assert_eq!(computer.payload["agent_id"], leased.home_agent_id);
        assert_eq!(
            computer.payload["actor_id"],
            crate::session::agent_environment_actor_id(&leased.home_agent_id)
        );
        assert_eq!(computer.payload["environment_id"], environment_id);
        assert_eq!(computer.payload["action_kind"], "pointer_move");
        let computer_action_id = computer.payload["action_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .expect("home-admitted Computer action ID")
            .to_string();
        assert_eq!(
            std::fs::read_to_string(&pointer_log).expect("worker A pointer helper log"),
            "move 8 8\n"
        );

        let status = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_browser_status", json!({}))
            .await
            .expect(
                "worker A agent must read back its shared Browser state through home admission",
            );
        assert!(status.ok, "{:?}", status.payload);
        assert_eq!(status.payload["environment_id"], environment_id);
        assert_eq!(status.payload["tab_id"], initial_tab_id);
        assert_eq!(status.payload["url"], url);

        let environment = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("home Room owns the single shared action ledger");
        assert_eq!(environment.environment_id, environment_id);
        assert_eq!(
            environment.focused_tab_id.as_deref(),
            Some(initial_tab_id.as_str())
        );
        let tab = environment
            .tabs
            .iter()
            .find(|tab| tab.tab_id == initial_tab_id)
            .expect("same stable Room Tab after Browser and Computer actions");
        assert_eq!(tab.url, url);
        for (action_id, expected_kind) in [
            (&browser_action_id, "navigate"),
            (&computer_action_id, "pointer_move"),
        ] {
            let action = environment
                .actions
                .iter()
                .find(|action| &action.action_id == action_id)
                .expect("home Room ledger records the worker A action");
            assert_eq!(
                action.actor_id,
                crate::session::agent_environment_actor_id(&leased.home_agent_id)
            );
            assert_eq!(action.kind, expected_kind);
            assert_eq!(
                action.state,
                crate::session::EnvironmentActionState::Completed
            );
        }
        let action_count_before_denials = environment.actions.len();

        let browser_context = crate::transport::relay_peer::RemoteExtensionInvocationContext {
            home_kernel_id: fixture.home_state.config.daemon_id.clone(),
            home_session_id: room.clone(),
            home_agent_id: leased.home_agent_id.clone(),
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            worker_provider_run_id: leased.worker_provider_run_id.clone(),
            worker_kernel_id: Some(remote_execution.worker_kernel_id.clone()),
            worker_machine_id: Some(remote_execution.worker_machine_id.clone()),
        };
        let wrong_room = send_peer_request_via_temporary_connection(
            &fixture._worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_session_id: fixture.rooms[1].clone(),
                    ..browser_context.clone()
                },
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_open_url".to_string(),
                    arguments: json!({"url":"https://wrong-room.must-not-open/"}),
                },
            },
        )
        .await
        .expect_err("worker A must not use another Room's Browser");
        assert!(
            wrong_room
                .to_string()
                .contains("agent does not belong to invocation session"),
            "wrong-Room request must be denied at home admission: {wrong_room}"
        );
        let forged_lease = send_peer_request_via_temporary_connection(
            &fixture._worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    leased_agent_id: "forged-lease-for-worker-a-agent".to_string(),
                    ..browser_context
                },
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_open_url".to_string(),
                    arguments: json!({"url":"https://forged-lease.must-not-open/"}),
                },
            },
        )
        .await
        .expect_err("a forged lease must not authorize worker A's Room agent");
        assert!(
            forged_lease
                .to_string()
                .contains("leased agent does not match home agent binding"),
            "forged lease must be denied at home admission: {forged_lease}"
        );
        let after_denials = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("Room state after denied substitutions");
        assert_eq!(after_denials.environment_id, environment_id);
        assert_eq!(
            after_denials.focused_tab_id.as_deref(),
            Some(initial_tab_id.as_str())
        );
        assert_eq!(
            after_denials.actions.len(),
            action_count_before_denials,
            "denied requests must not mutate the home Room ledger"
        );
        assert_eq!(
            after_denials
                .tabs
                .iter()
                .find(|tab| tab.tab_id == initial_tab_id)
                .expect("same Room Tab after denied requests")
                .url,
            url
        );

        let binding = dispatch_json(
            &fixture.home,
            json!({"GetRoomEnvironmentSlice":{"session_id": &room}}),
        )
        .await
        .expect("read the Room's authoritative worker A binding");
        let binding = &binding["RoomEnvironmentSlice"]["binding"];
        assert_eq!(binding["session_id"], room);
        assert_eq!(binding["slice_id"], "slice-1");
        assert_eq!(binding["worker_kernel_ref"], "desktop-worker");
        let display = dispatch_json(
            &fixture.home,
            json!({"GetSliceDisplayEndpoint": {
                "slice_ref":"desktop",
                "session_id": &room,
                "attachment_id": attachment_id,
                "viewer_public_key": viewer_public_key
            }}),
        )
        .await
        .expect("Room Web View must resolve through its worker A binding");
        let endpoint = &display["SliceDisplayEndpoint"]["endpoint"];
        assert_eq!(endpoint["slice_id"], binding["slice_id"]);
        assert_eq!(endpoint["kind"], "selkies");
        assert_eq!(endpoint["stream_protocol"], "chariox-display-v1");
        assert_eq!(
            endpoint["peer_public_key"],
            fixture._worker_state.config.relay_public_key
        );
        let stream_id = endpoint["stream_id"].as_str().expect("Web View stream ID");
        assert_eq!(
            endpoint["url"],
            format!("ws://{}/display/{stream_id}/stream", fixture.address)
        );

        fixture
            .worker
            .app
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("stop the worker A provider before removing its worktree");
        dispatch_json(
            &fixture.home,
            json!({"DestroyAgent":{"session_id": &room, "agent_id": &leased.home_agent_id}}),
        )
        .await
        .expect("destroy the same-worker Room agent after its provider stops");
    })
    .catch_unwind()
    .await;
    let controller_cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    let provider_cleanup = fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    controller_cleanup.expect("stop the worker A Browser Controller");
    provider_cleanup.expect("stop the same-worker Room agent provider");
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn room_browser_on_environment_worker_serves_remote_agent_and_web_view() {
    run_test(check_room_browser_on_environment_worker_serves_remote_agent_and_web_view);
}

async fn check_room_browser_on_environment_worker_serves_remote_agent_and_web_view() {
    // Real kernels always serve Room event tools; verification cards answer asynchronously.
    let _tools = ScopedEnvironment::set([("CHARIOX_ROOM_AGENT_TOOLS", "1".into())]);
    let mut fixture = LiveWorker::start_configured(false, true).await;
    let (_screen_environment, screen_log) =
        install_room_pointer_screen_tool(&fixture._worker_state.root);
    let (agent_worker_state, agent_worker) = start_agent_worker(&mut fixture).await;
    let check = std::panic::AssertUnwindSafe(async {
        wait_for_agent_worker(&fixture).await;
        let (room, attachment_id, viewer_public_key) =
            prepare_cross_worker_room_display(&fixture).await;
        let started = dispatch_json(
            &fixture.home,
            json!({"StartRoomEnvironment": {
                "session_id":&room,
                "viewport": {
                    "css_width":1280, "css_height":800, "device_scale_factor":1,
                    "desktop_pixel_width":1280, "desktop_pixel_height":800
                }
            }}),
        )
        .await
        .expect("start the home-owned Room browser");
        let started_environment = &started["RoomEnvironmentUpdated"]["environment"];
        assert_eq!(started_environment["session_id"], room);
        assert_eq!(started_environment["lifecycle"], "ready");
        let environment_id = started_environment["environment_id"]
            .as_str()
            .expect("Room Environment identity")
            .to_string();
        let initial_tab_id = started_environment["focused_tab_id"]
            .as_str()
            .expect("initial focused Room Tab")
            .to_string();

        let leased = launch_leased_room_provider(
            &fixture,
            &agent_worker,
            "launch the worker provider for the cross-kernel browser drill",
        )
        .await;
        let home_agent_id = leased.home_agent_id;
        let worker_provider_run_id = leased.worker_provider_run_id;
        assert!(
            leased.remote_extension_manifest.room_browser_available,
            "the home builder must advertise its bound Room Environment to the worker"
        );
        let agent_worker_kernel_id = agent_worker.app.lock().await.config().daemon_id.clone();
        let remote_execution = {
            fixture
                .home
                .app
                .lock()
                .await
                .agents()
                .get_agent(&home_agent_id)
                .expect("home Room agent")
                .remote_execution()
                .expect("Room agent binding to worker B")
                .clone()
        };
        let environment_worker_kernel_id = fixture._worker_state.config.daemon_id.clone();
        let environment_slice = fixture
            .home
            .runtime_state
            .resolve_slice("desktop")
            .expect("resolve Room Environment slice on worker A");
        assert_eq!(
            environment_slice.worker_kernel_id.as_deref(),
            Some(environment_worker_kernel_id.as_str())
        );
        assert_eq!(remote_execution.worker_kernel_id, agent_worker_kernel_id);
        assert_ne!(
            remote_execution.worker_kernel_id, environment_worker_kernel_id,
            "worker B hosting the Room agent must differ from worker A hosting the Room browser"
        );
        assert_ne!(
            remote_execution.worker_machine_id,
            environment_slice.worker_machine_id.as_deref().unwrap_or_default(),
            "the Browser and agent worker placements must be independent"
        );
        let token = agent_worker
            .runtime_state
            .runtime_mcp_auth_token_for_provider_run(&worker_provider_run_id)
            .expect("worker provider runtime tool token");
        let advertised = agent_worker
            .runtime_state
            .runtime_tool_specs_for_auth_token(&token)
            .into_iter()
            .map(|spec| spec.name)
            .collect::<std::collections::BTreeSet<_>>();
        for tool in [
            "slice_browser_status",
            "slice_open_url",
            "slice_screenshot",
            "slice_mouse",
        ] {
            assert!(
                advertised.contains(tool),
                "leased Room agent is missing {tool}"
            );
        }
        check_bound_room_popup(&fixture, &agent_worker, &agent_worker_state, &room, &home_agent_id,
            &worker_provider_run_id, &token, &environment_id, &initial_tab_id, false).await;
        let url = "https://cross-kernel.worker-agent.test/";
        let opened = agent_worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_open_url", json!({"url":url}))
            .await
            .expect("worker B's public Browser tool reaches worker A through home admission");
        assert!(opened.ok, "{:?}", opened.payload);
        assert_eq!(opened.payload["session_id"], room);
        assert_eq!(opened.payload["agent_id"], home_agent_id);
        assert_eq!(opened.payload["actor_id"], format!("agent:{home_agent_id}"));
        let browser_action_id = opened.payload["action_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .expect("home-admitted Room Browser action ID")
            .to_string();
        assert_eq!(opened.payload["browser"]["url"], url);
        let (worker_prompt, run_state, (after_open_pty, after_open_lifecycle)) = {
            let mut app = agent_worker.app.lock().await;
            let run = app
                .providers()
                .get_run(&worker_provider_run_id)
                .expect("leased provider remains available after navigation");
            let run_state = run.state();
            let worker_session_id = run.session_id().to_string();
            let worker_agent_id = run
                .agent_instance_id()
                .expect("leased provider agent")
                .to_string();
            let worker_prompt = app
                .prompt_owner_active_prompt_for_agent_snapshot(
                    &worker_session_id,
                    &worker_agent_id,
                )
                .expect("leased worker prompt state");
            let diagnostics = provider_lifecycle_diagnostics(
                &mut app,
                &worker_provider_run_id,
                &worker_session_id,
                &worker_agent_id,
            );
            (worker_prompt, run_state, diagnostics)
        };
        assert!(
            worker_prompt
                .as_ref()
                .is_some_and(|prompt| {
                    matches!(
                        prompt.status(),
                        crate::session::PromptStatus::Dispatching
                            | crate::session::PromptStatus::Running
                    )
                }),
            "the leased worker prompt must remain active after its Room browser call; prompt={worker_prompt:?}, provider_run_state={run_state:?}, lifecycle={after_open_lifecycle}"
        );
        assert_eq!(
            run_state,
            crate::provider::ProviderRunState::Running,
            "the worker provider must remain live after its first Room browser call; lifecycle={after_open_lifecycle}"
        );
        assert!(
            matches!(after_open_pty, Ok(crate::pty::PtyProcessState::Running)),
            "the worker provider PTY must remain alive after its first Room browser call; lifecycle={after_open_lifecycle}"
        );
        let environment = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("home Room browser state");
        assert_eq!(environment.environment_id, environment_id);
        let focused_tab_id = environment
            .focused_tab_id
            .clone()
            .expect("focused shared Tab");
        assert_eq!(focused_tab_id, initial_tab_id);
        let focused_tab = environment
            .tabs
            .iter()
            .find(|tab| tab.tab_id == focused_tab_id)
            .expect("focused shared Tab in home Room");
        assert_eq!(focused_tab.url, url);
        let browser_action = environment
            .actions
            .iter()
            .find(|action| action.action_id == browser_action_id)
            .expect("home Room history records the worker Browser action");
        assert_eq!(
            browser_action.actor_id,
            crate::session::agent_environment_actor_id(&home_agent_id)
        );
        assert_eq!(
            browser_action.state,
            crate::session::EnvironmentActionState::Completed
        );

        let browser_context = crate::transport::relay_peer::RemoteExtensionInvocationContext {
            home_kernel_id: fixture.home_state.config.daemon_id.clone(),
            home_session_id: room.clone(),
            home_agent_id: home_agent_id.clone(),
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            worker_provider_run_id: worker_provider_run_id.clone(),
            worker_kernel_id: Some(remote_execution.worker_kernel_id.clone()),
            worker_machine_id: Some(remote_execution.worker_machine_id.clone()),
        };
        let wrong_room_result = send_peer_request_via_temporary_connection(
            &agent_worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_session_id: fixture.rooms[1].clone(),
                    ..browser_context.clone()
                },
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_open_url".to_string(),
                    arguments: json!({"url":"https://wrong-room.must-not-open/"}),
                },
            },
        )
        .await;
        let wrong_room_error = wrong_room_result
            .expect_err("a Room agent must not substitute another Room's browser");
        assert!(
            wrong_room_error
                .to_string()
                .contains("agent does not belong to invocation session"),
            "wrong-Room Browser call must fail at home admission: {wrong_room_error}"
        );

        let forged_worker_result = send_peer_request_via_temporary_connection(
            &fixture._worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: browser_context,
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_open_url".to_string(),
                    arguments: json!({"url":"https://forged-worker.must-not-open/"}),
                },
            },
        )
        .await;
        let forged_worker_error = forged_worker_result
            .expect_err("environment worker A must not impersonate Room agent worker B");
        assert!(
            forged_worker_error
                .to_string()
                .contains("authenticated peer does not match the current remote worker"),
            "forged worker Browser call must fail at home admission: {forged_worker_error}"
        );

        let environment_after_denials = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("Room browser remains home-owned after denied substitutions");
        assert_eq!(environment_after_denials.environment_id, environment_id);
        assert_eq!(
            environment_after_denials.focused_tab_id.as_deref(),
            Some(initial_tab_id.as_str())
        );
        assert_eq!(
            environment_after_denials
                .tabs
                .iter()
                .find(|tab| tab.tab_id == initial_tab_id)
                .expect("original Room Tab after denied substitutions")
                .url,
            url,
            "denied Room/worker contexts cannot navigate worker A's browser"
        );

        // The controller fixture accepts this hover point and does not press
        // the pointer, so the Computer action cannot navigate the test page.
        let computer = agent_worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "slice_mouse",
                json!({"action":"move","x":60,"y":35}),
            )
            .await
            .expect("worker B's public Computer tool reaches worker A through home admission");
        assert!(computer.ok, "{:?}", computer.payload);
        assert_eq!(computer.payload["source"], "computer_controller");
        assert_eq!(computer.payload["session_id"], room);
        assert_eq!(computer.payload["agent_id"], home_agent_id);
        assert_eq!(
            computer.payload["actor_id"],
            crate::session::agent_environment_actor_id(&home_agent_id)
        );
        assert_eq!(computer.payload["environment_id"], environment_id);
        assert_eq!(computer.payload["action_kind"], "pointer_move");
        let computer_action_id = computer.payload["action_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .expect("home-admitted Room Computer action ID")
            .to_string();
        assert_eq!(
            std::fs::read_to_string(&screen_log).expect("worker A Computer command log"),
            "move 60 35\n"
        );
        let after_computer = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("home Room ledger after worker B's Computer action");
        assert_eq!(after_computer.environment_id, environment_id);
        assert_eq!(
            after_computer.focused_tab_id.as_deref(),
            Some(initial_tab_id.as_str()),
            "Computer input must retain the same stable Room Tab"
        );
        let tab_after_computer = after_computer
            .tabs
            .iter()
            .find(|tab| tab.tab_id == initial_tab_id)
            .expect("worker A's original Room Tab after worker B's Computer action");
        assert_eq!(tab_after_computer.url, url);
        let computer_action = after_computer
            .actions
            .iter()
            .find(|action| action.action_id == computer_action_id)
            .expect("home Room history records worker B's Computer action");
        assert_eq!(
            computer_action.actor_id,
            crate::session::agent_environment_actor_id(&home_agent_id)
        );
        assert_eq!(computer_action.kind, "pointer_move");
        assert_eq!(
            computer_action.state,
            crate::session::EnvironmentActionState::Completed
        );

        let status = agent_worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_browser_status", json!({}))
            .await;
        let status = match status {
            Ok(status) => status,
            Err(error) => {
                let (prompt, run_state) = {
                    let mut app = agent_worker.app.lock().await;
                    match app.providers().get_run(&worker_provider_run_id) {
                        Ok(run) => {
                            let prompt = run.agent_instance_id().map(|worker_agent_id| {
                                app.prompt_owner_active_prompt_for_agent_snapshot(
                                    run.session_id(),
                                    worker_agent_id,
                                )
                                .map_err(|lookup_error| lookup_error.to_string())
                            });
                            let (_, diagnostics) = provider_lifecycle_diagnostics(
                                &mut app,
                                &worker_provider_run_id,
                                run.session_id(),
                                run.agent_instance_id().unwrap_or_default(),
                            );
                            (
                                format!("{prompt:?}; lifecycle={diagnostics}"),
                                format!("{:?}", run.state()),
                            )
                        }
                        Err(lookup_error) => (
                            "unavailable because provider lookup failed".to_string(),
                            format!("provider lookup failed: {lookup_error}"),
                        ),
                    }
                };
                panic!(
                    "leased agent reads the same Tab after navigation: {error}; after_open_prompt={worker_prompt:?}, after_open_provider_run={run_state:?}, after_open_lifecycle={after_open_lifecycle}, after_failed_status_prompt={prompt:?}, after_failed_status_provider_run={run_state:?}"
                );
            }
        };
        assert!(status.ok, "{:?}", status.payload);
        assert_eq!(status.payload["environment_id"], environment_id);
        assert_eq!(
            status.payload["tab_id"], focused_tab_id,
            "{:?}",
            status.payload
        );
        assert_eq!(status.payload["url"], url);
        let environment_binding = dispatch_json(
            &fixture.home,
            json!({"GetRoomEnvironmentSlice":{"session_id":&room}}),
        )
        .await
        .expect("read the Room's authoritative browser worker binding");
        let binding = &environment_binding["RoomEnvironmentSlice"]["binding"];
        assert_eq!(binding["session_id"], room);
        assert_eq!(binding["slice_id"], "slice-1");
        assert_eq!(binding["worker_kernel_ref"], "desktop-worker");
        let display = dispatch_json(
            &fixture.home,
            json!({"GetSliceDisplayEndpoint": {
                "slice_ref":"desktop",
                "session_id":&room,
                "attachment_id":attachment_id,
                "viewer_public_key":viewer_public_key
            }}),
        )
        .await
        .expect("open the Web View for the Room's bound headed Environment");
        let endpoint = &display["SliceDisplayEndpoint"]["endpoint"];
        assert_eq!(endpoint["slice_id"], binding["slice_id"]);
        assert_eq!(endpoint["kind"], "selkies");
        assert_eq!(endpoint["stream_protocol"], "chariox-display-v1");
        assert_eq!(
            endpoint["peer_public_key"],
            fixture._worker_state.config.relay_public_key
        );
        let stream_id = endpoint["stream_id"].as_str().expect("Web View stream ID");
        assert_eq!(
            endpoint["url"],
            format!("ws://{}/display/{stream_id}/stream", fixture.address)
        );
        assert!(
            agent_worker
                .runtime_state
                .room_environment_snapshot(&room)
                .is_err(),
            "the leased worker cannot create a second Room authority",
        );
        check_bound_room_popup_gates(&fixture, &agent_worker, &room, &home_agent_id, &token, &environment_id).await;
        let current = fixture.home.runtime_state.room_environment_snapshot(&room).unwrap();
        let final_tab = current.tabs.iter().find(|tab| tab.app.is_none()).expect("remaining Room browser Tab").tab_id.clone();
        check_bound_room_popup(&fixture, &agent_worker, &agent_worker_state, &room,
            &home_agent_id, &worker_provider_run_id, &token, &environment_id, &final_tab, true).await;
        check_bound_room_popup_custom_replay(&fixture, &agent_worker, &agent_worker_state,
            &room, &home_agent_id, &worker_provider_run_id, &token, &environment_id).await;
        agent_worker
            .app
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("stop the leased provider before removing its worktree");
        dispatch_json(
            &fixture.home,
            json!({"DestroyAgent":{"session_id":room,"agent_id":home_agent_id}}),
        )
        .await
        .expect("destroy the leased agent after its provider stops");
    })
    .catch_unwind()
    .await;
    let controller_cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    let provider_cleanup = agent_worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    controller_cleanup.expect("stop the environment browser controller");
    provider_cleanup.expect("stop the leased provider");
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
}

pub(super) async fn prepare_cross_worker_room_display(
    fixture: &LiveWorker,
) -> (String, String, String) {
    dispatch_json(
        &fixture.home,
        json!({"CreateSlice": {
            "name":"desktop",
            "base":"clean",
            "display_mode":"headed",
            "display_backend":"selkies",
            "worker_kernel_ref":"desktop-worker"
        }}),
    )
    .await
    .expect("create headed Room environment slice on worker A");
    let slices = fixture.home.app.lock().await.slices().clone();
    slices
        .set_relay_endpoint(
            "desktop",
            Some(crate::slice::SliceRelayEndpoint {
                url: format!("ws://{}", fixture.address),
                private: false,
            }),
            1,
        )
        .expect("set the environment worker relay endpoint");
    slices
        .set_worker_presence(
            "desktop",
            Some("environment-worker".to_string()),
            Some("slice:slice-1".to_string()),
            vec!["managed-dev-stub".to_string()],
            crate::session::unix_epoch_ms(),
        )
        .expect("place the headed Room environment on worker A");
    slices
        .set_status(
            "desktop",
            crate::slice::SliceStatus::Running,
            crate::session::unix_epoch_ms(),
        )
        .expect("mark the headed Room environment running on worker A");

    let room = fixture.rooms[0].clone();
    dispatch_bind_room(
        &fixture.home,
        json!({"BindRoomEnvironmentSlice": {
            "session_id":&room,
            "slice_ref":"desktop"
        }}),
    )
    .await
    .expect("bind the Room browser authority to worker A");
    let attached = dispatch_json(
        &fixture.home,
        json!({"AttachToSession": {
            "session_id":&room,
            "client_id":"local-viewer",
            "capability_level":"FullTerminal"
        }}),
    )
    .await
    .expect("attach the viewer to the Room for Web View");
    let attachment_id = attached["SessionAttached"]["attachment"]["id"]
        .as_str()
        .expect("Room viewer attachment ID")
        .to_string();
    let viewer_private_key = crate::transport::relay_crypto::generate_private_key_base64();
    let viewer_public_key =
        crate::transport::relay_crypto::public_key_from_private_key_base64(&viewer_private_key)
            .expect("Room viewer public key");
    (room, attachment_id, viewer_public_key)
}

#[test]
fn leased_room_without_home_environment_is_not_advertised_or_dispatched() {
    run_test(check_leased_room_without_home_environment_is_not_advertised_or_dispatched);
}

async fn check_leased_room_without_home_environment_is_not_advertised_or_dispatched() {
    let mut fixture = LiveWorker::start().await;
    let (_agent_worker_state, agent_worker) = start_agent_worker(&mut fixture).await;
    let check = std::panic::AssertUnwindSafe(async {
        wait_for_agent_worker(&fixture).await;
        let leased = launch_leased_room_provider(
            &fixture,
            &agent_worker,
            "launch a worker provider without a home Room Environment",
        )
        .await;
        assert!(
            !leased.remote_extension_manifest.room_browser_available,
            "the real home builder must omit browser capability without an Environment"
        );

        let token = agent_worker
            .runtime_state
            .runtime_mcp_auth_token_for_provider_run(&leased.worker_provider_run_id)
            .expect("leased provider runtime tool token");
        let advertised = agent_worker
            .runtime_state
            .runtime_tool_specs_for_auth_token(&token)
            .into_iter()
            .map(|spec| spec.name)
            .collect::<std::collections::BTreeSet<_>>();
        for spec in crate::transport::runtime_tools::slice_runtime_tool_specs() {
            assert!(
                !advertised.contains(&spec.name),
                "leased provider advertised {} without a home Environment",
                spec.name
            );
        }

        let error = agent_worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "slice_open_url",
                json!({"url":"https://no-home-environment.test/"}),
            )
            .await
            .expect_err("direct dispatch must fail closed when the home Room has no Environment");
        assert!(
            error
                .to_string()
                .contains("home Room has no reserved browser slice"),
            "dispatch must reach the home denial instead of running a local slice fallback: {error}"
        );
    })
    .catch_unwind()
    .await;
    let provider_cleanup = agent_worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    provider_cleanup.expect("stop the leased provider after capability denials");
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn forwarded_room_browser_rejects_wrong_authenticated_worker() {
    run_test(check_forwarded_room_browser_rejects_wrong_authenticated_worker);
}

#[test]
fn forwarded_room_browser_rejects_correct_worker_with_stale_provider_binding() {
    run_test(check_forwarded_room_browser_rejects_correct_worker_with_stale_provider_binding);
}

async fn check_forwarded_room_browser_rejects_correct_worker_with_stale_provider_binding() {
    let mut fixture = LiveWorker::start().await;
    let (agent_worker_state, agent_worker) = start_agent_worker(&mut fixture).await;
    let check = std::panic::AssertUnwindSafe(async {
        wait_for_agent_worker(&fixture).await;
        let leased = launch_leased_room_provider(
            &fixture,
            &agent_worker,
            "launch a worker provider before testing a stale binding",
        )
        .await;
        let remote_execution = {
            let app = fixture.home.app.lock().await;
            app.agents()
                .get_agent(&leased.home_agent_id)
                .expect("home leased agent")
                .remote_execution()
                .expect("home agent has an authoritative worker binding")
                .clone()
        };
        assert_eq!(
            remote_execution.active_worker_provider_run_id.as_deref(),
            Some(leased.worker_provider_run_id.as_str()),
            "the home binding must be current before sending a stale request"
        );

        let result = send_peer_request_via_temporary_connection(
            &agent_worker_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_kernel_id: fixture.home_state.config.daemon_id.clone(),
                    home_session_id: fixture.rooms[0].clone(),
                    home_agent_id: leased.home_agent_id.clone(),
                    leased_agent_id: remote_execution.leased_agent_id.clone(),
                    worker_provider_run_id: "stale-worker-provider-run".to_string(),
                    worker_kernel_id: Some(remote_execution.worker_kernel_id.clone()),
                    worker_machine_id: Some(remote_execution.worker_machine_id.clone()),
                },
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_browser_status".to_string(),
                    arguments: json!({}),
                },
            },
        )
        .await;
        let error = result.expect_err(
            "the correctly authenticated worker must not dispatch with a stale provider binding",
        );
        assert!(
            error
                .to_string()
                .contains("worker provider run does not match active remote agent binding"),
            "the home authorizer must reject the stale run binding: {error}"
        );
    })
    .catch_unwind()
    .await;
    let provider_cleanup = agent_worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    provider_cleanup.expect("stop the leased provider after stale-binding denial");
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
}

fn provider_lifecycle_diagnostics(
    app: &mut crate::app::DaemonApp,
    provider_run_id: &str,
    session_id: &str,
    agent_id: &str,
) -> (
    Result<crate::pty::PtyProcessState, crate::error::DaemonError>,
    String,
) {
    let original_run = app.providers().get_run(provider_run_id).ok();
    let runtime_mcp_token_present = original_run
        .as_ref()
        .and_then(|run| run.runtime_mcp_auth_token())
        .is_some();
    let terminal_diagnostic = original_run
        .as_ref()
        .and_then(|run| run.terminal_diagnostic());
    let pty_state = app.pty_mut().poll_process_state(provider_run_id);
    let latest_agent_run = app
        .providers()
        .get_latest_run_for_agent(session_id, agent_id)
        .map(|run| format!("{}:{:?}", run.id(), run.state()));
    let diagnostics = format!(
        "runtime_mcp_token_present={runtime_mcp_token_present}, pty_state={pty_state:?}, terminal_diagnostic={terminal_diagnostic:?}, latest_agent_run={latest_agent_run:?}"
    );
    (pty_state, diagnostics)
}

async fn check_forwarded_room_browser_rejects_wrong_authenticated_worker() {
    let mut fixture = LiveWorker::start().await;
    let (_agent_worker_state, agent_worker) = start_agent_worker(&mut fixture).await;
    wait_for_agent_worker(&fixture).await;
    let leased =
        launch_leased_room_provider(&fixture, &agent_worker, "wrong worker admission fixture")
            .await;
    let binding = fixture
        .home
        .app
        .lock()
        .await
        .agents()
        .get_agent(&leased.home_agent_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .clone();
    let result = send_peer_request_via_temporary_connection(
        &fixture._worker_state.config,
        ClientTarget {
            daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
            context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                home_kernel_id: fixture.home_state.config.daemon_id.clone(),
                home_session_id: fixture.rooms[0].clone(),
                home_agent_id: leased.home_agent_id,
                leased_agent_id: binding.leased_agent_id,
                worker_provider_run_id: leased.worker_provider_run_id,
                worker_kernel_id: Some(binding.worker_kernel_id),
                worker_machine_id: Some(binding.worker_machine_id),
            },
            call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                tool_name: "slice_browser_status".to_string(),
                arguments: json!({}),
            },
        },
    )
    .await;
    let cleanup = agent_worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    cleanup.expect("stop the actual leased provider after wrong-worker admission");

    let error = result.expect_err("a different authenticated worker must be rejected");
    assert!(
        error
            .to_string()
            .contains("authenticated peer does not match the current remote worker"),
        "the home dispatch must reject the wrong bound worker: {error}"
    );
}

struct LeasedRoomProvider {
    home_agent_id: String,
    worker_provider_run_id: String,
    remote_extension_manifest: crate::extension::RemoteExtensionManifest,
}

async fn start_agent_worker(fixture: &mut LiveWorker) -> (TestState, Arc<CommandRouter>) {
    let mut agent_worker_state = TestState::new();
    agent_worker_state.config.relay_url = fixture.home_state.config.relay_url.clone();
    agent_worker_state.config.relay_token = fixture.home_state.config.relay_token.clone();
    agent_worker_state.config.relay_heartbeat_ms = 50;
    agent_worker_state.config.daemon_id = "agent-worker".to_string();
    agent_worker_state.config.host_machine_id = "agent-worker-machine".to_string();
    let agent_worker = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(
            DaemonApp::bootstrap(agent_worker_state.config.clone())
                .expect("agent worker bootstrap"),
        )),
        2,
    ));
    let agent_relay_state = agent_worker.app.lock().await.relay_client_state();
    fixture.tasks.push(tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router(
            Arc::clone(&agent_worker),
            agent_relay_state,
            fixture.shutdown.subscribe(),
        ),
    ));
    (agent_worker_state, agent_worker)
}

async fn wait_for_agent_worker(fixture: &LiveWorker) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if send_peer_request_via_temporary_connection(
                &fixture.home_state.config,
                ClientTarget {
                    daemon_id: Some("agent-worker".to_string()),
                    daemon_alias: None,
                },
                RelayPeerRequest::Ping {
                    value: "ready".to_string(),
                },
            )
            .await
            .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("independent agent worker joins the relay");
}

async fn launch_leased_room_provider(
    fixture: &LiveWorker,
    agent_worker: &Arc<CommandRouter>,
    prompt: &str,
) -> LeasedRoomProvider {
    let room = fixture.rooms[0].clone();
    let worker_kernel_id = agent_worker.app.lock().await.config().daemon_id.clone();
    // The TestState root owns this temporary worker checkout after the relay stops.
    let placement = json!({
        "target_directory": fixture.home_state.root.join("leased-browser-agent-worktree"),
        "from_ref": "HEAD",
    });
    // The idle stub prints nothing, so the worker's quiet-output settlement can
    // never end the retained turn while the cross-kernel tools are still running.
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent": {
            "session_id":room, "provider":"managed-dev-stub", "model":"native-tui-idle",
            "kernel_ref":worker_kernel_id, "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn a leased Room agent on a different kernel");
    let home_agent_id = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .expect("home agent ID")
        .to_string();
    let remote_extension_manifest = {
        let app = fixture.home.app.lock().await;
        let agent = app.agents().get_agent(&home_agent_id).expect("home agent");
        app.remote_extension_manifest_for_agent(&agent)
            .expect("build the Room browser capability from home state")
    };
    // MP-08/MP-11: retain the home turn so catalog updates cannot treat this
    // live worker as idle and reload its provider while the next tool is admitted.
    let attached = dispatch_json(
        &fixture.home,
        json!({"AttachToSession": {
            "session_id": room, "client_id": "leased-room-provider",
            "capability_level": "FullTerminal"
        }}),
    )
    .await
    .expect("attach the prompt origin to the home Room");
    let attachment_id = attached["SessionAttached"]["attachment"]["id"]
        .as_str()
        .expect("home attachment ID");
    dispatch_json(
        &fixture.home,
        json!({"SubmitPrompt": {
            "session_id": room, "attachment_id": attachment_id,
            "target_agent_id": home_agent_id, "prompt": prompt
        }}),
    )
    .await
    .expect("launch the leased provider through the home prompt path");
    let worker_provider_run_id = timeout(Duration::from_secs(10), async {
        loop {
            if let Some(run_id) = fixture
                .home
                .app
                .lock()
                .await
                .agents()
                .get_agent(&home_agent_id)
                .expect("home agent")
                .remote_execution()
                .and_then(|binding| binding.active_worker_provider_run_id.clone())
            {
                break run_id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("home records the active worker provider run");

    LeasedRoomProvider {
        home_agent_id,
        worker_provider_run_id,
        remote_extension_manifest,
    }
}

#[test]
fn worker_computer_tools_use_home_room_authority() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let _env_guard = crate::env_lock::lock();
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("computer tools test runtime")
                .block_on(worker_computer_tools_scenario());
        })
        .expect("computer tools test thread")
        .join()
        .expect("computer tools test thread should not panic");
}

async fn worker_computer_tools_scenario() {
    let mut fixture = LiveWorker::start_configured_with_home_vault(
        false,
        true,
        Some(crate::config::CredentialVaultBackend::ProcessMemory),
        true,
    )
    .await;
    let check = std::panic::AssertUnwindSafe(check_worker_computer_tools(&mut fixture))
        .catch_unwind()
        .await;
    let controller_cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    let provider_cleanup = fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true);
    fixture.stop().await;
    controller_cleanup.expect("stop worker controller after computer tools test");
    provider_cleanup.expect("stop worker provider after computer tools test");
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
}

async fn check_worker_computer_tools(fixture: &mut LiveWorker) {
    const SECRET: &str = "remote-room-computer-secret-canary";
    let mut screenshot_bytes = vec![0_u8; 131_079];
    for (index, byte) in screenshot_bytes.iter_mut().enumerate() {
        *byte = (index % 251) as u8;
    }
    screenshot_bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let screen_tool = fixture._worker_state.root.join("computer-tools-screen.sh");
    let screen_log = fixture._worker_state.root.join("computer-tools-screen.log");
    let screenshot = fixture._worker_state.root.join("computer-tools-screen.png");
    std::fs::write(&screenshot, &screenshot_bytes).expect("computer screenshot fixture");
    std::fs::write(
        &screen_tool,
        "#!/bin/sh\nset -eu\ncase \"${1:-}\" in protected-*) python3 -c 'import json,sys; p=json.load(sys.stdin); assert not p[\"unknown\"]; assert p[\"targets\"] or not p[\"values\"]' ;; esac\ncase \"${1:-}\" in\n  status)\n    printf 'available=true\\ndisplay=:99\\nscreen=1024x600\\nviewer=http://127.0.0.1:6080/vnc.html\\nmode=desktop\\n'\n    printf 'worker-viewer=http://127.0.0.1:6080/vnc.html\\n' >&2\n    ;;\n  protected-screenshot)\n    cp \"$CHARIOX_REMOTE_ROOM_SCREENSHOT\" \"$2\"\n    ;;\n  protected-ocr)\n    printf 'Grüße 世界\\nShared Computer\\n'\n    ;;\n  protected-find-text)\n    if [ \"${2:-}\" = 'Shared Computer' ]; then\n      printf '%s\\n' '{\"text\":\"Shared Computer\",\"left\":320,\"top\":200,\"width\":240,\"height\":40,\"center_x\":440,\"center_y\":220}'\n    else\n      printf 'null\\n'\n      exit 1\n    fi\n    ;;\n  computer-secret-target)\n    printf '%s\\n' '{\"focus_window\":101,\"active_window\":100,\"geometry\":[20,30,200,40],\"window_geometry\":[0,0,800,600]}'\n    ;;\n  computer-secret-paste-stdin)\n    input=$(cat)\n    [ \"$input\" = \"$CHARIOX_REMOTE_ROOM_COMPUTER_SECRET\" ]\n    printf 'computer-secret-input-ok\\n' >> \"$CHARIOX_REMOTE_ROOM_COMPUTER_LOG\"\n    ;;\n  computer-type-stdin|computer-key-stdin|computer-clipboard-write-stdin)\n    input=$(cat)\n    printf '%s|%s\\n' \"$*\" \"$input\" >> \"$CHARIOX_REMOTE_ROOM_COMPUTER_LOG\"\n    ;;\n  *)\n    printf '%s\\n' \"$*\" >> \"$CHARIOX_REMOTE_ROOM_COMPUTER_LOG\"\n    ;;\nesac\n",
    )
    .expect("computer secret screen helper");
    let multi_match_tool = fixture
        ._worker_state
        .root
        .join("computer-tools-multi-match-screen.sh");
    std::fs::write(
        &multi_match_tool,
        "#!/bin/sh\nset -eu\nif [ \"${1:-}\" = 'protected-find-text' ] && [ \"${2:-}\" = 'Shared Computer' ] && [ \"$#\" -eq 2 ]; then\n  python3 -c 'import json,sys; p=json.load(sys.stdin); assert not p[\"unknown\"]; assert p[\"targets\"] or not p[\"values\"]'\n  printf '%s\\n' '{\"text\":\"Shared Computer\",\"left\":320,\"top\":200,\"width\":240,\"height\":40,\"center_x\":440,\"center_y\":220}'\n  printf '%s\\n' '{\"text\":\"Shared Computer\",\"left\":800,\"top\":400,\"width\":480,\"height\":80,\"center_x\":1040,\"center_y\":440}'\n  exit 0\nfi\nexec \"$CHARIOX_TEST_BASE_SCREEN_TOOL\" \"$@\"\n",
    )
    .expect("computer multi-match screen helper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for tool in [&screen_tool, &multi_match_tool] {
            std::fs::set_permissions(tool, std::fs::Permissions::from_mode(0o700))
                .expect("computer screen helper permissions");
        }
    }
    let _environment = ScopedEnvironment::set([
        ("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1".into()),
        ("CHARIOX_REMOTE_ROOM_COMPUTER_SECRET", SECRET.into()),
        (
            "CHARIOX_REMOTE_ROOM_COMPUTER_LOG",
            screen_log.as_os_str().to_os_string(),
        ),
        (
            "CHARIOX_REMOTE_ROOM_SCREENSHOT",
            screenshot.as_os_str().to_os_string(),
        ),
        (
            "CHARIOX_SLICE_SCREEN_TOOL",
            multi_match_tool.as_os_str().to_os_string(),
        ),
        (
            "CHARIOX_TEST_BASE_SCREEN_TOOL",
            screen_tool.as_os_str().to_os_string(),
        ),
    ]);
    crate::credential::CharioxCredentialRegistry::user()
        .expect("isolated credential registry")
        .upsert(crate::config::UserCredentialConfig {
            id: "remote-desktop-login".to_string(),
            description: None,
            source: crate::config::UserCredentialSourceConfig::Env {
                name: "CHARIOX_REMOTE_ROOM_COMPUTER_SECRET".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![crate::config::UserCredentialUse::Computer],
            injection: crate::config::UserCredentialInjectionConfig::Computer,
            metadata: None,
        })
        .expect("register the isolated computer credential");

    fixture.create_slice().await;
    fixture
        .home
        .app
        .lock()
        .await
        .slices()
        .set_status(
            "desktop",
            crate::slice::SliceStatus::Running,
            crate::session::unix_epoch_ms(),
        )
        .expect("test slice running");
    let room = fixture.rooms[0].clone();
    dispatch_bind_room(
        &fixture.home,
        json!({"BindRoomEnvironmentSlice": {
            "session_id":room, "slice_ref":"desktop"
        }}),
    )
    .await
    .expect("bind the home Room to its worker slice");
    dispatch_json(
        &fixture.home,
        json!({"StartRoomEnvironment": {
            "session_id":room, "viewport": {
                "css_width":1280, "css_height":800, "device_scale_factor":1,
                "desktop_pixel_width":1280, "desktop_pixel_height":800
            }
        }}),
    )
    .await
    .expect("start the home-owned Room environment");

    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent": {
            "session_id":room, "provider":"managed-dev-stub", "model":"native-tui-idle",
            "slice_ref":"desktop", "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn a leased Room agent on the worker");
    let home_agent_id = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .expect("home agent id")
        .to_string();
    let leased_agent_id = spawned["AgentSpawned"]["agent"]["remote_execution"]["leased_agent_id"]
        .as_str()
        .expect("leased agent id")
        .to_string();
    let remote_execution: crate::agent::RemoteAgentBinding =
        serde_json::from_value(spawned["AgentSpawned"]["agent"]["remote_execution"].clone())
            .expect("remote execution binding");
    let (worker_relay_config, expected_profile) = {
        let app = fixture.home.app.lock().await;
        let agent = app
            .agents()
            .get_agent(&home_agent_id)
            .expect("home agent should remain available");
        (
            app.relay_config_for_remote_execution(&remote_execution),
            crate::transport::relay_peer::RelayAgentExecutionProfile::from(&agent),
        )
    };
    let response = send_peer_request_via_temporary_connection(
        &worker_relay_config,
        ClientTarget {
            daemon_id: Some(remote_execution.worker_kernel_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::LaunchLeasedNativeProviderRun {
            leased_agent_id,
            adapter_key: "managed-dev-stub".to_string(),
            provider: "managed-dev-stub".to_string(),
            account_profile: expected_profile.account_profile,
            model: "native-tui-idle".to_string(),
            variant: None,
            structured_endpoint: None,
            native_server_password: None,
            provider_session_id: None,
            required_mcps: Vec::new(),
            remote_extension_manifest: Default::default(),
        },
    )
    .await
    .expect("launch the worker provider through the relay");
    let RelayPeerResponse::LeasedNativeProviderRunLaunched { provider_run } = response else {
        panic!("unexpected leased provider response: {response:?}")
    };
    let worker_provider_run_id = provider_run.id().to_string();
    fixture
        .home
        .app
        .lock()
        .await
        .agents()
        .set_remote_execution_active_worker_provider_run_id(
            &home_agent_id,
            Some(worker_provider_run_id.clone()),
        )
        .expect("record the active worker provider run");
    let worker_session_id = fixture
        .worker
        .app
        .lock()
        .await
        .providers()
        .get_run(&worker_provider_run_id)
        .expect("worker provider run")
        .session_id()
        .to_string();
    let token = fixture
        .worker
        .runtime_state
        .runtime_mcp_auth_token_for_provider_run(&worker_provider_run_id)
        .expect("worker provider runtime MCP token");
    let actions_before_observations = fixture
        .home
        .runtime_state
        .room_environment_snapshot(&room)
        .expect("home Room before provider observations")
        .actions
        .len();

    let input_token = token.clone();
    assert!(fixture
        .worker
        .runtime_state
        .runtime_tool_specs_for_auth_token(&token)
        .iter()
        .any(|spec| spec.name == "slice_screenshot"));
    assert!(fixture
        .worker
        .runtime_state
        .runtime_tool_specs_for_auth_token(&token)
        .iter()
        .any(|spec| spec.name == "slice_screen_status"));
    let screen_status = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_screen_status",
            json!({
                "session_id": fixture.rooms[1],
                "slice_id": "forged-slice"
            }),
        )
        .await
        .expect("worker provider screen status should use home Room authority");
    assert!(screen_status.ok, "{:?}", screen_status.payload);
    assert_eq!(screen_status.payload["source"], "computer_controller");
    assert_eq!(screen_status.payload["session_id"], room);
    assert_eq!(screen_status.payload["slice_id"], "slice-1");
    assert_eq!(screen_status.payload["agent_id"], home_agent_id);
    assert_eq!(screen_status.payload["available"], true);
    assert_eq!(screen_status.payload["screen"], "1280x800");
    assert_eq!(
        screen_status.payload["canonical_viewport"],
        json!({
            "css_width":1280,
            "css_height":800,
            "device_scale_factor":1,
            "desktop_pixel_width":1280,
            "desktop_pixel_height":800,
            "revision":1,
            "last_actor_id":Value::Null,
        })
    );
    assert_eq!(screen_status.payload["mode"], "desktop");
    assert_eq!(screen_status.payload["viewer"], Value::Null);
    assert_eq!(screen_status.payload["stdout"], Value::Null);
    assert_eq!(screen_status.payload["stderr"], Value::Null);
    assert!(!screen_status.payload.to_string().contains("127.0.0.1:6080"));
    assert_eq!(
        screen_status.payload["viewer_access"],
        "client_attachment_required"
    );
    assert!(fixture
        .worker
        .runtime_state
        .runtime_tool_specs_for_auth_token(&token)
        .iter()
        .any(|spec| spec.name == "slice_ocr"));
    let ocr = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(&token, "slice_ocr", json!({}))
        .await
        .expect("worker provider OCR should use home Room authority");
    assert!(ocr.ok, "{:?}", ocr.payload);
    assert_eq!(ocr.payload["source"], "computer_controller");
    assert_eq!(ocr.payload["session_id"], room);
    assert_eq!(ocr.payload["slice_id"], "slice-1");
    assert_eq!(ocr.payload["agent_id"], home_agent_id);
    assert_eq!(ocr.payload["text"], "Grüße 世界\nShared Computer");
    assert_eq!(ocr.payload["stdout"], Value::Null);
    assert_eq!(ocr.payload["stderr"], Value::Null);
    assert!(fixture
        .worker
        .runtime_state
        .runtime_tool_specs_for_auth_token(&token)
        .iter()
        .any(|spec| spec.name == "slice_find_text"));
    let found = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_find_text",
            json!({"query":"Shared Computer"}),
        )
        .await
        .expect("worker provider text lookup should use home Room authority");
    assert!(found.ok, "{:?}", found.payload);
    assert_eq!(found.payload["source"], "computer_controller");
    assert_eq!(found.payload["session_id"], room);
    assert_eq!(found.payload["slice_id"], "slice-1");
    assert_eq!(found.payload["agent_id"], home_agent_id);
    assert_eq!(found.payload["match"]["text"], "Shared Computer");
    assert_eq!(found.payload["match"]["left"], 320);
    assert_eq!(found.payload["match"]["top"], 200);
    assert_eq!(found.payload["match"]["width"], 240);
    assert_eq!(found.payload["match"]["height"], 40);
    assert_eq!(found.payload["match"]["center_x"], 440);
    assert_eq!(found.payload["match"]["center_y"], 220);
    assert_eq!(found.payload["match_count"], 2);
    assert_eq!(
        found.payload["matches"],
        json!([
            {
                "text":"Shared Computer",
                "left":320,
                "top":200,
                "width":240,
                "height":40,
                "center_x":440,
                "center_y":220
            },
            {
                "text":"Shared Computer",
                "left":800,
                "top":400,
                "width":480,
                "height":80,
                "center_x":1040,
                "center_y":440
            }
        ])
    );
    assert_eq!(found.payload["stdout"], Value::Null);
    assert_eq!(found.payload["stderr"], Value::Null);
    let missing = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_find_text",
            json!({"query":"not visible"}),
        )
        .await
        .expect("a text miss is a completed observation");
    assert!(!missing.ok);
    assert_eq!(missing.payload["source"], "computer_controller");
    assert_eq!(missing.payload["match"], Value::Null);
    assert_eq!(missing.payload["match_count"], 0);
    assert_eq!(missing.payload["matches"], json!([]));
    for query in ["   ".to_string(), "x".repeat(4097)] {
        let error = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "slice_find_text",
                json!({"query":query}),
            )
            .await
            .expect_err("invalid text lookup query must fail before worker execution");
        assert!(
            error
                .to_string()
                .contains("query must contain between 1 and 4096 UTF-8 bytes"),
            "unexpected text lookup validation error: {error}"
        );
    }
    let observed = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_screenshot",
            json!({
                "return_image_base64": true,
                "session_id": fixture.rooms[1],
                "slice_id": "forged-slice",
                "path": "/tmp/forged-provider-path.png"
            }),
        )
        .await
        .expect("worker provider screenshot should use home Room authority");
    assert!(observed.ok, "{:?}", observed.payload);
    assert_eq!(observed.payload["source"], "computer_controller");
    assert_eq!(observed.payload["session_id"], room);
    assert_eq!(observed.payload["slice_id"], "slice-1");
    assert_eq!(observed.payload["agent_id"], home_agent_id);
    assert_eq!(observed.payload["mime_type"], "image/png");
    assert_eq!(observed.payload["image_path"], Value::Null);
    assert!(observed.payload["artifact_id"].as_str().is_some());
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(
                observed.payload["image_base64"]
                    .as_str()
                    .expect("inline provider screenshot"),
            )
            .expect("provider screenshot Base64"),
        screenshot_bytes,
    );
    let screenshot_artifact_id = observed.payload["artifact_id"]
        .as_str()
        .expect("provider screenshot artifact ID");
    let artifact_ocr = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_ocr",
            json!({"artifact_id":screenshot_artifact_id}),
        )
        .await
        .expect("worker provider OCR should validate the opaque artifact and recapture protected pixels");
    assert!(artifact_ocr.ok, "{:?}", artifact_ocr.payload);
    assert_eq!(artifact_ocr.payload["source"], "computer_controller");
    assert_eq!(artifact_ocr.payload["text"], "Grüße 世界\nShared Computer");
    let unknown_artifact = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_ocr",
            json!({"artifact_id":"unknown-artifact"}),
        )
        .await
        .expect_err("OCR must reject an unknown Room screenshot artifact");
    assert!(
        unknown_artifact
            .to_string()
            .contains("artifact was not found"),
        "unexpected OCR artifact error: {unknown_artifact}"
    );
    let foreign_screenshot = fixture._worker_state.root.join("foreign-room-screen.png");
    let mut foreign_screenshot_bytes = screenshot_bytes.clone();
    *foreign_screenshot_bytes
        .last_mut()
        .expect("foreign screenshot fixture has bytes") ^= 1;
    std::fs::write(&foreign_screenshot, foreign_screenshot_bytes)
        .expect("write foreign Room screenshot fixture");
    let foreign_store = crate::artifacts::OperationalArtifactStore::open(
        fixture._worker_state.config.operational_artifact_root(),
        fixture
            ._worker_state
            .config
            .operational_artifact_index_path(),
    )
    .expect("open worker artifact store for foreign Room fixture");
    let foreign_artifact = foreign_store
        .store_existing_file(crate::artifacts::StoreArtifactRequest {
            source_path: foreign_screenshot,
            display_name: "foreign-room.png".to_string(),
            source_kind: "room_environment_screenshot".to_string(),
            media_type: Some("image/png".to_string()),
            enqueue_archive: false,
            session_id: Some(fixture.rooms[1].clone()),
            attachment_id: None,
            workspace_id: None,
            worktree_path: None,
            metadata: std::collections::BTreeMap::from([(
                "slice_id".to_string(),
                json!("slice-1"),
            )]),
        })
        .expect("store foreign Room screenshot fixture");
    let foreign_artifact_error = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_ocr",
            json!({"artifact_id":foreign_artifact.artifact_id}),
        )
        .await
        .expect_err("OCR must reject an artifact from another Room");
    assert!(
        foreign_artifact_error
            .to_string()
            .contains("does not belong to this Room Environment"),
        "unexpected cross-Room OCR error: {foreign_artifact_error}"
    );
    let forged_path = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_ocr",
            json!({"image_path":"/tmp/forged-provider-ocr.png"}),
        )
        .await
        .expect_err("Room OCR must reject a caller-supplied worker path");
    assert!(
        forged_path.to_string().contains("not image_path"),
        "unexpected Room OCR path error: {forged_path}"
    );
    let artifact_match = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "slice_find_text",
            json!({
                "query":"Shared Computer",
                "artifact_id":screenshot_artifact_id
            }),
        )
        .await
        .expect("worker provider text lookup should validate the opaque artifact and recapture protected pixels");
    assert!(artifact_match.ok, "{:?}", artifact_match.payload);
    assert_eq!(artifact_match.payload["source"], "computer_controller");
    assert_eq!(artifact_match.payload["match"]["left"], 320);
    assert_eq!(artifact_match.payload["match"]["center_x"], 440);
    assert_eq!(
        fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("home Room after provider screenshot")
            .actions
            .len(),
        actions_before_observations,
        "Computer observations do not enter the mutating Room Action ledger",
    );
    let runtime = fixture.worker.runtime_state.clone();
    let call = tokio::spawn(async move {
        runtime
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "paste_secret_to_computer",
                json!({"credential_id":"remote-desktop-login"}),
            )
            .await
    });
    let result = call
        .await
        .expect("computer secret task joins")
        .expect("worker computer secret uses home Room authority");

    assert!(result.ok, "{:?}", result.payload);
    assert_eq!(result.payload["target"], "desktop_focus");
    assert_eq!(
        result.payload["actor_id"],
        crate::session::agent_environment_actor_id(&home_agent_id)
    );
    assert!(
        !serde_json::to_string(&result.payload)
            .expect("serialize runtime tool payload")
            .contains(SECRET),
        "secret material must not cross the runtime tool result"
    );
    assert_eq!(
        std::fs::read_to_string(&screen_log).expect("worker secret input log"),
        "computer-secret-input-ok\n"
    );
    let home_environment = fixture
        .home
        .runtime_state
        .room_environment_snapshot(&room)
        .expect("home Room keeps the action ledger");
    let action = home_environment
        .actions
        .iter()
        .find(|action| action.kind == "secret_input")
        .expect("home Room records computer secret input");
    assert_eq!(
        action.state,
        crate::session::EnvironmentActionState::Completed
    );
    assert_eq!(action.arguments, None);

    // UX-first: the approved native secret above stays registered for this
    // Room, and agent input still forwards.
    let input_cases = [
        (
            "slice_mouse",
            json!({"action":"move","x":120,"y":160}),
            "pointer_move",
        ),
        (
            "slice_mouse",
            json!({"action":"scroll","x":640,"y":400,"amount":5,"horizontal_steps":-3}),
            "pointer_scroll",
        ),
    ];
    let mut action_ids = Vec::new();
    for (tool, arguments, action_kind) in input_cases {
        let result = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&input_token, tool, arguments)
            .await
            .expect("worker Computer tool should forward through home Room authority");
        assert!(result.ok, "{action_kind}: {:?}", result.payload);
        assert_eq!(result.payload["source"], "computer_controller");
        assert_eq!(result.payload["session_id"], room);
        assert_eq!(result.payload["agent_id"], home_agent_id);
        assert_eq!(
            result.payload["actor_id"],
            crate::session::agent_environment_actor_id(&home_agent_id)
        );
        assert_eq!(result.payload["action_kind"], action_kind);
        action_ids.push(
            result.payload["action_id"]
                .as_str()
                .expect("Computer tool result should identify its Room Action")
                .to_string(),
        );
    }

    // Authorized agents drag, hold, write the clipboard and middle-click like
    // any other input; only Vault values stay out of model-bound output.
    for (tool, arguments) in [
        (
            "slice_mouse",
            json!({"action":"drag","x":120,"y":160,"to_x":720,"to_y":560,"button":"middle"}),
        ),
        (
            "slice_clipboard_write",
            json!({"text":"Clipboard Grüße 世界"}),
        ),
        (
            "slice_keyboard",
            json!({"action":"hold","key":"a","duration_ms":100}),
        ),
        (
            "slice_mouse",
            json!({"action":"hold","x":120,"y":160,"button":"left","duration_ms":100}),
        ),
        (
            "slice_mouse",
            json!({"action":"click","x":120,"y":160,"button":"middle"}),
        ),
        (
            "slice_mouse",
            json!({"action":"click","x":220,"y":260,"button":"right"}),
        ),
        (
            "slice_mouse",
            json!({"action":"double_click","x":320,"y":360}),
        ),
        (
            "slice_keyboard",
            json!({"action":"type","text":"Grüße 世界"}),
        ),
        (
            "slice_keyboard",
            json!({"action":"key","key":"ctrl+shift+p","repeat":3}),
        ),
        (
            "slice_keyboard",
            json!({"action":"key","key":"CTRL+v","repeat":2}),
        ),
    ] {
        let result = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&input_token, tool, arguments.clone())
            .await
            .unwrap_or_else(|error| panic!("{tool} {arguments}: {error}"));
        assert!(result.ok, "{tool} {arguments}: {:?}", result.payload);
    }

    let action_count_before_invalid = fixture
        .home
        .runtime_state
        .room_environment_snapshot(&room)
        .expect("home Room before invalid provider input")
        .actions
        .len();
    let invalid_input = fixture
        .worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &input_token,
            "slice_keyboard",
            json!({"action":"key","key":"ctrl+p","repeat":33}),
        )
        .await
        .expect_err("home Room authority should reject an excessive key repeat");
    assert!(
        invalid_input
            .to_string()
            .contains("environment_invalid_keyboard_repeat"),
        "unexpected invalid input error: {invalid_input}"
    );

    let home_environment = fixture
        .home
        .runtime_state
        .room_environment_snapshot(&room)
        .expect("home Room keeps all Computer Actions");
    assert_eq!(
        home_environment.actions.len(),
        action_count_before_invalid,
        "rejected provider input must not enter the home Action ledger"
    );
    assert_eq!(action_ids.len(), 2);
    for (action_id, expected_kind) in action_ids.iter().zip(["pointer_move", "pointer_scroll"]) {
        let action = home_environment
            .actions
            .iter()
            .find(|action| &action.action_id == action_id)
            .expect("home Room should record the provider Computer Action");
        assert_eq!(action.kind, expected_kind);
        assert_eq!(
            action.actor_id,
            crate::session::agent_environment_actor_id(&home_agent_id)
        );
        assert_eq!(
            action.state,
            crate::session::EnvironmentActionState::Completed
        );
    }
    let environment_debug = format!("{home_environment:?}");
    assert!(
        !environment_debug.contains("Grüße 世界")
            && !environment_debug.contains("Clipboard Grüße 世界")
            && !environment_debug.contains("ctrl+shift+p"),
        "Room history must not retain keyboard or clipboard contents"
    );
    assert!(
        fixture
            .worker
            .runtime_state
            .room_environment_snapshot(&worker_session_id)
            .is_err(),
        "worker must not create parallel Room authority for any Computer tool"
    );

    let log = std::fs::read_to_string(&screen_log).expect("worker Computer tool log");
    assert!(
        log.starts_with(concat!(
            "computer-secret-input-ok\n",
            "move 120 160\n",
            "pointer-scroll 640 400 -3 5\n",
        )),
        "provider Computer tools must use the shared physical input adapter: {log}",
    );
    for forwarded in ["pointer-drag", "computer-clipboard-write-stdin"] {
        assert!(
            log.contains(forwarded),
            "authorized {forwarded} must reach the helper: {log}"
        );
    }

    dispatch_json(
        &fixture.home,
        json!({"DestroyAgent":{"session_id":room,"agent_id":home_agent_id}}),
    )
    .await
    .expect("destroy the leased agent after the computer tools test");
    dispatch_json(
        &fixture.home,
        json!({"StopRoomEnvironment":{"session_id":room}}),
    )
    .await
    .expect("stop the home Room environment after the computer tools test");
}

pub(super) struct ScopedEnvironment(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl ScopedEnvironment {
    pub(super) fn set<const N: usize>(values: [(&'static str, std::ffi::OsString); N]) -> Self {
        let mut previous = Vec::with_capacity(N);
        for (name, value) in values {
            previous.push((name, std::env::var_os(name)));
            std::env::set_var(name, value);
        }
        Self(previous)
    }
}

impl Drop for ScopedEnvironment {
    fn drop(&mut self) {
        for (name, value) in self.0.drain(..).rev() {
            if let Some(value) = value {
                std::env::set_var(name, value);
            } else {
                std::env::remove_var(name);
            }
        }
    }
}

pub(super) async fn check(fixture: &LiveWorker, placement: Value) {
    let room = fixture.rooms[0].clone();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent": {
            "session_id":room,
            "provider":"managed-dev-stub",
            "model":"native-tui-idle",
            "slice_ref":"desktop",
            "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn a leased Room agent on the browser worker");
    let home_agent_id = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .expect("home agent id")
        .to_string();
    let leased_agent_id = spawned["AgentSpawned"]["agent"]["remote_execution"]["leased_agent_id"]
        .as_str()
        .expect("leased agent id")
        .to_string();
    let remote_execution: crate::agent::RemoteAgentBinding =
        serde_json::from_value(spawned["AgentSpawned"]["agent"]["remote_execution"].clone())
            .expect("remote execution binding");
    let (worker_relay_config, expected_profile) = {
        let app = fixture.home.app.lock().await;
        let agent = app
            .agents()
            .get_agent(&home_agent_id)
            .expect("home agent should remain available");
        (
            app.relay_config_for_remote_execution(&remote_execution),
            crate::transport::relay_peer::RelayAgentExecutionProfile::from(&agent),
        )
    };

    let check_result = std::panic::AssertUnwindSafe(async {
        let response = send_peer_request_via_temporary_connection(
            &worker_relay_config,
            ClientTarget {
                daemon_id: Some("environment-worker".to_string()),
                daemon_alias: None,
            },
            RelayPeerRequest::LaunchLeasedNativeProviderRun {
                leased_agent_id: leased_agent_id.clone(),
                adapter_key: "managed-dev-stub".to_string(),
                provider: "managed-dev-stub".to_string(),
                account_profile: expected_profile.account_profile,
                model: "native-tui-idle".to_string(),
                variant: None,
                structured_endpoint: None,
                native_server_password: None,
                provider_session_id: None,
                required_mcps: Vec::new(),
                remote_extension_manifest: Default::default(),
            },
        )
        .await
        .expect("launch the idle leased provider through the authenticated relay");
        let RelayPeerResponse::LeasedNativeProviderRunLaunched { provider_run } = response else {
            panic!("unexpected leased provider response: {response:?}")
        };
        let worker_provider_run_id = provider_run.id().to_string();
        fixture
            .home
            .app
            .lock()
            .await
            .agents()
            .set_remote_execution_active_worker_provider_run_id(
                &home_agent_id,
                Some(worker_provider_run_id.clone()),
            )
            .expect("record the acknowledged worker provider on the home binding");
        let worker_session_id = {
            let app = fixture.worker.app.lock().await;
            let run = app
                .providers()
                .get_run(&worker_provider_run_id)
                .expect("worker provider run");
            run.session_id().to_string()
        };
        let token = fixture
            .worker
            .runtime_state
            .runtime_mcp_auth_token_for_provider_run(&worker_provider_run_id)
            .expect("worker provider runtime MCP token");
        let advertised = fixture
            .worker
            .runtime_state
            .runtime_tool_specs_for_auth_token(&token)
            .into_iter()
            .map(|spec| spec.name)
            .collect::<std::collections::BTreeSet<_>>();
        for expected in [
            "slice_browser_status",
            "slice_browser_tab",
            "slice_browser_history",
            "slice_open_url",
            "slice_browser_click",
            "slice_browser_fill",
            "slice_browser_submit",
            "slice_browser_dialog",
            "slice_browser_events",
            "slice_browser_downloads",
            "slice_browser_upload",
            "slice_browser_permission",
            "slice_browser_find",
            "slice_browser_text",
            "slice_browser_wait_for_text",
            "slice_browser_wait_for_selector",
            "slice_browser_wait_for_idle",
        ] {
            assert!(
                advertised.contains(expected),
                "missing worker tool {expected}"
            );
        }
        let denied = send_peer_request_via_temporary_connection(
            &fixture.home_state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_kernel_id: fixture.home_state.config.daemon_id.clone(),
                    home_session_id: room.clone(),
                    home_agent_id: home_agent_id.clone(),
                    leased_agent_id: leased_agent_id.clone(),
                    worker_provider_run_id: worker_provider_run_id.clone(),
                    worker_kernel_id: Some("environment-worker".to_string()),
                    worker_machine_id: Some("slice:slice-1".to_string()),
                },
                call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                    tool_name: "slice_browser_status".to_string(),
                    arguments: json!({}),
                },
            },
        )
        .await
        .expect_err("a non-worker relay sender must not exercise the Room browser");
        assert!(
            denied
                .to_string()
                .contains("authenticated peer does not match the current remote worker"),
            "{denied}"
        );
        let url = "https://worker-agent.worker.test/path?runtime=mcp";
        let result = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_open_url", json!({"url":url}))
            .await
            .expect("worker provider browser MCP call forwards to the home Room");
        assert!(result.ok, "{:?}", result.payload);
        assert_eq!(result.payload["session_id"], room);
        assert_eq!(result.payload["agent_id"], home_agent_id);
        assert_eq!(result.payload["actor_id"], format!("agent:{home_agent_id}"));
        assert!(result.payload["action_id"]
            .as_str()
            .is_some_and(|action_id| !action_id.is_empty()));
        assert_eq!(result.payload["browser"]["url"], url);
        {
            let app = fixture.worker.app.lock().await;
            let run = app
                .providers()
                .get_run(&worker_provider_run_id)
                .expect("worker provider run remains available after navigation");
            assert_eq!(
                run.state(),
                crate::provider::ProviderRunState::Running,
                "the idle worker provider must remain running through navigation"
            );
        }

        let status = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(&token, "slice_browser_status", json!({}))
            .await
            .expect("worker provider reads the stable Room tab after navigation");
        let tab_id = status.payload["tab_id"]
            .as_str()
            .expect("worker provider stable Room tab id");
        let history = fixture
            .worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &token,
                "slice_browser_history",
                json!({"tab_id":tab_id,"action":"back"}),
            )
            .await
            .expect("worker provider history call forwards to the home Room");
        assert!(history.ok, "{:?}", history.payload);
        assert_eq!(history.payload["session_id"], room);
        assert_eq!(history.payload["agent_id"], home_agent_id);
        assert_eq!(
            history.payload["actor_id"],
            format!("agent:{home_agent_id}")
        );
        assert_eq!(history.payload["tab_id"], tab_id);
        assert_ne!(history.payload["url"], url);

        let environment = fixture
            .home
            .runtime_state
            .room_environment_snapshot(&room)
            .expect("home Room after worker-provider navigation");
        let focused = environment
            .focused_tab_id
            .as_deref()
            .and_then(|focused| environment.tabs.iter().find(|tab| tab.tab_id == focused))
            .expect("focused home Room tab");
        assert_eq!(focused.url, history.payload["url"]);
        assert!(
            fixture
                .worker
                .runtime_state
                .room_environment_snapshot(&worker_session_id)
                .is_err(),
            "worker MCP forwarding must not create parallel Room authority"
        );
    })
    .catch_unwind()
    .await;

    let cleanup = dispatch_json(
        &fixture.home,
        json!({"DestroyAgent":{"session_id":room,"agent_id":home_agent_id}}),
    )
    .await;
    if let Err(panic) = check_result {
        let _ = cleanup;
        std::panic::resume_unwind(panic);
    }
    cleanup.expect("destroy the leased worker agent after the MCP drill");
}

// Factory/peer proof with real kernel/relay/stdio/region engine; only external Chromium/CDP is synthetic.
// This does not replace the retained headed leased-browser typing/media acceptance cell.
#[allow(clippy::too_many_arguments)]
async fn check_bound_room_popup(
    fixture: &LiveWorker,
    worker: &Arc<CommandRouter>,
    worker_state: &TestState,
    room: &str,
    home_agent: &str,
    worker_run: &str,
    token: &str,
    environment: &str,
    tab: &str,
    close_tab: bool,
) {
    use crate::transport::runtime_tools::REQUEST_POPUP_TOOL;
    let snapshot = fixture
        .home
        .runtime_state
        .capture_browser_environment_snapshot(room, tab)
        .await
        .unwrap();
    let reference = snapshot
        .dom_nodes
        .iter()
        .find(|node| node.node_name == "BUTTON")
        .unwrap()
        .element_ref
        .clone();
    let args = json!({"message":"Bound leased Room popup", "choices":[{"id":"cancel","label":"Cancel","reply":"cancel"}],
        "view":{"room_environment_id":environment,"browser_region":{"tab_id":tab,"ref":reference}},"timeout_sec":30});
    let mut wrong = args.clone();
    wrong["view"]["room_environment_id"] = json!("another-environment");
    assert!(worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(token, REQUEST_POPUP_TOOL, wrong)
        .await
        .is_err());
    let missing_region = json!({"message":"No implicit browser","choices":[],"view":{"room_environment_id":environment}});
    assert!(worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(token, REQUEST_POPUP_TOOL, missing_region)
        .await
        .is_err());
    // An omitted selector is STILL the existing user-domain route and is refused for a leased run.
    let mut unqualified = args.clone();
    unqualified["view"]
        .as_object_mut()
        .unwrap()
        .remove("room_environment_id");
    assert!(matches!(
        worker
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(token, REQUEST_POPUP_TOOL, unqualified)
            .await,
        Err(DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted
        })
    ));
    assert!(fixture
        .home
        .runtime_state
        .session_snapshot(room)
        .await
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.message() != "Bound leased Room popup"));
    let call = worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(token, REQUEST_POPUP_TOOL, args);
    let answer = async {
        let card = timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(snapshot) = fixture.home.runtime_state.session_snapshot(room).await {
                    if let Some(card) = snapshot
                        .active_interactions()
                        .iter()
                        .find(|card| card.message() == "Bound leased Room popup")
                        .cloned()
                    {
                        break card;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("worker-created Room region crosses the real peer wire");
        assert_eq!(card.card_type(), "popup_browser_region");
        assert_eq!(card.agent_id(), Some(home_agent));
        let view = card.view().unwrap();
        let binding = view.room_browser.as_ref().unwrap();
        assert_eq!(binding.session_id, room);
        assert_eq!(binding.environment_id, environment);
        assert_eq!(view.browser_region.tab_id, tab);
        assert_eq!(view.browser_region.reference, reference);
        assert_eq!(view.browser_region.generation, snapshot.browser_generation);
        assert!(view.browser_region.rect.width > 0 && view.browser_region.rect.height > 0);
        assert_eq!(
            card.choices()
                .iter()
                .filter(|choice| choice.id() == "cancel")
                .count(),
            1
        );
        assert_eq!(
            card.choices()
                .iter()
                .filter(|choice| choice.id() == "done")
                .count(),
            1
        );
        if close_tab {
            // Existing external-CDP closure fault, not a resolved-view injection or Chariox state edit.
            std::fs::write(
                fixture._worker_state.root.join("close-browser-tabs"),
                b"close",
            )
            .unwrap();
            return;
        }
        let remote = fixture
            .home
            .app
            .lock()
            .await
            .agents()
            .get_agent(home_agent)
            .unwrap()
            .remote_execution()
            .unwrap()
            .clone();
        // Cleanup retains Room/card/Tab authority even after the card is removed. A different binding never gets it.
        for wrong in ["room", "environment"] {
            let mut invalid = binding.clone();
            if wrong == "room" {
                invalid.session_id = "another-room".into();
            } else {
                invalid.environment_id = "another-environment".into();
            }
            assert!(
                fixture
                    .home
                    .runtime_state
                    .release_bound_room_popup_region(&invalid, card.id(), tab)
                    .await
                    .is_err(),
                "{wrong}"
            );
        }
        let context = crate::transport::relay_peer::RemoteNativeInteractionContext {
            home_session_id: room.into(),
            home_agent_id: home_agent.into(),
            leased_agent_id: remote.leased_agent_id.clone(),
            worker_provider_run_id: worker_run.into(),
            home_prompt_id: match card.native_origin() {
                Some(crate::session::NativeInteractionOrigin::Prompt { prompt_id, .. }) => {
                    Some(prompt_id.clone())
                }
                _ => None,
            },
        };
        for defect in [
            "binding",
            "room",
            "environment",
            "document",
            "generation",
            "lease",
        ] {
            let mut invalid_view = view.clone();
            let mut invalid_context = context.clone();
            match defect {
                "binding" => invalid_view.room_browser = None,
                "room" => {
                    invalid_view.room_browser.as_mut().unwrap().session_id = "another-room".into()
                }
                "environment" => {
                    invalid_view.room_browser.as_mut().unwrap().environment_id = "wrong".into()
                }
                "document" => invalid_view.browser_region.document_id = "stale-document".into(),
                "generation" => invalid_view.browser_region.generation += 1,
                "lease" => invalid_context.leased_agent_id = "wrong".into(),
                _ => unreachable!(),
            }
            // The producer's origin remains worker-native; only the negative field is altered.
            for label in [
                "popup_browser_region",
                "Question",
                "provider_native_permission",
            ] {
                let mut wire = serde_json::to_value(&card).unwrap();
                wire["card_type"] = json!(label);
                wire["view"] = serde_json::to_value(&invalid_view).unwrap();
                wire["custom_choice"] =
                    serde_json::to_value(crate::session::RuntimeInteractionCustomChoice::new(
                        "reply",
                        "",
                        None,
                        Some(1),
                        None,
                    ))
                    .unwrap();
                let invalid: crate::session::RuntimeInteraction =
                    serde_json::from_value(wire).unwrap();
                crate::runtime::state::InteractionSurface::native(&invalid).expect(
                    "every relabeling has a valid registered presentation before the browser guard",
                );
                let invalid = invalid.with_native_origin(Some(
                    crate::session::NativeInteractionOrigin::ProviderStartup {
                        provider_run_id: worker_run.into(),
                    },
                ));
                assert!(
                    send_peer_request_via_temporary_connection(
                        &worker_state.config,
                        ClientTarget {
                            daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                            daemon_alias: None
                        },
                        RelayPeerRequest::ForwardNativeTurnInteraction {
                            context: invalid_context.clone(),
                            interaction: invalid
                        }
                    )
                    .await
                    .is_err(),
                    "{defect}/{label}"
                );
            }
        }
        dispatch_json(
            &fixture.home,
            json!({"RespondToInteraction":{"session_id":room,"interaction_id":card.id(),"choice_id":"done"}}),
        )
        .await
        .unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(if close_tab { 5 } else { 30 }), async {
        tokio::join!(call, answer)
    })
    .await
    .unwrap();
    let result = result.unwrap();
    assert!(result.ok);
    if close_tab {
        assert_eq!(result.payload["status"], "answered");
        assert_eq!(result.payload["choice_id"], "condition_met");
        assert_eq!(result.payload["reply"], "Browser tab closed");
        std::fs::remove_file(fixture._worker_state.root.join("close-browser-tabs")).unwrap();
    } else {
        assert_eq!(result.payload["choice_id"], "done");
    }
    assert!(fixture
        .home
        .runtime_state
        .session_snapshot(room)
        .await
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.message() != "Bound leased Room popup"));
}

// Actual home watcher + authenticated worker factory. External navigation is a page/CDP fault, not a view injection.
async fn check_bound_room_popup_gates(
    fixture: &LiveWorker,
    worker: &Arc<CommandRouter>,
    room: &str,
    home_agent: &str,
    token: &str,
    environment: &str,
) {
    use crate::transport::runtime_tools::REQUEST_POPUP_TOOL;
    use std::sync::atomic::{AtomicBool, Ordering};
    for (gate, change) in [
        ("text", "navigation"),
        ("verification", "navigation"),
        ("text", "restart"),
        ("verification", "restart"),
    ] {
        let tab = fixture
            .home
            .runtime_state
            .room_environment_snapshot(room)
            .unwrap()
            .tabs
            .iter()
            .find(|tab| tab.app.is_none())
            .unwrap()
            .tab_id
            .clone();
        let snapshot = fixture
            .home
            .runtime_state
            .capture_browser_environment_snapshot(room, &tab)
            .await
            .unwrap();
        let reference = snapshot
            .dom_nodes
            .iter()
            .find(|node| node.node_name == "BUTTON")
            .unwrap()
            .element_ref
            .clone();
        let message = format!("Room popup {gate} must remain pending across {change}");
        let mut region = json!({"tab_id":tab,"ref":reference});
        if gate == "text" {
            region["done_text"] = json!("Room popup finish after navigation");
        } else {
            let url = url::Url::parse(&snapshot.dom_documents[0].url)
                .unwrap()
                .origin()
                .ascii_serialization();
            region["verification"] = json!({"challenge_id":"room-popup-proof","url":format!("{url}/verify"),"accepted_json_pointer":"/accepted"});
        }
        let verification = gate == "verification";
        let mut args = json!({"message":message,"choices":[{"id":"cancel","label":"Cancel","reply":"cancel"}],
            "view":{"room_environment_id":environment,"browser_region":region},"timeout_sec":30});
        if verification {
            args["wait"] = json!(false);
        }
        let recorded_answers = |id: &str| {
            fixture
                .home
                .runtime_state
                .durable_state_store()
                .agent_inbox(room, home_agent, 0)
                .unwrap()
                .into_iter()
                .filter(|event| event.source_id == id)
                .map(|event| event.payload["public_answer"].clone())
                .collect::<Vec<_>>()
        };
        let completed = Arc::new(AtomicBool::new(false));
        let completed_call = completed.clone();
        let call = async {
            let result = worker
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(token, REQUEST_POPUP_TOOL, args)
                .await;
            assert!(
                result.as_ref().is_ok_and(|reply| reply.ok),
                "{gate}/{change} gated factory returned: {result:?}"
            );
            completed_call.store(true, Ordering::SeqCst);
            result
        };
        let answer = async {
            let original = timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(session) = fixture.home.runtime_state.session_snapshot(room).await {
                        if let Some(card) = session
                            .active_interactions()
                            .iter()
                            .find(|card| card.message() == message)
                            .cloned()
                        {
                            break card;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!("{gate}/{change} gated factory card was not admitted at home")
            });
            let original_view = original.view().unwrap();
            assert_eq!(original.card_type(), "popup_browser_region");
            assert_eq!(
                original_view.room_browser.as_ref().unwrap().environment_id,
                environment
            );
            assert_eq!(
                original_view.browser_region.done_text.is_some(),
                gate == "text"
            );
            assert_eq!(
                original_view.browser_region.verification.is_some(),
                gate == "verification"
            );
            let before_runtime = fixture
                .home
                .runtime_state
                .room_environment_snapshot(room)
                .unwrap()
                .runtime_generation;
            let mut killed_pid = 0;
            if change == "navigation" {
                std::fs::write(
                    fixture
                        ._worker_state
                        .root
                        .join("external-browser-navigation"),
                    format!("https://room-popup-{gate}.test/next"),
                )
                .unwrap();
            } else {
                // Signal only the exact PID started and recorded by this fixture.
                let pid =
                    std::fs::read_to_string(fixture._worker_state.root.join("controller.pid"))
                        .unwrap()
                        .trim()
                        .parse::<u32>()
                        .unwrap();
                let recorded =
                    std::fs::read_to_string(fixture._worker_state.root.join("controller.pids"))
                        .unwrap();
                assert!(recorded
                    .lines()
                    .any(|line| line.parse::<u32>().ok() == Some(pid)));
                assert!(crate::runtime::process_health::process_running(pid));
                #[cfg(unix)]
                assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);
                killed_pid = pid;
            }
            let rebound = timeout(Duration::from_secs(5), async {
                loop {
                    let session = fixture
                        .home
                        .runtime_state
                        .session_snapshot(room)
                        .await
                        .unwrap();
                    if let Some(card) = session
                        .active_interactions()
                        .iter()
                        .find(|card| card.id() == original.id())
                        .cloned()
                    {
                        if card.view().unwrap().browser_region.document_id
                            != original_view.browser_region.document_id
                            || card.view().unwrap().browser_region.reference
                                != original_view.browser_region.reference
                        {
                            break card;
                        }
                    }
                    assert!(
                        if verification {
                            recorded_answers(original.id()).is_empty()
                        } else {
                            !completed.load(Ordering::SeqCst)
                        },
                        "navigation must not send a successful answer for {gate}"
                    );
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("actual watcher rebinds the pending gated card");
            if change == "restart" {
                // A controller restart keeps the Room runtime; only its references are renewed.
                assert_eq!(
                    fixture
                        .home
                        .runtime_state
                        .room_environment_snapshot(room)
                        .unwrap()
                        .runtime_generation,
                    before_runtime
                );
                let restarted =
                    std::fs::read_to_string(fixture._worker_state.root.join("controller.pid"))
                        .unwrap();
                assert_ne!(restarted.trim(), killed_pid.to_string());
            }
            assert_eq!(
                rebound.view().unwrap().room_browser,
                original_view.room_browser
            );
            assert_eq!(rebound.view().unwrap().browser_region.tab_id, tab);
            assert_eq!(
                rebound.view().unwrap().browser_region.done_text,
                original_view.browser_region.done_text
            );
            assert!(
                rebound
                    .view()
                    .unwrap()
                    .browser_region
                    .verification
                    .is_none(),
                "a document-bound proof is not carried to the replacement page"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                if verification {
                    recorded_answers(original.id()).is_empty()
                } else {
                    !completed.load(Ordering::SeqCst)
                },
                "the gate remains pending without its text or accepted proof"
            );
            dispatch_json(
                &fixture.home,
                json!({"RespondToInteraction":{"session_id":room,"interaction_id":original.id(),"choice_id":"cancel"}}),
            )
            .await
            .unwrap();
            original.id().to_owned()
        };
        timeout(Duration::from_secs(12), async {
            if verification {
                let registration = call.await.unwrap().payload;
                let id = answer.await;
                assert_eq!(registration["interaction_id"], id);
                assert_eq!(registration["registration_id"], format!("completion-{id}"));
                let answers = recorded_answers(&id);
                assert_eq!(answers.len(), 1);
                assert_eq!(answers[0]["status"], "cancelled");
                assert_eq!(answers[0]["choice_id"], "cancel");
            } else {
                let (result, _) = tokio::join!(call, answer);
                let result = result.unwrap();
                assert!(result.ok);
                assert_eq!(result.payload["status"], "cancelled");
                assert_eq!(result.payload["choice_id"], "cancel");
            }
        })
        .await
        .unwrap();
    }
}

// Same real leased factory and peer route as the fixed-answer cell, with a returned custom answer and a lost retry reply.
#[allow(clippy::too_many_arguments)]
async fn check_bound_room_popup_custom_replay(
    fixture: &LiveWorker,
    worker: &Arc<CommandRouter>,
    worker_state: &TestState,
    room: &str,
    home_agent: &str,
    worker_run: &str,
    token: &str,
    environment: &str,
) {
    use crate::transport::runtime_tools::REQUEST_POPUP_TOOL;
    // The external fixture's closure fault was removed by the preceding cell; bind its newly observed Tab afresh.
    let current = fixture
        .home
        .runtime_state
        .reconcile_browser_controller_environment(room)
        .await
        .unwrap();
    let tab = current
        .tabs
        .iter()
        .find(|tab| tab.app.is_none())
        .unwrap()
        .tab_id
        .clone();
    let snapshot = fixture
        .home
        .runtime_state
        .capture_browser_environment_snapshot(room, &tab)
        .await
        .unwrap();
    let reference = snapshot
        .dom_nodes
        .iter()
        .find(|node| node.node_name == "BUTTON")
        .unwrap()
        .element_ref
        .clone();
    let args = json!({"message":"Bound popup custom answer replay","choices":[{"id":"cancel","label":"Cancel","reply":"cancel"}],
        "custom_choice":{"id":"reply","label":"Something else","min_length":1},
        "view":{"room_environment_id":environment,"browser_region":{"tab_id":tab,"ref":reference}},"timeout_sec":30});
    let retained = std::sync::Mutex::new(None);
    let call = worker
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(token, REQUEST_POPUP_TOOL, args);
    let answer = async {
        let card = timeout(Duration::from_secs(5), async {
            loop {
                let session = fixture
                    .home
                    .runtime_state
                    .session_snapshot(room)
                    .await
                    .unwrap();
                if let Some(card) = session
                    .active_interactions()
                    .iter()
                    .find(|card| card.message() == "Bound popup custom answer replay")
                    .cloned()
                {
                    break card;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(card.card_type(), "popup_browser_region");
        assert_eq!(card.agent_id(), Some(home_agent));
        assert_eq!(card.custom_choice().unwrap().id(), "reply");
        assert!(card.choice("cancel").is_some());
        assert!(card.choice("done").is_some());
        assert_eq!(
            card.choices().len(),
            2,
            "the real plain browser producer adds its normal Done choice"
        );
        assert_eq!(
            card.view()
                .unwrap()
                .room_browser
                .as_ref()
                .unwrap()
                .environment_id,
            environment
        );
        let remote = fixture
            .home
            .app
            .lock()
            .await
            .agents()
            .get_agent(home_agent)
            .unwrap()
            .remote_execution()
            .unwrap()
            .clone();
        let context = crate::transport::relay_peer::RemoteNativeInteractionContext {
            home_session_id: room.into(),
            home_agent_id: home_agent.into(),
            leased_agent_id: remote.leased_agent_id.clone(),
            worker_provider_run_id: worker_run.into(),
            home_prompt_id: match card.native_origin() {
                Some(crate::session::NativeInteractionOrigin::Prompt { prompt_id, .. }) => {
                    Some(prompt_id.clone())
                }
                _ => None,
            },
        };
        // Observe the exact actual admitted frame, rather than construct a synthetic positive browser view.
        let admitted =
            crate::runtime::native_interaction_bridge::admitted_forwarded_interaction_for_test(
                &context,
                card.id(),
            )
            .unwrap();
        let target = ClientTarget {
            daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
            daemon_alias: None,
        };
        let lost = crate::transport::relay_client::send_peer_request_via_temporary_connection_with_timeout(
            &worker_state.config,
            target,
            RelayPeerRequest::ForwardNativeTurnInteraction {
                context: context.clone(),
                interaction: admitted.clone(),
            },
            Duration::from_millis(100),
        )
        .await;
        let lost =
            lost.expect_err("the duplicate request cannot receive the person's future answer");
        assert!(
            matches!(lost, DaemonError::LocalTransport {
                operation: "read temporary relay peer response",
                ref message
            }
            if message.starts_with("timed out waiting for relay peer response")),
            "require an actual response wait timeout, never a connection or authority refusal"
        );
        *retained.lock().unwrap() = Some((context, admitted));
        dispatch_json(
            &fixture.home,
            json!({"RespondToInteraction":{"session_id":room,"interaction_id":card.id(),"choice_id":"reply","custom_reply":"Route Ω"}}),
        )
        .await
        .unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(call, answer)
    })
    .await
    .unwrap();
    let result = result.unwrap();
    assert!(result.ok);
    assert_eq!(result.payload["status"], "answered");
    assert_eq!(result.payload["choice_id"], "reply");
    assert_eq!(result.payload["reply"], "Route Ω");
    let (context, admitted) = retained.into_inner().unwrap().unwrap();
    std::fs::write(
        fixture._worker_state.root.join("close-browser-tabs"),
        b"close",
    )
    .unwrap();
    let closed = fixture
        .home
        .runtime_state
        .reconcile_browser_controller_environment(room)
        .await
        .unwrap();
    assert!(closed.tabs.iter().all(|current| current.tab_id != tab));
    let target = || ClientTarget {
        daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
        daemon_alias: None,
    };
    let retry = send_peer_request_via_temporary_connection(
        &worker_state.config,
        target(),
        RelayPeerRequest::ForwardNativeTurnInteraction {
            context: context.clone(),
            interaction: admitted.clone(),
        },
    )
    .await
    .unwrap();
    let RelayPeerResponse::NativeInteractionResolved { resolution } = retry else {
        panic!("expected retained same-lease answer")
    };
    assert_eq!(resolution.status, "answered");
    assert_eq!(resolution.choice_id.as_deref(), Some("reply"));
    assert_eq!(resolution.reply.as_deref(), Some("Route Ω"));
    let mut different_lease = context.clone();
    different_lease.leased_agent_id = "another-lease".into();
    assert!(send_peer_request_via_temporary_connection(
        &worker_state.config,
        target(),
        RelayPeerRequest::ForwardNativeTurnInteraction {
            context: different_lease,
            interaction: admitted.clone()
        }
    )
    .await
    .is_err());
    let altered = admitted.with_card_type("Question");
    assert!(
        send_peer_request_via_temporary_connection(
            &worker_state.config,
            target(),
            RelayPeerRequest::ForwardNativeTurnInteraction {
                context,
                interaction: altered
            }
        )
        .await
        .is_err(),
        "same ID cannot retrieve an answer for a changed admitted payload"
    );
    assert!(fixture
        .home
        .runtime_state
        .session_snapshot(room)
        .await
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.id() != result.payload["interaction_id"].as_str().unwrap()));
    std::fs::remove_file(fixture._worker_state.root.join("close-browser-tabs")).unwrap();
}
