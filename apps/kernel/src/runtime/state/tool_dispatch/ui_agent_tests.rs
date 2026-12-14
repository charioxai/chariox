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
    let request =
        LaunchProviderRequest::new(room.id(), "dev-stub", "dev-stub", "default", "default")
            .with_agent_id(actor.id());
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
                json!({"action": "app.open", "input": {"app": ""}}),
                "invalid_input",
            ),
            (
                json!({"action": "settings.open", "input": {"section": "nowhere"}}),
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

        let (ok, read) = world
            .tool(
                "chariox.ui_changes",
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
            .tool("chariox.ui_changes", json!({"since": 1, "wait_ms": 30000}))
            .await;
        assert_eq!(read["changes"].as_array().map(Vec::len), Some(1), "{read}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a newer change answers at once"
        );
        let (_, read) = world.tool("chariox.ui_changes", json!({"since": 2})).await;
        assert_eq!(
            (&read["revision"], &read["changes"]),
            (&json!(2), &json!([])),
            "up to date and no wait: nothing"
        );

        // A wait ends with the next change.
        let wait = world.tool("chariox.ui_changes", json!({"since": 2, "wait_ms": 10000}));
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
            .tool("chariox.ui_changes", json!({"since": 3, "wait_ms": 300}))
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
        let (_, read) = world.tool("chariox.ui_changes", json!({"since": 3})).await;
        assert_eq!(
            (
                read["reset"].clone(),
                read["changes"].as_array().map(Vec::len)
            ),
            (json!(false), Some(256))
        );
        let (_, read) = world.tool("chariox.ui_changes", json!({"since": 2})).await;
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
        let (_, read) = world
            .tool("chariox.ui_changes", json!({"since": 259}))
            .await;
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
        let (_, read) = world
            .tool("chariox.ui_changes", json!({"since": 260}))
            .await;
        assert_eq!(
            read["changes"],
            json!([{"revision": 261, "changed": {}, "removed": ["draft"]}])
        );
        let (_, read) = world
            .tool("chariox.ui_changes", json!({"since": 9000}))
            .await;
        assert_eq!(
            read["reset"], true,
            "a revision this tab never had (another tab's, an earlier registration's)"
        );

        // The screen closes during the wait.
        let wait = world.tool(
            "chariox.ui_changes",
            json!({"since": 261, "wait_ms": 10000}),
        );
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
        let (ok, refused) = world.tool("chariox.ui_batch", three.clone()).await;
        assert!(!ok);
        assert_eq!(refused["code"], "no_active_turn", "{refused}");
        world.person_prompts("relay-client-7").await;

        let batch = world.tool("chariox.ui_batch", three);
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
        let batch = world.tool(
            "chariox.ui_batch",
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
                "unknown_action",
            ),
            (
                json!({"action": "app.open", "input": {"app": ""}}),
                "invalid_input",
            ),
            (
                json!({"action": "room.star", "input": {"room": "x", "starred": true}}),
                "action_not_registered",
            ),
            (json!({"tool": "point", "label": "where?"}), "invalid_input"),
            (
                json!({"tool": "click", "control": "dock"}),
                "invalid_arguments",
            ),
        ] {
            let (ok, payload) = world
                .tool(
                    "chariox.ui_batch",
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
            .tool(
                "chariox.ui_batch",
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
                ("vault.unlock", "unknown_action"),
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

        let batch = world.tool(
            "chariox.ui_batch",
            json!({"steps": [
                {"action": "app.open", "input": {"app": "vault"}},
                {"tool": "highlight", "control": "dock.vault"},
            ]}),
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
        let ((ok, payload), call_id) = tokio::join!(batch, stop);
        assert!(!ok);
        assert_eq!(
            (&payload["stopped_at"], &payload["code"]),
            (&json!(0), &json!("CANCELLED")),
            "{payload}"
        );
        assert_eq!(payload["steps"][0]["outcome"], "CANCELLED");
        assert_eq!(
            payload["steps"][1],
            json!({"action": "ui.highlight", "outcome": "not_run"})
        );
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
            "chariox.ui_changes",
            "chariox.ui_batch",
        ] {
            assert!(
                tool_names.iter().any(|name| name == required),
                "missing UI tool {required} in assistant hidden thread"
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
