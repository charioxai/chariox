// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3147: an Assistant uses the person's installed Apps on its own machine without a grant,
//! question, switch, or upfront budget growth, while visitors, phone-call agents, shared Rooms,
//! guest-written turns, sub-agents, and remote-machine assistants get nothing more than today.

use super::*;
use crate::durable_state::app_agent_rules::{AgentRuleCommand, AgentSwitch};
use crate::extension::ExtensionKind;
use crate::runtime::app_operation_budget::AppOperationBudget;
use crate::session::{CollaborationLevel, PromptWriter, SessionAssistant};

const OWNER: &str = "alice";

struct AssistantAppRig {
    runtime: tokio::runtime::Runtime,
    _scratch: Scratch,
    router: CommandRouter,
    app_state: Arc<Mutex<DaemonApp>>,
    store: crate::durable_state::DurableKernelStateStore,
    owner: Option<crate::runtime::app_worker::AppWorkerOwner>,
    _control: tokio::sync::mpsc::Receiver<chariox_app_runtime::worker_peer::ControlEvent>,
    _fixture: Fixture,
    _observed: chariox_app_runtime::worker_process::test_fixture::Observation,
    tool_name: String,
    session_id: String,
    assistant_id: String,
    assistant_token: String,
    assistant_run_id: String,
}

impl Drop for AssistantAppRig {
    fn drop(&mut self) {
        self.shutdown_worker();
    }
}

impl AssistantAppRig {
    fn shutdown_worker(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.shutdown_blocking();
        }
    }
    fn new() -> Self {
        Self::new_with_config(|_| {})
    }

    fn new_with_config(configure: impl FnOnce(&mut DaemonConfig)) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "chariox-r3147-assistant-apps-{:016x}",
            rand::random::<u64>()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let (router, app_state, store, catalog, session_id, assistant_id, assistant_token, run_id) = {
            let _entered = runtime.enter();
            let root = scratch.0.canonicalize().unwrap();
            let mut config = DaemonConfig::for_tests();
            config.signed_out_owner_user_id = Some(OWNER.into());
            config.user_config.state.path = Some(root.join("state.db").to_string_lossy().into());
            configure(&mut config);
            let mut app = DaemonApp::bootstrap(config).unwrap();
            let store = app.durable_state_store();
            let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
            let mut session_req =
                CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
                    .with_hidden(true)
                    .with_owner_user_id(OWNER);
            session_req.assistant = Some(SessionAssistant::new("Assistant".into()));
            let session = app.sessions_mut().create_session(session_req).unwrap();
            let assistant = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(session.id(), "dev-stub")
                        .with_owner_user_id(OWNER)
                        .with_permission_level_override(
                            crate::provider::AgentPermissionLevel::Yolo,
                        ),
                )
                .unwrap();
            let run = launch_test_provider(
                &mut app,
                session.id(),
                assistant.id(),
                "dev-stub",
                "dev-stub",
                "assistant-app-test",
            );
            let attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    session.id(),
                    "owner-client",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .unwrap();
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .submit_prompt(
                    session.id(),
                    attachment.id(),
                    Some(assistant.id()),
                    "check installed apps",
                    Vec::new(),
                )
                .unwrap()
            else {
                panic!("assistant turn should start");
            };
            app.mark_active_prompt_delivery(
                session.id(),
                assistant.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run.id().to_owned()),
                None,
            )
            .unwrap();
            let token = run.runtime_mcp_auth_token().unwrap().to_owned();
            let run_id = run.id().to_owned();
            let session_id = session.id().to_owned();
            let assistant_id = assistant.id().to_owned();
            let app_state = Arc::new(Mutex::new(app));
            let router = CommandRouter::with_interactive_capacity(app_state.clone(), 4);
            (
                router,
                app_state,
                store,
                catalog,
                session_id,
                assistant_id,
                token,
                run_id,
            )
        };
        let tool_name = catalog.app_catalog().tools().next().unwrap().name.clone();
        let fixture = Fixture::compile().unwrap();
        let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
        let package = verify(
            &bytes,
            &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
        )
        .unwrap();
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &package,
                &bytes,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 1024 * 1024,
                    reserved_bytes: 1024 * 1024,
                    host_reserve_bytes: 1024 * 1024,
                },
            )
            .unwrap();
        let (process, observed) = fixture.spawn_blocking(Mode::ToolEcho, &package).unwrap();
        let (starting, control) = crate::runtime::app_worker::AppWorkerOwner::start_blocking(
            process,
            &package,
            catalog,
            Arc::new(RejectBroker),
            PeerLimits::default(),
            runtime.handle().clone(),
        )
        .unwrap();
        let mut registered = starting
            .await_registered_blocking(std::time::Duration::from_secs(3))
            .unwrap();
        let proof = store
            .confirm_app_activation(
                OWNER,
                registered.catalog().clone(),
                registered.take_activation_budget().unwrap(),
            )
            .unwrap();
        let (owner, handle) = registered.activate_blocking(proof).unwrap();
        router
            .runtime_state
            .app_control()
            .publish_app_worker(OWNER, handle)
            .unwrap();
        Self {
            runtime,
            _scratch: scratch,
            router,
            app_state,
            store,
            owner: Some(owner),
            _control: control,
            _fixture: fixture,
            _observed: observed,
            tool_name,
            session_id,
            assistant_id,
            assistant_token,
            assistant_run_id: run_id,
        }
    }

    fn assistant_agent(&self) -> crate::agent::AgentInstance {
        self.router
            .runtime_state
            .owned
            .agent_store
            .get_agent(&self.assistant_id)
            .unwrap()
    }

    fn open_person_app_view(&self) -> String {
        let (view, _) = self
            .runtime
            .block_on(
                self.router
                    .runtime_state
                    .open_user_app_view(OWNER, "installed", None),
            )
            .unwrap()
            .unwrap();
        view.view_id
    }

    /// Row 1176: every Assistant keeps main's open-view right (`uses_app`, `bound_user_view`,
    /// `invoke_person_view_as_assistant`, and `app_view_runtime::invoke_app_view_tool`).
    fn assert_open_view_right_as_on_main(
        &self,
        label: &str,
        agent: &crate::agent::AgentInstance,
        view_id: &str,
    ) {
        assert!(
            self.router.runtime_state.uses_app(agent, "installed"),
            "{label}: row-1176 uses_app must remain true as on main"
        );
        let lease =
            self.runtime
                .block_on(self.router.runtime_state.invoke_person_view_as_assistant(
                    &self.assistant_run_id,
                    agent,
                    view_id,
                    "chariox.lease",
                    serde_json::json!({}),
                ));
        assert!(
            lease.is_ok(),
            "{label}: row-1176 bound_user_view / invoke_person_view_as_assistant must succeed as on main: {lease:?}"
        );
        let ctx = self
            .runtime
            .block_on(self.router.runtime_state.bound_user_view(agent, view_id))
            .unwrap()
            .expect("bound_user_view must resolve open view as on main");
        let mut tracked = self
            .router
            .runtime_state
            .app_control()
            .views()
            .detached_call();
        let called = self
            .runtime
            .block_on(self.router.runtime_state.invoke_app_view_tool(
                crate::runtime::state::app_view_runtime::ViewCaller::Agent(agent),
                &ctx.binding,
                "echo",
                serde_json::json!({"text": format!("view-{label}")}),
                &mut tracked,
            ));
        assert!(
            called.is_ok(),
            "{label}: row-1176 app_view_runtime::invoke_app_view_tool must succeed as on main: {called:?}"
        );
    }

    fn assert_implicit_app_access(
        &self,
        label: &str,
        agent: &crate::agent::AgentInstance,
        token: &str,
    ) {
        assert!(
            self.router
                .runtime_state
                .agent_can_use_app(agent, "installed"),
            "{label}: agent_can_use_app must be true without an explicit App grant"
        );
        let (specs, granted) = self
            .runtime
            .block_on(
                self.router
                    .runtime_tool_catalog_for_auth_token_async(token.to_owned()),
            )
            .unwrap();
        assert!(
            specs.iter().any(|spec| spec.name == self.tool_name),
            "{label}: installed App tool must appear in catalog"
        );
        assert!(
            !granted.contains(&self.tool_name),
            "{label}: installed App tool must stay lazy (not in upfront granted set)"
        );
        let call = self
            .runtime
            .block_on(self.router.dispatch_authenticated_runtime_tool_call(
                token,
                &self.tool_name,
                serde_json::json!({"text": format!("ok-{label}")}),
            ))
            .unwrap();
        assert!(
            call.ok,
            "{label}: installed App tool call must succeed: {call:?}"
        );
    }

    fn assert_no_implicit_app_access(
        &self,
        label: &str,
        agent: &crate::agent::AgentInstance,
        token: &str,
    ) {
        assert!(
            !self
                .router
                .runtime_state
                .agent_can_use_app(agent, "installed"),
            "{label}: agent_can_use_app must be false without an explicit App grant"
        );
        let (specs, granted) = self
            .runtime
            .block_on(
                self.router
                    .runtime_tool_catalog_for_auth_token_async(token.to_owned()),
            )
            .unwrap();
        assert!(
            !specs.iter().any(|spec| spec.name == self.tool_name),
            "{label}: installed App tool must not appear in catalog"
        );
        assert!(
            !specs
                .iter()
                .any(|spec| spec.name
                    == crate::runtime::state::tool_dispatch::app::view_agent::CATALOG),
            "{label}: app_view_catalog must not appear without explicit App grant"
        );
        assert!(
            !granted.contains(&self.tool_name),
            "{label}: installed App tool must not be in granted set"
        );
        let call = self
            .runtime
            .block_on(self.router.dispatch_authenticated_runtime_tool_call(
                token,
                &self.tool_name,
                serde_json::json!({"text": "blocked"}),
            ));
        assert!(
            call.is_err(),
            "{label}: direct App tool call must be refused"
        );
    }
}

