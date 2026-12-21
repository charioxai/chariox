//! Protocol 1025 (C0) through the real entry points: a person's `SubmitPrompt` through the router gives the
//! turn its origin, and the agent's `chariox.ui_*` runtime tool calls reach that client's surface only.
use std::time::Duration;

use serde_json::{json, Value};

use crate::local::{
    AnswerUiActionRequest, CancelActivePromptRequest, KernelConnectionClass, LocalDaemonRequest,
    RegisterUiSurfaceRequest, SubmitPromptRequest, UiSurfaceKind,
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
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner = room.owner_user_id().to_string();
    assert_eq!(owner, OWNER, "the person whose browser `from_person` is");
    let mut invited = app.session_state_store().get_session(room.id()).unwrap();
    invited.add_member(MEMBER, None, crate::session::CollaborationLevel::Full);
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
                "unknown_action",
            ),
            (
                json!({"action": "app.open", "input": {"app": "nowhere"}}),
                "invalid_input",
            ),
            (
                json!({"action": "room.star", "input": {"room": "x", "starred": true}}),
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
            payload["code"], "UI_CLIENT_NOT_OPEN",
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
fn the_assistants_browser_open_without_a_screen_says_so_and_is_not_refused() {
    run_in_large_stack(async {
        let world = world_of(true);
        world.person_prompts("relay-client-7").await;

        assert_eq!(assistant_opens_a_page(&world, None).await, Some(false));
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
