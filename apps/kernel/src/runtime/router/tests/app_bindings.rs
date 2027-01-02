// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::extension::{ExtensionGrant, ExtensionKind};

struct Fixture(std::path::PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "chariox-app-binding-router-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn router(
        &self,
        permission: crate::provider::AgentPermissionLevel,
    ) -> (Arc<Mutex<DaemonApp>>, CommandRouter, String, String, String) {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        crate::durable_state::app_state::fixture_catalog(&app.durable_state_store());
        let session = app
            .sessions_mut()
            .create_session(
                CreateSessionRequest::new(self.0.to_string_lossy(), self.0.to_string_lossy())
                    .with_owner_user_id("alice"),
            )
            .unwrap();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_owner_user_id("alice")
                    .with_permission_level_override(permission),
            )
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            session.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "binding-model",
        );
        let auth = run.runtime_mcp_auth_token().unwrap().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
        (app, router, session.id().into(), agent.id().into(), auth)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn app_discovery_consumes_its_cursor_without_exposing_another_owners_installations() {
    let fixture = Fixture::new();
    let (app, router, _session, _agent, auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let store = app.lock().await.durable_state_store();
    let release = store
        .get_app_installation("alice", "installed")
        .unwrap()
        .active
        .unwrap()
        .release;
    for (owner, id) in (0..101)
        .map(|index| ("alice", format!("app-{index:03}")))
        .chain(std::iter::once(("bob", "app-099-private".into())))
    {
        store
            .mutate_app_installation(
                owner,
                crate::durable_state::apps::AppRegistryMutation::CreateAndStage {
                    installation_id: id,
                    release: release.clone(),
                    now_ms: 1,
                },
            )
            .unwrap();
    }
    let call = |arguments| {
        router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &auth,
                crate::transport::runtime_tools::LIST_EXTENSIONS_TOOL,
                arguments,
            )
    };
    let first = call(serde_json::json!({"kind":"app"})).await.unwrap();
    assert!(first.ok);
    let first_page = first.payload["extensions"]["apps"].as_array().unwrap();
    assert_eq!(first_page.len(), 100);
    assert_eq!(first_page[0]["name"], "app-000");
    let cursor = first.payload["extensions"]["apps_next_cursor"]
        .as_str()
        .unwrap();
    assert_eq!(cursor, "app-099");
    let second = call(serde_json::json!({"kind":"app","apps_cursor":cursor}))
        .await
        .unwrap();
    assert!(second.ok);
    let second_page = second.payload["extensions"]["apps"].as_array().unwrap();
    assert_eq!(
        second_page
            .iter()
            .map(|app| app["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["app-100", "installed"]
    );
    assert!(second.payload["extensions"]["apps_next_cursor"].is_null());
    for arguments in [
        serde_json::json!({"kind":"mcp","apps_cursor":cursor}),
        serde_json::json!({"kind":"app","apps_cursor":"x".repeat(129)}),
        serde_json::json!({"kind":"app","apps_cursor":""}),
        serde_json::json!({"kind":"app","apps_cursor":"bad\nvalue"}),
        serde_json::json!({"kind":"app","apps_cursor":cursor,"owner":"bob"}),
    ] {
        if let Ok(result) = call(arguments).await {
            assert!(!result.ok)
        }
    }
}

#[tokio::test]
async fn explicit_app_grant_checks_owner_and_saves_an_offline_binding() {
    let fixture = Fixture::new();
    let (_app, router, _session, agent, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Required);
    assert!(router
        .runtime_state
        .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "bob")
        .await
        .is_err());
    assert!(router
        .runtime_state
        .grant_agent_extension(&agent, ExtensionGrant::app("missing"), "alice")
        .await
        .is_err());
    let updated = router
        .runtime_state
        .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "alice")
        .await
        .unwrap();
    assert!(updated.has_extension_grant(ExtensionKind::App, "installed"));
    assert!(!updated.has_extension_grant(ExtensionKind::Mcp, "installed"));
    let updated = router
        .runtime_state
        .revoke_agent_extension(&agent, ExtensionKind::App, "installed", "alice")
        .await
        .unwrap();
    assert!(!updated.has_extension_grant(ExtensionKind::App, "installed"));
}