/// Condition 3 + Addition 1 + Condition 6: visitors, designated/in-call phone agents, shared
/// collaborator Rooms, guest-written turns, sub-agents started by an assistant, and an assistant
/// running on another machine must get nothing more than today.
#[test]
fn row_3147_guards_block_visitor_call_collaborator_guest_turn_subagent_and_remote_assistant() {
    // 1. Visitor agent (even as the single root of an assistant Room) gets nothing.
    {
        let rig = AssistantAppRig::new();
        let (visitor, visitor_token) = {
            let _entered = rig.runtime.enter();
            let mut app = rig.runtime.block_on(rig.app_state.lock());
            let mut visitor_room_req = CreateSessionRequest::new(
                rig._scratch.0.to_string_lossy(),
                rig._scratch.0.to_string_lossy(),
            )
            .with_hidden(true)
            .with_owner_user_id(OWNER);
            visitor_room_req.assistant = Some(SessionAssistant::new("VisitorAssistant".into()));
            let visitor_room = app.sessions_mut().create_session(visitor_room_req).unwrap();
            let mut req = CreateAgentRequest::new(visitor_room.id(), "dev-stub")
                .with_owner_user_id(OWNER)
                .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo);
            req.answers_visitor = true;
            let visitor = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(req)
                .unwrap();
            let run = launch_test_provider(
                &mut app,
                visitor_room.id(),
                visitor.id(),
                "dev-stub",
                "dev-stub",
                "assistant-visitor",
            );
            (visitor, run.runtime_mcp_auth_token().unwrap().to_owned())
        };
        rig.assert_no_implicit_app_access("visitor assistant", &visitor, &visitor_token);
    }

    // 2. Assistant Room with another person (collaborator) gets no implicit installed Apps.
    {
        let rig = AssistantAppRig::new();
        {
            let app = rig.runtime.block_on(rig.app_state.lock());
            let mut session = app.sessions().get_session(&rig.session_id).unwrap();
            session.add_member("bob", Some(OWNER.into()), CollaborationLevel::Full);
            app.sessions_mut().restore_session(session.clone());
            app.session_state_projection_store().update(session);
        }
        let shared_assistant = rig.assistant_agent();
        rig.assert_no_implicit_app_access(
            "collaborator room assistant",
            &shared_assistant,
            &rig.assistant_token,
        );
    }

    // 4. Turn where a guest wrote gets nothing more than today.
    {
        let rig = AssistantAppRig::new();
        rig.router
            .runtime_state
            .note_someone_writes(
                &rig.session_id,
                &rig.assistant_id,
                Ok((PromptWriter::Guest, None)),
            )
            .unwrap();
        let guest_turn_assistant = rig.assistant_agent();
        rig.assert_no_implicit_app_access(
            "guest-written turn assistant",
            &guest_turn_assistant,
            &rig.assistant_token,
        );
    }

    // 5. Sub-agent started by an assistant keeps Room-agent explicit-grant rules (Condition 6).
    {
        let rig = AssistantAppRig::new();
        let (child, child_token) = {
            let _entered = rig.runtime.enter();
            let mut app = rig.runtime.block_on(rig.app_state.lock());
            let parent = app.agents().get_agent(&rig.assistant_id).unwrap();
            let child = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&rig.session_id, "dev-stub")
                        .with_owner_user_id(OWNER)
                        .with_parent(&parent),
                )
                .unwrap();
            let run = launch_test_provider(
                &mut app,
                &rig.session_id,
                child.id(),
                "dev-stub",
                "dev-stub",
                "assistant-child",
            );
            (child, run.runtime_mcp_auth_token().unwrap().to_owned())
        };
        rig.assert_no_implicit_app_access("assistant sub-agent", &child, &child_token);
    }

    // 6. Assistant of the same person on ANOTHER machine uses only that machine's Apps,
    // never automatically pulling home's installed Apps into its remote manifest (Addition 1).
    {
        let rig = AssistantAppRig::new();
        {
            let app = rig.runtime.block_on(rig.app_state.lock());
            app.agents()
                .bind_remote_execution(
                    &rig.assistant_id,
                    crate::agent::RemoteAgentBinding {
                        worker_kernel_id: "other-machine-kernel".into(),
                        worker_machine_id: "other-machine".into(),
                        execution_lease_id: "lease-other".into(),
                        leased_agent_id: "worker-assistant".into(),
                        active_worker_provider_run_id: Some("worker-run".into()),
                        relay_url: None,
                        relay_token: None,
                        relay_peer_protocol_version: Some(
                            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                        ),
                        worker_worktree_id: None,
                    },
                )
                .unwrap();
        }
        let remote_assistant = rig.assistant_agent();
        assert!(
            !rig.router
                .runtime_state
                .agent_can_use_app(&remote_assistant, "installed"),
            "remote-machine assistant must not implicitly use home machine's installed Apps"
        );
        let manifest = rig
            .router
            .runtime_state
            .remote_extension_manifest_for_agent(&remote_assistant)
            .unwrap();
        assert!(
            !manifest
                .tools
                .iter()
                .any(|tool| tool.kind == ExtensionKind::App),
            "remote-machine assistant manifest must contain zero automatic home App tools"
        );
    }
}

