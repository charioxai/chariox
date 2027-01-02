// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Protocol 1025 (C0) through the real entry points: a person's `SubmitPrompt` through the router gives the
//! turn its origin, and the agent's `chariox.ui_*` runtime tool calls reach that client's surface only.
use std::time::Duration;

use serde_json::{json, Value};

use crate::local::{
    AnswerUiActionRequest, CancelActivePromptRequest, KernelConnectionClass, LocalDaemonRequest,
    RegisterUiSurfaceRequest, SubmitPromptRequest, UiSurfaceKind, UpdateUiStateRequest,
};
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::router::CommandRouter;
use crate::runtime::ui_surface::{catalogue, UiClient, UiSurfaceStream};
use crate::transport::kernel_protocol::KernelEvent;

const BEARER: &str = "ui-agent-bearer";
/// The owner of the Room of `world()`.
const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
/// A person invited to the owner's Room.
const MEMBER: &str = "user-b";
/// The Room's name. Names are unique only within a workspace, so another machine may have a Room of this name.
const ROOM_ALIAS: &str = "Notes";

struct World {
    router: CommandRouter,
    room: String,
    agent: String,
    attachment: String,
    /// The person's phone in the same Room: its own attachment.
    phone_attachment: String,
    /// Another person invited to the Room, with an attachment of their own.
    member_attachment: String,
    run: RuntimeProviderRun,
    _worktree: crate::test_support::TestWorktree,
}

fn world() -> World {
    world_of(false)
}

/// `assistant`: the run is the person's Assistant, not a Room agent.
fn world_of(assistant: bool) -> World {
    let worktree = crate::test_support::TestWorktree::new("ui-agent-tools");
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.room_agent_tools = true;
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = room.owner_user_id().to_string();
    assert_eq!(owner, OWNER, "the person whose browser `from_person` is");
    let mut invited = app.session_state_store().get_session(room.id()).unwrap();
    invited.add_member(MEMBER, None, crate::session::CollaborationLevel::Full);
    invited.set_alias(Some(ROOM_ALIAS.into()));
    app.sessions_mut().restore_session(invited);
    let mut attach = |client: &str, user: &str| {
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::for_user(
                room.id(),
                client,
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                user.to_owned(),
            ))
            .unwrap()
            .id()
            .to_owned()
    };
    let attachment = attach("prompt-bar-1", &owner);
    let phone_attachment = attach("prompt-bar-phone", &owner);
    let member_attachment = attach("prompt-bar-member", MEMBER);
    let mut request =
        LaunchProviderRequest::new(room.id(), "dev-stub", "dev-stub", "default", "default")
            .with_agent_id(actor.id());
    if assistant {
        request = request.with_assistant();
    }
    let mut run = RuntimeProviderRun::new(
        "ui-agent-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "metadata-only".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: Some(worktree.path().to_owned()),
            structured_endpoint: None,
        },
    );
    run.mark_running();
    run.set_runtime_mcp_auth_token(Some(BEARER.into()));
    app.providers_mut().insert_run_for_test(run.clone());
    let router = CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    router
        .runtime_state()
        .owned
        .provider_run_projection
        .update(run.clone());
    World {
        router,
        room: room.id().to_owned(),
        agent: actor.id().to_owned(),
        attachment,
        phone_attachment,
        member_attachment,
        run,
        _worktree: worktree,
    }
}

/// A command from the Room owner's browser with this authenticated client identity.
fn from_person(client: &str, request: &LocalDaemonRequest) -> KernelCommand {
    from_user(OWNER, client, request)
}

/// The Room owner's browser `client`, as its surfaces are registered.
fn owners_client(client: &str) -> UiClient {
    UiClient {
        id: client.into(),
        person: OWNER.into(),
    }
}

/// A command from `user`'s browser, over the relay, with this authenticated client identity.
fn from_user(user: &str, client: &str, request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request_with_source(
        format!("ui-person-{:016x}", rand::random::<u64>()),
        crate::runtime::command::KernelCommandSource::RelayClient,
        None,
        None,
        request,
    );
    command.caller.user_id = Some(user.into());
    command.caller.client_id = Some(client.into());
    command.caller.connection_class = Some(KernelConnectionClass::Terminal);
    command.caller.metaagent_id = None;
    command
}

impl World {
    async fn person_prompts(&self, client: &str) {
        self.prompts_as(OWNER, client, &self.attachment).await;
    }

    /// `user` prompts the agent from `client` on `attachment`, and the prompt starts the agent's turn.
    async fn prompts_as(&self, user: &str, client: &str, attachment: &str) {
        let request = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: self.room.clone(),
            attachment_id: attachment.to_owned(),
            target_agent_id: Some(self.agent.clone()),
            prompt: "open the Vault".into(),
            attachments: Vec::new(),
        });
        self.router
            .dispatch(from_user(user, client, &request), request)
            .await
            .unwrap();
        let session = self
            .router
            .runtime_state()
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap();
        let active = session
            .active_prompt_for_agent(&self.agent)
            .expect("the prompt started a turn");
        assert_eq!(active.source_attachment_id(), attachment);
    }

    /// A shell tab of the Room owner's browser `client`.
    fn surface(&self, subscription: &str, client: &str, name: &str) -> (UiSurfaceStream, String) {
        self.surface_of(OWNER, subscription, client, name)
    }

    /// A shell tab of `user`'s browser `client`.
    fn surface_of(
        &self,
        user: &str,
        subscription: &str,
        client: &str,
        name: &str,
    ) -> (UiSurfaceStream, String) {
        let client = UiClient {
            id: client.into(),
            person: user.into(),
        };
        let surfaces = self.router.runtime_state().ui_surfaces().clone();
        let stream = surfaces
            .open_stream(subscription, &client, &format!("key-{subscription}"))
            .unwrap();
        let registrations = catalogue()
            .iter()
            .filter(|action| action.name == "app.open" || action.name == "room.open")
            .cloned()
            .collect();
        let surface = surfaces
            .register(
                &client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: subscription.into(),
                    name: name.into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations,
                    state: json!({"focused_at_ms": 1}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        (stream, surface)
    }

    async fn tool(&self, name: &str, arguments: Value) -> (bool, Value) {
        let result = self
            .router
            .dispatch_authenticated_runtime_tool_call(BEARER, name, arguments)
            .await
            .unwrap();
        (result.ok, result.payload)
    }

    async fn ui_command(&self, subcommand: &str, arguments: Value) -> (bool, Value) {
        self.tool(
            "chariox.room.run_command",
            json!({"command": format!("ui {subcommand} '{arguments}'")}),
        )
        .await
    }
}

async fn pushed_call(stream: &mut UiSurfaceStream) -> (String, String, Value) {
    match tokio::time::timeout(Duration::from_secs(10), stream.events.recv()).await {
        Ok(Some(KernelEvent::UiActionRequested {
            call_id,
            action,
            agent,
            ..
        })) => (call_id, action, serde_json::to_value(agent).unwrap()),
        other => panic!("expected ui_action_requested, got {other:?}"),
    }
}

fn run_in_large_stack(test: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(test)
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn the_persons_prompt_routes_ui_calls_to_their_own_screen_only() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let (mut other, _) = world.surface("sub-other", "relay-client-9", "Office desktop");

        let (ok, refused) = world.tool("chariox.ui_state", json!({})).await;
        assert!(!ok);
        assert_eq!(
            refused["code"], "AMBIGUOUS_CLIENT",
            "no prompt yet, so no origin, and two screens are open"
        );
        let (ok, refused) = world
            .tool("chariox.ui_invoke", json!({"target": {"client": "relay-client-7"}, "action": "app.open", "input": {"app": "vault"}}))
            .await;
        assert!(!ok);
        assert_eq!(
            refused["code"], "no_active_turn",
            "outside a turn no Stop could withdraw the call"
        );
        assert!(mine.events.try_recv().is_err());

        world.person_prompts("relay-client-7").await;
        let (_, clients) = world.tool("chariox.ui_clients", json!({})).await;
        let origin: Vec<&Value> = clients
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["origin"] == true)
            .collect();
        assert_eq!(origin.len(), 1);
        assert_eq!(origin[0]["client"], "relay-client-7");

        let invoke = world.tool(
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "vault"}}),
        );
        let screen = async {
            let (call_id, action, agent) = pushed_call(&mut mine).await;
            assert_eq!(action, "app.open");
            assert_eq!(agent["id"], world.agent.as_str());
            assert!(agent["colour"].is_string());
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-7"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": "vault"})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(invoke, screen);
        assert!(ok, "{payload}");
        assert_eq!(payload, json!({"ok": true, "value": {"opened": "vault"}}));
        assert!(
            other.events.try_recv().is_err(),
            "the other screen got nothing"
        );

        let gates = [
            (
                json!({"action": "vault.unlock", "input": {}}),
                "person_only",
            ),
            (
                json!({"action": "app.open", "input": {"app": ""}}),
                "invalid_input",
            ),
            (
                json!({"action": "settings.open", "input": {"section": "nowhere"}}),
                "invalid_input",
            ),
            (
                json!({"action": "room.star", "input": {"room": world.room, "starred": true}}),
                "action_not_registered",
            ),
            (
                json!({"target": {"kind": "phone"}, "action": "app.open", "input": {"app": "files"}}),
                "UI_CLIENT_NOT_OPEN",
            ),
        ];
        for (arguments, code) in gates {
            let (ok, payload) = world.tool("chariox.ui_invoke", arguments.clone()).await;
            assert!(!ok);
            assert_eq!(payload["code"], code, "{arguments} -> {payload}");
        }
        assert!(
            mine.events.try_recv().is_err(),
            "a refused call never reaches the screen"
        );

        let (ok, state) = world
            .tool(
                "chariox.ui_state",
                json!({"target": {"name": "office desktop"}}),
            )
            .await;
        assert!(ok);
        assert_eq!(state["client"], "relay-client-9");

        drop(mine);
        let (ok, payload) = world
            .tool("chariox.ui_highlight", json!({"control": "dock.vault"}))
            .await;
        assert!(!ok);
        assert_eq!(
            payload["code"], "UI_CLIENT_GONE",
            "the origin screen closed: no fallback to the other one"
        );
        assert!(other.events.try_recv().is_err());
    });
}

fn listed_clients(clients: &Value) -> Vec<&str> {
    clients
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["client"].as_str())
        .collect()
}

#[test]
fn a_turn_sees_and_drives_only_the_screens_of_its_person() {
    run_in_large_stack(async {
        let world = world();
        let (mut owners, _) =
            world.surface_of(OWNER, "sub-owner", "relay-client-7", "Mac · Chrome");
        let (mut members, _) =
            world.surface_of(MEMBER, "sub-member", "relay-client-b", "Bea · Firefox");

        // No prompt, so no origin: the Room owner's screens only, and the owner's one tab is the only open client.
        let (ok, state) = world.tool("chariox.ui_state", json!({})).await;
        assert!(
            ok,
            "the owner's only tab, not AMBIGUOUS with the member's: {state}"
        );
        assert_eq!(state["client"], "relay-client-7");
        let (_, clients) = world.tool("chariox.ui_clients", json!({})).await;
        assert_eq!(listed_clients(&clients), ["relay-client-7"]);
        let (ok, refused) = world
            .tool(
                "chariox.ui_state",
                json!({"target": {"client": "relay-client-b"}}),
            )
            .await;
        assert!(!ok);
        assert_eq!(refused["code"], "UI_CLIENT_NOT_OPEN");
        let (_, open) = refused["message"]
            .as_str()
            .unwrap()
            .split_once("Open screens:")
            .unwrap();
        assert!(
            !open.contains("relay-client-b") && open.contains("relay-client-7"),
            "{refused}"
        );

        // The member prompts the owner's agent from their own tab: the turn sees and drives only the member's screens.
        world
            .prompts_as(MEMBER, "relay-client-b", &world.member_attachment)
            .await;
        let (_, clients) = world.tool("chariox.ui_clients", json!({})).await;
        assert_eq!(listed_clients(&clients), ["relay-client-b"]);
        let (ok, state) = world.tool("chariox.ui_state", json!({})).await;
        assert!(ok, "{state}");
        assert_eq!(state["client"], "relay-client-b");
        for (tool, arguments) in [
            (
                "chariox.ui_state",
                json!({"target": {"client": "relay-client-7"}}),
            ),
            (
                "chariox.ui_state",
                json!({"target": {"name": "Mac · Chrome"}}),
            ),
            (
                "chariox.ui_catalog",
                json!({"target": {"client": "relay-client-7"}}),
            ),
            (
                "chariox.ui_invoke",
                json!({"target": {"client": "relay-client-7"}, "action": "app.open", "input": {"app": "vault"}}),
            ),
            (
                "chariox.ui_highlight",
                json!({"target": {"name": "Mac · Chrome"}, "control": "dock"}),
            ),
        ] {
            let (ok, refused) = world.tool(tool, arguments).await;
            assert!(
                !ok,
                "{tool} reached the owner's tab for the member: {refused}"
            );
            assert_eq!(refused["code"], "UI_CLIENT_NOT_OPEN", "{tool}");
            let (_, open) = refused["message"]
                .as_str()
                .unwrap()
                .split_once("Open screens:")
                .unwrap();
            assert!(
                !open.contains("relay-client-7") && open.contains("relay-client-b"),
                "{refused}"
            );
        }
        assert!(
            owners.events.try_recv().is_err(),
            "nothing was pushed to the owner's tab"
        );
        assert!(members.events.try_recv().is_err());
    });
}

