//! The agent's side of a backend-served App view: every gate that comes before
//! the backend, through the real kernel state, grants, standing permissions,
//! confirmation cards, and secret scrubbing.
use super::*;
use crate::{
    agent::CreateAgentRequest, extension::ExtensionGrant, provider::LaunchProviderRequest,
    runtime::router::CommandRouter, session::CreateSessionRequest, DaemonApp, DaemonConfig,
};
use std::sync::Arc;
use tokio::sync::Mutex;

mod confirmation;
mod remote_assistant;
mod standing;

const APP: &str = "installed";
const GENERATION: u64 = 3;

struct Rig {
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
    let runtime =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4).runtime_state();
    Rig {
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

    fn stage_signed_v2_fixture(&self) {
        use chariox_app_package::{verify, VerificationPolicy};
        use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};

        let store = &self.runtime.owned.durable_state_store;
        let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
        let package = verify(
            &bytes,
            &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
        )
        .unwrap();
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &package,
                &bytes,
                StageBudget {
                    max_stage_bytes: 1024 * 1024,
                    reserved_bytes: 1024 * 1024,
                    host_reserve_bytes: 1024 * 1024,
                },
            )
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
            declared,
            approved: false,
        }
    }

    fn install_signed_v2_actions(
        &self,
        version: &str,
        actions: &[UiActionDeclaration],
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
        let publisher = TrustedPublisher {
            publisher_id: "com.example".into(),
            key_id: "state-key".into(),
            public_key: key.verifying_key(),
        };
        let manifest = serde_json::from_value(json!({
            "schema": "chariox.app.v2",
            "appId": "com.example.state",
            "version": version,
            "publisher": {"id": "com.example", "keyId": "state-key", "name": "Developer"},
            "appContractVersion": 2,
            "resourcePolicy": "chariox.app.resources.v1",
            "world": chariox_app_package::v2::APP_WORLD,
            "requiredFeatures": ["wasm-component", "ui-actions"],
            "runtime": {"engine": "wasm", "component": "runtime/app.wasm"},
            "build": {"language": "fixture", "toolchain": "wit-component 0.262.0", "sdkVersion": "1.0.0"},
            "ui": {"entry": "ui/index.html"},
            "uiActions": "schemas/ui-actions.json",
            "capabilities": {}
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
            .trusted_app_publisher("alice", "com.example", "state-key")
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

fn action(name: &str, effect: UiActionEffect) -> UiActionDeclaration {
    UiActionDeclaration {
        name: name.into(),
        description: format!("{name} the list"),
        input_schema: json!({"type": "object", "additionalProperties": false, "properties": {"text": {"type": "string"}}}),
        output_schema: None,
        effect,
        approval_reason: (effect == UiActionEffect::Approval).then(|| "Deletes the list".into()),
        confirmation_view: (effect == UiActionEffect::PersonConfirmed)
            .then(|| "review_payment".into()),
        standing: None,
    }
}

fn declared() -> Vec<UiActionDeclaration> {
    vec![
        action("add_todo", UiActionEffect::Write),
        action("wipe", UiActionEffect::Approval),
    ]
}

async fn pending_approval(rig: &Rig) -> Option<crate::session::RuntimeInteraction> {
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
            .find(|i| i.id().starts_with("app-view-action-"))
        {
            return Some(found.clone());
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    None
}

async fn pending_approval_none(rig: &Rig) -> bool {
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap();
    !session
        .active_interactions()
        .iter()
        .any(|i| i.id().starts_with("app-view-action-"))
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
    let gen2 =
        rig.install_signed_v2_actions("2.0.0", &[action("add_todo", UiActionEffect::Write)], true);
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
        pending_approval_none(&rig).await,
        "read and write actions never prompt"
    );
}

#[tokio::test]
async fn an_approval_action_asks_the_user_and_a_denial_never_reaches_the_backend() {
    let mut rig = rig();
    rig.grant().await;
    let context = rig.context(declared());
    let invoke = rig
        .runtime
        .invoke_declared(rig.run.id(), &rig.agent, &context, "wipe", json!({}));
    let (outcome, ()) = tokio::join!(invoke, async {
        let asked = pending_approval(&rig).await.expect("the user is asked");
        assert!(
            asked.message().contains("Deletes the list") && asked.message().contains("wipe"),
            "{}",
            asked.message()
        );
        rig.runtime
            .resolve_runtime_interaction(&rig.session, asked.id(), "deny", None)
            .await
            .unwrap();
    });
    assert_eq!(outcome.unwrap_err().code, "approval_denied");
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
        let asked = pending_approval(&rig).await.expect("the user is asked");
        rig.runtime
            .resolve_runtime_interaction(&rig.session, asked.id(), "allow_once", None)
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

// MP-08/MP-10/MP-11: reuse the existing kernel interaction's lasting choice.
#[tokio::test]
async fn an_existing_session_action_approval_skips_the_next_prompt_and_revocation_fences_it() {
    let mut rig = rig();
    rig.grant().await;
    let context = rig.context(declared());
    let action = action("wipe", UiActionEffect::Approval);
    let input = json!({});
    let approve =
        rig.runtime
            .approve_view_action(rig.run.id(), &rig.agent, &context, &action, &input);
    let (outcome, lasting) = tokio::join!(approve, async {
        let asked = pending_approval(&rig)
            .await
            .expect("the user is asked once");
        let lasting = asked.choices().iter().any(|c| c.id() == "allow_session");
        rig.runtime
            .resolve_runtime_interaction(
                &rig.session,
                asked.id(),
                if lasting { "allow_session" } else { "deny" },
                None,
            )
            .await
            .unwrap();
        lasting
    });
    assert!(
        lasting,
        "offer the existing Allow for session permission choice"
    );
    outcome.unwrap();
    let repeated = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        rig.runtime
            .approve_view_action(rig.run.id(), &rig.agent, &context, &action, &input),
    )
    .await;
    assert!(
        matches!(repeated, Ok(Ok(()))),
        "an existing approval adds no prompt: {repeated:?}"
    );
    assert!(pending_approval_none(&rig).await);
    // A lasting answer belongs to the Room, not to an open page or its pump.
    rig.runtime
        .app_control()
        .views()
        .forget_session(&rig.session);
    assert!(!rig.runtime.app_control().views().keep_pumping(&rig.session));
    let context = rig.context(declared());
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(200),
        rig.runtime
            .approve_view_action(rig.run.id(), &rig.agent, &context, &action, &input)
    )
    .await
    .unwrap()
    .is_ok());

    rig.runtime
        .revoke_agent_extension(rig.agent.id(), ExtensionKind::App, APP, "alice")
        .await
        .unwrap();
    rig.grant().await;
    assert_eq!(
        rig.runtime
            .approve_view_action(rig.run.id(), &rig.agent, &context, &action, &input)
            .await
            .unwrap_err()
            .code,
        "AGENT_APP_NOT_GRANTED"
    );
    let context = rig.context(declared());
    let approve =
        rig.runtime
            .approve_view_action(rig.run.id(), &rig.agent, &context, &action, &input);
    let (outcome, ()) = tokio::join!(approve, async {
        let asked = pending_approval(&rig)
            .await
            .expect("regrant must ask again");
        rig.runtime
            .resolve_runtime_interaction(&rig.session, asked.id(), "deny", None)
            .await
            .unwrap();
    });
    assert_eq!(outcome.unwrap_err().code, "approval_denied");
}

async fn decide_action_approval(
    rig: &Rig,
    context: &ViewContext,
    action: &UiActionDeclaration,
    choice: &str,
) -> Result<(), ViewError> {
    let input = json!({});
    let approve =
        rig.runtime
            .approve_view_action(rig.run.id(), &rig.agent, context, action, &input);
    let (outcome, ()) = tokio::join!(approve, async {
        let asked = pending_approval(rig)
            .await
            .expect("this action needs its own approval");
        rig.runtime
            .resolve_runtime_interaction(&rig.session, asked.id(), choice, None)
            .await
            .unwrap();
    });
    outcome
}

// MP-08/MP-10/MP-11: allow once never becomes lasting authority, and an answer
// for one signed action/generation cannot approve another.
#[tokio::test]
async fn action_approvals_keep_their_choice_action_and_generation_scope() {
    let mut rig = rig();
    rig.grant().await;
    let mut context = rig.context(declared());
    let wipe = action("wipe", UiActionEffect::Approval);
    decide_action_approval(&rig, &context, &wipe, "allow_once")
        .await
        .unwrap();
    assert_eq!(
        decide_action_approval(&rig, &context, &wipe, "deny")
            .await
            .unwrap_err()
            .code,
        "approval_denied"
    );
    decide_action_approval(&rig, &context, &wipe, "allow_session")
        .await
        .unwrap();
    assert_eq!(
        decide_action_approval(
            &rig,
            &context,
            &action("another_wipe", UiActionEffect::Approval),
            "deny"
        )
        .await
        .unwrap_err()
        .code,
        "approval_denied"
    );
    context.binding.generation += 1;
    assert_eq!(
        decide_action_approval(&rig, &context, &wipe, "deny")
            .await
            .unwrap_err()
            .code,
        "approval_denied"
    );
}

#[tokio::test]
async fn remote_view_batches_keep_the_local_result_and_deadline_contract() {
    let mut rig = rig();
    rig.grant().await;
    let tool = KernelRuntimeState::remote_app_view_tools(&rig.agent)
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