/// Conditions 1, 2, 4, 5 + Addition 2: a local Assistant uses the person's installed Apps without
/// an explicit grant, keeps upfront granted_names lean, honors switched-off actions and stopped
/// Apps with plain Settings > Apps guidance, and follows live uninstall during the same run.
#[test]
fn row_3147_assistant_uses_installed_apps_without_grant_keeps_upfront_lean_honors_off_and_follows_remove(
) {
    let mut rig = AssistantAppRig::new();
    let assistant = rig.assistant_agent();
    assert!(
        assistant.extension_grants().is_empty(),
        "assistant starts with zero explicit App grants"
    );

    // 1. Catalog exposes the installed App's tool and view tools WITHOUT inflating upfront granted_names.
    let (specs, granted) = rig
        .runtime
        .block_on(
            rig.router
                .runtime_tool_catalog_for_auth_token_async(rig.assistant_token.clone()),
        )
        .unwrap();
    assert!(
        specs.iter().any(|spec| spec.name == rig.tool_name),
        "assistant full catalog must expose installed App tools without explicit grant"
    );
    assert!(
        specs
            .iter()
            .any(|spec| spec.name == crate::runtime::state::tool_dispatch::app::view_agent::CATALOG),
        "assistant full catalog must expose app_view_catalog without explicit grant"
    );
    assert!(
        !granted.contains(&rig.tool_name),
        "implicit installed App tools must stay lazy (not in upfront granted_names)"
    );

    // 2. Direct invocation runs immediately with zero question and zero request_extension.
    let echoed = rig
        .runtime
        .block_on(rig.router.dispatch_authenticated_runtime_tool_call(
            &rig.assistant_token,
            &rig.tool_name,
            serde_json::json!({"text": "hello-mail"}),
        ))
        .expect("assistant must invoke installed App tool without explicit grant");
    assert!(echoed.ok);
    assert_eq!(echoed.payload, serde_json::json!({"ok": true}));

    // 2b. app_view_catalog includes the installed App via the same single installation list.
    let view_catalog = rig
        .runtime
        .block_on(rig.router.dispatch_authenticated_runtime_tool_call(
            &rig.assistant_token,
            crate::runtime::state::tool_dispatch::app::view_agent::CATALOG,
            serde_json::json!({}),
        ))
        .expect("assistant must read app_view_catalog without explicit grant");
    assert!(view_catalog.ok);
    assert!(
        view_catalog.payload["views"]
            .as_array()
            .is_some_and(|views| views.iter().any(|entry| entry["app"] == "installed")),
        "app_view_catalog must list installed App: {}",
        view_catalog.payload
    );

    // 3. list_extensions(kind: "app") reports the installed App as ready/granted.
    let session = rig
        .router
        .runtime_state
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let listed = rig
        .router
        .runtime_state
        .handle_list_extensions_runtime_tool(
            &session,
            &assistant,
            serde_json::json!({"kind": "app"}),
        )
        .unwrap();
    let app_entry = listed.payload["extensions"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "installed")
        .expect("installed App listed");
    assert_eq!(app_entry["granted"], true);
    assert_eq!(app_entry["tools_available"], true);
    assert_eq!(app_entry["ready_state"], "ready");

    // 4. Addition 2: turning off an action group removes its tool, refuses direct call, and names Settings > Apps.
    rig.store
        .app_agent_rule_command(
            OWNER,
            "installed",
            AgentRuleCommand::SetSwitch {
                group: "everything".into(),
                value: AgentSwitch::Off,
            },
        )
        .unwrap();
    let (specs_off, _) = rig
        .runtime
        .block_on(
            rig.router
                .runtime_tool_catalog_for_auth_token_async(rig.assistant_token.clone()),
        )
        .unwrap();
    assert!(
        !specs_off.iter().any(|spec| spec.name == rig.tool_name),
        "turned-off App action must disappear from assistant catalog"
    );
    let refused_off = rig
        .runtime
        .block_on(rig.router.dispatch_authenticated_runtime_tool_call(
            &rig.assistant_token,
            &rig.tool_name,
            serde_json::json!({"text": "should-not-run"}),
        ))
        .expect_err("turned-off App action must stay refused");
    assert!(
        refused_off.to_string().contains("TURNED_OFF"),
        "expected TURNED_OFF refusal, got: {refused_off}"
    );
    let listed_off = rig
        .router
        .runtime_state
        .handle_list_extensions_runtime_tool(
            &session,
            &assistant,
            serde_json::json!({"kind": "app"}),
        )
        .unwrap();
    let app_off = listed_off.payload["extensions"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "installed")
        .unwrap();
    let turned_off_notes = app_off["turned_off"]
        .as_array()
        .expect("list_extensions must report turned_off notes");
    assert!(
        turned_off_notes
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|note| note.contains("Settings > Apps")),
        "turned-off note must tell where to switch it on: {turned_off_notes:?}"
    );

    // Restore Allow, then shut down the worker and test entire App switched off (UserStopped).
    rig.store
        .app_agent_rule_command(
            OWNER,
            "installed",
            AgentRuleCommand::SetSwitch {
                group: "everything".into(),
                value: AgentSwitch::Allow,
            },
        )
        .unwrap();
    rig.shutdown_worker();
    rig.store
        .stop_app_worker_intent(
            OWNER,
            "installed",
            AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    rig.router
        .runtime_state
        .app_control()
        .forget_app_dormant(OWNER, "installed");
    let listed_stopped = rig
        .router
        .runtime_state
        .handle_list_extensions_runtime_tool(
            &session,
            &assistant,
            serde_json::json!({"kind": "app"}),
        )
        .unwrap();
    let app_stopped = listed_stopped.payload["extensions"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "installed")
        .unwrap();
    assert_eq!(app_stopped["ready_state"], "stopped");
    assert!(
        app_stopped["note"]
            .as_str()
            .is_some_and(|note| note.contains("Settings > Apps")),
        "stopped App must explain where to turn it on: {app_stopped}"
    );
    let stopped_notes = rig
        .router
        .runtime_state
        .switched_off_app_notes_for_auth_token(&rig.assistant_token);
    assert!(
        stopped_notes
            .iter()
            .any(|note| note.message.contains("Settings > Apps") && note.group_name.is_none()),
        "switched_off_app_notes_for_auth_token must report stopped App with Settings > Apps: {stopped_notes:?}"
    );

    // 5. Condition 5: uninstalling the App during the running conversation removes its tools and refuses calls.
    let current = rig.store.get_app_installation(OWNER, "installed").unwrap();
    rig.store
        .mutate_app_installation(
            OWNER,
            crate::durable_state::apps::AppRegistryMutation::Uninstall {
                installation_id: "installed".into(),
                expected_generation: current.generation,
                now_ms: 1,
            },
        )
        .unwrap();
    rig.runtime.block_on(
        rig.router
            .runtime_state
            .refresh_uninstalled_app_bindings(OWNER, "installed"),
    );
    let (specs_removed, _) = rig
        .runtime
        .block_on(
            rig.router
                .runtime_tool_catalog_for_auth_token_async(rig.assistant_token.clone()),
        )
        .unwrap();
    assert!(
        !specs_removed.iter().any(|spec| spec.name == rig.tool_name),
        "uninstalled App tool must disappear from running assistant catalog"
    );
    assert!(
        rig.runtime
            .block_on(rig.router.dispatch_authenticated_runtime_tool_call(
                &rig.assistant_token,
                &rig.tool_name,
                serde_json::json!({"text": "after-uninstall"}),
            ))
            .is_err(),
        "uninstalled App tool call must be refused"
    );

    // Keep compiler happy about run_id field used for sanity check.
    assert!(!rig.assistant_run_id.is_empty());
}