#[test]
fn a_prompt_from_the_terminal_ui_leaves_the_turn_to_the_only_open_screen() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let request = world.submit(&world.attachment, "open the Vault");
        // The owner's local TUI: a person's Terminal connection that can never hold a UI surface.
        let mut tui = KernelCommand::from_local_request(
            format!("ui-tui-{:016x}", rand::random::<u64>()),
            None,
            None,
            &request,
        );
        tui.caller.caller_id = "local-terminal:conn-1".into();
        tui.caller.user_id = Some(OWNER.into());
        tui.caller.connection_class = Some(KernelConnectionClass::Terminal);
        world.router.dispatch(tui, request).await.unwrap();
        assert!(
            world.active_prompt().is_some(),
            "the TUI's prompt started a turn"
        );
        assert_eq!(
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .origin_client(&world.attachment),
            None
        );

        let (ok, state) = world.tool("chariox.ui_state", json!({})).await;
        assert!(ok, "no origin, so the person's only open screen: {state}");
        assert_eq!(state["client"], "relay-client-7");
        let invoke = world.tool(
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "vault"}}),
        );
        let answer = async {
            let (call_id, action, _) = pushed_call(&mut mine).await;
            assert_eq!(action, "app.open");
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-7"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!("vault")),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let ((ok, result), ()) = tokio::join!(invoke, answer);
        assert!(ok, "{result}");
        assert_eq!(result["value"], "vault");
    });
}

#[test]
fn an_agent_cannot_press_run_on_a_vm_at_a_waiting_command() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface_handling(
            "sub-mine",
            "relay-client-7",
            &["app.open", "room.job"],
            json!({"focused_at_ms": 1}),
        );
        world.person_prompts("relay-client-7").await;
        let vm = json!({"room": "r", "process_id": "job-1", "action": "run_remotely"});
        for (call, (ok, refused)) in [
            (
                "chariox.ui_invoke",
                world
                    .tool(
                        "chariox.ui_invoke",
                        json!({"action": "room.job", "input": vm}),
                    )
                    .await,
            ),
            (
                "ui batch",
                world
                    .ui_command(
                        "batch",
                        json!({"steps": [{"action": "room.job", "input": vm}]}),
                    )
                    .await,
            ),
        ] {
            assert!(!ok, "{call}: {refused}");
            assert_eq!(refused["code"], "person_only", "{call}: {refused}");
            let said = refused.to_string();
            assert!(said.contains("chariox.machines.acquire"), "{call}: {said}");
            assert!(said.contains("chariox.jobs.run"), "{call}: {said}");
        }
        assert!(
            mine.events.try_recv().is_err(),
            "nothing reaches the screen"
        );
    });
}

#[test]
fn the_agents_stop_cancels_its_call_in_flight() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        let point = world.tool(
            "chariox.ui_point",
            json!({"control": "dock.vault", "label": "here"}),
        );
        let stop = async {
            let (call_id, action, _) = pushed_call(&mut mine).await;
            assert_eq!(action, "ui.point");
            let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
                session_id: world.room.clone(),
                attachment_id: world.attachment.clone(),
                target_agent_id: Some(world.agent.clone()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            });
            let _ = world
                .router
                .dispatch(from_person("relay-client-7", &request), request)
                .await;
            call_id
        };
        let ((ok, payload), call_id) = tokio::join!(point, stop);
        assert!(!ok);
        assert_eq!(payload["code"], "CANCELLED", "{payload}");
        match mine.events.try_recv() {
            Ok(KernelEvent::UiActionCancelled {
                call_id: cancelled,
                code,
                ..
            }) => {
                assert_eq!((cancelled, code.as_str()), (call_id, "CANCELLED"));
            }
            other => panic!("expected ui_action_cancelled, got {other:?}"),
        }
    });
}

#[test]
fn the_persons_own_prompt_never_cancels_a_call_in_flight() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        let invoke = world.tool(
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "files"}}),
        );
        let person = async {
            let (call_id, _, _) = pushed_call(&mut mine).await;
            // The person types the next prompt to the same agent while its call runs: it queues behind the turn.
            let request = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                session_id: world.room.clone(),
                attachment_id: world.attachment.clone(),
                target_agent_id: Some(world.agent.clone()),
                prompt: "and then the Vault".into(),
                attachments: Vec::new(),
            });
            world
                .router
                .dispatch(from_person("relay-client-7", &request), request)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-7"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!("files")),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(invoke, person);
        assert!(ok, "the person's input did not cancel the call: {payload}");
        assert_eq!(payload["value"], "files");
        assert!(
            mine.events.try_recv().is_err(),
            "no ui_action_cancelled was sent"
        );
    });
}

#[test]
fn a_refused_prompt_does_not_change_the_origin() {
    run_in_large_stack(async {
        let world = world();
        world.person_prompts("relay-client-7").await;
        let refused = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: world.room.clone(),
            attachment_id: world.attachment.clone(),
            target_agent_id: Some("no-such-agent".into()),
            prompt: "open the Vault".into(),
            attachments: Vec::new(),
        });
        assert!(world
            .router
            .dispatch(from_person("relay-client-9", &refused), refused)
            .await
            .is_err());
        assert_eq!(
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .origin_client(&world.attachment)
                .map(|origin| origin.id)
                .as_deref(),
            Some("relay-client-7"),
            "only an accepted prompt records its sender"
        );
    });
}

impl World {
    async fn person_request(
        &self,
        client: &str,
        request: LocalDaemonRequest,
    ) -> crate::local::LocalDaemonResponse {
        self.router
            .dispatch(from_person(client, &request), request)
            .await
            .unwrap()
    }

    fn submit(&self, attachment: &str, prompt: &str) -> LocalDaemonRequest {
        LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: self.room.clone(),
            attachment_id: attachment.into(),
            target_agent_id: Some(self.agent.clone()),
            prompt: prompt.into(),
            attachments: Vec::new(),
        })
    }

    /// The agent's turn as the prompt owner holds it: what the UI tools read.
    fn active_prompt(&self) -> Option<(String, crate::session::PromptStatus, String)> {
        let state = self.router.runtime_state();
        let session = state.owned.session_store.get_session(&self.room).unwrap();
        state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, &self.agent)
            .map(|prompt| {
                (
                    prompt.id().to_owned(),
                    prompt.status(),
                    prompt.source_attachment_id().to_owned(),
                )
            })
    }

    fn turn_state(&self) -> Value {
        self.router
            .runtime_state()
            .owned
            .prompt_state_owner
            .turn_authority_snapshot(&self.room, &self.agent)
    }

    /// The origin the agent's UI tools see once the stopped turn has drained.
    async fn origin_after_stop(&self) -> Option<String> {
        self.drain_stopped_turn().await;
        self.origin().await
    }

    /// Waits until the stopped turn has drained; the agent's run stays.
    async fn drain_stopped_turn(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.turn_state()["active_prompt_status"] == "Cancelling" {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the stopped turn never drained: {}",
                self.turn_state()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.provider_keeps_running();
        let runs: Vec<_> = self
            .router
            .runtime_state()
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(BEARER)
            .iter()
            .map(|run| (run.id().to_owned(), run.state()))
            .collect();
        assert_eq!(runs.len(), 1, "the agent's run: {runs:?}");
    }

    async fn origin(&self) -> Option<String> {
        let (_, clients) = self.tool("chariox.ui_clients", json!({})).await;
        clients
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["origin"] == true)
            .map(|row| row["client"].as_str().unwrap().to_owned())
    }

    /// A provider such as Claude keeps its process after Stop; the metadata-only fixture run ends with its turn.
    fn provider_keeps_running(&self) {
        self.router
            .runtime_state()
            .owned
            .provider_store
            .write()
            .insert_run_for_test(self.run.clone());
    }

    fn stop(&self) -> LocalDaemonRequest {
        LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: self.room.clone(),
            attachment_id: self.attachment.clone(),
            target_agent_id: Some(self.agent.clone()),
            expected_prompt_id: None,
            expected_stop_ends: None,
        })
    }
}

fn queued(response: &crate::local::LocalDaemonResponse) -> bool {
    serde_json::to_value(response).unwrap()["PromptSubmitted"]["outcome"]["Queued"].is_object()
}

#[test]
fn a_prompt_sent_right_after_stop_keeps_its_senders_origin() {
    run_in_large_stack(async {
        let world = world();
        let (_mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let (_phone, _) = world.surface("sub-phone", "relay-client-9", "iPhone");
        world.person_prompts("relay-client-7").await;
        world.person_request("relay-client-7", world.stop()).await;
        let next = world
            .person_request(
                "relay-client-7",
                world.submit(&world.attachment, "open the terminal"),
            )
            .await;
        assert!(queued(&next), "it waits behind the stopped turn");
        assert_eq!(
            world.origin_after_stop().await.as_deref(),
            Some("relay-client-7"),
            "{}",
            world.turn_state()
        );
    });
}

#[test]
fn a_queued_prompt_keeps_its_own_senders_origin() {
    run_in_large_stack(async {
        let world = world();
        let (_mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let (_phone, _) = world.surface("sub-phone", "relay-client-9", "iPhone");
        world.person_prompts("relay-client-7").await;
        let from_phone = world
            .person_request(
                "relay-client-9",
                world.submit(&world.phone_attachment, "and on the desktop open Files"),
            )
            .await;
        assert!(queued(&from_phone), "sent while the desktop's turn runs");
        assert_eq!(
            world.origin().await.as_deref(),
            Some("relay-client-7"),
            "the running turn keeps its own origin"
        );
        world.person_request("relay-client-7", world.stop()).await;
        assert_eq!(
            world.origin_after_stop().await.as_deref(),
            Some("relay-client-9"),
            "the phone's turn is the phone's: {}",
            world.turn_state()
        );
    });
}

#[test]
fn a_late_call_of_a_stopped_turn_is_withdrawn_and_the_next_turn_acts_for_its_sender() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let (mut phone, _) = world.surface("sub-phone", "relay-client-9", "iPhone");
        world.person_prompts("relay-client-7").await;
        let from_phone = world
            .person_request(
                "relay-client-9",
                world.submit(&world.phone_attachment, "open Files"),
            )
            .await;
        assert!(queued(&from_phone));
        // The Stop: the desktop's turn is stopping while its provider drains.
        let state = world.router.runtime_state();
        let session = state.owned.session_store.get_session(&world.room).unwrap();
        state
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &world.agent)
            .unwrap();

        // The stopped turn's late call, while the stopped turn settles and the kernel adopts the phone's prompt about
        // 200 ms later.
        let late = world.tool(
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "vault"}}),
        );
        let adopt = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            state
                .owned
                .prompt_state_owner
                .cancel_active_prompt_only(&session, &world.agent)
                .unwrap();
            state
                .owned
                .prompt_state_owner
                .activate_next_queued_prompt(&session, &world.agent, None)
                .unwrap()
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(late, adopt);
        assert!(!ok);
        assert_eq!(payload["code"], "CANCELLED", "{payload}");
        assert!(
            mine.events.try_recv().is_err() && phone.events.try_recv().is_err(),
            "the late call was never pushed"
        );

        // The next turn's own call acts for its sender, the phone.
        let invoke = world.tool(
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "files"}}),
        );
        let screen = async {
            let (call_id, _, _) = pushed_call(&mut phone).await;
            state
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-9"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!("files")),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(invoke, screen);
        assert!(ok, "{payload}");
        assert!(mine.events.try_recv().is_err());
    });
}