#[tokio::test]
async fn cancelled_grant_retains_shared_admission_until_the_writer_finishes() {
    let fixture = Fixture::new();
    let (app, router, _session, agent, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let control = router.runtime_state.app_control().clone();
    let permits = (0..8)
        .map(|_| control.try_admit().unwrap())
        .collect::<Vec<_>>();
    assert!(router
        .runtime_state
        .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "alice")
        .await
        .is_err());
    drop(permits);
    let path = app.lock().await.durable_state_store().path().to_path_buf();
    let lock = rusqlite::Connection::open(path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let state = router.runtime_state.clone();
    let target = agent.clone();
    let pending = tokio::spawn(async move {
        state
            .grant_agent_extension(&target, ExtensionGrant::app("installed"), "alice")
            .await
    });
    let admitted = timeout(Duration::from_secs(2), async {
        loop {
            let held = (0..8)
                .filter_map(|_| control.try_admit().ok())
                .collect::<Vec<_>>();
            if held.len() == 7 {
                break;
            }
            drop(held);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    pending.abort();
    let _ = pending.await;
    let retained = (0..8)
        .filter_map(|_| control.try_admit().ok())
        .collect::<Vec<_>>();
    let retained_count = retained.len();
    drop(retained);
    // Always unlock before any assertion so a failed fixture cannot strand the writer.
    lock.execute_batch("ROLLBACK").unwrap();
    let drained = timeout(Duration::from_secs(2), async {
        loop {
            let held = (0..8)
                .filter_map(|_| control.try_admit().ok())
                .collect::<Vec<_>>();
            if held.len() == 8 {
                break;
            }
            drop(held);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(admitted.is_ok());
    assert_eq!(retained_count, 7);
    assert!(drained.is_ok());
    assert!(!app
        .lock()
        .await
        .agents()
        .get_agent(&agent)
        .unwrap()
        .has_extension_grant(ExtensionKind::App, "installed"));
}

#[tokio::test]
async fn yolo_app_self_grant_saves_binding_without_claiming_ready_tools() {
    let fixture = Fixture::new();
    let (app, router, session, agent, auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({"kind":"app","name":"installed"}),
        )
        .await
        .unwrap();
    assert!(result.ok);
    assert_eq!(result.payload["effective"], "binding_saved");
    assert_eq!(result.payload["tools_available"], false);
    assert!(app
        .lock()
        .await
        .sessions()
        .get_session(&session)
        .unwrap()
        .active_interaction_for_agent(&agent)
        .is_none());
}

#[tokio::test]
async fn self_grant_of_an_already_bound_app_changes_nothing_and_asks_nothing() {
    for level in [
        crate::provider::AgentPermissionLevel::Yolo,
        crate::provider::AgentPermissionLevel::Required,
    ] {
        let fixture = Fixture::new();
        let (app, router, session, agent, auth) = fixture.router(level);
        router
            .runtime_state
            .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "alice")
            .await
            .unwrap();
        // Under Ask, a new binding would wait for a decision; an existing one
        // answers at once.
        let result = timeout(
            Duration::from_secs(2),
            router
                .runtime_state
                .dispatch_authenticated_runtime_tool_call(
                    &auth,
                    crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
                    serde_json::json!({"kind":"app","name":"installed"}),
                ),
        )
        .await
        .expect("an already-bound App must not wait for an approval")
        .unwrap();
        assert!(result.ok);
        assert_eq!(result.payload["effective"], "already_bound");
        assert_eq!(result.payload["requires_provider_restart"], false);
        assert!(app
            .lock()
            .await
            .sessions()
            .get_session(&session)
            .unwrap()
            .active_interaction_for_agent(&agent)
            .is_none());
        assert!(granted(&app, &agent).await);
    }
}

#[tokio::test]
async fn ask_app_self_grant_waits_for_the_existing_permission_interaction() {
    let fixture = Fixture::new();
    let (app, router, session, agent, auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Required);
    for choice in ["deny", "allow"] {
        let state = router.runtime_state.clone();
        let token = auth.clone();
        let pending = tokio::spawn(async move {
            state
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
                    serde_json::json!({"kind":"app","name":"installed"}),
                )
                .await
        });
        let interaction_id = timeout(Duration::from_secs(2), async {
            loop {
                if let Some(id) = app
                    .lock()
                    .await
                    .sessions()
                    .get_session(&session)
                    .unwrap()
                    .active_interaction_for_agent(&agent)
                    .map(|i| i.id().to_string())
                {
                    break id;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            !pending.is_finished(),
            "Ask must not grant before the user decides"
        );
        let request =
            LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
                session_id: session.clone(),
                interaction_id,
                choice_id: choice.into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            });
        let mut command = KernelCommand::from_local_request(
            format!("app-binding-{choice}"),
            None,
            None,
            &request,
        );
        command.caller.user_id = Some("alice".into());
        router.dispatch(command, request).await.unwrap();
        let result = timeout(Duration::from_secs(2), pending)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(result.ok, choice == "allow");
        let current = app.lock().await.agents().get_agent(&agent).unwrap();
        assert_eq!(
            current.has_extension_grant(ExtensionKind::App, "installed"),
            choice == "allow"
        );
    }
}

async fn granted(app: &Arc<Mutex<DaemonApp>>, agent: &str) -> bool {
    granted_app(app, agent, "installed").await
}

async fn granted_app(app: &Arc<Mutex<DaemonApp>>, agent: &str, installation: &str) -> bool {
    app.lock()
        .await
        .agents()
        .get_agent(agent)
        .unwrap()
        .has_extension_grant(ExtensionKind::App, installation)
}

async fn spawn_alice_agent(app: &Arc<Mutex<DaemonApp>>, session: &str) -> String {
    let mut app = app.lock().await;
    crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session, "dev-stub").with_owner_user_id("alice"))
        .unwrap()
        .id()
        .to_owned()
}

/// The session's Room, ready for its browser controller's Tabs.
async fn start_room(app: &Arc<Mutex<DaemonApp>>, session: &str) {
    let store = app.lock().await.session_state_store();
    let viewport = crate::session::CanonicalViewport::new(1280, 800, 1, 1280, 800).unwrap();
    store
        .create_room_environment(session, "room", viewport.clone())
        .unwrap();
    store.start_room_environment(session, viewport).unwrap();
    store
        .transition_room_environment(session, crate::session::EnvironmentLifecycle::Ready)
        .unwrap();
}

/// The Room's Tabs as its browser controller reports them: these controller
/// targets are open and `focused` is in front.
fn show_tabs(router: &CommandRouter, session: &str, targets: &[&str], focused: &str) {
    let tabs = targets
        .iter()
        .map(|target| crate::session::EnvironmentTabObservation {
            runtime_target_id: (*target).into(),
            document_id: format!("document-{target}"),
            url: format!("https://{target}.test/"),
            title: (*target).into(),
        })
        .collect();
    router
        .runtime_state
        .reconcile_room_environment_controller_tabs(session, tabs, Some(focused))
        .unwrap();
}

/// An open view of `owner`'s App installation on a controller target.
fn open_view(router: &CommandRouter, session: &str, target: &str, owner: &str, app: &str) {
    router.runtime_state.app_control().views().register(
        session,
        target,
        crate::runtime::app_views::AppViewBinding {
            logical_tab: None,
            owner: owner.into(),
            installation: app.into(),
            generation: 1,
            panel: Default::default(),
        },
    );
}

/// Only these App view Tabs are still open.
fn close_views_except(router: &CommandRouter, session: &str, open: &[&str]) {
    let open = open
        .iter()
        .map(|target| (*target).to_owned())
        .collect::<Vec<_>>();
    router
        .runtime_state
        .app_control()
        .views()
        .retain_open(session, &open, u64::MAX);
}

#[tokio::test]
async fn a_foreground_app_binds_the_focus_agent_follows_focus_and_explicit_revocation_unbinds() {
    let fixture = Fixture::new();
    // Ask mode: a person foregrounding an App is an explicit selection.
    let (app, router, session, first, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Required);
    let second = spawn_alice_agent(&app, &session).await;
    let state = &router.runtime_state;
    start_room(&app, &session).await;
    state.focus_agent(&session, &first, "alice").await.unwrap();
    // Only the App's owner foregrounds it for their agents.
    open_view(&router, &session, "bob-view", "bob", "installed");
    show_tabs(&router, &session, &["bob-view"], "bob-view");
    assert_eq!(state.foreground_app(&session, "bob-view").await, None);
    assert!(!granted(&app, &first).await);
    open_view(&router, &session, "todo", "alice", "installed");
    show_tabs(&router, &session, &["bob-view", "todo"], "todo");
    assert_eq!(
        state.foreground_app(&session, "todo").await,
        Some(first.clone())
    );
    assert!(granted(&app, &first).await && !granted(&app, &second).await);
    // The next focus agent gets the App of the focused Tab too.
    state.focus_agent(&session, &second, "alice").await.unwrap();
    assert!(granted(&app, &second).await);
    for agent in [&first, &second] {
        state
            .revoke_agent_extension(agent, ExtensionKind::App, "installed", "alice")
            .await
            .unwrap();
    }
    assert!(!granted(&app, &first).await && !granted(&app, &second).await);
    state
        .app_control()
        .views()
        .forget_installation("alice", "installed");
    // Its Tab stays on screen, unbound: it is no foreground App.
    let third = spawn_alice_agent(&app, &session).await;
    state.focus_agent(&session, &third, "alice").await.unwrap();
    assert!(!granted(&app, &third).await);
}

#[tokio::test]
async fn the_foreground_app_is_the_app_of_the_rooms_focused_tab() {
    let fixture = Fixture::new();
    let (app, router, session, first, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Required);
    crate::durable_state::app_state::fixture_installation(
        &app.lock().await.durable_state_store(),
        "alice",
        "docs",
    );
    let second = spawn_alice_agent(&app, &session).await;
    let third = spawn_alice_agent(&app, &session).await;
    let state = &router.runtime_state;
    start_room(&app, &session).await;
    // Todo open and focused: the focus agent gets Todo.
    open_view(&router, &session, "todo", "alice", "installed");
    show_tabs(&router, &session, &["page", "todo"], "todo");
    state.focus_agent(&session, &first, "alice").await.unwrap();
    assert!(granted(&app, &first).await);
    // Two Apps open: opening Documents binds it; its Tab is in front.
    open_view(&router, &session, "docs", "alice", "docs");
    show_tabs(&router, &session, &["page", "todo", "docs"], "docs");
    assert_eq!(
        state.foreground_app(&session, "docs").await,
        Some(first.clone())
    );
    state.focus_agent(&session, &second, "alice").await.unwrap();
    assert!(granted_app(&app, &second, "docs").await && !granted(&app, &second).await);
    // Switching Tabs: the next focus agent gets the App now in front.
    show_tabs(&router, &session, &["page", "todo", "docs"], "todo");
    state.focus_agent(&session, &third, "alice").await.unwrap();
    assert!(granted(&app, &third).await && !granted_app(&app, &third, "docs").await);
    // Documents, the App opened last, closes and the Room shows Todo again:
    // a focus change binds Todo, never Documents.
    close_views_except(&router, &session, &["todo"]);
    show_tabs(&router, &session, &["page", "todo"], "todo");
    let fourth = spawn_alice_agent(&app, &session).await;
    state.focus_agent(&session, &fourth, "alice").await.unwrap();
    assert!(granted(&app, &fourth).await && !granted_app(&app, &fourth, "docs").await);
    // A plain page in front: no foreground App.
    show_tabs(&router, &session, &["page", "todo"], "page");
    let fifth = spawn_alice_agent(&app, &session).await;
    state.focus_agent(&session, &fifth, "alice").await.unwrap();
    assert!(!granted(&app, &fifth).await);
    // The Room still shows an App Tab whose view is gone: nothing is bound.
    close_views_except(&router, &session, &[]);
    show_tabs(&router, &session, &["page", "todo"], "todo");
    let sixth = spawn_alice_agent(&app, &session).await;
    state.focus_agent(&session, &sixth, "alice").await.unwrap();
    assert!(!granted(&app, &sixth).await);
}

#[tokio::test]
async fn a_revoked_foreground_binding_returns_only_when_the_app_is_opened_again() {
    let fixture = Fixture::new();
    let (app, router, session, first, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Required);
    let second = spawn_alice_agent(&app, &session).await;
    let state = &router.runtime_state;
    start_room(&app, &session).await;
    open_view(&router, &session, "todo", "alice", "installed");
    show_tabs(&router, &session, &["todo"], "todo");
    state.focus_agent(&session, &first, "alice").await.unwrap();
    assert_eq!(
        state.foreground_app(&session, "todo").await,
        Some(first.clone())
    );
    // Cycling the focus binds the next focus agent too.
    let cycled = state.cycle_agent_focus(&session, "alice").await.unwrap();
    assert_eq!(
        cycled.map(|agent| agent.id().to_owned()),
        Some(second.clone())
    );
    assert!(granted(&app, &second).await);
    // A focus change does not bind a revoked pair again.
    state
        .revoke_agent_extension(&second, ExtensionKind::App, "installed", "alice")
        .await
        .unwrap();
    state.focus_agent(&session, &first, "alice").await.unwrap();
    state.focus_agent(&session, &second, "alice").await.unwrap();
    assert!(!granted(&app, &second).await);
    // Nor after the session's last App view closed and the App was opened
    // again for another agent.
    close_views_except(&router, &session, &[]);
    assert!(!state.app_control().views().keep_pumping(&session));
    state.focus_agent(&session, &first, "alice").await.unwrap();
    open_view(&router, &session, "todo-again", "alice", "installed");
    show_tabs(&router, &session, &["todo-again"], "todo-again");
    assert_eq!(
        state.foreground_app(&session, "todo-again").await,
        Some(first.clone())
    );
    state.focus_agent(&session, &second, "alice").await.unwrap();
    assert!(!granted(&app, &second).await);
    // Opening the App with that agent in focus binds it again.
    assert_eq!(
        state.foreground_app(&session, "todo-again").await,
        Some(second.clone())
    );
    assert!(granted(&app, &second).await);
}

#[tokio::test]
async fn a_persons_spawn_gets_the_foreground_app_and_a_meta_agents_spawn_does_not() {
    let fixture = Fixture::new();
    let (app, router, session, first, auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let state = &router.runtime_state;
    start_room(&app, &session).await;
    open_view(&router, &session, "todo", "alice", "installed");
    show_tabs(&router, &session, &["todo"], "todo");
    state.focus_agent(&session, &first, "alice").await.unwrap();
    assert_eq!(
        state.foreground_app(&session, "todo").await,
        Some(first.clone())
    );
    let request = LocalDaemonRequest::SpawnAgent(crate::local::SpawnAgentRequest {
        instructions: None,
        initial_task: None,
        peer_spawn: None,
        max_context_tokens: None,
        no_subscribe: false,
        account_profile: None,
        session_id: session.clone(),
        alias: Some("person-worker".into()),
        provider: Some("dev-stub".into()),
        model: None,
        effort: None,
        service_tier: None,
        execution_mode: None,
        permission_level: None,
        worktree_id: None,
        kernel_ref: None,
        slice_ref: None,
        worktree_placement: None,
        metaagent: false,
    });
    let mut command = KernelCommand::from_local_request("person-spawn", None, None, &request);
    command.caller.user_id = Some("alice".into());
    let LocalDaemonResponse::AgentSpawned { agent: spawned, .. } =
        router.dispatch(command, request).await.unwrap()
    else {
        panic!("unexpected spawn response");
    };
    assert!(granted(&app, spawned.id()).await);
    // A Meta agent's new agent keeps the person's focus and does not bind
    // the foreground App.
    app.lock()
        .await
        .agents_mut()
        .activate_agent_meta_mode(&first, None)
        .unwrap();
    let result = router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            crate::transport::runtime_tools::META_RUN_COMMAND_TOOL,
            serde_json::json!({ "command": "agent spawn meta-worker" }),
        )
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    assert_eq!(
        state.focused_agent_id(&session).await.unwrap().as_deref(),
        Some(spawned.id())
    );
    let worker = app
        .lock()
        .await
        .agents()
        .get_session_agents(&session)
        .into_iter()
        .find(|agent| agent.alias() == Some("meta-worker"))
        .expect("the meta agent's worker should exist")
        .id()
        .to_string();
    assert_ne!(worker, spawned.id());
    assert_ne!(worker, first);
    assert!(!granted(&app, &worker).await);
}

#[tokio::test]
async fn a_saturated_listing_omits_a_cold_app_and_refreshes_once_a_slot_frees() {
    let fixture = Fixture::new();
    let (app, router, _session, agent, auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let state = &router.runtime_state;
    state
        .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "alice")
        .await
        .unwrap();
    let control = state.app_control().clone();
    control.forget_app_dormant("alice", "installed");
    let permits = (0..8)
        .map(|_| control.try_admit().unwrap())
        .collect::<Vec<_>>();
    // Nothing runs or is dormant: the listing answers without the App, and
    // one refresh waits for a slot however often the agent lists.
    for _ in 0..3 {
        state
            .runtime_tool_specs_for_auth_token_async(auth.clone())
            .await
            .expect("a cold App's listing does not fail when admission is busy");
    }
    assert!(control.catalog_refresh_pending(&agent));
    // Listed without its App: it is due a refresh when the App starts.
    assert!(control.app_unlisted("alice", "installed", &agent));
    // The shared projection (a leased agent's manifest) answers the same way.
    let bound = app.lock().await.agents().get_agent(&agent).unwrap();
    assert!(control
        .app_extension_tools_for_agent(&bound, &std::collections::BTreeSet::new())
        .unwrap()
        .is_empty());
    drop(permits);
    timeout(Duration::from_secs(5), async {
        while control.catalog_refresh_pending(&agent) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the refresh runs once a slot frees");
}

#[tokio::test]
async fn a_binding_saved_while_its_app_is_stopped_waits_for_its_start_unless_revoked() {
    let fixture = Fixture::new();
    let (app, router, _session, agent, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let state = &router.runtime_state;
    app.lock()
        .await
        .durable_state_store()
        .stop_app_worker_intent(
            "alice",
            "installed",
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    state
        .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "alice")
        .await
        .unwrap();
    let control = state.app_control();
    assert!(control.app_unlisted("alice", "installed", &agent));
    state
        .revoke_agent_extension(&agent, ExtensionKind::App, "installed", "alice")
        .await
        .unwrap();
    assert!(!control.app_unlisted("alice", "installed", &agent));
}

#[tokio::test]
async fn a_fork_copies_app_bindings_through_the_checked_audited_grant() {
    let fixture = Fixture::new();
    let (app, router, session, first, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Required);
    crate::durable_state::app_state::fixture_installation(
        &app.lock().await.durable_state_store(),
        "alice",
        "docs",
    );
    let state = &router.runtime_state;
    state
        .grant_agent_extension(&first, ExtensionGrant::app("installed"), "alice")
        .await
        .unwrap();
    // The source still holds a binding whose App is gone.
    app.lock()
        .await
        .agents_mut()
        .grant_extension(&first, ExtensionGrant::app("gone"))
        .unwrap();
    // Documents' Tab is in front: the fork, the new focus agent, gets it.
    start_room(&app, &session).await;
    open_view(&router, &session, "docs", "alice", "docs");
    show_tabs(&router, &session, &["docs"], "docs");
    let (_, fork, _, _) = state
        .fork_agent(
            crate::local::ForkAgentRequest {
                session_id: session.clone(),
                source_agent_ref: Some(first.clone()),
                alias: Some("fork".into()),
            },
            "alice".into(),
            None,
        )
        .await
        .unwrap();
    assert!(fork.has_extension_grant(ExtensionKind::App, "installed"));
    assert!(fork.has_extension_grant(ExtensionKind::App, "docs"));
    assert!(!fork.has_extension_grant(ExtensionKind::App, "gone"));
    // Each copied or foreground binding has its grant event and audit.
    let audit = state
        .list_home_extension_audit_events(fork.id(), "alice", 50)
        .unwrap();
    for app in ["installed", "docs"] {
        assert!(audit
            .iter()
            .any(|event| event.kind == "agent.extension_granted"
                && event.payload["capability_name"] == format!("app:{app}")));
        assert!(audit
            .iter()
            .any(|event| event.kind == "home_extension.grant.created"
                && event.payload["grant"]["name"] == app));
    }
    assert!(!audit
        .iter()
        .any(|event| event.payload["grant"]["name"] == "gone"));
}

/// Decision 221: a fork of a guest's agent is the guest's too, and so is a fork that a guest's agent makes.
#[tokio::test]
async fn row_1936_a_fork_keeps_the_guest_mark() {
    for (source_is_a_guests, forked_by, guest) in [
        (false, None, false),
        (false, Some(false), false),
        (false, Some(true), true),
        (true, None, true),
    ] {
        let fixture = Fixture::new();
        let (app, router, session, first, _auth) =
            fixture.router(crate::provider::AgentPermissionLevel::Required);
        let state = &router.runtime_state;
        if source_is_a_guests {
            let app = app.lock().await;
            let mut source = app.agents().get_agent(&first).unwrap();
            source.set_works_for_a_guest(true);
            app.agents_mut().restore_agent(source);
        }
        let caller = match forked_by {
            Some(for_a_guest) => {
                // Of the person whose kernel this is, which "alice" is not here.
                let mut caller = crate::agent::CreateAgentRequest::new(&session, "dev-stub")
                    .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
                caller.works_for_a_guest = for_a_guest;
                Some(state.spawn_agent(caller).await.unwrap())
            }
            None => None,
        };
        let (_, fork, _, _) = state
            .fork_agent(
                crate::local::ForkAgentRequest {
                    session_id: session.clone(),
                    source_agent_ref: Some(first.clone()),
                    alias: Some("fork".into()),
                },
                "alice".into(),
                caller.as_ref().map(|caller| caller.id()),
            )
            .await
            .unwrap();
        assert_eq!(
            fork.works_for_a_guest(),
            guest,
            "source {source_is_a_guests}, forked by {forked_by:?}"
        );
    }
}

#[tokio::test]
async fn uninstall_keeps_missing_binding_visible_without_tools_and_a_reinstall_restores_it() {
    let fixture = Fixture::new();
    let (app, router, session, agent, _auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let state = &router.runtime_state;
    state
        .grant_agent_extension(&agent, ExtensionGrant::app("installed"), "alice")
        .await
        .unwrap();
    let store = app.lock().await.durable_state_store();
    let generation = store
        .get_app_installation("alice", "installed")
        .unwrap()
        .generation;
    let request = LocalDaemonRequest::UninstallApp(crate::local::UninstallAppRequest {
        installation_id: "installed".into(),
        expected_generation: generation.to_string(),
        delete_data: false,
    });
    let mut command =
        KernelCommand::from_local_request("missing-binding-uninstall", None, None, &request);
    command.caller.user_id = Some("alice".into());
    assert!(matches!(
        router.dispatch(command, request).await.unwrap(),
        LocalDaemonResponse::AppInstallation { .. }
    ));
    // The existing grant identifies the broken binding to every inspector;
    // the inactive installation gives it no executable tools or version.
    assert!(
        granted(&app, &agent).await,
        "uninstall silently erased the binding"
    );
    assert!(store
        .get_app_installation("alice", "installed")
        .unwrap()
        .active
        .is_none());
    let bound = app.lock().await.agents().get_agent(&agent).unwrap();
    assert!(state
        .app_control()
        .app_extension_tools_for_agent(&bound, &std::collections::BTreeSet::new())
        .unwrap()
        .is_empty());
    // That listing left the App out, so the agent's catalog is refreshed once
    // the reinstalled App starts.
    assert!(state
        .app_control()
        .app_unlisted("alice", "installed", &agent));
    // Exercise the actual reinstall request and its approval boundary.
    use base64::Engine;
    use chariox_app_package::VerifiedApp;
    use sha2::Digest;
    let (previous, publisher) =
        crate::durable_state::app_state::fixture_release_package("1.0.1", 0, false);
    let policy = chariox_app_package::VerificationPolicy::new(
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        vec![publisher.clone()],
    );
    let previous = chariox_app_package::verify(&previous, &policy).unwrap();
    let bytes = crate::runtime::app_package_preparation::test_package::archive_as(
        71,
        &previous.manifest().app_id,
        "1.0.1",
        &publisher.key_id,
    );
    let verified = chariox_app_package::verify_app(&bytes, &policy).unwrap();
    let digest = format!("sha256:{:x}", sha2::Sha256::digest(&bytes));
    let dispatch = |request: LocalDaemonRequest, id: &str| {
        let mut command = KernelCommand::from_local_request(id.to_owned(), None, None, &request);
        command.caller.user_id = Some("alice".into());
        async { router.dispatch(command, request).await.unwrap() }
    };
    let upload = dispatch(
        LocalDaemonRequest::BeginAppPackageUpload(crate::local::BeginAppPackageUploadRequest {
            request_id: "missing-binding-upload".into(),
            expected_size: bytes.len() as u64,
            sha256: digest.clone(),
        }),
        "missing-binding-upload",
    )
    .await;
    let LocalDaemonResponse::AppPackageUploadStatus { upload } = upload else {
        panic!("upload did not begin: {upload:?}")
    };
    let result = dispatch(
        LocalDaemonRequest::PutAppPackageUploadChunk(
            crate::local::PutAppPackageUploadChunkRequest {
                handle: upload.handle.clone(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
                chunk_sha256: digest,
            },
        ),
        "missing-binding-chunk",
    )
    .await;
    assert!(matches!(
        result,
        LocalDaemonResponse::AppPackageUploadStatus { .. }
    ));
    let current = store
        .get_app_installation("alice", "installed")
        .unwrap()
        .generation;
    let update = dispatch(
        LocalDaemonRequest::BeginAppUpdate(crate::local::BeginAppUpdateRequest {
            source: Default::default(),
            session_id: session.clone(),
            request_id: "missing-binding-reinstall".into(),
            installation_id: "installed".into(),
            expected_generation: current.to_string(),
            upload_handle: upload.handle,
            expected_package_digest: verified.package_digest().into(),
        }),
        "missing-binding-reinstall",
    )
    .await;
    let LocalDaemonResponse::AppInstallOperationStatus { operation } = update else {
        panic!("reinstall did not begin: {update:?}")
    };
    assert_eq!(
        operation.phase,
        crate::local::AppInstallOperationPhase::Preparing
    );
    assert!(
        granted(&app, &agent).await,
        "reinstall dropped the agent's grant"
    );
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            state.app_control().installs().pump(state).await;
            let response = dispatch(
                LocalDaemonRequest::GetAppInstallOperation(
                    crate::local::AppInstallOperationRequest {
                        request_id: "missing-binding-reinstall".into(),
                    },
                ),
                "missing-binding-status",
            )
            .await;
            let LocalDaemonResponse::AppInstallOperationStatus { operation } = response else {
                panic!("reinstall status: {response:?}")
            };
            assert!(granted(&app, &agent).await);
            assert!(store
                .get_app_installation("alice", "installed")
                .unwrap()
                .active
                .is_none());
            if operation.phase == crate::local::AppInstallOperationPhase::AwaitingApproval {
                break;
            }
            assert_eq!(
                operation.phase,
                crate::local::AppInstallOperationPhase::Preparing,
                "{operation:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reinstall reaches approval with the old grant kept");
    let control = state.app_control().installs().clone();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || control.shutdown_blocking(handle))
        .await
        .unwrap();
}

// Start the editor before the project exists, just like the agent that calls app_create.
fn confined_app_editor(
    workspace: &std::path::Path,
    private: &std::path::Path,
) -> std::process::Child {
    use crate::provider::{AgentEndpointMode, ProviderLaunchResult};
    use std::io::Read;
    use std::process::Stdio;

    let launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "private App editor".into(),
        pty_target: None,
        pty_program: Some("/bin/sh".into()),
        pty_args: vec![
            "-ec".into(),
            r#"test ! -r "$1"
               printf R
               IFS= read -r entry
               grep -q defineApp "$entry"
               printf '// in progress' > "$entry""#
                .into(),
            "editor".into(),
            private.to_string_lossy().into_owned(),
        ],
        pty_env: Default::default(),
        pty_env_remove: Vec::new(),
        working_directory: Some(workspace.to_owned()),
        structured_endpoint: None,
    };
    let launch = crate::provider::state_confinement::confine_launch(launch, &[]).unwrap();
    let mut child = crate::provider::command_from_provider_launch(launch)
        .unwrap()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = [0];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();
    assert_eq!(ready, [b'R']);
    child
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_app_starts_once_from_the_owners_request_in_an_ordinary_room() {
    crate::test_support::isolated_env_test!();
    let fixture = Fixture::new();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let workspace = fixture.0.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let vault = fixture.0.join("vault/personal-vault.json");
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "personal-install-test",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let state_path = config.durable_state_path();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let room = app
        .sessions_mut()
        .create_session(
            CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                .with_owner_user_id(owner),
        )
        .unwrap();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room.id(), "dev-stub").with_owner_user_id(owner))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        room.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "native-tui-idle",
    );
    let auth = run.runtime_mcp_auth_token().unwrap();
    app.prompt_owner_complete_active_prompt_only(room.id(), agent.id())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::for_user(
            room.id(),
            "desk",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            owner,
        ))
        .unwrap();
    let wish = "Build me an App to track my nutrition.";
    app.submit_prompt(
        room.id(),
        attachment.id(),
        Some(agent.id()),
        wish,
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
    let state = &router.runtime_state;
    let tools = state
        .runtime_tool_specs_for_auth_token_async(auth.to_owned())
        .await
        .unwrap();
    assert!(tools.iter().any(|tool| tool.name == "app_create"));
    assert!(!tools.iter().any(|tool| tool.name == "app_dev_push"));

    for input in [
        serde_json::json!({"name":"Nutrition","request":"Another request"}),
        serde_json::json!({"name":"Nutrition","request":wish,"directory":"/tmp"}),
        serde_json::json!({"name":"  ","request":wish}),
    ] {
        let result = state
            .dispatch_authenticated_runtime_tool_call(auth, "app_create", input)
            .await;
        assert!(!matches!(result, Ok(reply) if reply.ok));
    }
    assert!(state_path.is_file());
    let editor = crate::test_support::has_user_namespaces()
        .then(|| confined_app_editor(&workspace, &state_path));
    let create = || {
        state.dispatch_authenticated_runtime_tool_call(
            auth,
            "app_create",
            serde_json::json!({"name":"Nutrition","request":wish}),
        )
    };
    let (first, simultaneous) = tokio::join!(create(), create());
    let first = first.unwrap();
    assert!(first.ok, "{:?}", first.payload);
    assert_eq!(simultaneous.unwrap().payload, first.payload);
    let source = std::path::Path::new(first.payload["directory"].as_str().unwrap());

    let manifest: chariox_app_package::v2::ManifestV2 =
        serde_json::from_slice(&std::fs::read(source.join("app.json")).unwrap()).unwrap();
    assert_eq!(manifest.display_name.as_deref(), Some("Nutrition"));
    assert_eq!(manifest.capabilities, Default::default());
    assert_eq!(
        Some(manifest.app_id.as_str()),
        first.payload["app_id"].as_str()
    );
    assert!(!manifest.app_id.is_empty());
    let guide = first.payload["screen"].as_str().unwrap();
    assert!(
        guide.starts_with("# What a Chariox App is"),
        "app_create must teach the App contract before an agent edits the screen"
    );
    assert!(guide.split_whitespace().count() <= 400);
    for term in [
        "agentActions",
        "app.ts",
        "bundle/schemas/tools.json",
        "window.chariox.call",
        "bundle/ui/view.js",
        "bundle/ui/view.css",
        "phone",
        "light and dark",
    ] {
        assert!(guide.contains(term), "missing {term} from the App guide");
    }
    assert_eq!(
        std::fs::read_to_string(source.join("AGENTS.md")).unwrap(),
        guide,
        "an agent opening the project later gets the same guide"
    );
    // The builder can wire the first screen from the creation result alone.
    let declared: serde_json::Value =
        serde_json::from_slice(&std::fs::read(source.join("bundle/schemas/tools.json")).unwrap())
            .unwrap();
    assert_eq!(
        first.payload["starter_tools"], declared["tools"],
        "app_create must describe the working starter tools"
    );
    let names = declared["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["list", "add"]);
    for tool in declared["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(guide.contains(&format!("'{name}'")));
        assert!(!tool["description"].as_str().unwrap_or("").trim().is_empty());
    }
    assert_eq!(declared["tools"][1]["inputSchema"]["required"][0], "title");
    let view = source.join("bundle/ui/view.js");
    assert!(std::fs::read_to_string(&view)
        .unwrap()
        .contains("window.chariox.call"));
    assert!(source.join("bundle/ui/view.css").is_file());
    assert!(!source.join("bundle/ui/index.html").exists());
    std::fs::write(
        &view,
        "document.getElementById('app').textContent = 'Meals';",
    )
    .unwrap();
    let entry = source.join("app.ts");
    assert!(entry.is_file());
    if let Some(mut child) = editor {
        use std::io::Write;
        writeln!(child.stdin.take().unwrap(), "{}", entry.display()).unwrap();
        assert!(
            child.wait().unwrap().success(),
            "the confined provider could not edit app.ts"
        );
    } else {
        std::fs::write(&entry, "// in progress").unwrap();
    }
    assert!(source.starts_with(&workspace));
    let retry = create().await.unwrap();
    assert!(retry.ok);
    assert_eq!(retry.payload["app_id"], first.payload["app_id"]);
    assert_eq!(retry.payload["screen"], guide);
    assert_eq!(retry.payload["directory"], first.payload["directory"]);
    assert_eq!(std::fs::read_to_string(entry).unwrap(), "// in progress");
    assert!(std::fs::read_to_string(view).unwrap().contains("Meals"));
    assert!(!state.app_dev_push_available(&agent).unwrap());

    // A personal build reaches the normal compiler without enabling arbitrary
    // directory pushes in this Room, even when the build fails.
    assert!(tools.iter().any(|tool| tool.name == "app_build"));
    let build = |input| state.dispatch_authenticated_runtime_tool_call(auth, "app_build", input);
    let request = serde_json::json!({"request":wish});
    for input in [
        serde_json::json!({"request":"An earlier request"}),
        serde_json::json!({"request":wish,"directory":workspace}),
        serde_json::json!({"request":wish,"app_id":"com.example.other"}),
    ] {
        assert!(!matches!(build(input).await, Ok(result) if result.ok));
    }
    let file = source.join("app.json");
    let original = std::fs::read(&file).unwrap();
    let mut broken: serde_json::Value = serde_json::from_slice(&original).unwrap();
    broken["runtime"]["entry"] = serde_json::json!("outside.mjs");
    std::fs::write(&file, serde_json::to_vec(&broken).unwrap()).unwrap();
    let failed = build(request.clone()).await.unwrap();
    assert!(!failed.ok);
    let failure = &failed.payload["AppDevPushFailed"];
    assert_eq!(failure["code"], "build_failed");
    assert!(failure["message"]
        .as_str()
        .unwrap()
        .contains("runtime.entry"));
    assert!(!state.app_dev_push_available(&agent).unwrap());
    for (field, value, reason) in [
        (
            "appId",
            serde_json::json!("com.example.other"),
            "original appId",
        ),
        (
            "capabilities",
            serde_json::json!({"clipboard":["read"]}),
            "own data",
        ),
    ] {
        let mut changed: serde_json::Value = serde_json::from_slice(&original).unwrap();
        changed[field] = value;
        std::fs::write(&file, serde_json::to_vec(&changed).unwrap()).unwrap();
        let reply = build(request.clone()).await.unwrap();
        assert!(!reply.ok);
        assert!(
            reply.payload["AppDevPushFailed"]["message"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{:?}",
            reply.payload
        );
    }
    std::fs::write(&file, original).unwrap();

    // Exercise the real package, worker and installation without a TypeScript toolchain.
    let (worker, node) =
        crate::runtime::app_lifecycle::tests::node_v2::trusted_node_runtime(&fixture.0);
    state.app_control().fixture_node_runtime(worker, node);
    std::fs::create_dir_all(source.join("bundle/runtime")).unwrap();
    std::fs::write(
        source.join("bundle/runtime/index.mjs"),
        r#"
import registry from 'chariox:app/registry@1.0.0';
import state from 'chariox:app/state@1.0.0';
export const handlers = {
  register() {
    registry.tool('list'); registry.tool('add');
    registry.lifecycle('startup'); registry.lifecycle('health_check');
  },
  async callTool(name, input) {
    const old = await state.get('meals');
    const meals = old ? JSON.parse(old.value) : [];
    if (name === 'add') {
      meals.push(JSON.parse(input).title);
      await state.transact({schemaVersion: 0,
        checks: [{key:'meals', version: old ? old.version : null}],
        writes: [{tag:'put', val:['meals', JSON.stringify(meals)]}], occurrences: [], wakes: []});
    }
    return JSON.stringify({meals});
  },
  async lifecycle(event) {
    return JSON.stringify(event === 'health_check' ? {status:'ok'} : {started:true});
  },
  async deliverEvent() { return 'null'; },
  async deliverWake() {}
};
export default handlers;
"#,
    )
    .unwrap();
    // Release on the project page is a new owner prompt. It must build the
    // prepared source, with the new turn's consent and the original App ID.
    let release = "Release the App you just prepared on this computer. Keep my saved entries.";
    {
        let mut app = app.lock().await;
        app.prompt_owner_complete_active_prompt_only(room.id(), agent.id())
            .unwrap();
        app.submit_prompt(
            room.id(),
            attachment.id(),
            Some(agent.id()),
            release,
            Vec::new(),
        )
        .unwrap();
    }
    assert!(
        build(request).await.is_err(),
        "the old request is no longer consent"
    );
    assert!(
        state
            .dispatch_authenticated_runtime_tool_call(
                auth,
                "app_create",
                serde_json::json!({"request":release,"app_id":manifest.app_id,"name":"Nutrition"}),
            )
            .await
            .is_err(),
        "only app_build can resume the previous turn's uninstalled project"
    );
    let other = format!("local.private.a{}", "1".repeat(64));
    assert!(build(serde_json::json!({"request":release,"app_id":other}))
        .await
        .is_err());
    let request = serde_json::json!({"request":release,"app_id":manifest.app_id});
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    let pending = build(request.clone());
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), &mut pending)
            .await
            .is_err()
    );
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "personal-install-test",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let reply = tokio::time::timeout(std::time::Duration::from_secs(30), pending)
        .await
        .expect("unlock must resume the original release")
        .unwrap();
    let operation = &reply.payload["AppInstallOperationStatus"]["operation"];
    let Some(id) = operation["request_id"].as_str() else {
        panic!("expected an install reservation: {:?}", reply.payload)
    };
    let store = app.lock().await.durable_state_store();
    let reserved = store.first_app_install_status(owner, id).unwrap();
    assert_eq!(
        reserved.input.as_ref().unwrap().source,
        chariox_app_runtime::installation::channel::AcquisitionSource::LocalFile,
        "A personal build must enter release installation for the Assistant outside this Room"
    );
    let consent = reserved.input.unwrap().owner_turn_consent.unwrap();
    assert_eq!(consent.agent_id, agent.id());
    assert_eq!(consent.session_id, room.id());
    assert_eq!(
        Some(consent),
        state.owner_agent_install_consent_for_run(room.id(), agent.id())
    );
    let installation = reserved.token.installation_id;
    let wait = |request_id: String| {
        let store = store.clone();
        let installation = installation.clone();
        async move {
            use crate::durable_state::app_installation_operations::InstallPhase;
            tokio::time::timeout(std::time::Duration::from_secs(60), async {
                loop {
                    state.app_control().installs().pump(state).await;
                    let op = store.first_app_install_status(owner, &request_id).unwrap();
                    assert_eq!(op.token.installation_id, installation);
                    assert!(
                        op.interaction_id.is_none(),
                        "personal release asked for approval"
                    );
                    match op.phase {
                        InstallPhase::Committed => break,
                        InstallPhase::Failed | InstallPhase::Cancelled => {
                            panic!("release failed {:?}", op.failure)
                        }
                        _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                    }
                }
            })
            .await
            .expect("release did not finish");
        }
    };
    wait(id.to_owned()).await;
    let installed = store.get_app_installation(owner, &installation).unwrap();
    assert_eq!(
        installed.channel,
        chariox_app_runtime::installation::channel::InstallationChannel::Release
    );
    assert_eq!(installed.dev_room_id, None);

    let reader = {
        let mut app = app.lock().await;
        let mut req =
            CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                .with_hidden(true)
                .with_owner_user_id(owner);
        req.assistant = Some(crate::session::SessionAssistant::new("Assistant".into()));
        let personal = app.sessions_mut().create_session(req).unwrap();
        assert_ne!(personal.id(), room.id());
        let reader = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(personal.id(), "dev-stub").with_owner_user_id(owner),
            )
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            personal.id(),
            reader.id(),
            "dev-stub",
            "dev-stub",
            "assistant-app-test",
        );
        run.runtime_mcp_auth_token().unwrap().to_owned()
    };
    let (specs, _) = state
        .runtime_tool_catalog_for_auth_token_async(reader.clone())
        .await
        .unwrap();
    let tool = |name: &str| {
        specs
            .iter()
            .find(|spec| {
                spec.name.starts_with(&format!("app_{name}_"))
                    && chariox_app_runtime::app_catalog::is_installation_tool_name(
                        &spec.name,
                        &installation,
                    )
            })
            .expect("Assistant must find the installed App without a grant")
            .name
            .clone()
    };
    let add = state
        .dispatch_authenticated_runtime_tool_call(
            &reader,
            &tool("add"),
            serde_json::json!({"title":"Mango"}),
        )
        .await
        .unwrap();
    assert!(add.ok, "{add:?}");
    assert_eq!(add.payload, serde_json::json!({"meals":["Mango"]}));

    // Replacing a lost Vault must not orphan the installation or its entries.
    let first_identity = store
        .active_app_release_trust_binding(owner, &installation)
        .unwrap()
        .0
        .key_id()
        .to_owned();
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    std::fs::rename(&vault, fixture.0.join("original-vault")).unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "new-personal-test",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let edit = "Change the heading in my Nutrition App.";
    {
        let mut app = app.lock().await;
        app.prompt_owner_complete_active_prompt_only(room.id(), agent.id())
            .unwrap();
    }
    let edit_request = serde_json::json!({"request":edit,"app_id":manifest.app_id});
    assert!(
        !matches!(build(edit_request.clone()).await, Ok(result) if result.ok),
        "an agent without the person's turn cannot replace the identity"
    );
    let visitor_auth = {
        let mut app = app.lock().await;
        let mut guest = CreateAgentRequest::new(room.id(), "dev-stub").with_owner_user_id(owner);
        guest.answers_visitor = true;
        let guest = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(guest)
            .unwrap();
        let guest_run = launch_test_provider(
            &mut app,
            room.id(),
            guest.id(),
            "dev-stub",
            "dev-stub",
            "guest-app-test",
        );
        guest_run.runtime_mcp_auth_token().unwrap().to_owned()
    };
    assert!(
        !matches!(state.dispatch_authenticated_runtime_tool_call(
        &visitor_auth, "app_build", edit_request).await, Ok(result) if result.ok),
        "an agent answering a guest cannot replace the identity"
    );
    assert_eq!(
        store
            .list_app_publishers(owner)
            .unwrap()
            .iter()
            .filter(|entry| entry.publisher_id == chariox_app_package::v2::PERSONAL_PUBLISHER_ID)
            .count(),
        1
    );
    {
        let mut app = app.lock().await;
        app.submit_prompt(
            room.id(),
            attachment.id(),
            Some(agent.id()),
            edit,
            Vec::new(),
        )
        .unwrap();
    }
    let resume = state
        .dispatch_authenticated_runtime_tool_call(
            auth,
            "app_create",
            serde_json::json!({"name":"Nutrition","request":edit,"app_id":manifest.app_id}),
        )
        .await
        .expect("a new turn should open the installed personal project");
    assert_eq!(resume.payload["directory"], first.payload["directory"]);
    let request = serde_json::json!({"request":edit,"app_id":manifest.app_id});
    std::fs::write(
        source.join("bundle/ui/view.js"),
        "document.getElementById('app').textContent = 'New meals';",
    )
    .unwrap();
    let again = build(request.clone()).await.unwrap();
    assert!(
        again.ok,
        "the owner can recover a local App after losing the Vault: {:?}",
        again.payload
    );
    wait(
        again.payload["AppInstallOperationStatus"]["operation"]["request_id"]
            .as_str()
            .unwrap()
            .into(),
    )
    .await;
    assert!(
        store
            .get_app_installation(owner, &installation)
            .unwrap()
            .generation
            > installed.generation
    );
    let current = store
        .active_app_release_trust_binding(owner, &installation)
        .unwrap()
        .0;
    assert_ne!(current.key_id(), first_identity);
    let list = state
        .dispatch_authenticated_runtime_tool_call(&reader, &tool("list"), serde_json::json!({}))
        .await
        .unwrap();
    assert!(list.ok, "{list:?}");
    assert_eq!(list.payload, add.payload);

    // Restore the original Vault after using a replacement. Only the owner's
    // next request can bring that earlier identity back.
    let wish = "Let my Nutrition App read my clipboard.";
    let request = serde_json::json!({"request":wish,"app_id":manifest.app_id});
    app.lock()
        .await
        .prompt_owner_complete_active_prompt_only(room.id(), agent.id())
        .unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    std::fs::rename(fixture.0.join("original-vault"), &vault).unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "personal-install-test",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    for caller in [auth, &visitor_auth] {
        assert!(!matches!(state.dispatch_authenticated_runtime_tool_call(
            caller, "app_build", request.clone()).await, Ok(result) if result.ok));
    }
    assert_eq!(
        store
            .list_app_publishers(owner)
            .unwrap()
            .iter()
            .filter(|entry| entry.publisher_id == chariox_app_package::v2::PERSONAL_PUBLISHER_ID)
            .count(),
        2
    );
    {
        let mut app = app.lock().await;
        app.submit_prompt(
            room.id(),
            attachment.id(),
            Some(agent.id()),
            wish,
            Vec::new(),
        )
        .unwrap();
    }
    let mut extra = serde_json::to_value(&manifest).unwrap();
    extra["capabilities"] = serde_json::json!({"clipboard":["read"]});

    // A failed compiler never used the Vault. The next attempt can use the same unlock.
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "personal-install-test",
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .unwrap();
    let mut broken = extra.clone();
    broken["runtime"]["entry"] = serde_json::json!("outside.mjs");
    std::fs::write(&file, serde_json::to_vec(&broken).unwrap()).unwrap();
    let failed = build(request.clone()).await.unwrap();
    assert_eq!(failed.payload["AppDevPushFailed"]["code"], "build_failed");
    assert!(
        crate::secret::chariox_vault_single_use_unlocked(&vault).unwrap(),
        "a build failure must preserve the unused unlock"
    );

    std::fs::write(&file, serde_json::to_vec(&extra).unwrap()).unwrap();
    let review = build(request.clone()).await.unwrap();
    assert!(
        review.ok,
        "release after restoring the original Vault: {:?}",
        review.payload
    );
    let update_id = review.payload["AppInstallOperationStatus"]["operation"]["request_id"]
        .as_str()
        .unwrap();
    wait(update_id.into()).await;
    let updated = store.get_app_installation(owner, &installation).unwrap();
    let release = updated.active.unwrap();
    assert_ne!(
        release.release.capabilities_digest,
        installed.active.unwrap().release.capabilities_digest
    );
    assert_eq!(release.approval.decision_id, update_id);
    assert!(release
        .approval
        .authority_ref
        .starts_with("owner_agent_turn:"));

    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault)
            .unwrap()
            .unlocked,
        "successful signing must consume the single-use unlock"
    );
    let restored = store
        .active_app_release_trust_binding(owner, &installation)
        .unwrap()
        .0;
    assert_ne!(restored.key_id(), current.key_id());
    assert_ne!(restored.key_id(), first_identity);
    let list = state
        .dispatch_authenticated_runtime_tool_call(&reader, &tool("list"), serde_json::json!({}))
        .await
        .unwrap();
    assert!(list.ok, "{list:?}");
    assert_eq!(list.payload, add.payload);
    let history = app.lock().await.operational_history_store().clone();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            state.app_control().installs().pump(state).await;
            let notices = history
                .load_agent_notice_events_before(room.id(), agent.id(), None, 50)
                .unwrap();
            let text = notices
                .iter()
                .filter_map(|e| e.content.as_deref())
                .collect::<Vec<_>>()
                .join("\n");
            if text.contains("New access") && text.contains("Read your clipboard") {
                assert_eq!(
                    text.matches("Your Apps and their data are still here")
                        .count(),
                    2
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the notice must name the access added by the update");
    assert!(!state.app_dev_push_available(&agent).unwrap());
    app.lock()
        .await
        .prompt_owner_complete_active_prompt_only(room.id(), agent.id())
        .unwrap();
    assert!(!matches!(create().await, Ok(result) if result.ok));
    assert!(!matches!(build(request).await, Ok(result) if result.ok));
}

// MP-08 / MP-10 / MP-11: the dev tool is a Room capability, not an App binding.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_dev_push_is_listed_only_in_the_developer_room_and_checks_invocation() {
    let fixture = Fixture::new();
    let (app, router, room, _agent, auth) =
        fixture.router(crate::provider::AgentPermissionLevel::Yolo);
    let state = &router.runtime_state;
    assert!(!state
        .runtime_tool_specs_for_auth_token_async(auth.clone())
        .await
        .unwrap()
        .iter()
        .any(|tool| tool.name == "app_dev_push"));
    let directory = fixture.0.join("missing-source").display().to_string();
    let request = LocalDaemonRequest::BeginAppDevPush(crate::local::BeginAppDevPushRequest {
        session_id: room.clone(),
        request_id: "first-dev".into(),
        directory: directory.clone(),
    });
    let mut command = KernelCommand::from_local_request("first-dev", None, None, &request);
    command.caller.user_id = Some("alice".into());
    assert!(matches!(
        state
            .app_control()
            .dev_push()
            .execute(state, &command, &request)
            .await,
        Some(LocalDaemonResponse::AppDevPushBuilding { .. })
    ));
    assert!(state
        .runtime_tool_specs_for_auth_token_async(auth.clone())
        .await
        .unwrap()
        .iter()
        .any(|tool| tool.name == "app_dev_push"));
    let result = state
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "app_dev_push",
            serde_json::json!({"directory":directory,"request_id":"first-dev"}),
        )
        .await
        .unwrap();
    assert!(!result.ok);
    assert_eq!(
        result.payload["AppDevPushFailed"]["code"],
        "source_unavailable"
    );

    let other_auth = {
        let mut app = app.lock().await;
        let other = app
            .sessions_mut()
            .create_session(
                CreateSessionRequest::new(fixture.0.to_string_lossy(), fixture.0.to_string_lossy())
                    .with_owner_user_id("alice"),
            )
            .unwrap();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(other.id(), "dev-stub").with_owner_user_id("alice"),
            )
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            other.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "binding-model",
        );
        run.runtime_mcp_auth_token().unwrap().to_string()
    };
    assert!(!state
        .runtime_tool_specs_for_auth_token_async(other_auth.clone())
        .await
        .unwrap()
        .iter()
        .any(|tool| tool.name == "app_dev_push"));
    assert!(state
        .dispatch_authenticated_runtime_tool_call(
            &other_auth,
            "app_dev_push",
            serde_json::json!({"directory":directory,"request_id":"first-dev"})
        )
        .await
        .is_err());
    let dev = state.app_control().dev_push().clone();
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || dev.shutdown_blocking(runtime))
        .await
        .unwrap();
}