/// Row 3147 + Row 1176 parity for call-chosen Assistants:
/// (a) chosen for calls with no call running -> finds and uses installed Apps;
/// (b) same Assistant acts in the person's open App view as on main;
/// (c) same Assistant during a live phone call with another person -> no installed Apps without a
///     grant, while its open-view right stays as on main;
/// (d) after the call ends -> installed Apps return immediately without a restart.
#[test]
fn row_3147_call_chosen_assistant_uses_apps_idle_blocks_in_call_restores_after_and_keeps_open_view()
{
    let rig = AssistantAppRig::new();
    let policy = crate::calls::CallPolicy {
        call_agent: Some(crate::calls::CallAgentChoice {
            provider: "dev-stub".into(),
            model: "default".into(),
            account_id: None,
            system_prompt_additions: None,
        }),
        ..crate::calls::CallPolicy::default()
    };
    rig.router
        .runtime_state
        .owned
        .calls
        .update_policy_and_call_agent(
            policy,
            Some(crate::calls::CallAgentRef {
                session_id: rig.session_id.clone(),
                agent_id: rig.assistant_id.clone(),
            }),
        )
        .unwrap();
    let view_id = rig.open_person_app_view();
    let assistant = rig.assistant_agent();
    assert_eq!(
        rig.router
            .runtime_state
            .owned
            .calls
            .call_agent_ref()
            .as_ref()
            .map(|r| (r.session_id.as_str(), r.agent_id.as_str())),
        Some((rig.session_id.as_str(), rig.assistant_id.as_str())),
        "assistant must be chosen for calls"
    );

    // (a) Chosen for calls, no call running: finds and uses installed Apps without a grant.
    rig.assert_implicit_app_access("chosen-for-calls idle", &assistant, &rig.assistant_token);

    // (b) Same Assistant acts in the person's open App view as on main.
    rig.assert_open_view_right_as_on_main("chosen-for-calls idle", &assistant, &view_id);

    // Start a simulated incoming phone call from another person (invented 555 number, no real call).
    rig.runtime.block_on(
        rig.router
            .runtime_state
            .reconcile_calls(crate::calls::watcher::ModemSignal::Modems),
    );
    let (modem, _) = rig.router.runtime_state.owned.calls.test_parts();
    modem.simulate_incoming_call("0", "+15550199").unwrap();
    rig.runtime.block_on(
        rig.router
            .runtime_state
            .reconcile_calls(crate::calls::watcher::ModemSignal::Calls),
    );
    let call_id = rig
        .router
        .runtime_state
        .owned
        .calls
        .open_calls()
        .into_iter()
        .find(|call| call.number.as_deref() == Some("+15550199"))
        .expect("simulated incoming call must be ringing")
        .call_id;
    let (_, conversation) = rig
        .runtime
        .block_on(rig.router.runtime_state.owned.calls.answer_by_agent(
            &call_id,
            crate::calls::AgentBinding {
                owner_id: OWNER.into(),
                session_id: rig.session_id.clone(),
                agent_id: rig.assistant_id.clone(),
                instruction: "Screen the call.".into(),
                opening: None,
                live_voice: crate::voice_capabilities::LiveVoiceSettings::default(),
                context: crate::calls::context::CallContext::default(),
                system_prompt_additions: None,
            },
            crate::local::CallActor::Person {
                client: "test-client".into(),
            },
        ))
        .expect("simulated call answered by call assistant");
    assert!(
        rig.router
            .runtime_state
            .owned
            .calls
            .active_agent_call_of(&rig.session_id, &rig.assistant_id)
            .is_some(),
        "live phone call must be active"
    );

    // (c) During the live call with another person: no installed Apps without a grant,
    // while its open-view right remains as on main.
    rig.assert_no_implicit_app_access("during live phone call", &assistant, &rig.assistant_token);
    rig.assert_open_view_right_as_on_main("during live phone call", &assistant, &view_id);

    // (d) After the call ends, installed Apps are available again immediately without a restart.
    conversation.end(crate::calls::agent_call::ConversationEnd::CallEnded);
    assert!(
        rig.router
            .runtime_state
            .owned
            .calls
            .active_agent_call_of(&rig.session_id, &rig.assistant_id)
            .is_none(),
        "ended call must no longer be active"
    );
    rig.assert_implicit_app_access("after phone call ends", &assistant, &rig.assistant_token);
    rig.assert_open_view_right_as_on_main("after phone call ends", &assistant, &view_id);
}