#[test]
fn a_call_with_no_active_turn_is_not_reported_as_stopped() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let (mut phone, _) = world.surface("sub-phone", "relay-client-9", "iPhone");
        world.person_prompts("relay-client-7").await;
        let from_phone = world
            .person_request(
                "relay-client-9",
                world.submit(&world.phone_attachment, "open Files"),
            )
            .await;
        assert!(queued(&from_phone));
        // The kernel's turn ends without a Stop (the provider runs a turn of its own); the phone's prompt waits.
        let state = world.router.runtime_state();
        let session = state.owned.session_store.get_session(&world.room).unwrap();
        state
            .owned
            .prompt_state_owner
            .cancel_active_prompt_only(&session, &world.agent)
            .unwrap();
        assert_eq!(world.turn_state()["active_prompt_id"], Value::Null);

        let (ok, payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "vault"}}),
            )
            .await;
        assert!(!ok);
        assert_eq!(
            payload["code"], "no_active_turn",
            "nobody pressed Stop: {payload}"
        );
        assert!(mine.events.try_recv().is_err() && phone.events.try_recv().is_err());
        let (ok, read) = world.tool("chariox.ui_state", json!({})).await;
        assert!(ok, "{read}");
        assert_eq!(
            read["client"], "relay-client-9",
            "reads see the queued prompt's sender"
        );
    });
}

/// What the Assistant's `kernel_browser open` asks of the person's screen, and the screen's answer.
async fn assistant_opens_a_page(
    world: &World,
    screen: Option<&mut UiSurfaceStream>,
) -> Option<bool> {
    let state = world.router.runtime_state();
    let open = state.show_browser_for_assistant_open(BEARER);
    let Some(screen) = screen else {
        return open.await;
    };
    let answer = async {
        let (call_id, action, input) =
            match tokio::time::timeout(Duration::from_secs(10), screen.events.recv()).await {
                Ok(Some(KernelEvent::UiActionRequested {
                    call_id,
                    action,
                    input,
                    ..
                })) => (call_id, action, input),
                other => panic!("expected ui_action_requested, got {other:?}"),
            };
        assert_eq!(action, "app.open");
        assert_eq!(input, json!({"app": "browser"}));
        state
            .ui_surfaces()
            .answer(
                &owners_client("relay-client-7"),
                AnswerUiActionRequest {
                    call_id,
                    ok: true,
                    value: Some(json!({"opened": "browser"})),
                    code: None,
                    message: None,
                },
            )
            .unwrap();
    };
    tokio::join!(open, answer).0
}

#[test]
fn the_assistants_browser_open_shows_the_browser_once_per_turn() {
    run_in_large_stack(async {
        let world = world_of(true);
        let (mut screen, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        assert_eq!(
            assistant_opens_a_page(&world, Some(&mut screen)).await,
            Some(true),
            "the first open of the turn shows the Browser on the screen the prompt came from"
        );
        assert_eq!(
            assistant_opens_a_page(&world, None).await,
            Some(true),
            "a second open in the same turn asks nothing of the screen again"
        );
        assert!(screen.events.try_recv().is_err());
    });
}

impl World {
    /// The Room owner's browser `client` pushes the whole state of its tab at `revision`.
    fn push_state(&self, client: &str, surface: &str, revision: u64, state: Value) {
        self.router
            .runtime_state()
            .ui_surfaces()
            .update_state(
                &owners_client(client),
                UpdateUiStateRequest {
                    surface_id: surface.into(),
                    revision,
                    state,
                },
            )
            .unwrap();
    }
}

#[test]
fn ui_changes_answers_what_changed_since_a_revision_and_waits_for_the_next() {
    run_in_large_stack(async {
        let world = world();
        let (mine, surface) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.push_state(
            "relay-client-7",
            &surface,
            1,
            json!({"focused_at_ms": 1, "windows": ["vault"], "theme": "dark"}),
        );
        world.push_state(
            "relay-client-7",
            &surface,
            2,
            json!({"focused_at_ms": 1, "windows": ["vault"]}),
        );
        world.push_state(
            "relay-client-7",
            &surface,
            2,
            json!({"focused_at_ms": 1, "stale": true}),
        );

        // Discover `ui changes` and `ui batch` on demand through command search and docs.
        let (ok, search) = world
            .tool(
                "chariox.commands.search",
                json!({"query": "wait for the next screen change"}),
            )
            .await;
        assert!(ok, "{search}");
        assert!(
            search["commands"]
                .as_array()
                .unwrap()
                .iter()
                .any(|doc| doc["name"] == "ui changes"),
            "{search}"
        );
        for cmd in ["ui changes", "ui batch"] {
            let (ok, doc) = world
                .tool("chariox.commands.docs", json!({"command": cmd}))
                .await;
            assert!(ok && doc["routed"] == json!(true), "{cmd}: {doc}");
        }

        let (ok, read) = world
            .ui_command(
                "changes",
                json!({"target": {"name": "mac · chrome"}, "since": 0}),
            )
            .await;
        assert!(ok, "{read}");
        assert_eq!(
            (&read["client"], &read["revision"], &read["reset"]),
            (&json!("relay-client-7"), &json!(2), &json!(false))
        );
        assert_eq!(
            read["changes"],
            json!([
                {"revision": 1, "changed": {"windows": ["vault"], "theme": "dark"}, "removed": []},
                {"revision": 2, "changed": {}, "removed": ["theme"]},
            ]),
            "the top-level keys each newer state changed; an older revision changes nothing"
        );
        let started = tokio::time::Instant::now();
        let (_, read) = world
            .ui_command("changes", json!({"since": 1, "wait_ms": 30000}))
            .await;
        assert_eq!(read["changes"].as_array().map(Vec::len), Some(1), "{read}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a newer change answers at once"
        );
        let (_, read) = world.ui_command("changes", json!({"since": 2})).await;
        assert_eq!(
            (&read["revision"], &read["changes"]),
            (&json!(2), &json!([])),
            "up to date and no wait: nothing"
        );

        // A wait ends with the next change.
        let wait = world.ui_command("changes", json!({"since": 2, "wait_ms": 10000}));
        let person = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            world.push_state(
                "relay-client-7",
                &surface,
                3,
                json!({"focused_at_ms": 1, "windows": ["vault", "files"]}),
            );
        };
        let ((ok, read), ()) = tokio::join!(wait, person);
        assert!(ok, "{read}");
        assert_eq!(
            read["changes"],
            json!([{"revision": 3, "changed": {"windows": ["vault", "files"]}, "removed": []}])
        );
        let started = tokio::time::Instant::now();
        let (ok, read) = world
            .ui_command("changes", json!({"since": 3, "wait_ms": 300}))
            .await;
        assert!(ok && read["changes"] == json!([]), "{read}");
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "it waited wait_ms for a change"
        );

        // 256 changes are kept: a `since` older than them answers the whole state.
        for revision in 4..260 {
            world.push_state(
                "relay-client-7",
                &surface,
                revision,
                json!({"focused_at_ms": 1, "count": revision}),
            );
        }
        let (_, read) = world.ui_command("changes", json!({"since": 3})).await;
        assert_eq!(
            (
                read["reset"].clone(),
                read["changes"].as_array().map(Vec::len)
            ),
            (json!(false), Some(256))
        );
        let (_, read) = world.ui_command("changes", json!({"since": 2})).await;
        assert_eq!(read["reset"], true, "{read}");
        assert_eq!(
            (&read["revision"], &read["state"]),
            (&json!(259), &json!({"focused_at_ms": 1, "count": 259}))
        );
        assert!(read.get("changes").is_none());

        // A change over 16 KiB is not kept: reads from before it answer the whole state.
        world.push_state(
            "relay-client-7",
            &surface,
            260,
            json!({"focused_at_ms": 1, "count": 259, "draft": "x".repeat(17 * 1024)}),
        );
        let (_, read) = world.ui_command("changes", json!({"since": 259})).await;
        assert_eq!(
            (&read["reset"], &read["revision"]),
            (&json!(true), &json!(260))
        );
        world.push_state(
            "relay-client-7",
            &surface,
            261,
            json!({"focused_at_ms": 1, "count": 259}),
        );
        let (_, read) = world.ui_command("changes", json!({"since": 260})).await;
        assert_eq!(
            read["changes"],
            json!([{"revision": 261, "changed": {}, "removed": ["draft"]}])
        );
        let (_, read) = world.ui_command("changes", json!({"since": 9000})).await;
        assert_eq!(
            read["reset"], true,
            "a revision this tab never had (another tab's, an earlier registration's)"
        );

        // The screen closes during the wait.
        let wait = world.ui_command("changes", json!({"since": 261, "wait_ms": 10000}));
        let close = async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(mine);
        };
        let ((ok, read), ()) = tokio::join!(wait, close);
        assert!(!ok);
        assert_eq!(read["code"], "UI_CLIENT_GONE", "{read}");
    });
}

impl World {
    /// The screen `client` answers its next call: ok with `value`, else failed with `code`.
    async fn answers(
        &self,
        stream: &mut UiSurfaceStream,
        client: &str,
        outcome: Result<Value, &str>,
    ) -> String {
        let (call_id, action, _) = pushed_call(stream).await;
        let answer = match outcome {
            Ok(value) => AnswerUiActionRequest {
                call_id,
                ok: true,
                value: Some(value),
                code: None,
                message: None,
            },
            Err(code) => AnswerUiActionRequest {
                call_id,
                ok: false,
                value: None,
                code: Some(code.into()),
                message: Some("no such control".into()),
            },
        };
        self.router
            .runtime_state()
            .ui_surfaces()
            .answer(&owners_client(client), answer)
            .unwrap();
        action
    }

