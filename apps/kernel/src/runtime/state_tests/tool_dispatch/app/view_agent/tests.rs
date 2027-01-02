// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The agent's side of a backend-served App view: every gate that comes before
//! the backend, through the real kernel state, grants, the person's switches,
//! confirmation cards, and secret scrubbing.
use super::*;
use crate::runtime::app_agent_decision::without_field;
use crate::runtime::state::app_agent_rules_runtime::RuleSetter;
use crate::{
    agent::CreateAgentRequest, extension::ExtensionGrant, provider::LaunchProviderRequest,
    runtime::router::CommandRouter, session::CreateSessionRequest, DaemonApp, DaemonConfig,
};
use chariox_app_package::v2::{AgentActionGroup, UiActionDeclaration};
use std::sync::Arc;
use tokio::sync::Mutex;

mod confirmation;
mod guest_words;
mod outside_agent;
mod owners_agent;
mod remote_assistant;
mod rules;

const APP: &str = "installed";
const GENERATION: u64 = 3;

struct Rig {
    router: CommandRouter,
    runtime: KernelRuntimeState,
    session: String,
    agent: crate::agent::AgentInstance,
    run: crate::provider::RuntimeProviderRun,
    root: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn rig() -> Rig {
    rig_with(true, false)
}

fn rig_with_installation(install_fixture: bool) -> Rig {
    rig_with(install_fixture, false)
}

fn rig_for_catalog(with_tools: bool) -> Rig {
    rig_with(true, with_tools)
}

fn rig_with(install_fixture: bool, with_tools: bool) -> Rig {
    rig_from(install_fixture, with_tools, DaemonConfig::for_tests())
}

/// A rig whose agent's turn is tracked work, as in a Room with agent tools.
fn rig_in_room_work() -> Rig {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let rig = rig_from(false, false, config);
    let store = rig.runtime.durable_state_store();
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap();
    let prompt = session
        .active_prompt_for_agent(rig.agent.id())
        .unwrap()
        .id()
        .to_owned();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "alice".into(),
            room: rig.session.clone(),
            agent: rig.agent.id().into(),
            prompt,
            run: Some(rig.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    rig
}

fn rig_from(install_fixture: bool, with_tools: bool, config: DaemonConfig) -> Rig {
    let root =
        std::env::temp_dir().join(format!("chariox-view-agent-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    if with_tools {
        crate::durable_state::app_state::fixture_tool_catalog(&app.durable_state_store());
    } else if install_fixture {
        crate::durable_state::app_state::fixture_catalog(&app.durable_state_store());
    }
    let session = app
        .sessions_mut()
        .create_session(
            CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
                .with_owner_user_id("alice"),
        )
        .unwrap();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_owner_user_id("alice"))
        .unwrap();
    let run = app
        .launch_provider(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "model")
                .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    // The agent is mid-turn, as it is whenever it calls a tool: the approval is tied to that turn.
    crate::test_support::admit_room_test_turn(&mut app, session.id(), agent.id());
    let session = session.id().to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime = router.runtime_state();
    Rig {
        router,
        runtime,
        session,
        agent,
        run,
        root,
    }
}

impl Rig {
    async fn grant(&mut self) {
        self.agent = self
            .runtime
            .grant_agent_extension(self.agent.id(), ExtensionGrant::app(APP), "alice")
            .await
            .unwrap();
    }

    fn context(&self, declared: Vec<UiActionDeclaration>) -> ViewContext {
        self.context_at(GENERATION, declared)
    }

    fn context_at(&self, generation: u64, declared: Vec<UiActionDeclaration>) -> ViewContext {
        let authority = AppViewAuthority::new(
            self.runtime.owned.agent_store.clone(),
            Some(&self.agent),
            APP,
            None,
            Some(self.runtime.app_binding_epoch(self.agent.id(), APP)),
        );
        ViewContext {
            agent_id: self.agent.id().to_owned(),
            session: self.session.clone(),
            changes: false,
            user_view: None,
            binding: AppViewBinding {
                owner: "alice".into(),
                installation: APP.into(),
                generation,
                panel: Default::default(),
                logical_tab: None,
            },
            authority,
            facts: facts(declared),
            registered: true,
            approved: false,
        }
    }

    fn install_signed_v2_actions(
        &self,
        version: &str,
        actions: &[UiActionDeclaration],
        update: bool,
    ) -> u64 {
        self.install_signed_v2_app("com.example.state", version, actions, update)
    }

    fn install_signed_v2_app(
        &self,
        app_id: &str,
        version: &str,
        actions: &[UiActionDeclaration],
        update: bool,
    ) -> u64 {
        self.install_signed_v2_app_with_groups(
            app_id,
            version,
            actions,
            groups(actions),
            json!({}),
            update,
        )
    }

    fn install_signed_v2_app_with_groups(
        &self,
        app_id: &str,
        version: &str,
        actions: &[UiActionDeclaration],
        agent_groups: Vec<AgentActionGroup>,
        capabilities: Value,
        update: bool,
    ) -> u64 {
        use crate::durable_state::{
            app_installation_staging::AppVerifiedInstallationMutation,
            app_publishers::AppPublisherMutation,
            apps::{AppRegistryMutation, AppRegistryOutcome},
        };
        use chariox_app_package::{verify_app, Limits, TrustedPublisher, VerificationPolicy};
        use chariox_app_runtime::{
            installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
            publisher_trust::TrustDecision,
            release_store::{ReleaseStore, StageBudget},
        };
        use ed25519_dalek::SigningKey;
        use std::{collections::BTreeMap, path::Path};
        use wit_component::{
            dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding,
        };
        use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

        static COMPONENT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let component = COMPONENT.get_or_init(|| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/app-wit");
            let mut resolve = Resolve::default();
            resolve.push_dir(root.join("wit")).unwrap();
            let source = std::fs::read_to_string(root.join("tests/fixtures/v1.wit")).unwrap();
            let package = resolve.push_str("probe.wit", &source).unwrap();
            let world = resolve.select_world(&[package], Some("probe")).unwrap();
            let mut module = dummy_module(
                &resolve,
                world,
                ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
            );
            embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
                .unwrap();
            ComponentEncoder::default()
                .module(&module)
                .unwrap()
                .validate(true)
                .encode()
                .unwrap()
        });

        let key = SigningKey::from_bytes(&[71; 32]);
        let publisher_id = app_id.rsplit_once('.').unwrap().0;
        let publisher = TrustedPublisher {
            publisher_id: publisher_id.into(),
            key_id: "state-key".into(),
            public_key: key.verifying_key(),
        };
        // The view's own tools, each action's function, and any confirmationView previews.
        let tools: Vec<Value> = ["view_actions", "view_state"]
            .into_iter()
            .chain(actions.iter().map(|action| action.name.as_str()))
            .chain(
                actions
                    .iter()
                    .filter_map(|action| action.confirmation_view.as_deref()),
            )
            .map(|name| {
                let schema = actions.iter().find(|action| action.name == name).map_or(
                    json!({"type": "object", "additionalProperties": false}),
                    |action| action.input_schema.clone(),
                );
                json!({"name": name, "description": name, "inputSchema": schema,
                    "outputSchema": {}})
            })
            .collect();
        let manifest = serde_json::from_value(json!({
            "schema": "chariox.app.v2",
            "appId": app_id,
            "version": version,
            "publisher": {"id": publisher_id, "keyId": "state-key", "name": "Developer"},
            "appContractVersion": 3,
            "resourcePolicy": "chariox.app.resources.v1",
            "world": chariox_app_package::v2::APP_WORLD,
            "requiredFeatures": ["wasm-component", "ui-actions"],
            "runtime": {"engine": "wasm", "component": "runtime/app.wasm"},
            "build": {"language": "fixture", "toolchain": "wit-component 0.262.0", "sdkVersion": "1.0.0"},
            "ui": {"entry": "ui/index.html"},
            "tools": "schemas/tools.json",
            "uiActions": "schemas/ui-actions.json",
            "agentActions": agent_groups,
            "capabilities": capabilities
        }))
        .unwrap();
        let bytes = chariox_app_package::v2::pack(
            &manifest,
            &BTreeMap::from([
                ("runtime/app.wasm".into(), component.clone()),
                (
                    "ui/index.html".into(),
                    b"<!doctype html><title>v2 actions fixture</title>".to_vec(),
                ),
                (
                    "schemas/tools.json".into(),
                    serde_json::to_vec(&json!({"tools": tools})).unwrap(),
                ),
                (
                    "schemas/ui-actions.json".into(),
                    serde_json::to_vec(&json!({"uiActions": actions})).unwrap(),
                ),
            ]),
            &key,
            &[],
            &Limits::default(),
        )
        .unwrap();
        let verified = verify_app(
            &bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        let store = &self.runtime.owned.durable_state_store;
        if !update {
            store
                .mutate_app_publisher(
                    "alice",
                    AppPublisherMutation::Enroll {
                        publisher,
                        expected_revision: 0,
                        decision: TrustDecision {
                            decision_id: "enroll".into(),
                            authority_ref: "kernel-fixture-decision".into(),
                        },
                        now_ms: 1,
                    },
                )
                .unwrap();
        }
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified,
                &bytes,
                StageBudget {
                    max_stage_bytes: 1024 * 1024,
                    reserved_bytes: 1024 * 1024,
                    host_reserve_bytes: 1024 * 1024,
                },
            )
            .unwrap();
        let trust = store
            .trusted_app_publisher("alice", publisher_id, "state-key")
            .unwrap();
        let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
        let mutation = if update {
            AppVerifiedInstallationMutation::Stage {
                installation_id: APP.into(),
                expected_generation: self.installation_generation(),
                candidate,
                now_ms: 10,
            }
        } else {
            AppVerifiedInstallationMutation::CreateAndStage {
                installation_id: APP.into(),
                candidate,
                now_ms: 1,
            }
        };
        let AppRegistryOutcome::Update(record) = store
            .mutate_verified_app_installation("alice", mutation)
            .unwrap()
        else {
            panic!("expected stage");
        };
        for operation in [
            AppRegistryMutation::Decide {
                token: record.token.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "state-grant".into(),
                        authority_ref: "kernel-fixture".into(),
                    },
                },
                now_ms: 11,
            },
            AppRegistryMutation::Quiesce {
                token: record.token.clone(),
                now_ms: 12,
            },
            AppRegistryMutation::MarkPrepared {
                token: record.token.clone(),
                now_ms: 13,
            },
        ] {
            store.mutate_app_installation("alice", operation).unwrap();
        }
        store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::Commit {
                    token: record.token,
                    now_ms: 14,
                },
            )
            .unwrap();
        self.installation_generation()
    }

    fn tool_names(&self) -> Vec<String> {
        self.runtime
            .app_view_tool_specs(std::slice::from_ref(&self.run))
            .into_iter()
            .map(|spec| spec.name)
            .collect()
    }

    fn installation_generation(&self) -> u64 {
        self.runtime
            .owned
            .durable_state_store
            .get_app_installation("alice", APP)
            .unwrap()
            .generation
    }
}