#[tokio::test]
async fn row_1166_uninstall_refuses_system_apps_for_clients_and_owner_agents() {
    let fixture = Fixture::new();
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_catalog(&store);
    let template = store
        .get_app_installation("alice", "installed")
        .unwrap()
        .active
        .unwrap()
        .release;

    for (index, system_app_id) in crate::runtime::builtin_apps::SYSTEM_APP_IDS
        .iter()
        .enumerate()
    {
        let mut release = template.clone();
        release.app_id = (*system_app_id).to_owned();
        let installation_id = format!("sys-{index}");
        let staged = store
            .mutate_app_installation(
                owner,
                crate::durable_state::apps::AppRegistryMutation::CreateAndStage {
                    installation_id: installation_id.clone(),
                    release,
                    now_ms: 10 + index as u64,
                },
            )
            .unwrap();
        let crate::durable_state::apps::AppRegistryOutcome::Update(record) = staged else {
            panic!("expected staged update");
        };
        store
            .mutate_app_installation(
                owner,
                crate::durable_state::apps::AppRegistryMutation::Decide {
                    token: record.token.clone(),
                    decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                        approval: chariox_app_runtime::installation::CapabilityApproval {
                            decision_id: format!("dec-sys-{index}"),
                            authority_ref: "builtin".into(),
                        },
                    },
                    now_ms: 20 + index as u64,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                crate::durable_state::apps::AppRegistryMutation::Quiesce {
                    token: record.token.clone(),
                    now_ms: 30 + index as u64,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                crate::durable_state::apps::AppRegistryMutation::MarkPrepared {
                    token: record.token.clone(),
                    now_ms: 40 + index as u64,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                crate::durable_state::apps::AppRegistryMutation::Commit {
                    token: record.token,
                    now_ms: 50 + index as u64,
                },
            )
            .unwrap();
    }

    let session = app
        .sessions_mut()
        .create_session(
            CreateSessionRequest::new(fixture.0.to_string_lossy(), fixture.0.to_string_lossy())
                .with_owner_user_id(owner),
        )
        .unwrap();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_owner_user_id(owner)
                .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
        )
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "binding-model",
    );
    let owner_auth = run.runtime_mcp_auth_token().unwrap().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(app.clone(), 4);

    for index in 0..crate::runtime::builtin_apps::SYSTEM_APP_IDS.len() {
        let installation_id = format!("sys-{index}");
        let generation = store
            .get_app_installation(owner, &installation_id)
            .unwrap()
            .generation;
        let request = LocalDaemonRequest::UninstallApp(crate::local::UninstallAppRequest {
            installation_id: installation_id.clone(),
            expected_generation: generation.to_string(),
            delete_data: true,
        });
        let mut command =
            KernelCommand::from_local_request(format!("client-sys-{index}"), None, None, &request);
        command.caller.user_id = Some(owner.into());
        assert!(
            matches!(
                router.dispatch(command, request).await.unwrap(),
                LocalDaemonResponse::AppRequestFailed {
                    code: crate::local::AppRequestErrorCode::Unauthorized
                }
            ),
            "client UninstallApp must refuse system app {installation_id}"
        );

        let agent_result = router
            .dispatch_authenticated_runtime_tool_call(
                &owner_auth,
                "chariox_kernel_request",
                serde_json::json!({
                    "request": {
                        "UninstallApp": {
                            "installation_id": installation_id,
                            "expected_generation": generation.to_string(),
                            "delete_data": true
                        }
                    }
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            agent_result.payload,
            serde_json::json!({ "AppRequestFailed": { "code": "unauthorized" } }),
            "agent UninstallApp must refuse system app {installation_id}"
        );
        assert!(
            store
                .get_app_installation(owner, &installation_id)
                .unwrap()
                .active
                .is_some(),
            "system app {installation_id} must remain active"
        );
    }
}

#[tokio::test]
async fn row_1166_owner_agent_uninstalls_non_system_app_via_kernel_request_without_extra_card() {
    let fixture = Fixture::new();
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_catalog(&store);
    let release = store
        .get_app_installation("alice", "installed")
        .unwrap()
        .active
        .unwrap()
        .release;

    let staged = store
        .mutate_app_installation(
            owner,
            crate::durable_state::apps::AppRegistryMutation::CreateAndStage {
                installation_id: "todo-user".into(),
                release,
                now_ms: 100,
            },
        )
        .unwrap();
    let crate::durable_state::apps::AppRegistryOutcome::Update(record) = staged else {
        panic!("expected staged update");
    };
    store
        .mutate_app_installation(
            owner,
            crate::durable_state::apps::AppRegistryMutation::Decide {
                token: record.token.clone(),
                decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                    approval: chariox_app_runtime::installation::CapabilityApproval {
                        decision_id: "dec-todo".into(),
                        authority_ref: "owner".into(),
                    },
                },
                now_ms: 101,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            crate::durable_state::apps::AppRegistryMutation::Quiesce {
                token: record.token.clone(),
                now_ms: 102,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            crate::durable_state::apps::AppRegistryMutation::MarkPrepared {
                token: record.token.clone(),
                now_ms: 103,
            },
        )
        .unwrap();
    store
        .mutate_app_installation(
            owner,
            crate::durable_state::apps::AppRegistryMutation::Commit {
                token: record.token,
                now_ms: 104,
            },
        )
        .unwrap();

    let session = app
        .sessions_mut()
        .create_session(
            CreateSessionRequest::new(fixture.0.to_string_lossy(), fixture.0.to_string_lossy())
                .with_owner_user_id(owner),
        )
        .unwrap();
    let owner_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_owner_user_id(owner)
                .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
        )
        .unwrap();
    let owner_run = launch_test_provider(
        &mut app,
        session.id(),
        owner_agent.id(),
        "dev-stub",
        "dev-stub",
        "binding-model",
    );
    let owner_auth = owner_run.runtime_mcp_auth_token().unwrap().to_string();

    let guest_session = app
        .sessions_mut()
        .create_session(
            CreateSessionRequest::new(fixture.0.to_string_lossy(), fixture.0.to_string_lossy())
                .with_owner_user_id("bob"),
        )
        .unwrap();
    let guest_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(guest_session.id(), "dev-stub")
                .with_owner_user_id("bob")
                .with_permission_level_override(crate::provider::AgentPermissionLevel::Yolo),
        )
        .unwrap();
    let guest_run = launch_test_provider(
        &mut app,
        guest_session.id(),
        guest_agent.id(),
        "dev-stub",
        "dev-stub",
        "binding-model",
    );
    let guest_auth = guest_run.runtime_mcp_auth_token().unwrap().to_string();

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
    let generation = store
        .get_app_installation(owner, "todo-user")
        .unwrap()
        .generation;

    // Non-owner agent is refused.
    assert!(router
        .dispatch_authenticated_runtime_tool_call(
            &guest_auth,
            "chariox_kernel_request",
            serde_json::json!({
                "request": {
                    "UninstallApp": {
                        "installation_id": "todo-user",
                        "expected_generation": generation.to_string(),
                        "delete_data": false
                    }
                }
            }),
        )
        .await
        .is_err());

    // Owner agent uninstalls directly with no extra card.
    let result = router
        .dispatch_authenticated_runtime_tool_call(
            &owner_auth,
            "chariox_kernel_request",
            serde_json::json!({
                "request": {
                    "UninstallApp": {
                        "installation_id": "todo-user",
                        "expected_generation": generation.to_string(),
                        "delete_data": true
                    }
                }
            }),
        )
        .await
        .unwrap();
    assert!(result.ok, "unexpected payload: {:?}", result.payload);
    assert_eq!(
        result.payload["AppInstallation"]["installation"]["installation_id"],
        "todo-user"
    );
    assert!(result.payload["AppInstallation"]["installation"]["active_release"].is_null());
    assert_eq!(
        result.payload["AppInstallation"]["installation"]["data_kept"],
        false
    );
    let after = store.get_app_installation(owner, "todo-user").unwrap();
    assert!(after.active.is_none());
    assert!(after.retained.is_none());
}