    /// The `ui_tool` log lines of this world's agent for `chariox.ui_batch`: (action, outcome).
    fn batch_log(&self, capture: &crate::logging::capture::LogCapture) -> Vec<(String, String)> {
        capture
            .records()
            .iter()
            .filter_map(|record| record.strip_prefix("daemon.ui_tools ui_tool "))
            .filter_map(|fields| serde_json::from_str::<Value>(fields).ok())
            .filter(|fields| fields["tool"] == "ui_batch" && fields["agent"] == self.agent.as_str())
            .map(|fields| {
                (
                    fields["action"].as_str().unwrap().to_owned(),
                    fields["outcome"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

fn logged(lines: &[(&str, &str)]) -> Vec<(String, String)> {
    lines
        .iter()
        .map(|(action, outcome)| ((*action).to_owned(), (*outcome).to_owned()))
        .collect()
}

#[test]
fn ui_batch_runs_its_steps_in_order_and_stops_at_the_first_failure() {
    run_in_large_stack(async {
        let capture = crate::logging::capture::start();
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        let three = json!({"steps": [
            {"action": "app.open", "input": {"app": "vault"}},
            {"tool": "point", "control": "dock.vault", "label": "here"},
            {"tool": "highlight", "control": "dock.vault"},
        ]});
        let (ok, refused) = world.ui_command("batch", three.clone()).await;
        assert!(!ok);
        assert_eq!(refused["code"], "no_active_turn", "{refused}");
        world.person_prompts("relay-client-7").await;

        let batch = world.ui_command("batch", three);
        let screen = async {
            let mut ran = Vec::new();
            for value in ["opened", "pointed", "ringed"] {
                ran.push(
                    world
                        .answers(&mut mine, "relay-client-7", Ok(json!(value)))
                        .await,
                );
            }
            ran
        };
        let ((ok, payload), ran) = tokio::join!(batch, screen);
        assert!(ok, "{payload}");
        assert_eq!(ran, ["app.open", "ui.point", "ui.highlight"]);
        assert_eq!(
            payload,
            json!({"ok": true, "steps": [
                {"action": "app.open", "outcome": "ok", "value": "opened"},
                {"action": "ui.point", "outcome": "ok", "value": "pointed"},
                {"action": "ui.highlight", "outcome": "ok", "value": "ringed"},
            ]})
        );

        // The screen fails the second step: the third is not run.
        let batch = world.ui_command(
            "batch",
            json!({"target": {"name": "Mac · Chrome"}, "steps": [
                {"action": "app.open", "input": {"app": "files"}},
                {"tool": "highlight", "control": "nowhere"},
                {"action": "app.open", "input": {"app": "vault"}},
            ]}),
        );
        let screen = async {
            world
                .answers(&mut mine, "relay-client-7", Ok(json!("files")))
                .await;
            world
                .answers(&mut mine, "relay-client-7", Err("control_not_found"))
                .await;
        };
        let ((ok, payload), ()) = tokio::join!(batch, screen);
        assert!(!ok);
        assert_eq!(
            payload,
            json!({"ok": false, "stopped_at": 1, "code": "control_not_found", "message": "no such control", "steps": [
                {"action": "app.open", "outcome": "ok", "value": "files"},
                {"action": "ui.highlight", "outcome": "control_not_found", "message": "no such control"},
                {"action": "app.open", "outcome": "not_run"},
            ]})
        );
        assert!(
            mine.events.try_recv().is_err(),
            "the step after the failure never reached the screen"
        );

        // Every step passes the gates of chariox.ui_invoke before the first runs.
        for (step, code) in [
            (
                json!({"action": "vault.unlock", "input": {}}),
                "person_only",
            ),
            (
                json!({"action": "app.open", "input": {"app": ""}}),
                "invalid_input",
            ),
            (
                json!({"action": "room.star", "input": {"room": world.room, "starred": true}}),
                "action_not_registered",
            ),
            (json!({"tool": "point", "label": "where?"}), "invalid_input"),
            (
                json!({"tool": "click", "control": "dock"}),
                "invalid_arguments",
            ),
        ] {
            let (ok, payload) = world
                .ui_command(
                    "batch",
                    json!({"steps": [{"action": "app.open", "input": {"app": "vault"}}, step]}),
                )
                .await;
            assert!(!ok);
            assert_eq!(
                (&payload["stopped_at"], &payload["code"]),
                (&json!(1), &json!(code)),
                "{payload}"
            );
            assert_eq!(
                payload["steps"][0],
                json!({"action": "app.open", "outcome": "not_run"}),
                "{payload}"
            );
        }
        assert!(
            mine.events.try_recv().is_err(),
            "a refused batch runs nothing"
        );
        let (ok, refused) = world
            .ui_command(
                "batch",
                json!({"steps": vec![json!({"tool": "highlight", "control": "dock"}); 17]}),
            )
            .await;
        assert!(!ok);
        assert_eq!(refused["code"], "invalid_arguments", "{refused}");

        let log = world.batch_log(&capture);
        assert_eq!(
            log[..9],
            logged(&[
                ("-", "no_active_turn"),
                ("app.open", "ok"),
                ("ui.point", "ok"),
                ("ui.highlight", "ok"),
                ("app.open", "ok"),
                ("ui.highlight", "control_not_found"),
                ("app.open", "not_run"),
                ("app.open", "not_run"),
                ("vault.unlock", "person_only"),
            ])[..],
            "one line per step: {log:?}"
        );
    });
}

#[test]
fn the_agents_stop_ends_the_batch_step_in_flight_and_runs_nothing_after() {
    run_in_large_stack(async {
        let capture = crate::logging::capture::start();
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        let batch_cmd = json!({"command": format!("ui batch '{}'", json!({"steps": [
            {"action": "app.open", "input": {"app": "vault"}},
            {"tool": "highlight", "control": "dock.vault"},
        ]}))});
        let batch = world.router.dispatch_authenticated_runtime_tool_call(
            BEARER,
            "chariox.room.run_command",
            batch_cmd,
        );
        let stop = async {
            let (call_id, action, _) = pushed_call(&mut mine).await;
            assert_eq!(action, "app.open");
            let request = world.stop();
            let _ = world
                .router
                .dispatch(from_person("relay-client-7", &request), request)
                .await;
            call_id
        };
        let (batch_res, call_id) = tokio::join!(batch, stop);
        // Stop ends the provider run while the batch is in flight: `ui_batch` cancels the in-flight
        // screen step and skips step 2, and `room.run_command` refuses releasing a result to the
        // stale stopped provider run (MP-08/MP-11).
        match batch_res {
            Err(crate::error::DaemonError::MachineRequest { code, message }) => {
                assert_eq!(code, "room_tool_refused");
                assert_eq!(message, "room tool caller provider run is stale");
            }
            other => panic!("expected stale provider run refusal after stop, got {other:?}"),
        }
        match mine.events.try_recv() {
            Ok(KernelEvent::UiActionCancelled {
                call_id: cancelled,
                code,
                ..
            }) => {
                assert_eq!((cancelled, code.as_str()), (call_id, "CANCELLED"));
            }
            other => panic!("expected ui_action_cancelled, got {other:?}"),
        }
        assert!(
            mine.events.try_recv().is_err(),
            "nothing after the stopped step was sent"
        );
        assert_eq!(
            world.batch_log(&capture),
            logged(&[("app.open", "CANCELLED"), ("ui.highlight", "not_run")])
        );
    });
}

#[test]
fn row_883_hidden_assistant_thread_uses_ui_tools_with_phone_origin_and_desktop_target() {
    run_in_large_stack(async {
        // Row 883 + Row 1134: an assistant's hidden Room (no_subscribe) uses the exact same UI
        // tools and origin-client targeting: a prompt from the phone opens installed Apps/services
        // on the phone, while an explicit desktop target opens on the desktop only.
        let worktree = crate::test_support::TestWorktree::new("ui-agent-assistant");
        let config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(worktree.path().join("history"));
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let mut session_req = worktree.session_request();
        session_req.no_subscribe = true;
        let (room, actor) = crate::app::KernelSessionService::new(&mut app)
            .create_session(session_req)
            .unwrap();
        let owner = room.owner_user_id().to_string();
        let phone_attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::for_user(
                room.id(),
                "phone-assistant",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                owner.clone(),
            ))
            .unwrap()
            .id()
            .to_owned();
        let request =
            LaunchProviderRequest::new(room.id(), "dev-stub", "dev-stub", "default", "default")
                .with_agent_id(actor.id());
        let mut run = RuntimeProviderRun::new(
            "ui-assistant-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "metadata-only".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: Some(worktree.path().to_owned()),
                structured_endpoint: None,
            },
        );
        run.mark_running();
        run.set_runtime_mcp_auth_token(Some(BEARER.into()));
        app.providers_mut().insert_run_for_test(run.clone());
        let router = CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            2,
        );
        router
            .runtime_state()
            .owned
            .provider_run_projection
            .update(run);

        let tool_names: Vec<String> = router
            .runtime_state()
            .runtime_tool_specs_for_auth_token(BEARER)
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        for required in [
            "chariox.ui_clients",
            "chariox.ui_state",
            "chariox.ui_catalog",
            "chariox.ui_invoke",
            "chariox.ui_point",
            "chariox.ui_highlight",
        ] {
            assert!(
                tool_names.iter().any(|name| name == required),
                "missing UI tool {required} in assistant hidden thread"
            );
        }
        for room_only in ["chariox.ui_changes", "chariox.ui_batch"] {
            assert!(
                !tool_names.iter().any(|name| name == room_only),
                "{room_only} must stay off the tool catalog as a room command"
            );
        }

        let surfaces = router.runtime_state().ui_surfaces().clone();
        let registrations: Vec<_> = catalogue()
            .iter()
            .filter(|action| action.name == "app.open" || action.name == "settings.open")
            .cloned()
            .collect();
        let phone_client = UiClient {
            id: "relay-phone-1".into(),
            person: owner.clone(),
        };
        let desktop_client = UiClient {
            id: "relay-desktop-1".into(),
            person: owner.clone(),
        };
        let mut phone_stream = surfaces
            .open_stream("sub-phone", &phone_client, "key-phone")
            .unwrap();
        surfaces
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-phone".into(),
                    name: "iPhone · Safari".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: registrations.clone(),
                    state: json!({"focused_at_ms": 10}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        let mut desktop_stream = surfaces
            .open_stream("sub-desktop", &desktop_client, "key-desktop")
            .unwrap();
        surfaces
            .register(
                &desktop_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-desktop".into(),
                    name: "Mac · Chrome".into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations,
                    state: json!({"focused_at_ms": 20}),
                    resume_surface_id: None,
                },
            )
            .unwrap();

        let prompt_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: room.id().to_owned(),
            attachment_id: phone_attachment,
            target_agent_id: Some(actor.id().to_owned()),
            prompt: "open my mail app, then open Files on my desktop".into(),
            attachments: Vec::new(),
        });
        router
            .dispatch(from_user(&owner, "relay-phone-1", &prompt_req), prompt_req)
            .await
            .unwrap();

        // Default target = phone origin: open installed App "Mail" on the phone only.
        let runtime_state = router.runtime_state();
        let phone_invoke = runtime_state.dispatch_authenticated_runtime_tool_call(
            BEARER,
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "Mail"}}),
        );
        let phone_side = async {
            let (call_id, action, agent) = pushed_call(&mut phone_stream).await;
            assert_eq!(action, "app.open");
            assert_eq!(agent["id"], json!(actor.id()));
            surfaces
                .answer(
                    &phone_client,
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": "Mail"})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let (phone_res, ()) = tokio::join!(phone_invoke, phone_side);
        let phone_res = phone_res.unwrap();
        assert!(phone_res.ok, "{:?}", phone_res.payload);
        assert!(
            desktop_stream.events.try_recv().is_err(),
            "desktop stayed untouched on default phone-origin call"
        );

        // Explicit desktop target from the same phone turn: open Files on desktop only.
        let desktop_invoke = runtime_state.dispatch_authenticated_runtime_tool_call(
            BEARER,
            "chariox.ui_invoke",
            json!({"target": {"kind": "desktop"}, "action": "app.open", "input": {"app": "files"}}),
        );
        let desktop_side = async {
            let (call_id, action, agent) = pushed_call(&mut desktop_stream).await;
            assert_eq!(action, "app.open");
            assert_eq!(agent["id"], json!(actor.id()));
            surfaces
                .answer(
                    &desktop_client,
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": "files"})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let (desktop_res, ()) = tokio::join!(desktop_invoke, desktop_side);
        let desktop_res = desktop_res.unwrap();
        assert!(desktop_res.ok, "{:?}", desktop_res.payload);
        assert!(
            phone_stream.events.try_recv().is_err(),
            "phone stayed untouched when targeting desktop"
        );
    });
}

#[test]
fn a_room_agents_browser_open_never_touches_the_screen() {
    run_in_large_stack(async {
        let world = world_of(false);
        let (mut screen, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        assert_eq!(assistant_opens_a_page(&world, None).await, None);
        assert!(screen.events.try_recv().is_err());
    });
}

#[test]
fn p1_kernel_refuses_person_only_actions_and_carries_the_rest_to_the_screen() {
    run_in_large_stack(async {
        let world = world();
        let client = owners_client("relay-client-7");
        let surfaces = world.router.runtime_state().ui_surfaces().clone();
        let mut mine = surfaces.open_stream("sub-p1", &client, "key-p1").unwrap();
        let registrations: Vec<_> = catalogue()
            .iter()
            .filter(|action| {
                matches!(
                    action.name.as_str(),
                    "app.open" | "room.open" | "room.rename" | "room.star"
                )
            })
            .cloned()
            .collect();
        surfaces
            .register(
                &client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-p1".into(),
                    name: "Mac · Chrome".into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations,
                    state: json!({"focused_at_ms": 1}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        world.person_prompts("relay-client-7").await;

        // Person-only actions (Vault unlock, payments, passkeys) and undeclared controls stay
        // refused in the kernel before anything reaches the screen.
        for (action, input, expected_code) in [
            ("vault.unlock", json!({}), "person_only"),
            ("payment.approve", json!({}), "person_only"),
            ("passkey.approve", json!({}), "person_only"),
            (
                "interaction.answer",
                json!({"room": world.room, "interaction": "perm-1", "choice": "allow"}),
                "unknown_action",
            ),
            (
                "room.extensions",
                json!({"room": world.room, "agent": world.agent, "kind": "mcp", "name": "github", "granted": true}),
                "unknown_action",
            ),
            (
                "room.agent_delete",
                json!({"room": "second-room", "agent": "agent-2"}),
                "unknown_action",
            ),
            (
                "room.invite",
                json!({"room": world.room, "level": "full"}),
                "unknown_action",
            ),
            (
                "skills.review",
                json!({"action": "confirm"}),
                "unknown_action",
            ),
            (
                "kernel.copy",
                json!({"action": "answer_review", "choice": "approve"}),
                "unknown_action",
            ),
        ] {
            let (ok, payload) = world
                .ui_command(
                    "batch",
                    json!({"steps": [
                        {"action": "app.open", "input": {"app": "files"}},
                        {"action": action, "input": input},
                    ]}),
                )
                .await;
            assert!(!ok, "{action} must be refused in ui batch: {payload}");
            assert_eq!(payload["code"], expected_code, "{action}: {payload}");
            assert_eq!(
                payload["steps"][0]["outcome"], "not_run",
                "{action}: {payload}"
            );

            let (ok, payload) = world
                .tool(
                    "chariox.ui_invoke",
                    json!({"action": action, "input": input}),
                )
                .await;
            assert!(!ok, "{action} must be refused in ui_invoke: {payload}");
            assert_eq!(payload["code"], expected_code, "{action}: {payload}");
        }

        assert!(
            mine.events.try_recv().is_err(),
            "no refused action may push anything to the screen"
        );

        // The owner's agent acts on another Room of the owner as on its own: the kernel carries the call.
        let other_rename = world.tool(
            "chariox.ui_invoke",
            json!({"action": "room.rename", "input": {"room": "second-room", "name": "Renamed"}}),
        );
        let screen = world.answers(&mut mine, "relay-client-7", Ok(json!({"renamed": true})));
        let ((ok, payload), action) = tokio::join!(other_rename, screen);
        assert!(ok && action == "room.rename", "{payload}");

        // Mutating this turn's own Room and opening another Room succeed too.
        let own_rename = world.tool(
            "chariox.ui_invoke",
            json!({"action": "room.rename", "input": {"room": world.room, "name": "Renamed"}}),
        );
        let screen = world.answers(&mut mine, "relay-client-7", Ok(json!({"renamed": true})));
        let ((ok, payload), action) = tokio::join!(own_rename, screen);
        assert!(ok && action == "room.rename", "{payload}");

        let other_open = world.tool(
            "chariox.ui_invoke",
            json!({"action": "room.open", "input": {"room": "second-room"}}),
        );
        let screen = world.answers(
            &mut mine,
            "relay-client-7",
            Ok(json!({"opened": "second-room"})),
        );
        let ((ok, payload), action) = tokio::join!(other_open, screen);
        assert!(ok && action == "room.open", "{payload}");
    });
}

#[test]
fn row_456_cloud_account_room_delete_and_kernel_remove_are_carried_to_the_screen() {
    run_in_large_stack(async {
        let world = world();
        let client = owners_client("relay-client-456");
        let surfaces = world.router.runtime_state().ui_surfaces().clone();
        let mut mine = surfaces.open_stream("sub-456", &client, "key-456").unwrap();
        let registrations: Vec<_> = catalogue()
            .iter()
            .filter(|action| {
                matches!(
                    action.name.as_str(),
                    "account.sign_in"
                        | "account.cancel_sign_in"
                        | "account.sign_out"
                        | "room.delete"
                        | "room.undo_delete"
                        | "kernel.remove"
                        | "kernel.undo_remove"
                        | "settings.kernel"
                )
            })
            .cloned()
            .collect();
        surfaces
            .register(
                &client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-456".into(),
                    name: "Mac · Chrome".into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations,
                    state: json!({"focused_at_ms": 1}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        world.person_prompts("relay-client-456").await;

        for (action, input) in [
            ("account.sign_in", json!({})),
            ("account.cancel_sign_in", json!({})),
            ("account.sign_out", json!({})),
            ("room.delete", json!({"room": "second-room"})),
            ("room.undo_delete", json!({"room": "second-room"})),
            ("kernel.remove", json!({"machine": "b3"})),
            ("kernel.undo_remove", json!({"machine": "b3"})),
            (
                "settings.kernel",
                json!({"action": "remove", "machine": "b3", "confirm": true}),
            ),
        ] {
            let invoke = world.tool(
                "chariox.ui_invoke",
                json!({"action": action, "input": input}),
            );
            let screen = world.answers(&mut mine, "relay-client-456", Ok(json!({"done": action})));
            let ((ok, payload), seen) = tokio::join!(invoke, screen);
            assert!(ok && seen == action, "{action} must be carried: {payload}");
        }
    });
}

#[test]
fn the_assistants_browser_open_without_a_screen_says_so_and_is_not_refused() {
    run_in_large_stack(async {
        let world = world_of(true);
        world.person_prompts("relay-client-7").await;

        assert_eq!(assistant_opens_a_page(&world, None).await, Some(false));
    });
}

#[test]
fn p2_completion_check_refuses_ui_room_commands_with_nothing_pushed() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-p2", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        let session = world
            .router
            .runtime_state()
            .owned
            .session_store
            .get_session(&world.room)
            .unwrap();
        let check = crate::session::PromptQueueItem::new(
            "goal-check-ui",
            &world.attachment,
            &world.agent,
            "Check completion",
            crate::session::PromptStatus::Running,
        )
        .with_prompt_origin(crate::session::PromptOrigin::CompletionCheck);
        let owner = &world.router.runtime_state().owned.prompt_state_owner;
        let original = owner
            .active_prompt_for_agent(&session, &world.agent)
            .unwrap();
        assert!(owner.replace_active_prompt_if_matches(&session, &world.agent, &original, check,));

        // Local path via chariox.room.run_command: both ui batch and ui changes must be refused.
        let (ok, batch_payload) = world
            .ui_command(
                "batch",
                json!({"steps": [{"tool": "highlight", "control": "dock.vault"}]}),
            )
            .await;
        assert!(
            !ok,
            "ui batch must refuse in completion_check: {batch_payload}"
        );
        assert!(
            batch_payload.to_string().contains("completion_check"),
            "{batch_payload}"
        );

        let (ok, changes_payload) = world.ui_command("changes", json!({"since": 0})).await;
        assert!(
            !ok,
            "ui changes must refuse in completion_check: {changes_payload}"
        );
        assert!(
            changes_payload.to_string().contains("completion_check"),
            "{changes_payload}"
        );

        assert!(
            mine.events.try_recv().is_err(),
            "completion_check must never push anything to the screen"
        );
    });
}

#[test]
fn p3_ui_room_commands_preserve_apostrophes_and_enforce_wait_ms_and_label_limits() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-p3", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        // Raw JSON preserves apostrophes verbatim (no shell quote dropping).
        let raw_batch = world.tool(
            "chariox.room.run_command",
            json!({"command": r#"ui batch {"steps":[{"tool":"point","x":1,"y":2,"label":"rock 'n' roll"}]}"#}),
        );
        let screen = async {
            let (call_id, action, _) =
                match tokio::time::timeout(Duration::from_secs(5), mine.events.recv()).await {
                    Ok(Some(KernelEvent::UiActionRequested {
                        call_id,
                        action,
                        input,
                        ..
                    })) => {
                        assert_eq!(input["label"], json!("rock 'n' roll"));
                        (call_id, action, input)
                    }
                    other => panic!("expected ui.point with apostrophes preserved, got {other:?}"),
                };
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-7"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"shown": true})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
            action
        };
        let ((ok, payload), action) = tokio::join!(raw_batch, screen);
        assert!(ok && action == "ui.point", "{payload}");

        // Unescaped apostrophes inside single-quoted JSON are refused instead of silently dropped.
        let (ok, bad_quotes) = world
            .tool(
                "chariox.room.run_command",
                json!({"command": r#"ui batch '{"steps":[{"tool":"point","x":1,"y":2,"label":"rock 'n' roll"}]}'"#}),
            )
            .await;
        assert!(!ok, "unescaped apostrophes must be refused: {bad_quotes}");
        assert!(
            bad_quotes.to_string().contains("unbalanced single quotes"),
            "{bad_quotes}"
        );

        // wait_ms > 30000 is refused rather than silently clamped.
        let (ok, bad_wait) = world
            .ui_command("changes", json!({"since": 0, "wait_ms": 30001}))
            .await;
        assert!(!ok, "wait_ms > 30000 must be refused: {bad_wait}");
        assert_eq!(bad_wait["code"], "invalid_arguments", "{bad_wait}");

        // label > 200 chars is refused in ui batch point step.
        let (ok, bad_label) = world
            .ui_command(
                "batch",
                json!({"steps": [{"tool": "point", "x": 1, "y": 2, "label": "x".repeat(201)}]}),
            )
            .await;
        assert!(!ok, "label > 200 chars must be refused: {bad_label}");
        assert_eq!(bad_label["code"], "invalid_input", "{bad_label}");
        assert!(mine.events.try_recv().is_err());
    });
}

impl World {
    /// The Room owner's tab `client` that handles `actions` and shows `state`.
    fn surface_handling(
        &self,
        subscription: &str,
        client: &str,
        actions: &[&str],
        state: Value,
    ) -> (UiSurfaceStream, String) {
        let client = owners_client(client);
        let surfaces = self.router.runtime_state().ui_surfaces().clone();
        let stream = surfaces
            .open_stream(subscription, &client, &format!("key-{subscription}"))
            .unwrap();
        let registrations = catalogue()
            .iter()
            .filter(|action| actions.contains(&action.name.as_str()))
            .cloned()
            .collect();
        let surface = surfaces
            .register(
                &client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: subscription.into(),
                    name: "Mac · Chrome".into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations,
                    state,
                    resume_surface_id: None,
                },
            )
            .unwrap();
        (stream, surface)
    }
}

/// A screen with a window of the turn's Room and one of another Room; `focused` names the focused one.
fn two_room_screen(own_room: &str, focused: &str) -> Value {
    json!({"focused_at_ms": 1, "windows": [
        {"id": "w-own", "app": "room", "room": {"id": own_room, "title": ROOM_ALIAS}, "focused": focused == "w-own"},
        {"id": "w-other", "app": "room", "room": {"id": "second-room", "title": "Second"}, "focused": focused == "w-other"},
    ]})
}

/// The next call pushed on `stream`: its id, action and input.
async fn pushed_input(stream: &mut UiSurfaceStream) -> (String, String, Value) {
    match tokio::time::timeout(Duration::from_secs(10), stream.events.recv()).await {
        Ok(Some(KernelEvent::UiActionRequested {
            call_id,
            action,
            input,
            ..
        })) => (call_id, action, input),
        other => panic!("expected ui_action_requested, got {other:?}"),
    }
}

/// Sol's review of 7e7949286d (row 883): the kernel carries the owner's agent's Notification center actions and never
/// checks whose Room they touch. "Mark all read" reaches the screen like any other card action.
#[test]
fn mark_all_read_reaches_the_screen() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface_handling(
            "sub-mark-all",
            "relay-client-7",
            &["notifications.card"],
            json!({"focused_at_ms": 1}),
        );
        world.person_prompts("relay-client-7").await;
        let invoke = world.tool(
            "chariox.ui_invoke",
            json!({"action": "notifications.card", "input": {"action": "mark_all_read"}}),
        );
        let screen = world.answers(&mut mine, "relay-client-7", Ok(json!({"marked": 12})));
        let ((ok, payload), action) = tokio::join!(invoke, screen);
        assert!(ok, "{payload}");
        assert_eq!(action, "notifications.card");
        assert_eq!(payload, json!({"ok": true, "value": {"marked": 12}}));
    });
}

/// Row 883: a card or a subscription of another Room of the owner is the person's to triage, and so their agent's.
#[test]
fn card_and_subscription_actions_on_another_rooms_notice_reach_the_screen() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface_handling(
            "sub-other-notices",
            "relay-client-7",
            &["notifications.subscription", "notifications.card"],
            json!({"focused_at_ms": 1}),
        );
        world.person_prompts("relay-client-7").await;
        let own_kernel = world
            .router
            .runtime_state()
            .owned
            .config_projection
            .snapshot()
            .daemon_id;
        // A subscription of another Room on this kernel.
        world
            .router
            .runtime_state()
            .owned
            .durable_state_store
            .notify(
                crate::durable_state::workflow_notifications::NotificationOperation::RemoteAttach {
                    subscription: crate::local::WorkflowNotificationSubscription {
                        subscription_id: "sub-other-room".into(),
                        source_id: "src-1".into(),
                        owner_user_id: OWNER.into(),
                        created_by_user_id: OWNER.into(),
                        target_kernel_id: own_kernel.clone(),
                        target_kind: crate::local::WorkflowNotificationTargetKind::Agent,
                        session_id: "second-room".into(),
                        workflow_id: String::new(),
                        publication_id: "pub-2".into(),
                        endpoint_id: world.agent.clone(),
                        queue_id: "agent".into(),
                        source_available: true,
                        source_kernel_id: own_kernel,
                        agent_id: Some(world.agent.clone()),
                        trigger_id: Some("pub-2".into()),
                    },
                },
            )
            .unwrap();
        for (action, input) in [
            (
                "notifications.card",
                json!({"action": "mark_read", "card_id": "card-of-other-room"}),
            ),
            (
                "notifications.card",
                json!({"action": "snooze_hour", "card_id": "card-of-other-room"}),
            ),
            (
                "notifications.subscription",
                json!({"action": "pause", "subscription_id": "sub-other-room"}),
            ),
            (
                "notifications.subscription",
                json!({"action": "set_mode", "subscription_id": "sub-other-room", "mode": "steer"}),
            ),
        ] {
            let invoke = world.tool(
                "chariox.ui_invoke",
                json!({"action": action, "input": input}),
            );
            let screen = async {
                let (call_id, pushed, carried) = pushed_input(&mut mine).await;
                world
                    .router
                    .runtime_state()
                    .ui_surfaces()
                    .answer(
                        &owners_client("relay-client-7"),
                        AnswerUiActionRequest {
                            call_id,
                            ok: true,
                            value: Some(json!({"done": true})),
                            code: None,
                            message: None,
                        },
                    )
                    .unwrap();
                (pushed, carried)
            };
            let ((ok, payload), (pushed, carried)) = tokio::join!(invoke, screen);
            assert!(ok, "{action} {input}: {payload}");
            assert_eq!(pushed, action);
            assert_eq!(
                carried, input,
                "the input reaches the screen as the agent sent it"
            );
        }
    });
}