fn action(name: &str) -> UiActionDeclaration {
    UiActionDeclaration {
        name: name.into(),
        description: format!("{name} the list"),
        input_schema: json!({"type": "object", "additionalProperties": false, "properties": {
            "text": {"type": "string"}, "list": {"type": "string"}}}),
        output_schema: None,
        confirmation_view: None,
    }
}

/// What the fixture App says: adding to the list runs at once, `Clear lists` asks about each list
/// apart, because it costs money.
fn groups(declared: &[UiActionDeclaration]) -> Vec<AgentActionGroup> {
    let (asks, runs): (Vec<_>, Vec<_>) = declared
        .iter()
        .map(|action| action.name.as_str())
        .partition(|name| ["wipe", "pay", "leave"].contains(name));
    [
        json!({"id": "add", "name": "Add to lists", "does": "change", "actions": runs}),
        json!({"id": "clear", "name": "Clear lists", "does": "change", "labels": ["spends"],
            "per": ["list"], "actions": asks}),
    ]
    .into_iter()
    .filter(|group| !group["actions"].as_array().unwrap().is_empty())
    .map(|group| serde_json::from_value(group).unwrap())
    .collect()
}

/// As the kernel reads them from the installed release, whose fixtures carry no display name.
fn facts(declared: Vec<UiActionDeclaration>) -> AppFacts {
    let groups = groups(&declared);
    let functions = declared
        .iter()
        .map(|action| (action.name.as_str(), &action.input_schema));
    AppFacts {
        app_name: "com.example.state".into(),
        without_field: without_field(&groups, functions),
        leaves_the_machine: false,
        groups,
        declared,
    }
}