/// Row 1176 parity (e): an Assistant on a slice and an Assistant in a Room with another member
/// do not gain implicit installed Apps without a grant, and both keep main's open-view right.
#[test]
fn row_3147_slice_and_collaborator_room_assistants_keep_main_open_view_right() {
    // Collaborator Room: no implicit installed Apps, open-view right stays as on main.
    {
        let rig = AssistantAppRig::new();
        {
            let app = rig.runtime.block_on(rig.app_state.lock());
            let mut session = app.sessions().get_session(&rig.session_id).unwrap();
            session.add_member("bob", Some(OWNER.into()), CollaborationLevel::Full);
            app.sessions_mut().restore_session(session.clone());
            app.session_state_projection_store().update(session);
        }
        let view_id = rig.open_person_app_view();
        let shared_assistant = rig.assistant_agent();
        rig.assert_no_implicit_app_access(
            "collaborator room",
            &shared_assistant,
            &rig.assistant_token,
        );
        rig.assert_open_view_right_as_on_main("collaborator room", &shared_assistant, &view_id);
    }

    // Slice worker: no implicit installed Apps, open-view right stays as on main.
    {
        let rig = AssistantAppRig::new_with_config(|config| {
            config.host_machine_id = "slice:test-slice-1".into();
        });
        assert!(
            rig.router.runtime_state.slice_kernel_id().is_some(),
            "test kernel must identify as a slice"
        );
        let view_id = rig.open_person_app_view();
        let slice_assistant = rig.assistant_agent();
        assert!(
            !rig.router
                .runtime_state
                .assistant_uses_person_apps(&slice_assistant),
            "slice assistant must not gain implicit installed Apps"
        );
        assert!(
            !rig.router
                .runtime_state
                .agent_can_use_app(&slice_assistant, "installed"),
            "slice assistant must not pass agent_can_use_app without an explicit grant"
        );
        rig.assert_open_view_right_as_on_main("slice assistant", &slice_assistant, &view_id);
    }
}

/// Row 3147 (cal1 P2): deployment copies belong to their workflow deployment, not the person's
/// own installed Apps, and `agent_can_use_app` / `held_app` must reject deployment copies as well
/// as Apps belonging to another Room or not installed for the person.
#[test]
fn row_3147_excludes_deployment_copies_and_other_room_apps() {
    let rig = AssistantAppRig::new();
    let assistant = rig.assistant_agent();
    assert!(
        rig.router
            .runtime_state
            .agent_can_use_app(&assistant, "installed"),
        "person's own active installed App must be usable before tagging as deployment copy"
    );
    assert!(
        !rig.router
            .runtime_state
            .agent_can_use_app(&assistant, "other-room-or-unknown-app"),
        "agent_can_use_app must not accept arbitrary or other-Room installation IDs"
    );

    // Tag `installed` as a workflow deployment copy.
    rig.store
        .fixture_tag_app_installation(OWNER, "installed", "deployment-copy-1");

    assert!(
        !rig.router
            .runtime_state
            .agent_can_use_app(&assistant, "installed"),
        "deployment copy must be rejected by agent_can_use_app"
    );
    let tools = rig
        .router
        .runtime_state
        .app_tools_for_agent(&assistant, &[], None)
        .unwrap();
    assert!(
        tools.is_empty(),
        "deployment copy must not appear in the assistant's App tools: {tools:?}"
    );
    let held = rig
        .runtime
        .block_on(rig.router.runtime_state.held_app(&assistant, "installed"))
        .unwrap();
    assert!(
        held.is_none(),
        "held_app / chariox.app_view_* must not open a deployment copy"
    );

    // P3 #1: a failed App-list read must return an error instead of silently returning empty.
    let mut bad_owner_agent = assistant.clone();
    bad_owner_agent.set_owner_user_id("");
    let err = rig
        .router
        .runtime_state
        .app_control()
        .accessible_installations(&bad_owner_agent, true)
        .expect_err("failed App-list read must return an error instead of empty list");
    assert!(
        err.to_string()
            .contains("Could not read installed Apps list"),
        "error must explain that the installed Apps list could not be read: {err}"
    );
}