/// Row 883: `room.open` naming another of the owner's kernels is carried to the screen, which opens that kernel's
/// Room, as on main before the C1 pass.
#[test]
fn room_open_on_another_machine_is_carried_to_the_screen() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface_handling(
            "sub-other-machine",
            "relay-client-7",
            &["room.open"],
            json!({"focused_at_ms": 1}),
        );
        world.person_prompts("relay-client-7").await;
        let input = json!({"room": "Landing", "machine": "studio-kernel"});
        let invoke = world.tool(
            "chariox.ui_invoke",
            json!({"action": "room.open", "input": input.clone()}),
        );
        let screen = async {
            let (call_id, action, carried) = pushed_input(&mut mine).await;
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-7"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": "Landing"})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
            (action, carried)
        };
        let ((ok, payload), (action, carried)) = tokio::join!(invoke, screen);
        assert!(ok, "{payload}");
        assert_eq!(action, "room.open");
        assert_eq!(carried, input);
    });
}

/// Row 883: a call the agent gave up (its Stop, its deadline) gets no answer and so no report of the screen after it;
/// the next call on a window is still sent at once.
#[test]
fn after_a_withdrawn_call_the_next_window_action_is_sent_at_once() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface_handling(
            "sub-withdrawn",
            "relay-client-7",
            &["app.open", "agent.continue"],
            two_room_screen(&world.room, "w-own"),
        );
        world.person_prompts("relay-client-7").await;
        {
            // The screen gets the call; the agent gives it up before the screen answers.
            let open = world.tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "files"}}),
            );
            tokio::select! {
                _ = open => panic!("the screen never answered, so the call cannot end"),
                (_, action, _) = pushed_input(&mut mine) => assert_eq!(action, "app.open"),
            }
        }
        match tokio::time::timeout(Duration::from_secs(10), mine.events.recv()).await {
            Ok(Some(KernelEvent::UiActionCancelled { .. })) => {}
            other => panic!("expected ui_action_cancelled, got {other:?}"),
        }

        let started = std::time::Instant::now();
        // A window action in this Room: the screen has not reported since the withdrawn call.
        let resume = world.tool(
            "chariox.ui_invoke",
            json!({"action": "agent.continue", "input": {"window": "w-own"}}),
        );
        let screen = world.answers(&mut mine, "relay-client-7", Ok(json!({"continued": true})));
        let ((ok, payload), action) = tokio::join!(resume, screen);
        assert!(ok, "{payload}");
        assert_eq!(action, "agent.continue");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "sent at once, not after a wait for a screen report: {:?}",
            started.elapsed()
        );
    });
}

