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
use crate::runtime::ui_surface::{catalogue, UiSurfaceStream};
use crate::transport::kernel_protocol::KernelEvent;

const BEARER: &str = "ui-agent-bearer";

struct World {
    router: CommandRouter,
    room: String,
    agent: String,
    attachment: String,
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
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::for_user(
            room.id(),
            "prompt-bar-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            owner,
        ))
        .unwrap();
    let request = LaunchProviderRequest::new(room.id(), "dev-stub", "dev-stub", "default", "default")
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
    let router =
        CommandRouter::with_interactive_capacity(std::sync::Arc::new(tokio::sync::Mutex::new(app)), 2);
    router.runtime_state().owned.provider_run_projection.update(run);
    World {
        router,
        room: room.id().to_owned(),
        agent: actor.id().to_owned(),
        attachment: attachment.id().to_owned(),
        _worktree: worktree,
    }
}

/// A command from a person's connection with this authenticated client identity.
fn from_person(client: &str, request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("ui-person", None, None, request);
    command.caller.client_id = Some(client.into());
    command.caller.connection_class = Some(KernelConnectionClass::Terminal);
    command.caller.metaagent_id = None;
    command
}

impl World {
    async fn person_prompts(&self, client: &str) {
        let request = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: self.room.clone(),
            attachment_id: self.attachment.clone(),
            target_agent_id: Some(self.agent.clone()),
            prompt: "open the Vault".into(),
            attachments: Vec::new(),
        });
        self.router
            .dispatch(from_person(client, &request), request)
            .await
            .unwrap();
        let session = self.router.runtime_state().owned.session_store.get_session(&self.room).unwrap();
        let active = session.active_prompt_for_agent(&self.agent).expect("the prompt started a turn");
        assert_eq!(active.source_attachment_id(), self.attachment);
    }

    fn surface(&self, subscription: &str, client: &str, name: &str) -> (UiSurfaceStream, String) {
        let surfaces = self.router.runtime_state().ui_surfaces().clone();
        let stream = surfaces.open_stream(subscription);
        let registrations = catalogue()
            .iter()
            .filter(|action| action.name == "app.open" || action.name == "room.open")
            .cloned()
            .collect();
        let surface = surfaces
            .register(
                client,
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
        Ok(Some(KernelEvent::UiActionRequested { call_id, action, agent, .. })) => {
            (call_id, action, serde_json::to_value(agent).unwrap())
        }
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

        let (ok, refused) = world.tool("chariox.ui_invoke", json!({"action": "app.open", "input": {"app": "vault"}})).await;
        assert!(!ok);
        assert_eq!(refused["code"], "AMBIGUOUS_CLIENT", "no prompt yet, so no origin, and two screens are open");

        world.person_prompts("relay-client-7").await;
        let (_, clients) = world.tool("chariox.ui_clients", json!({})).await;
        let origin: Vec<&Value> = clients.as_array().unwrap().iter().filter(|row| row["origin"] == true).collect();
        assert_eq!(origin.len(), 1);
        assert_eq!(origin[0]["client"], "relay-client-7");

        let invoke = world.tool("chariox.ui_invoke", json!({"action": "app.open", "input": {"app": "vault"}}));
        let screen = async {
            let (call_id, action, agent) = pushed_call(&mut mine).await;
            assert_eq!(action, "app.open");
            assert_eq!(agent["id"], world.agent.as_str());
            assert!(agent["colour"].is_string());
            world
                .router
                .runtime_state()
                .ui_surfaces()
                .answer(AnswerUiActionRequest { call_id, ok: true, value: Some(json!({"opened": "vault"})), code: None, message: None })
                .unwrap();
        };
        let ((ok, payload), ()) = tokio::join!(invoke, screen);
        assert!(ok, "{payload}");
        assert_eq!(payload, json!({"ok": true, "value": {"opened": "vault"}}));
        assert!(other.events.try_recv().is_err(), "the other screen got nothing");

        let gates = [
            (json!({"action": "vault.unlock", "input": {}}), "unknown_action"),
            (json!({"action": "app.open", "input": {"app": "nowhere"}}), "invalid_input"),
            (json!({"action": "room.star", "input": {"room": "x", "starred": true}}), "action_not_registered"),
            (json!({"target": {"kind": "phone"}, "action": "app.open", "input": {"app": "files"}}), "UI_CLIENT_NOT_OPEN"),
        ];
        for (arguments, code) in gates {
            let (ok, payload) = world.tool("chariox.ui_invoke", arguments.clone()).await;
            assert!(!ok);
            assert_eq!(payload["code"], code, "{arguments} -> {payload}");
        }
        assert!(mine.events.try_recv().is_err(), "a refused call never reaches the screen");

        let (ok, state) = world.tool("chariox.ui_state", json!({"target": {"name": "office desktop"}})).await;
        assert!(ok);
        assert_eq!(state["client"], "relay-client-9");

        drop(mine);
        let (ok, payload) = world.tool("chariox.ui_highlight", json!({"control": "dock.vault"})).await;
        assert!(!ok);
        assert_eq!(payload["code"], "UI_CLIENT_NOT_OPEN", "the origin screen closed: no fallback to the other one");
        assert!(other.events.try_recv().is_err());
    });
}

#[test]
fn the_agents_stop_cancels_its_call_in_flight() {
    run_in_large_stack(async {
        let world = world();
        let (mut mine, _) = world.surface("sub-mine", "relay-client-7", "Mac · Chrome");
        world.person_prompts("relay-client-7").await;

        let point = world.tool("chariox.ui_point", json!({"control": "dock.vault", "label": "here"}));
        let stop = async {
            let (call_id, action, _) = pushed_call(&mut mine).await;
            assert_eq!(action, "ui.point");
            let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
                session_id: world.room.clone(),
                attachment_id: world.attachment.clone(),
                target_agent_id: Some(world.agent.clone()),
                expected_prompt_id: None,
            });
            let _ = world.router.dispatch(from_person("relay-client-7", &request), request).await;
            call_id
        };
        let ((ok, payload), call_id) = tokio::join!(point, stop);
        assert!(!ok);
        assert_eq!(payload["code"], "CANCELLED", "{payload}");
        match mine.events.try_recv() {
            Ok(KernelEvent::UiActionCancelled { call_id: cancelled, code, .. }) => {
                assert_eq!((cancelled, code.as_str()), (call_id, "CANCELLED"));
            }
            other => panic!("expected ui_action_cancelled, got {other:?}"),
        }
    });
}