fn declared() -> Vec<UiActionDeclaration> {
    vec![action("add_todo"), action("wipe")]
}

async fn pending_card(rig: &Rig) -> Option<crate::session::RuntimeInteraction> {
    for _ in 0..200 {
        let session = rig
            .runtime
            .owned
            .session_store
            .get_session(&rig.session)
            .unwrap();
        if let Some(found) = session
            .active_interactions()
            .iter()
            .find(|i| i.id().starts_with("app-confirm-"))
        {
            return Some(found.clone());
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    None
}

async fn nobody_asked(rig: &Rig) -> bool {
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap();
    !session
        .active_interactions()
        .iter()
        .any(|i| i.id().starts_with("app-confirm-"))
}

#[tokio::test]
async fn the_view_tools_are_offered_only_to_an_agent_with_an_app_grant() {
    let mut rig = rig();
    assert!(rig.tool_names().is_empty());
    rig.grant().await;
    assert_eq!(rig.tool_names(), TOOLS);
}

#[tokio::test]
async fn an_agent_reaches_only_granted_apps_in_view_context_and_catalog() {
    let mut rig = rig();
    assert_eq!(
        rig.runtime
            .view_context(&rig.agent, APP)
            .await
            .err()
            .unwrap()
            .code,
        "unknown_view"
    );
    rig.grant().await;
    assert_eq!(
        rig.runtime
            .view_context(&rig.agent, "no-such-view")
            .await
            .err()
            .unwrap()
            .code,
        "unknown_view"
    );
    let listed = rig.runtime.view_catalog(&rig.agent).await;
    assert_eq!(listed["views"].as_array().unwrap().len(), 1);
    assert_eq!(listed["views"][0]["app"], APP);
    assert_eq!(
        listed["views"][0]["unavailable"]["code"],
        "view_unavailable"
    );
}

#[tokio::test]
async fn a_view_whose_release_changed_stops_the_call_before_the_backend() {
    let mut rig = rig_with(false, false);
    let actions = declared();
    let gen1 = rig.install_signed_v2_actions("1.0.0", &actions, false);
    rig.grant().await;
    let context = rig.context_at(gen1, actions.clone());
    rig.runtime
        .ensure_context_current(&context)
        .await
        .expect("matching signed v2 release passes release verification");
    let gen2 = rig.install_signed_v2_actions("2.0.0", &[action("add_todo")], true);
    assert!(gen2 > gen1);
    let refused = rig
        .runtime
        .invoke_declared(
            rig.run.id(),
            &rig.agent,
            &context,
            "add_todo",
            json!({"text": "milk"}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, "APP_VIEW_STALE");
    // Even at the new generation, a context carrying the old signed action list is stale.
    let stale_actions = rig.context_at(gen2, actions);
    let refused_actions = rig
        .runtime
        .invoke_declared(
            rig.run.id(),
            &rig.agent,
            &stale_actions,
            "add_todo",
            json!({"text": "milk"}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused_actions.code, "APP_VIEW_STALE");
}

#[tokio::test]
async fn an_agent_whose_app_was_uninstalled_gets_a_definitive_tool_error() {
    let mut rig = rig();
    rig.grant().await;
    let generation = rig.installation_generation();
    rig.runtime
        .owned
        .durable_state_store
        .mutate_app_installation(
            "alice",
            crate::durable_state::apps::AppRegistryMutation::Uninstall {
                installation_id: APP.into(),
                expected_generation: generation,
                now_ms: 5,
            },
        )
        .unwrap();
    assert_eq!(
        rig.tool_names(),
        TOOLS,
        "the kept grant keeps the view tools, so the agent can be told"
    );
    let call = |name: &'static str, arguments: Value| {
        rig.runtime
            .app_view_tool_for_run_id(rig.run.id(), &rig.agent, name, arguments)
    };
    let refused = call(STATE, json!({"view": APP})).await.unwrap_err();
    assert_eq!(refused.code, "APP_NOT_INSTALLED");
    let listed = call(CATALOG, json!({})).await.unwrap();
    assert_eq!(
        listed["views"][0]["unavailable"]["code"],
        "APP_NOT_INSTALLED"
    );
}

#[tokio::test]
async fn an_undeclared_action_or_bad_input_is_refused_before_the_backend() {
    let mut rig = rig_with(false, false);
    let actions = declared();
    let generation = rig.install_signed_v2_actions("1.0.0", &actions, false);
    rig.grant().await;
    let context = rig.context_at(generation, actions);
    rig.runtime
        .ensure_context_current(&context)
        .await
        .expect("matching signed v2 release passes release verification");
    let run = |name: &'static str, input: Value| {
        let (runtime, agent, run) = (&rig.runtime, &rig.agent, &rig.run);
        let context = &context;
        async move {
            runtime
                .invoke_declared(run.id(), agent, context, name, input)
                .await
                .unwrap_err()
        }
    };
    assert_eq!(run("drop_table", json!({})).await.code, "unknown_action");
    assert_eq!(
        run("add_todo", json!({"text": 5})).await.code,
        "invalid_input"
    );
    assert_eq!(
        run("add_todo", json!({"text": "milk"})).await.code,
        "APP_UNAVAILABLE",
        "a declared action with fitting input passes validation and ensure_context_current and reaches backend dispatch"
    );
    assert!(
        nobody_asked(&rig).await,
        "read and write actions never prompt"
    );
}

#[tokio::test]
async fn an_action_that_asks_shows_a_card_and_a_no_never_reaches_the_backend() {
    let mut rig = rig_with(false, false);
    let generation = rig.install_signed_v2_actions("1.0.0", &declared(), false);
    rig.grant().await;
    let context = rig.context_at(generation, declared());
    let invoke = rig
        .runtime
        .invoke_declared(rig.run.id(), &rig.agent, &context, "wipe", json!({}));
    let (outcome, ()) = tokio::join!(invoke, async {
        let asked = pending_card(&rig).await.expect("the user is asked");
        assert_eq!(asked.title(), Some("com.example.state: Clear lists?"));
        assert!(
            asked.message().contains("It costs money"),
            "{}",
            asked.message()
        );
        rig.runtime
            .resolve_runtime_interaction(&rig.session, asked.id(), "cancel", None)
            .await
            .unwrap();
    });
    assert_eq!(outcome.unwrap_err().code, "DECLINED");
}

#[tokio::test]
async fn an_approved_action_goes_on_to_the_backend() {
    let mut rig = rig_with(false, false);
    let actions = declared();
    let generation = rig.install_signed_v2_actions("1.0.0", &actions, false);
    rig.grant().await;
    let context = rig.context_at(generation, actions);
    rig.runtime
        .ensure_context_current(&context)
        .await
        .expect("matching signed v2 release passes release verification");
    let invoke = rig
        .runtime
        .invoke_declared(rig.run.id(), &rig.agent, &context, "wipe", json!({}));
    let (outcome, ()) = tokio::join!(invoke, async {
        let asked = pending_card(&rig).await.expect("the user is asked");
        rig.runtime
            .resolve_runtime_interaction(&rig.session, asked.id(), "confirm", None)
            .await
            .unwrap();
    });
    assert_eq!(
        outcome.unwrap_err().code,
        "APP_UNAVAILABLE",
        "an approved action passes approval and ensure_context_current and reaches backend dispatch"
    );
}

#[tokio::test]
async fn a_revoked_grant_stops_the_call_before_the_backend() {
    let mut rig = rig();
    rig.grant().await;
    let context = rig.context(declared());
    rig.runtime
        .revoke_agent_extension(rig.agent.id(), ExtensionKind::App, APP, "alice")
        .await
        .unwrap();
    let refused = rig
        .runtime
        .invoke_declared(rig.run.id(), &rig.agent, &context, "add_todo", json!({}))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "AGENT_APP_NOT_GRANTED");
}

#[tokio::test]
async fn known_secret_values_never_reach_the_model_in_a_state_a_result_or_an_error() {
    let mut rig = rig();
    rig.grant().await;
    let context = rig.context(declared());
    rig.runtime
        .owned
        .room_secret_observations
        .register(&rig.session, "hunter2-vault-value")
        .unwrap();
    let state = rig
        .runtime
        .scrub_answer(
            &context,
            Ok(json!({"todos": ["pay with hunter2-vault-value"], "n": 1})),
        )
        .unwrap();
    assert!(
        !state.to_string().contains("hunter2-vault-value"),
        "{state}"
    );
    assert_eq!(state["n"], 1);
    let error = rig
        .runtime
        .scrub_answer(
            &context,
            Err(failure("APP_REFUSED", "card hunter2-vault-value declined")),
        )
        .unwrap_err();
    assert_eq!(error.code, "APP_REFUSED");
    assert!(
        !error.message.contains("hunter2-vault-value"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn remote_view_batches_keep_the_local_result_and_deadline_contract() {
    let mut rig = rig();
    rig.grant().await;
    let tool = KernelRuntimeState::remote_app_view_tools(&rig.agent, &[])
        .into_iter()
        .find(|tool| tool.tool_name == BATCH)
        .unwrap();
    assert!(
        tool.timeout_sec.is_none(),
        "each action owns its deadline; a batch has no extra proxy deadline"
    );
    let result = RuntimeToolResult {
        ok: true,
        payload: json!({"completed": (0..8).map(|_| json!({"action":"read", "value":"x".repeat(256 * 1024 - 100)})).collect::<Vec<_>>(), "stopped":null}),
    };
    let expected = result.payload.clone();
    let checked = super::super::super::home_extension_execution_policy::enforce_home_app_runtime_result_limit(&tool, result.clone()).unwrap();
    assert_eq!(checked.payload, expected);
    let mut backend = tool;
    backend.name = APP.into();
    backend.tool_name = "app_installed_read".into();
    assert!(super::super::super::home_extension_execution_policy::enforce_home_app_runtime_result_limit(&backend, result).is_err(), "backend App tools keep their existing result limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2528_assistant_user_app_view_discovers_method_schemas_and_keeps_lease() {
    use crate::local::{
        AppAgentRuleChange, InspectAppViewRequest, KernelConnectionClass, LocalDaemonRequest,
        LocalDaemonResponse, OnBehalfOf, OpenUserAppViewRequest, SetAppAgentRuleRequest,
    };
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    use crate::runtime::user_app_views::CLIENT_LEASE;

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let rig = rig_from(false, false, config);

    // Promote rig.session into an assistant Room.
    {
        let mut sessions = rig.runtime.owned.session_store.write();
        let mut room = sessions.get_session(&rig.session).unwrap();
        room.set_assistant(Some(crate::session::SessionAssistant::new(
            "Assistant".into(),
        )));
        sessions.restore_session(room);
    }
    let assistant_token = rig
        .run
        .runtime_mcp_auth_token()
        .expect("assistant run has runtime MCP token")
        .to_owned();

    // Install a signed v2 App with two groups: one allowed, one switched Off by the person.
    let actions = vec![
        UiActionDeclaration {
            name: "calendar_list".into(),
            description: "List calendar events".into(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "from": { "type": "string" } },
                "required": ["from"]
            }),
            output_schema: None,
            confirmation_view: None,
        },
        UiActionDeclaration {
            name: "calendar_wipe".into(),
            description: "Delete all calendar events".into(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "confirm": { "type": "boolean" } },
                "required": ["confirm"]
            }),
            output_schema: None,
            confirmation_view: None,
        },
    ];
    let agent_groups: Vec<AgentActionGroup> = vec![
        serde_json::from_value(json!({
            "id": "calendar",
            "name": "Calendar",
            "does": "read",
            "actions": ["calendar_list"]
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "id": "danger",
            "name": "Danger",
            "does": "change",
            "actions": ["calendar_wipe"]
        }))
        .unwrap(),
    ];
    rig.install_signed_v2_app_with_groups(
        "com.example.calendar",
        "1.0.0",
        &actions,
        agent_groups,
        json!({}),
        false,
    );
    rig.runtime
        .app_agent_rule_request(
            "alice".into(),
            APP.into(),
            RuleSetter::Person,
            LocalDaemonRequest::SetAppAgentRule(SetAppAgentRuleRequest {
                installation_id: APP.into(),
                change: AppAgentRuleChange::Switch {
                    group: "danger".into(),
                    value: AgentSwitch::Off,
                },
            }),
        )
        .await
        .unwrap();

    let asst_req = |request: Value| {
        let router = rig.router.clone();
        let token = assistant_token.clone();
        async move {
            let res = router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox_kernel_request",
                    json!({ "request": request }),
                )
                .await
                .unwrap();
            assert!(res.ok, "assistant request failed: {}", res.payload);
            res.payload
        }
    };

    // 1. Local assistant opens a UserAppView: lease must exceed CLIENT_LEASE (60 s).
    let opened = asst_req(json!({ "OpenUserAppView": { "installation_id": APP } })).await;
    let view_id = opened["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .expect("view_id")
        .to_owned();
    let lease_resp = asst_req(json!({
        "CallUserAppView": { "view_id": view_id, "method": "chariox.lease", "input": {} }
    }))
    .await;
    let lease_ms = lease_resp["UserAppViewCallResult"]["result"]["lease_ms"]
        .as_u64()
        .expect("assistant chariox.lease returns lease_ms");
    assert!(
        lease_ms > CLIENT_LEASE.as_millis() as u64,
        "assistant lease must exceed 60s client lease, got {lease_ms}ms"
    );

    // 2. CallUserAppView("chariox.methods") returns signed method schemas (respecting Off switches).
    let methods_resp = asst_req(json!({
        "CallUserAppView": { "view_id": view_id, "method": "chariox.methods", "input": {} }
    }))
    .await;
    let methods_result = &methods_resp["UserAppViewCallResult"]["result"];
    assert_eq!(methods_result["installation_id"], APP, "{methods_resp}");
    let methods = methods_result["methods"].as_array().expect("methods array");
    assert_eq!(methods.len(), 1, "Off group must be hidden: {methods_resp}");
    assert_eq!(methods[0]["name"], "calendar_list");
    assert_eq!(methods[0]["inputSchema"]["required"], json!(["from"]));
    let groups_val = methods_result["groups"].as_array().expect("groups array");
    assert_eq!(groups_val.len(), 2, "{methods_resp}");

    // 3. InspectAppView with empty session_id works for assistant too.
    let inspected = asst_req(json!({
        "InspectAppView": { "session_id": "", "target_id": view_id }
    }))
    .await;
    assert_eq!(
        inspected["AppViewInspected"]["installation_id"], APP,
        "{inspected}"
    );
    assert!(
        inspected["AppViewInspected"]["catalog_json"]
            .as_str()
            .is_some_and(|c| c.contains("calendar_list")),
        "{inspected}"
    );

    // 4. Unknown method points caller to chariox.methods; invalid input includes expected inputSchema.
    let unknown = asst_req(json!({
        "CallUserAppView": { "view_id": view_id, "method": "bogus", "input": {} }
    }))
    .await;
    assert_eq!(
        unknown["UserAppViewCallResult"]["error"]["code"],
        "unknown_action"
    );
    let unknown_msg = unknown["UserAppViewCallResult"]["error"]["message"]
        .as_str()
        .unwrap();
    assert!(
        unknown_msg.contains("calendar_list") && unknown_msg.contains("chariox.methods"),
        "{unknown_msg}"
    );

    let bad_input = asst_req(json!({
        "CallUserAppView": { "view_id": view_id, "method": "calendar_list", "input": {} }
    }))
    .await;
    assert_eq!(
        bad_input["UserAppViewCallResult"]["error"]["code"],
        "invalid_input"
    );
    let bad_msg = bad_input["UserAppViewCallResult"]["error"]["message"]
        .as_str()
        .unwrap();
    assert!(
        bad_msg.contains("expected inputSchema:") && bad_msg.contains("\"required\":[\"from\"]"),
        "{bad_msg}"
    );

    // 5. Remote assistant path gets assistant lease, chariox.methods, and InspectAppView.
    let on_behalf = OnBehalfOf {
        origin_kernel: "remote-k".into(),
        origin_name: Some("laptop".into()),
        grant_id: "reach:remote-run".into(),
        harness: "codex".into(),
        assistant: true,
        person_asked: false,
        owners_consent: Some(true),
        agent_id: None,
    };
    let remote_cmd = |req: &LocalDaemonRequest| {
        let caller = KernelCaller {
            user_id: Some("alice".into()),
            connection_class: Some(KernelConnectionClass::ExternalAgent),
            ..Default::default()
        };
        KernelCommand::from_local_request_with_caller(
            "remote-row2528",
            KernelCommandSource::RelayClient,
            caller,
            None,
            None,
            req,
        )
    };
    let open_req = LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
        installation_id: APP.into(),
        host: None,
    });
    let LocalDaemonResponse::UserAppViewOpened {
        view: remote_view, ..
    } = rig
        .runtime
        .remote_agent_app_view_request(&remote_cmd(&open_req), &open_req, &on_behalf)
        .await
        .unwrap()
    else {
        panic!("remote assistant opened view");
    };
    let remote_methods_req =
        LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
            view_id: remote_view.view_id.clone(),
            method: "chariox.methods".into(),
            input: json!({}),
            operation_id: None,
            scope_id: None,
            prepare_save: None,
            expected_state_revision: None,
            draft_ref: None,
        });
    let LocalDaemonResponse::UserAppViewCallResult {
        result: Some(remote_methods),
        error: None,
    } = rig
        .runtime
        .remote_agent_app_view_request(
            &remote_cmd(&remote_methods_req),
            &remote_methods_req,
            &on_behalf,
        )
        .await
        .unwrap()
    else {
        panic!("remote assistant chariox.methods failed");
    };
    assert_eq!(remote_methods["methods"].as_array().unwrap().len(), 1);
    assert_eq!(remote_methods["methods"][0]["name"], "calendar_list");

    let remote_inspect_req = LocalDaemonRequest::InspectAppView(InspectAppViewRequest {
        session_id: String::new(),
        target_id: Some(remote_view.view_id.clone()),
    });
    let LocalDaemonResponse::AppViewInspected {
        installation_id,
        catalog_json,
        ..
    } = rig
        .runtime
        .remote_agent_app_view_request(
            &remote_cmd(&remote_inspect_req),
            &remote_inspect_req,
            &on_behalf,
        )
        .await
        .unwrap()
    else {
        panic!("remote assistant InspectAppView failed");
    };
    assert_eq!(installation_id, APP);
    assert!(catalog_json.contains("calendar_list"), "{catalog_json}");
    let remote_lease_req =
        LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
            view_id: remote_view.view_id.clone(),
            method: "chariox.lease".into(),
            input: json!({}),
            operation_id: None,
            scope_id: None,
            prepare_save: None,
            expected_state_revision: None,
            draft_ref: None,
        });
    let LocalDaemonResponse::UserAppViewCallResult {
        result: Some(remote_lease),
        error: None,
    } = rig
        .runtime
        .remote_agent_app_view_request(
            &remote_cmd(&remote_lease_req),
            &remote_lease_req,
            &on_behalf,
        )
        .await
        .unwrap()
    else {
        panic!("remote assistant chariox.lease failed");
    };
    assert!(
        remote_lease["lease_ms"].as_u64().unwrap() > CLIENT_LEASE.as_millis() as u64,
        "{remote_lease}"
    );

    // Non-assistant non-terminal caller is still refused empty-session InspectAppView.
    let non_assistant_caller = KernelCaller {
        user_id: Some("alice".into()),
        metaagent_id: Some("ordinary-agent".into()),
        ..Default::default()
    };
    let non_assistant_cmd = KernelCommand::from_local_request_with_caller(
        "ordinary-inspect",
        KernelCommandSource::LocalIpc,
        non_assistant_caller,
        None,
        None,
        &remote_inspect_req,
    );
    let refused = rig
        .runtime
        .execute_app_view_request(&non_assistant_cmd, &remote_inspect_req)
        .await
        .expect("InspectAppView handled");
    assert!(
        matches!(
            refused,
            Err(crate::error::DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted
            })
        ),
        "ordinary agent must still be refused empty-session InspectAppView: {refused:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn row_2528_assistant_opened_user_app_view_survives_between_turns_and_renews_on_call() {
    use crate::local::{LocalDaemonRequest, LocalDaemonResponse, OpenUserAppViewRequest};
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    use crate::runtime::user_app_views::CLIENT_LEASE;

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let rig = rig_from(false, false, config);
    {
        let mut sessions = rig.runtime.owned.session_store.write();
        let mut room = sessions.get_session(&rig.session).unwrap();
        room.set_assistant(Some(crate::session::SessionAssistant::new(
            "Assistant".into(),
        )));
        sessions.restore_session(room);
    }
    let actions = vec![UiActionDeclaration {
        name: "calendar_list".into(),
        description: "List calendar events".into(),
        input_schema: json!({"type": "object", "additionalProperties": false}),
        output_schema: None,
        confirmation_view: None,
    }];
    rig.install_signed_v2_actions("1.0.0", &actions, false);

    // Open one view as a terminal client (60 s lease) and one as the assistant (long lease).
    let open_req = LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
        installation_id: APP.into(),
        host: None,
    });
    let term_caller = KernelCaller {
        user_id: Some("alice".into()),
        connection_class: Some(crate::local::KernelConnectionClass::Terminal),
        ..Default::default()
    };
    let term_cmd = KernelCommand::from_local_request_with_caller(
        "term-open",
        KernelCommandSource::LocalIpc,
        term_caller,
        None,
        None,
        &open_req,
    );
    let LocalDaemonResponse::UserAppViewOpened {
        view: client_view, ..
    } = rig
        .runtime
        .execute_user_app_view_request(&term_cmd, &open_req)
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("terminal open");
    };

    let assistant_token = rig.run.runtime_mcp_auth_token().unwrap().to_owned();
    let opened = rig
        .router
        .dispatch_authenticated_runtime_tool_call(
            &assistant_token,
            "chariox_kernel_request",
            json!({ "request": { "OpenUserAppView": { "installation_id": APP } } }),
        )
        .await
        .unwrap();
    assert!(opened.ok, "{}", opened.payload);
    let assistant_view_id = opened.payload["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Advance virtual time well past CLIENT_LEASE (simulating idle gap between turns).
    tokio::time::advance(CLIENT_LEASE * 2).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }

    let views = rig.runtime.app_control().user_views();
    assert!(
        views.get("alice", &client_view.view_id).is_none(),
        "client-opened view must still expire after CLIENT_LEASE without renewal"
    );
    assert!(
        views.get("alice", &assistant_view_id).is_some(),
        "assistant-opened view must remain alive across turns past CLIENT_LEASE"
    );

    // Calling CallUserAppView renews the assistant view's lease deadline.
    let before = views.lease_deadline(&assistant_view_id).unwrap();
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    let call_res = rig
        .router
        .dispatch_authenticated_runtime_tool_call(
            &assistant_token,
            "chariox_kernel_request",
            json!({
                "request": {
                    "CallUserAppView": {
                        "view_id": assistant_view_id,
                        "method": "chariox.methods",
                        "input": {}
                    }
                }
            }),
        )
        .await
        .unwrap();
    assert!(call_res.ok, "{}", call_res.payload);
    assert!(
        call_res.payload["UserAppViewCallResult"]["error"].is_null(),
        "{}",
        call_res.payload
    );
    let after = views.lease_deadline(&assistant_view_id).unwrap();
    assert!(
        after > before,
        "assistant CallUserAppView must renew the view lease"
    );

    // Owner terminal CallUserAppView("chariox.methods") returns full declared methods too.
    let owner_methods_req =
        LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
            view_id: assistant_view_id.clone(),
            method: "chariox.methods".into(),
            input: json!({}),
            operation_id: None,
            scope_id: None,
            prepare_save: None,
            expected_state_revision: None,
            draft_ref: None,
        });
    let owner_caller = KernelCaller {
        user_id: Some("alice".into()),
        connection_class: Some(crate::local::KernelConnectionClass::Terminal),
        ..Default::default()
    };
    let owner_cmd = KernelCommand::from_local_request_with_caller(
        "owner-methods",
        KernelCommandSource::LocalIpc,
        owner_caller,
        None,
        None,
        &owner_methods_req,
    );
    let LocalDaemonResponse::UserAppViewCallResult {
        result: Some(owner_methods),
        error: None,
    } = rig
        .runtime
        .execute_user_app_view_request(&owner_cmd, &owner_methods_req)
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("owner terminal chariox.methods failed");
    };
    assert_eq!(owner_methods["methods"].as_array().unwrap().len(), 1);
    assert_eq!(owner_methods["methods"][0]["name"], "calendar_list");

    // Once an assistant stops using a view for the full ASSISTANT_LEASE, it is still reaped cleanly.
    tokio::time::advance(
        crate::runtime::user_app_views::ASSISTANT_LEASE + std::time::Duration::from_secs(1),
    )
    .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        views.get("alice", &assistant_view_id).is_none(),
        "abandoned assistant view must still expire after ASSISTANT_LEASE"
    );
}