/// Row 883: one batch opens an App and acts in its window; the screen runs both steps in order.
#[test]
fn a_batch_opens_files_and_navigates_in_it() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface_handling(
            "sub-batch-files",
            "relay-client-7",
            &["app.open", "files.navigate"],
            json!({"focused_at_ms": 1}),
        );
        world.person_prompts("relay-client-7").await;
        let batch = world.ui_command(
            "batch",
            json!({"steps": [
                {"action": "app.open", "input": {"app": "files"}},
                {"action": "files.navigate", "input": {"path": "/notes", "open": true}},
            ]}),
        );
        let screen = async {
            let opened = world
                .answers(&mut mine, "relay-client-7", Ok(json!({"opened": "files"})))
                .await;
            let navigated = world
                .answers(&mut mine, "relay-client-7", Ok(json!({"path": "/notes"})))
                .await;
            (opened, navigated)
        };
        let ((ok, payload), ran) = tokio::join!(batch, screen);
        assert!(ok, "{payload}");
        assert_eq!(ran, ("app.open".to_owned(), "files.navigate".to_owned()));
        assert_eq!(
            payload,
            json!({"ok": true, "steps": [
                {"action": "app.open", "outcome": "ok", "value": {"opened": "files"}},
                {"action": "files.navigate", "outcome": "ok", "value": {"path": "/notes"}},
            ]})
        );
    });
}

/// A scripted browser controller for the person: one tab on google.com; `open` loads example.org in a new tab,
/// or fails when `<root>/fail` exists.
fn person_browser(world: &World) -> std::path::PathBuf {
    let root = world._worktree.path().join("browser-fixture");
    std::fs::create_dir_all(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, r#"set -eu
root=$1
google='{"tab_id":"host-tab-google","document_id":"d0","url":"https://www.google.com/","title":"Google"}'
page='{"tab_id":"host-tab-page","document_id":"d1","url":"https://example.org/","title":"Example Domain"}'
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 tabs=$google; [ -f "$root/opened" ] && tabs="$google,$page"
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *'"op":"open"'*)
   if [ -f "$root/fail" ]; then
    printf '{"id":%s,"ok":false,"error":{"code":"navigation_failed","message":"net::ERR_NAME_NOT_RESOLVED"}}\n' "$id"
   else
    touch "$root/opened"
    printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"host-tab-page","tabs":[%s,%s]}}\n' "$id" "$google" "$page"
   fi ;;
  *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[%s]}}\n' "$id" "$tabs" ;;
  *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 esac
done
"#).unwrap();
    world
        .router
        .runtime_state()
        .owned
        .kernel_browser_host
        .install_fixture_backend(OWNER, &script, &root);
    root
}

/// The Assistant asks `app.open` for a page on the person's screen.
async fn assistant_asks_for_a_page(world: &World) -> (bool, Value) {
    world
        .tool(
            "chariox.ui_invoke",
            json!({"action": "app.open", "input": {"app": "browser", "url": "https://example.org/"}}),
        )
        .await
}