/// Row 3147 (cal1 P3): a waiting headless view call opened by an Assistant without an explicit
/// grant must cancel promptly as soon as a phone call with another person begins.
#[test]
fn row_3147_waiting_headless_view_cancels_when_phone_call_begins() {
    let rig = AssistantAppRig::new();
    let assistant = rig.assistant_agent();
    let (context, _) = rig
        .runtime
        .block_on(rig.router.runtime_state.held_app(&assistant, "installed"))
        .unwrap()
        .expect("idle assistant must open its installed App via held_app");
    assert!(
        !context.authority.is_cancelled(),
        "headless view authority must stay live while idle"
    );

    rig.runtime.block_on(
        rig.router
            .runtime_state
            .reconcile_calls(crate::calls::watcher::ModemSignal::Modems),
    );
    let (modem, _) = rig.router.runtime_state.owned.calls.test_parts();
    modem.simulate_incoming_call("0", "+15550177").unwrap();
    rig.runtime.block_on(
        rig.router
            .runtime_state
            .reconcile_calls(crate::calls::watcher::ModemSignal::Calls),
    );
    let call_id = rig
        .router
        .runtime_state
        .owned
        .calls
        .open_calls()
        .into_iter()
        .find(|call| call.number.as_deref() == Some("+15550177"))
        .expect("simulated incoming call must be ringing")
        .call_id;
    let (_call, conversation) = rig
        .runtime
        .block_on(rig.router.runtime_state.owned.calls.answer_by_agent(
            &call_id,
            crate::calls::AgentBinding {
                owner_id: OWNER.into(),
                session_id: rig.session_id.clone(),
                agent_id: rig.assistant_id.clone(),
                instruction: "Screen the call.".into(),
                opening: None,
                live_voice: crate::voice_capabilities::LiveVoiceSettings::default(),
                context: crate::calls::context::CallContext::default(),
                system_prompt_additions: None,
            },
            crate::local::CallActor::Person {
                client: "test-client".into(),
            },
        ))
        .expect("simulated call answered by assistant");

    assert!(
        context.authority.is_cancelled(),
        "headless view authority must cancel once a live phone call begins"
    );
    let cancelled_in_time = rig.runtime.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_millis(250),
            context.authority.cancelled(),
        )
        .await
    });
    assert!(
        cancelled_in_time.is_ok(),
        "waiting view call must wake promptly when a phone call begins"
    );
    conversation.end(crate::calls::agent_call::ConversationEnd::CallEnded);
}

/// Row 3147 (cal1 P1): calling an Assistant's ungranted App tool in a loop while another thread
/// focuses agents in the same Room (`session_store.write()` -> `agent_store`) must never deadlock.
#[test]
fn row_3147_concurrent_assistant_app_tool_and_room_focus_does_not_deadlock() {
    let rig = AssistantAppRig::new();
    let state_calls = rig.router.runtime_state.clone();
    let state_focus = rig.router.runtime_state.clone();
    let token = rig.assistant_token.clone();
    let tool_name = rig.tool_name.clone();
    let session_id = rig.session_id.clone();
    let assistant_id = rig.assistant_id.clone();
    let run = state_calls
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token)
        .into_iter()
        .next()
        .expect("assistant provider run");

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_focus = stop.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let handle = rig.runtime.handle().clone();

    let focus_thread = std::thread::spawn(move || {
        while !stop_focus.load(std::sync::atomic::Ordering::Acquire) {
            if let Err(err) = state_focus
                .owned
                .focus_agent(&session_id, &assistant_id, OWNER)
            {
                return Err(format!("focus_agent failed: {err}"));
            }
            std::thread::yield_now();
        }
        Ok::<(), String>(())
    });

    let call_thread = std::thread::spawn(move || {
        let result = handle.block_on(async {
            // `fixture_sdk_tool` serves up to 32 calls before exiting cleanly.
            for i in 0..28 {
                let res = state_calls
                    .try_dispatch_app_runtime_tool_call(
                        &run,
                        &token,
                        &tool_name,
                        serde_json::json!({"text": format!("concurrent-{i}")}),
                    )
                    .await
                    .map_err(|err| format!("dispatch {i} failed: {err}"))?;
                let Some(res) = res else {
                    return Err(format!("dispatch {i} returned None"));
                };
                if !res.ok {
                    return Err(format!("dispatch {i} not ok: {:?}", res.payload));
                }
            }
            Ok::<(), String>(())
        });
        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = done_tx.send(result);
    });

    let call_outcome = done_rx
        .recv_timeout(std::time::Duration::from_secs(12))
        .expect("DEADLOCK: concurrent assistant App tool call and Room focus timed out");
    call_outcome.expect("concurrent assistant App tool calls must succeed");
    call_thread.join().unwrap();
    focus_thread
        .join()
        .unwrap()
        .expect("concurrent focus_agent loop must succeed");
}

fn stub_opencode_run(
    run_id: &str,
    session_id: &str,
    agent_id: &str,
    runtime_mcp_url: String,
    token: &str,
) -> crate::provider::RuntimeProviderRun {
    let launch_req = LaunchProviderRequest::new(
        session_id,
        "opencode",
        "opencode",
        "default",
        "standin-model",
    )
    .with_agent_id(agent_id)
    .with_owner_user_id(OWNER)
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        runtime_mcp_url,
        token.to_owned(),
    ));
    crate::provider::RuntimeProviderRun::new(
        run_id,
        &launch_req,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: format!("opencode-{run_id}"),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    )
}

fn start_fixture_tool_app(
    runtime: &tokio::runtime::Runtime,
    router: &CommandRouter,
    store: &crate::durable_state::DurableKernelStateStore,
) -> (
    crate::runtime::app_worker::AppWorkerOwner,
    tokio::sync::mpsc::Receiver<chariox_app_runtime::worker_peer::ControlEvent>,
    Fixture,
    chariox_app_runtime::worker_process::test_fixture::Observation,
    String,
) {
    let catalog = crate::durable_state::app_state::fixture_tool_catalog(store);
    let tool_name = catalog.app_catalog().tools().next().unwrap().name.clone();
    let fixture = Fixture::compile().unwrap();
    let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            chariox_app_runtime::release_store::StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let (process, observed) = fixture.spawn_blocking(Mode::ToolEcho, &package).unwrap();
    let (starting, control) = crate::runtime::app_worker::AppWorkerOwner::start_blocking(
        process,
        &package,
        catalog,
        Arc::new(RejectBroker),
        PeerLimits::default(),
        runtime.handle().clone(),
    )
    .unwrap();
    let mut registered = starting
        .await_registered_blocking(std::time::Duration::from_secs(3))
        .unwrap();
    let proof = store
        .confirm_app_activation(
            OWNER,
            registered.catalog().clone(),
            registered.take_activation_budget().unwrap(),
        )
        .unwrap();
    let (owner, handle) = registered.activate_blocking(proof).unwrap();
    router
        .runtime_state
        .app_control()
        .publish_app_worker(OWNER, handle)
        .unwrap();
    (owner, control, fixture, observed, tool_name)
}