#[test]
fn the_assistants_page_opens_in_front_and_the_answer_is_the_tab_it_opened() {
    run_in_large_stack(async {
        let world = world_of(true);
        let (mut screen, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;
        let root = person_browser(&world);

        let state = world.router.runtime_state();
        let answer = async {
            let (call_id, action, _) = pushed_call(&mut screen).await;
            assert_eq!(action, "app.open");
            state
                .ui_surfaces()
                .answer(
                    &owners_client("relay-client-7"),
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": "browser"})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(assistant_asks_for_a_page(&world), answer);
        assert!(ok, "{payload}");
        assert!(
            root.join("opened").exists(),
            "the page was opened, not only the window"
        );
        assert_eq!(payload["value"]["shown_on_screen"], true, "{payload}");
        assert!(
            payload.to_string().contains("host-tab-page"),
            "the answer names the tab that loaded: {payload}"
        );
        assert!(
            screen.events.try_recv().is_err(),
            "one window open, no more"
        );
    });
}

#[test]
fn a_page_the_browser_cannot_open_is_reported_as_not_opened() {
    run_in_large_stack(async {
        let world = world_of(true);
        let (mut screen, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;
        let root = person_browser(&world);
        std::fs::write(root.join("fail"), "").unwrap();

        let (ok, payload) = assistant_asks_for_a_page(&world).await;
        assert!(!ok, "{payload}");
        assert_eq!(payload["code"], "page_not_opened", "{payload}");
        assert!(
            payload["message"]
                .as_str()
                .unwrap()
                .contains("https://example.org/"),
            "{payload}"
        );
        assert!(
            screen.events.try_recv().is_err(),
            "no Browser window that would look like success"
        );
    });
}

#[test]
fn only_a_web_address_opens_as_a_page() {
    run_in_large_stack(async {
        let world = world_of(true);
        let (mut screen, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        for url in ["file:///etc/hostname", "javascript:alert(1)", "example.org"] {
            let (ok, payload) = world
                .tool(
                    "chariox.ui_invoke",
                    json!({"action": "app.open", "input": {"app": "browser", "url": url}}),
                )
                .await;
            assert!(!ok, "{url}: {payload}");
            assert_eq!(payload["code"], "invalid_input", "{url}: {payload}");
        }
        assert!(
            screen.events.try_recv().is_err(),
            "no Browser window for a refused page"
        );
    });
}

#[test]
fn a_room_agent_cannot_open_a_page_in_the_persons_browser() {
    run_in_large_stack(async {
        let world = world_of(false);
        let (mut screen, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        let (ok, payload) = assistant_asks_for_a_page(&world).await;
        assert!(!ok, "{payload}");
        assert!(
            payload["message"]
                .as_str()
                .unwrap()
                .contains("only the person's Assistant"),
            "{payload}"
        );
        assert!(screen.events.try_recv().is_err());
    });
}

#[test]
fn row_2574_full_ui_catalog_stays_under_mcp_limit_and_supports_filtering_and_paging() {
    run_in_large_stack(async {
        let world = world_of(true);
        let client = owners_client("relay-client-full");
        let surfaces = world.router.runtime_state().ui_surfaces().clone();
        let _stream = surfaces
            .open_stream("sub-full", &client, "key-sub-full")
            .unwrap();
        let all_actions = catalogue().to_vec();
        assert!(
            serde_json::to_vec(&json!({"actions": all_actions}))
                .unwrap()
                .len()
                > 64 * 1024,
            "regression precondition: full catalogue with schemas exceeds 64 KiB"
        );
        surfaces
            .register(
                &client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-full".into(),
                    name: "Mac · Chrome".into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations: all_actions.clone(),
                    state: json!({"focused_at_ms": 1}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        world.person_prompts("relay-client-full").await;

        let call_mcp = |arguments: Value| async {
            let (ok, payload) = world.tool("chariox.ui_catalog", arguments).await;
            assert!(ok, "{payload}");
            let (content, _) = crate::transport::mcp_server::runtime_tool_content_for_test(payload);
            let text = content[0]["text"].as_str().unwrap().to_owned();
            assert!(
                text.len() < 64 * 1024
                    && !text.contains("Result exceeded the 64 KiB MCP text limit"),
                "MCP truncated ui_catalog response ({} bytes): {}",
                text.len(),
                &text[..text.len().min(300)]
            );
            (serde_json::from_str::<Value>(&text).unwrap(), text.len())
        };

        // 1. Default unfiltered call stays well under 64 KiB and returns compact signatures for every action.
        let (default_page, default_bytes) = call_mcp(json!({})).await;
        assert!(default_bytes < 52 * 1024, "default bytes={default_bytes}");
        assert_eq!(default_page["total"], all_actions.len());
        assert_eq!(default_page["returned"], all_actions.len());
        assert!(default_page["next_cursor"].is_null());
        assert_eq!(default_page["include_schemas"], false);
        let compact_open = default_page["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "app.open_installed")
            .expect("app.open_installed present in compact catalog");
        assert_eq!(compact_open["params"]["app*"], "string");
        assert_eq!(compact_open["params"]["machine"], "string");

        // 2. Exact action filter returns full inputSchema.
        let (by_action, _) = call_mcp(json!({"action": "app.open_installed"})).await;
        assert_eq!(by_action["total"], 1);
        assert_eq!(by_action["include_schemas"], true);
        assert_eq!(by_action["actions"][0]["name"], "app.open_installed");
        assert_eq!(
            by_action["actions"][0]["inputSchema"]["required"],
            json!(["app"])
        );
        assert_eq!(
            by_action["actions"][0]["inputSchema"]["properties"]["app"]["type"],
            "string"
        );

        // 3. Prefix filter (with or without trailing dot) returns matching family with full schemas.
        for prefix in ["app", "app."] {
            let (by_prefix, _) = call_mcp(json!({"prefix": prefix})).await;
            let names: Vec<&str> = by_prefix["actions"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|a| a["name"].as_str())
                .collect();
            assert_eq!(names, vec!["app.open", "app.open_installed"]);
            assert_eq!(by_prefix["include_schemas"], true);
            assert!(by_prefix["actions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|a| a["inputSchema"].is_object()));
        }

        // 4. Case-insensitive query matches name and description with full schemas.
        let (by_query, _) = call_mcp(json!({"query": "INSTALLED"})).await;
        assert_eq!(by_query["include_schemas"], true);
        assert!(by_query["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "app.open_installed"));

        // 5. Requesting full schemas across the entire catalog paginates cleanly under 64 KiB.
        let mut cursor = 0usize;
        let mut seen = std::collections::BTreeSet::new();
        let mut pages = 0usize;
        loop {
            let args = if cursor == 0 {
                json!({"include_schemas": true})
            } else {
                json!({"include_schemas": true, "cursor": cursor})
            };
            let (page, bytes) = call_mcp(args).await;
            pages += 1;
            assert!(bytes < 52 * 1024, "schema page {pages} bytes={bytes}");
            assert_eq!(page["include_schemas"], true);
            let rows = page["actions"].as_array().unwrap();
            assert!(!rows.is_empty());
            for row in rows {
                assert!(row["inputSchema"].is_object(), "{row}");
                seen.insert(row["name"].as_str().unwrap().to_owned());
            }
            match page["next_cursor"].as_u64() {
                Some(next) => cursor = next as usize,
                None => break,
            }
        }
        assert!(pages >= 2, "full schemas should span multiple pages");
        assert_eq!(seen.len(), all_actions.len());

        // 6. Limit + cursor pagination and invalid limit=0 refusal.
        let (p1, _) = call_mcp(json!({"prefix": "room", "limit": 5})).await;
        assert_eq!(p1["returned"], 5);
        assert_eq!(p1["next_cursor"], 5);
        let (p2, _) = call_mcp(json!({"prefix": "room", "limit": 5, "cursor": 5})).await;
        assert_eq!(p2["returned"], 5);
        assert_ne!(p1["actions"][0]["name"], p2["actions"][0]["name"]);

        let (ok_zero, err_zero) = world.tool("chariox.ui_catalog", json!({"limit": 0})).await;
        assert!(!ok_zero);
        assert_eq!(err_zero["code"], "invalid_arguments");
    });
}

#[test]
fn row_2574_small_ui_catalog_includes_full_schemas_by_default() {
    run_in_large_stack(async {
        let world = world();
        let (_screen, _) = world.surface("sub-small", "relay-client-small", "Mac · Chrome");
        world.person_prompts("relay-client-small").await;

        let (ok, payload) = world.tool("chariox.ui_catalog", json!({})).await;
        assert!(ok, "{payload}");
        assert_eq!(payload["total"], 2);
        assert_eq!(payload["include_schemas"], true);
        assert!(payload["next_cursor"].is_null());
        assert!(payload["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["inputSchema"].is_object()));
    });
}

#[test]
fn row_2572_stale_page_mismatch_tells_agent_to_reload_instead_of_no_screen_open() {
    run_in_large_stack(async {
        let world = world();
        let client = UiClient {
            id: "relay-client-stale".into(),
            person: OWNER.into(),
        };
        let surfaces = world.router.runtime_state().ui_surfaces().clone();
        let _stream = surfaces
            .open_stream("sub-stale", &client, "key-sub-stale")
            .unwrap();
        let mut stale_app_open = catalogue()
            .iter()
            .find(|action| action.name == "app.open")
            .unwrap()
            .clone();
        stale_app_open.input_schema = json!({"type": "object"});
        let reg_err = surfaces
            .register(
                &client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-stale".into(),
                    name: "Mac · Chrome".into(),
                    kind: UiSurfaceKind::Desktop,
                    registrations: vec![stale_app_open],
                    state: json!({"focused_at_ms": 1, "page_protocol": crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1}),
                    resume_surface_id: None,
                },
            )
            .unwrap_err();
        assert_eq!(reg_err.code, "ui_action_mismatch");
        assert!(reg_err.message.to_ascii_lowercase().contains("reload"));

        world.person_prompts("relay-client-stale").await;
        let (ok, refused) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "Sheets"}}),
            )
            .await;
        assert!(!ok);
        assert_eq!(refused["code"], "UI_CLIENT_VERSION_MISMATCH", "{refused}");
        let msg = refused["message"].as_str().unwrap();
        assert!(
            !msg.contains("Open screens: none")
                && msg.contains("Mac · Chrome")
                && msg.to_ascii_lowercase().contains("reload"),
            "{refused}"
        );

        let (ok, clients_val) = world.tool("chariox.ui_clients", json!({})).await;
        assert!(ok, "{clients_val}");
        let rows = clients_val.as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["client"], json!("relay-client-stale"));
        assert_eq!(rows[0]["action_required"], json!("reload_page"));
    });
}

#[test]
fn row_2493_locked_phone_shows_page_opened_for_person_once_and_keeps_own_work_in_background() {
    run_in_large_stack(async {
        let world = world_of(true);
        let state = world.router.runtime_state();
        let root = person_browser(&world);
        world.person_prompts("relay-client-7").await;

        // 1. Phone is locked (no UI surface registered). Assistant opens a page for its OWN work
        // via direct chariox.kernel_browser (not app.open with url): unlocking must keep it in the background.
        state.device_services().set_shell_lock_for_test(true);
        let (own_ok, own_payload) = world
            .tool(
                "chariox.kernel_browser",
                json!({"command": {"op": "open", "url": "https://own-work.example/"}}),
            )
            .await;
        assert!(
            own_ok,
            "direct kernel_browser open succeeds while locked: {own_payload}"
        );
        assert_eq!(own_payload["shown_on_screen"], false, "{own_payload}");

        state.device_services().set_shell_lock_for_test(false);
        let (mut unlocked_own, surface_own) = world.surface("sub-own", "relay-client-7", "Phone");
        assert!(
            tokio::time::timeout(Duration::from_millis(400), unlocked_own.events.recv())
                .await
                .is_err(),
            "pages the assistant opened for its own work while locked must stay in the background after unlock"
        );
        state
            .ui_surfaces()
            .unregister(&owners_client("relay-client-7"), &surface_own)
            .unwrap();
        drop(unlocked_own);

        // 2. Phone locks again. Now assistant explicitly opens a page FOR THE PERSON via app.open {app:"browser", url}.
        state.device_services().set_shell_lock_for_test(true);
        let (ok, payload) = assistant_asks_for_a_page(&world).await;
        assert!(
            ok,
            "opening a page for the person while locked must succeed and defer reveal until unlock: {payload}"
        );
        assert!(root.join("opened").exists());
        assert_eq!(payload["value"]["will_show_on_unlock"], true, "{payload}");

        // Person unlocks the phone -> UI surface registers (with browser.tab_show + app.open) -> exact opened tab is shown ONCE.
        state.device_services().set_shell_lock_for_test(false);
        let phone_client = owners_client("relay-client-7");
        let phone_regs: Vec<_> = catalogue()
            .iter()
            .filter(|a| matches!(a.name.as_str(), "browser.tab_show" | "app.open"))
            .cloned()
            .collect();
        let mut unlocked = state
            .ui_surfaces()
            .open_stream("sub-unlock-1", &phone_client, "key-unlock-1")
            .unwrap();
        let surface1 = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-unlock-1".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs.clone(),
                    state: json!({"focused_at_ms": 100}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(5), unlocked.events.recv())
            .await
            .expect("unlocking phone must show the page opened for the person")
            .expect("unlocked stream receives ui action");
        let (call_id, action, input) = match event {
            KernelEvent::UiActionRequested {
                call_id,
                action,
                input,
                ..
            } => (call_id, action, input),
            other => panic!("expected UiActionRequested on unlock, got {other:?}"),
        };
        let daemon_id = state.owned.config_projection.snapshot().daemon_id;
        assert_eq!(action, "browser.tab_show");
        assert_eq!(
            input,
            json!({"tab_id": "host-tab-page", "machine": daemon_id}),
            "must reveal the exact tab opened for the person"
        );
        state
            .ui_surfaces()
            .answer(
                &phone_client,
                AnswerUiActionRequest {
                    call_id,
                    ok: true,
                    value: Some(json!({"opened": "browser", "tab_id": "host-tab-page"})),
                    code: None,
                    message: None,
                },
            )
            .unwrap();

        // Locking and unlocking again must NOT show the page a second time.
        state
            .ui_surfaces()
            .unregister(&phone_client, &surface1)
            .unwrap();
        drop(unlocked);
        let mut unlocked2 = state
            .ui_surfaces()
            .open_stream("sub-unlock-2", &phone_client, "key-unlock-2")
            .unwrap();
        let _surface2 = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-unlock-2".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs,
                    state: json!({"focused_at_ms": 200}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(400), unlocked2.events.recv())
                .await
                .is_err(),
            "the page must be shown once, never again on a subsequent unlock"
        );
    });
}

#[test]
fn row_2493_open_page_for_person_after_locked_own_work_in_same_turn_shows_once_unlocked() {
    run_in_large_stack(async {
        let world = world_of(true);
        let state = world.router.runtime_state();
        let _root = person_browser(&world);
        world.person_prompts("relay-client-7").await;

        // 1. While locked in the active turn, assistant opens an own-work tab -> caches
        // `browser_shown_in(&prompt) == Some(false)`.
        state.device_services().set_shell_lock_for_test(true);
        let (own_ok, own_payload) = world
            .tool(
                "chariox.kernel_browser",
                json!({"command": {"op": "open", "url": "https://own-work.example/"}}),
            )
            .await;
        assert!(own_ok, "{own_payload}");
        assert_eq!(own_payload["shown_on_screen"], false, "{own_payload}");

        // 2. Person unlocks and phone UI surface registers; in the SAME turn, assistant explicitly
        // calls `app.open { app: "browser", url }` -> must still show the page (not fail with UI_CLIENT_NOT_OPEN).
        state.device_services().set_shell_lock_for_test(false);
        let phone_client = owners_client("relay-client-7");
        let phone_regs: Vec<_> = catalogue()
            .iter()
            .filter(|a| matches!(a.name.as_str(), "browser.tab_show" | "app.open"))
            .cloned()
            .collect();
        let mut unlocked = state
            .ui_surfaces()
            .open_stream("sub-same-turn", &phone_client, "key-same-turn")
            .unwrap();
        state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-same-turn".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs,
                    state: json!({"focused_at_ms": 100}),
                    resume_surface_id: None,
                },
            )
            .unwrap();

        let answer = async {
            let event = tokio::time::timeout(Duration::from_secs(5), unlocked.events.recv())
                .await
                .expect(
                    "unlocked phone must receive browser.tab_show even after earlier cached false",
                )
                .expect("stream event");
            let (call_id, action, input) = match event {
                KernelEvent::UiActionRequested {
                    call_id,
                    action,
                    input,
                    ..
                } => (call_id, action, input),
                other => panic!("expected UiActionRequested, got {other:?}"),
            };
            assert_eq!(action, "browser.tab_show");
            assert_eq!(input["tab_id"], "host-tab-page");
            state
                .ui_surfaces()
                .answer(
                    &phone_client,
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": "browser", "tab_id": "host-tab-page"})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(assistant_asks_for_a_page(&world), answer);
        assert!(
            ok,
            "same-turn open_page_for_person after unlock must succeed: {payload}"
        );
        assert_eq!(payload["value"]["shown_on_screen"], true, "{payload}");
    });
}

#[test]
fn row_3425_locked_phone_defers_app_open_and_open_installed_until_unlock() {
    run_in_large_stack(async {
        let world = world_of(true);
        let state = world.router.runtime_state();
        crate::durable_state::app_state::fixture_room_event_catalog(
            &state.owned.durable_state_store,
            OWNER,
        );
        world.person_prompts("relay-client-7").await;

        // Phone is locked with no UI surface open.
        state.device_services().set_shell_lock_for_test(true);

        // 0. Unknown App must be refused immediately, NOT falsely promised for unlock.
        let (bad_ok, bad_payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open_installed", "input": {"app": "no-such-app-xyz"}}),
            )
            .await;
        assert!(
            !bad_ok,
            "unknown App must be refused before deferring: {bad_payload}"
        );
        assert_eq!(bad_payload["code"], "app_not_found", "{bad_payload}");

        // 1. `app.open` for a built-in App (e.g. messages) defers to unlock instead of failing with UI_CLIENT_NOT_OPEN.
        let (ok, payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "messages"}}),
            )
            .await;
        assert!(
            ok,
            "app.open on a locked phone must defer to unlock rather than refusing UI_CLIENT_NOT_OPEN: {payload}"
        );
        assert_eq!(payload["value"]["will_show_on_unlock"], true, "{payload}");
        assert_eq!(payload["value"]["expires_in_seconds"], 900, "{payload}");
        assert!(
            payload["value"]["note"]
                .as_str()
                .unwrap_or_default()
                .contains("15 minutes"),
            "deferred note must state the 15-minute limit: {payload}"
        );

        // Unlocking the phone and registering its UI surface delivers `app.open` ONCE.
        state.device_services().set_shell_lock_for_test(false);
        let phone_client = owners_client("relay-client-7");
        let phone_regs: Vec<_> = catalogue()
            .iter()
            .filter(|a| matches!(a.name.as_str(), "app.open" | "app.open_installed"))
            .cloned()
            .collect();
        let mut unlocked = state
            .ui_surfaces()
            .open_stream("sub-r3425-1", &phone_client, "key-r3425-1")
            .unwrap();
        let surface1 = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-r3425-1".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs.clone(),
                    state: json!({"focused_at_ms": 100}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(5), unlocked.events.recv())
            .await
            .expect("unlocking phone must open deferred app")
            .expect("unlocked stream receives ui action");
        let (call_id, action, input) = match event {
            KernelEvent::UiActionRequested {
                call_id,
                action,
                input,
                ..
            } => (call_id, action, input),
            other => panic!("expected UiActionRequested, got {other:?}"),
        };
        assert_eq!(action, "app.open");
        assert_eq!(input["app"], "messages");
        state
            .ui_surfaces()
            .answer(
                &phone_client,
                AnswerUiActionRequest {
                    call_id,
                    ok: true,
                    value: Some(json!({"opened": "messages"})),
                    code: None,
                    message: None,
                },
            )
            .unwrap();
        state
            .ui_surfaces()
            .unregister(&phone_client, &surface1)
            .unwrap();
        drop(unlocked);

        // 2. Lock again and verify `app.open_installed` for a real installed App also defers and delivers ONCE on unlock.
        state.device_services().set_shell_lock_for_test(true);
        let (ok2, payload2) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open_installed", "input": {"app": "installed"}}),
            )
            .await;
        assert!(
            ok2,
            "app.open_installed on a locked phone must defer to unlock: {payload2}"
        );
        assert_eq!(payload2["value"]["will_show_on_unlock"], true, "{payload2}");

        state.device_services().set_shell_lock_for_test(false);
        let mut unlocked2 = state
            .ui_surfaces()
            .open_stream("sub-r3425-2", &phone_client, "key-r3425-2")
            .unwrap();
        let _surface2 = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-r3425-2".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs,
                    state: json!({"focused_at_ms": 200}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        let event2 = tokio::time::timeout(Duration::from_secs(5), unlocked2.events.recv())
            .await
            .expect("unlocking phone must open deferred installed app")
            .expect("unlocked2 stream receives ui action");
        let (call_id2, action2, input2) = match event2 {
            KernelEvent::UiActionRequested {
                call_id,
                action,
                input,
                ..
            } => (call_id, action, input),
            other => panic!("expected UiActionRequested, got {other:?}"),
        };
        assert_eq!(action2, "app.open_installed");
        assert_eq!(input2["app"], "installed");
        state
            .ui_surfaces()
            .answer(
                &phone_client,
                AnswerUiActionRequest {
                    call_id: call_id2,
                    ok: true,
                    value: Some(json!({"opened": "installed"})),
                    code: None,
                    message: None,
                },
            )
            .unwrap();
        state
            .ui_surfaces()
            .unregister(&phone_client, &_surface2)
            .unwrap();
        drop(unlocked2);

        // 3. Guest-written turn while locked must NOT defer app.open (stays refused).
        state.device_services().set_shell_lock_for_test(true);
        state.note_someone_writes(
            &world.room,
            &world.agent,
            Ok((crate::session::PromptWriter::Guest, None)),
        );
        let (guest_ok, guest_payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "messages"}}),
            )
            .await;
        assert!(
            !guest_ok,
            "guest-written turn must not defer app.open while phone is locked: {guest_payload}"
        );
        assert_eq!(
            guest_payload["code"], "UI_CLIENT_NOT_OPEN",
            "{guest_payload}"
        );
    });
}

#[test]
fn row_3425_locked_phone_opens_page_and_multiple_apps_in_order_each_once() {
    run_in_large_stack(async {
        let world = world_of(true);
        let state = world.router.runtime_state();
        let _root = person_browser(&world);
        crate::durable_state::app_state::fixture_room_event_catalog(
            &state.owned.durable_state_store,
            OWNER,
        );
        world.person_prompts("relay-client-7").await;
        state.device_services().set_shell_lock_for_test(true);

        // 1. Open a page for the person, then a built-in app, then an installed App in one locked turn.
        let (page_ok, page_payload) = assistant_asks_for_a_page(&world).await;
        assert!(page_ok, "page open must defer: {page_payload}");
        assert_eq!(page_payload["value"]["will_show_on_unlock"], true);

        let (app1_ok, app1_payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "messages"}}),
            )
            .await;
        assert!(app1_ok, "first app.open must defer: {app1_payload}");
        assert_eq!(app1_payload["value"]["will_show_on_unlock"], true);

        let (app2_ok, app2_payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open_installed", "input": {"app": "installed"}}),
            )
            .await;
        assert!(
            app2_ok,
            "second app.open_installed must defer: {app2_payload}"
        );
        assert_eq!(app2_payload["value"]["will_show_on_unlock"], true);

        // 2. Unlock phone and register phone surface -> all 3 must arrive in exact FIFO order, each once.
        state.device_services().set_shell_lock_for_test(false);
        let phone_client = owners_client("relay-client-7");
        let phone_regs: Vec<_> = catalogue()
            .iter()
            .filter(|a| {
                matches!(
                    a.name.as_str(),
                    "browser.tab_show" | "app.open" | "app.open_installed"
                )
            })
            .cloned()
            .collect();
        let mut unlocked = state
            .ui_surfaces()
            .open_stream("sub-r3425-order", &phone_client, "key-r3425-order")
            .unwrap();
        let _surface = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-r3425-order".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs,
                    state: json!({"focused_at_ms": 100}),
                    resume_surface_id: None,
                },
            )
            .unwrap();

        let mut received = Vec::new();
        for expected in ["browser.tab_show", "app.open", "app.open_installed"] {
            let event = tokio::time::timeout(Duration::from_secs(5), unlocked.events.recv())
                .await
                .unwrap_or_else(|_| panic!("expected deferred action `{expected}` after unlock"))
                .expect("stream stays open");
            let (call_id, action, input) = match event {
                KernelEvent::UiActionRequested {
                    call_id,
                    action,
                    input,
                    ..
                } => (call_id, action, input),
                other => panic!("expected UiActionRequested for {expected}, got {other:?}"),
            };
            received.push((action, input));
            state
                .ui_surfaces()
                .answer(
                    &phone_client,
                    AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(json!({"opened": true})),
                        code: None,
                        message: None,
                    },
                )
                .unwrap();
        }
        assert_eq!(received[0].0, "browser.tab_show");
        assert_eq!(received[1].0, "app.open");
        assert_eq!(received[1].1["app"], "messages");
        assert_eq!(received[2].0, "app.open_installed");
        assert_eq!(received[2].1["app"], "installed");
        assert!(
            tokio::time::timeout(Duration::from_millis(300), unlocked.events.recv())
                .await
                .is_err(),
            "each deferred item must open only once"
        );
    });
}

#[test]
fn row_3425_locked_phone_refuses_deferral_for_background_turn_without_origin() {
    run_in_large_stack(async {
        let world = world_of(true);
        let state = world.router.runtime_state();
        // Start a turn with NO UI client origin (watcher, workflow step, or agent-to-agent message).
        let bg_prompt = crate::session::PromptQueueItem::new(
            "prompt-bg-no-origin",
            &world.attachment,
            &world.agent,
            "background watcher wakeup",
            crate::session::PromptStatus::Queued,
        );
        let session = state
            .owned
            .session_store
            .get_session(&world.room)
            .expect("session should exist");
        state
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, bg_prompt, false)
            .expect("background prompt should start turn");
        assert!(
            state
                .ui_surfaces()
                .origin_client(&world.attachment)
                .is_none(),
            "background turn must have no UI origin client"
        );

        state.device_services().set_shell_lock_for_test(true);
        let (ok, payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "messages"}}),
            )
            .await;
        assert!(
            !ok,
            "background turn without UI origin must NOT defer app.open on locked phone: {payload}"
        );
        assert_eq!(payload["code"], "UI_CLIENT_NOT_OPEN", "{payload}");
    });
}

#[test]
fn row_3425_locked_phone_stop_and_agent_removal_drop_waiting_openings() {
    run_in_large_stack(async {
        let world = world_of(true);
        let state = world.router.runtime_state();
        world.person_prompts("relay-client-7").await;
        state.device_services().set_shell_lock_for_test(true);

        // 1. Defer app.open while locked, then Stop the turn before unlock.
        let (ok, payload) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "messages"}}),
            )
            .await;
        assert!(ok, "app.open must defer: {payload}");
        assert_eq!(payload["value"]["will_show_on_unlock"], true, "{payload}");

        world.person_request("relay-client-7", world.stop()).await;

        state.device_services().set_shell_lock_for_test(false);
        let phone_client = owners_client("relay-client-7");
        let phone_regs: Vec<_> = catalogue()
            .iter()
            .filter(|a| matches!(a.name.as_str(), "app.open" | "app.open_installed"))
            .cloned()
            .collect();
        let mut unlocked = state
            .ui_surfaces()
            .open_stream("sub-r3425-stop", &phone_client, "key-r3425-stop")
            .unwrap();
        let surface = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-r3425-stop".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs.clone(),
                    state: json!({"focused_at_ms": 100}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(400), unlocked.events.recv())
                .await
                .is_err(),
            "Stop must drop the waiting opening before unlock"
        );
        state
            .ui_surfaces()
            .unregister(&phone_client, &surface)
            .unwrap();
        drop(unlocked);

        // 2. Start a fresh turn, defer app.open while locked, then destroy the agent before unlock.
        world.drain_stopped_turn().await;
        world.person_prompts("relay-client-7").await;
        state.device_services().set_shell_lock_for_test(true);
        let (ok2, payload2) = world
            .tool(
                "chariox.ui_invoke",
                json!({"action": "app.open", "input": {"app": "messages"}}),
            )
            .await;
        assert!(ok2, "app.open must defer: {payload2}");
        state
            .destroy_agent(&world.agent, OWNER)
            .await
            .expect("destroy_agent should succeed");

        state.device_services().set_shell_lock_for_test(false);
        let mut unlocked2 = state
            .ui_surfaces()
            .open_stream("sub-r3425-rm", &phone_client, "key-r3425-rm")
            .unwrap();
        let _surface2 = state
            .ui_surfaces()
            .register(
                &phone_client,
                RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-r3425-rm".into(),
                    name: "Phone".into(),
                    kind: UiSurfaceKind::Phone,
                    registrations: phone_regs,
                    state: json!({"focused_at_ms": 200}),
                    resume_surface_id: None,
                },
            )
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(400), unlocked2.events.recv())
                .await
                .is_err(),
            "removing the agent must drop the waiting opening before unlock"
        );
    });
}