async fn mcp_rpc(
    router: Arc<CommandRouter>,
    auth_token: &str,
    payload: serde_json::Value,
) -> serde_json::Value {
    use http_body_util::BodyExt;
    let response = crate::transport::mcp_server::handle_json_rpc_value(router, auth_token, payload)
        .await
        .expect("MCP JSON-RPC call should succeed");
    assert_eq!(response.status(), hyper::StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).expect("MCP response must be UTF-8");
    if let Some(last_data) = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .last()
    {
        serde_json::from_str(last_data)
            .unwrap_or_else(|err| panic!("MCP SSE data must be JSON ({err}): {text}"))
    } else {
        serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("MCP JSON-RPC response must be JSON ({err}): {text}"))
    }
}

/// Row 3147 Case 5 (1): a question whose Assistant provider run is just starting while an App is
/// installed and started must NOT terminate/reload the starting run, and the question completes once.
#[test]
fn row_3147_case5_starting_question_survives_app_install_and_answers_once() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "chariox-r3147-case5-start-{:016x}",
        rand::random::<u64>()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let (router, app_state, store, session_id, assistant_id, attachment_id, run_id) = {
        let _entered = runtime.enter();
        let root = scratch.0.canonicalize().unwrap();
        let mut config = DaemonConfig::for_tests();
        config.signed_out_owner_user_id = Some(OWNER.into());
        config.user_config.state.path = Some(root.join("state.db").to_string_lossy().into());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        let mut session_req =
            CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
                .with_hidden(true)
                .with_owner_user_id(OWNER);
        session_req.assistant = Some(SessionAssistant::new("Assistant".into()));
        let session = app.sessions_mut().create_session(session_req).unwrap();
        let assistant = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "opencode")
                    .with_owner_user_id(OWNER)
                    .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
            )
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "owner-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let token = format!("r3147-case5-start-{:016x}", rand::random::<u64>());
        let run = stub_opencode_run(
            "run-r3147-case5-starting",
            session.id(),
            assistant.id(),
            app.config().runtime_mcp_url(),
            &token,
        );
        assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
        let run_id = run.id().to_owned();
        app.providers_mut().insert_run_for_test(run.clone());
        app.update_provider_run_projection(run);
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(run_id.clone()))
            .unwrap();
        let session_id = session.id().to_owned();
        let assistant_id = assistant.id().to_owned();
        let attachment_id = attachment.id().to_owned();
        let app_state = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            app_state.clone(),
            4,
        ));
        (
            router,
            app_state,
            store,
            session_id,
            assistant_id,
            attachment_id,
            run_id,
        )
    };

    let changes = router.runtime_mcp_catalog_changes();
    let watch = changes.subscribe(&run_id).unwrap();
    let before = watch.current().desired;

    // Install and start an App while the Assistant's provider run is still Starting.
    let (owner, _control, _fixture, _observed, _tool_name) =
        start_fixture_tool_app(&runtime, &router, &store);
    runtime.block_on(async {
        router.runtime_state.refresh_started_app_catalogs();
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    });

    let after_run = router
        .runtime_state
        .owned
        .provider_store
        .get_run(&run_id)
        .expect("starting Assistant run must remain present");
    assert_eq!(
        after_run.state(),
        crate::provider::ProviderRunState::Starting,
        "App install/start must NOT terminate or reload a Starting Assistant provider run"
    );
    assert_eq!(
        watch.current().desired,
        before,
        "implicit installed App must not trigger Assistant provider catalog reload"
    );

    // The starting run finishes startup, accepts the prompt, and answers once cleanly.
    {
        let mut app = runtime.block_on(app_state.lock());
        let mut running = app.providers().get_run(&run_id).unwrap();
        running.mark_running();
        app.providers_mut().insert_run_for_test(running.clone());
        app.update_provider_run_projection(running);
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(
                &session_id,
                crate::session::PromptQueueItem::new(
                    "prompt-r3147-case5-once",
                    &attachment_id,
                    &assistant_id,
                    "answer once while app installs",
                    crate::session::PromptStatus::Queued,
                ),
                false,
            )
            .unwrap()
        else {
            panic!("question must start cleanly on the surviving provider run");
        };
        app.mark_active_prompt_delivery(
            &session_id,
            &assistant_id,
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run_id.clone()),
            None,
        )
        .unwrap();
        let completed = app
            .complete_active_prompt(&session_id, &assistant_id, Some(&run_id))
            .expect("question must complete once on the original run");
        assert_eq!(completed.completed.id(), prompt.id());
        assert!(
            completed.started_next.is_none(),
            "question must be answered once with no duplicate follow-up prompt"
        );
    }

    owner.shutdown_blocking();
}

/// Row 3147 Case 5 (2 & 3): an App installed while the Assistant is at rest is found at the next
/// question via `chariox.tools.find` without restarting the Assistant, and a removed App is gone
/// at the next question without restarting the Assistant; agents with an explicit App grant keep
/// main's catalog refresh behavior.
#[test]
fn row_3147_case5_installed_at_rest_found_and_removed_gone_without_restart() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "chariox-r3147-case5-rest-{:016x}",
        rand::random::<u64>()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let (
        router,
        store,
        assistant_session_id,
        assistant_id,
        assistant_run_id,
        assistant_token,
        explicit_run_id,
    ) = {
        let _entered = runtime.enter();
        let root = scratch.0.canonicalize().unwrap();
        let mut config = DaemonConfig::for_tests();
        config.signed_out_owner_user_id = Some(OWNER.into());
        config.user_config.state.path = Some(root.join("state.db").to_string_lossy().into());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();

        // 1. Assistant at rest (`ProviderRunState::Running`, no active prompt) with no App installed yet.
        let mut session_req =
            CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
                .with_hidden(true)
                .with_owner_user_id(OWNER);
        session_req.assistant = Some(SessionAssistant::new("Assistant".into()));
        let assistant_session = app.sessions_mut().create_session(session_req).unwrap();
        let assistant = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(assistant_session.id(), "opencode")
                    .with_owner_user_id(OWNER)
                    .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
            )
            .unwrap();
        let assistant_token = format!("r3147-case5-rest-{:016x}", rand::random::<u64>());
        let mut assistant_run = stub_opencode_run(
            "run-r3147-case5-rest",
            assistant_session.id(),
            assistant.id(),
            app.config().runtime_mcp_url(),
            &assistant_token,
        );
        assistant_run.mark_running();
        let assistant_run_id = assistant_run.id().to_owned();
        app.providers_mut()
            .insert_run_for_test(assistant_run.clone());
        app.update_provider_run_projection(assistant_run);
        app.sessions_mut()
            .set_active_provider_run(assistant_session.id(), Some(assistant_run_id.clone()))
            .unwrap();

        // 2. Ordinary Room agent WITH an explicit App grant (`installed`), to prove main behavior holds.
        let room = app
            .sessions_mut()
            .create_session(
                CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
                    .with_owner_user_id(OWNER),
            )
            .unwrap();
        let explicit_agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(room.id(), "dev-stub")
                    .with_owner_user_id(OWNER)
                    .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
            )
            .unwrap();
        app.agents()
            .grant_extension(
                explicit_agent.id(),
                crate::extension::ExtensionGrant::app("installed"),
            )
            .unwrap();
        let explicit_run = launch_test_provider(
            &mut app,
            room.id(),
            explicit_agent.id(),
            "dev-stub",
            "dev-stub",
            "explicit-grant-agent",
        );
        let explicit_run_id = explicit_run.id().to_owned();
        let assistant_session_id = assistant_session.id().to_owned();
        let assistant_id = assistant.id().to_owned();
        let app_state = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app_state, 4));
        // Mark the explicit-grant agent as having listed before `installed` started (as on main).
        let granted_agent = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(explicit_agent.id())
            .unwrap();
        router
            .runtime_state
            .app_control()
            .note_unlisted_binding(&granted_agent, "installed");
        (
            router,
            store,
            assistant_session_id,
            assistant_id,
            assistant_run_id,
            assistant_token,
            explicit_run_id,
        )
    };

    let changes = router.runtime_mcp_catalog_changes();
    let assistant_watch = changes.subscribe(&assistant_run_id).unwrap();
    let explicit_watch = changes.subscribe(&explicit_run_id).unwrap();
    let assistant_before = assistant_watch.current().desired;
    let explicit_before = explicit_watch.current().desired;

    // Before install: `chariox.tools.find` finds no App echo tool.
    let find_before = runtime.block_on(mcp_rpc(
        router.clone(),
        &assistant_token,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "chariox.tools.find",
                "arguments": { "query": "echo" }
            }
        }),
    ));
    assert!(
        !find_before.to_string().contains("echo"),
        "before install, no App echo tool should appear: {find_before}"
    );

    // Install and start the App while the Assistant is at rest.
    let (owner, _control, _fixture, _observed, tool_name) =
        start_fixture_tool_app(&runtime, &router, &store);
    runtime.block_on(async {
        router.runtime_state.refresh_started_app_catalogs();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while explicit_watch.current().desired == explicit_before {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("explicit-grant Room agent must still refresh on App start as on main");
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    });

    // Assistant must NOT have restarted or bumped its provider reload watch.
    let run_after_install = router
        .runtime_state
        .owned
        .provider_store
        .get_run_for_agent(&assistant_session_id, &assistant_id)
        .expect("Assistant run must stay active without restart");
    assert_eq!(
        run_after_install.id(),
        assistant_run_id,
        "App install at rest must NOT restart the Assistant provider run"
    );
    assert_eq!(
        run_after_install.state(),
        crate::provider::ProviderRunState::Running,
        "Assistant run must remain Running after App install at rest"
    );
    assert_eq!(
        assistant_watch.current().desired,
        assistant_before,
        "App install at rest must not trigger Assistant provider catalog reload"
    );

    // Next question on the SAME run finds the newly installed App live via `chariox.tools.find`
    // and can invoke it immediately.
    let find_after_install = runtime.block_on(mcp_rpc(
        router.clone(),
        &assistant_token,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "chariox.tools.find",
                "arguments": { "query": "echo" }
            }
        }),
    ));
    assert!(
        find_after_install.to_string().contains(&tool_name),
        "App installed at rest must be found live via chariox.tools.find without restart: {find_after_install}"
    );
    let call_ok = runtime
        .block_on(router.dispatch_authenticated_runtime_tool_call(
            &assistant_token,
            &tool_name,
            serde_json::json!({"text": "found-at-rest"}),
        ))
        .expect("Assistant must invoke App installed at rest without restart");
    assert!(call_ok.ok);

    // Now remove the App while the Assistant is at rest.
    owner.shutdown_blocking();
    let current = store.get_app_installation(OWNER, "installed").unwrap();
    store
        .mutate_app_installation(
            OWNER,
            crate::durable_state::apps::AppRegistryMutation::Uninstall {
                installation_id: "installed".into(),
                expected_generation: current.generation,
                now_ms: 1,
            },
        )
        .unwrap();
    runtime.block_on(
        router
            .runtime_state
            .refresh_uninstalled_app_bindings(OWNER, "installed"),
    );

    // Assistant must STILL be the exact same Running provider run (no restart on uninstall).
    let run_after_remove = router
        .runtime_state
        .owned
        .provider_store
        .get_run_for_agent(&assistant_session_id, &assistant_id)
        .expect("Assistant run must stay active after App removal");
    assert_eq!(
        run_after_remove.id(),
        assistant_run_id,
        "App removal at rest must NOT restart the Assistant provider run"
    );
    assert_eq!(
        run_after_remove.state(),
        crate::provider::ProviderRunState::Running,
        "Assistant run must remain Running after App removal"
    );
    assert_eq!(
        assistant_watch.current().desired,
        assistant_before,
        "App removal at rest must not trigger Assistant provider catalog reload"
    );

    // Next question on the SAME run sees the removed App is gone from tools/list, tools.find, and dispatch.
    let tools_after_remove = runtime.block_on(mcp_rpc(
        router.clone(),
        &assistant_token,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list",
            "params": {}
        }),
    ));
    assert!(
        !tools_after_remove.to_string().contains(&tool_name),
        "removed App tool must disappear from tools/list without restart: {tools_after_remove}"
    );
    let find_after_remove = runtime.block_on(mcp_rpc(
        router.clone(),
        &assistant_token,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "chariox.tools.find",
                "arguments": { "query": "echo" }
            }
        }),
    ));
    assert!(
        !find_after_remove.to_string().contains(&tool_name),
        "removed App tool must disappear from chariox.tools.find without restart: {find_after_remove}"
    );
    assert!(
        runtime
            .block_on(router.dispatch_authenticated_runtime_tool_call(
                &assistant_token,
                &tool_name,
                serde_json::json!({"text": "after-remove"}),
            ))
            .is_err(),
        "removed App tool call must be refused"
    );
}
