// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-10/MP-11 #992: retain AppView authority through cold start and reply.
use super::*;
use crate::{
    app::{DaemonApp, KernelSessionService},
    config::{CredentialVaultBackend, DaemonConfig},
    runtime::router::CommandRouter,
    session::CreateSessionRequest,
};
use chariox_app_package::{verify, VerificationPolicy};
use chariox_app_runtime::{
    release_store::{ReleaseStore, StageBudget},
    worker_process::test_fixture::Mode,
};
use std::sync::{Arc, Mutex};

struct Cleanup(std::path::PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        make_dirs_writable(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_dirs_writable(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_err() {
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            make_dirs_writable(&entry.path());
        }
    }
}

fn fixture_for_owner_with_turn(
    owner: &str,
    with_turn: bool,
) -> (KernelRuntimeState, String, Cleanup) {
    let root = std::env::temp_dir().join(format!(
        "chariox-grant-epoch-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir(&root).unwrap();
    let cleanup = Cleanup(root.clone());
    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("events.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config.user_config.credential_vault.backend = CredentialVaultBackend::ProcessMemory;
    config.user_config.credential_vault.path = root.join("vault.json").display().to_string();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let workspace = if with_turn {
        root.display().to_string()
    } else {
        "grant-epoch".into()
    };
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(&workspace, &workspace).with_owner_user_id(owner))
        .unwrap();
    let session = session.id().to_owned();
    if with_turn {
        let agent = app
            .agents()
            .list_agents()
            .into_iter()
            .find(|a| a.session_id() == session)
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, &session, agent.id());
    }
    let runtime =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 1)
            .runtime_state();
    (runtime, session, cleanup)
}

struct ViewFixture {
    state: KernelRuntimeState,
    agent: crate::agent::AgentInstance,
    binding: AppViewBinding,
    view: String,
    observations: Arc<Mutex<Vec<chariox_app_runtime::worker_process::test_fixture::Observation>>>,
    _cleanup: Cleanup,
}
fn prepare(mode: Mode) -> ViewFixture {
    prepare_with_turn(mode, false)
}
fn prepare_with_turn(mode: Mode, with_turn: bool) -> ViewFixture {
    let (state, session, cleanup) = fixture_for_owner_with_turn("alice", with_turn);
    let store = state.owned.durable_state_store.clone();
    let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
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
    let observations = state
        .app_control()
        .lifecycle()
        .fixture_inbox_workers_with_mode(mode);
    let agent = state
        .owned
        .agent_store
        .list_agents()
        .into_iter()
        .find(|a| a.session_id() == session)
        .unwrap();
    let agent = state
        .owned
        .agent_store
        .grant_extension(
            agent.id(),
            crate::extension::ExtensionGrant::app("installed"),
        )
        .unwrap();
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: "installed".into(),
        generation: catalog.generation(),
        panel: Default::default(),
        logical_tab: None,
    };
    let view = state
        .app_control()
        .user_views()
        .open("alice", binding.clone(), "a")
        .unwrap();
    state
        .app_control()
        .views()
        .register(&view.view_id, &view.view_id, binding.clone());
    grant(&state, &agent, &view.view_id);
    ViewFixture {
        state,
        agent,
        binding,
        view: view.view_id,
        observations,
        _cleanup: cleanup,
    }
}
fn tool_method(state: &KernelRuntimeState) -> String {
    state
        .owned
        .durable_state_store
        .active_app_event_catalog("alice", "installed")
        .unwrap()
        .app_catalog()
        .tools()
        .next()
        .unwrap()
        .local_name
        .clone()
}
/// The agent runs again: a fresh run fence, never the retired one.
fn grant(state: &KernelRuntimeState, agent: &crate::agent::AgentInstance, _view: &str) {
    state
        .owned
        .kernel_browser_host
        .admit("alice", agent.id())
        .unwrap();
}
async fn wait_worker(state: &KernelRuntimeState) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while state
            .app_control()
            .active_app_lease("alice", "installed")
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
async fn cleanup_worker(state: &KernelRuntimeState) {
    let lifecycle = state.app_control().lifecycle().clone();
    tokio::task::spawn_blocking(move || lifecycle.shutdown_blocking())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mp11_app_view_revoke_regrant_during_cold_lease_never_enqueues() {
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        observations,
        _cleanup,
    } = prepare(Mode::ToolEcho);
    let (entered, received) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    state
        .app_control()
        .lifecycle()
        .fixture_before_publication(Arc::new(move || {
            entered.send(()).unwrap();
            released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        }));
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    tokio::task::spawn_blocking(move || received.recv_timeout(Duration::from_secs(10)))
        .await
        .unwrap()
        .unwrap();
    let mut tracked = state.app_control().views().track_call(&view, &view, None);
    let method = tool_method(&state);
    let call = state.invoke_user_app_view_call(
        "alice",
        &view,
        &binding,
        &method,
        serde_json::json!({"text":"cold"}),
        &mut tracked,
        ViewCaller::Agent(&agent),
    );
    tokio::pin!(call);
    tokio::select! { biased;
        result = &mut call => panic!("call must await cold lease: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(100)) => {}
    }
    state.owned.kernel_browser_host.revoke_agent(agent.id());
    grant(&state, &agent, &view);
    release.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), &mut call).await;
    cleanup_worker(&state).await;
    assert!(observations.lock().unwrap().iter().all(|o| o.was_reaped()));
    assert!(
        matches!(result, Ok(Err(ref error)) if error.code == "AGENT_APP_NOT_GRANTED"),
        "old admitted call must remain revoked: {result:?}"
    );
    assert_eq!(
        observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_invocations())
            .sum::<u64>(),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mp11_app_view_revoke_regrant_cancels_a_pending_worker_reply() {
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        observations,
        _cleanup,
    } = prepare(Mode::ToolStall);
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait_worker(&state).await;
    let dispatch = state.clone();
    let caller = agent.clone();
    let id = view.clone();
    let mut call = tokio::spawn(async move {
        let mut tracked = dispatch.app_control().views().track_call(&id, &id, None);
        let method = tool_method(&dispatch);
        dispatch
            .invoke_user_app_view_call(
                "alice",
                &id,
                &binding,
                &method,
                serde_json::json!({"text":"pending"}),
                &mut tracked,
                ViewCaller::Agent(&caller),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_invocations())
            .sum::<u64>()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    state.owned.kernel_browser_host.revoke_agent(agent.id());
    grant(&state, &agent, &view);
    let result = tokio::time::timeout(Duration::from_secs(2), &mut call).await;
    if result.is_err() {
        call.abort();
        let _ = call.await;
    }
    let cancelled = tokio::time::timeout(Duration::from_secs(2), async {
        while observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_cancellations())
            .sum::<u64>()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    cleanup_worker(&state).await;
    assert!(observations.lock().unwrap().iter().all(|o| o.was_reaped()));
    assert!(
        matches!(result, Ok(Ok(Err(ref error))) if error.code == "AGENT_APP_NOT_GRANTED"),
        "pending reply must wake on grant revocation: {result:?}"
    );
    assert!(cancelled, "the worker receives Cancel");
}

/// An agent's call runs with the person's authority over routing only while the
/// call the person approved is in progress.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_agent_call_is_approved_until_the_call_ends() {
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        observations,
        _cleanup,
    } = prepare(Mode::ToolStall);
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait_worker(&state).await;
    let dispatch = state.clone();
    let caller = agent.clone();
    let id = view.clone();
    let call = tokio::spawn(async move {
        let mut tracked = dispatch.app_control().views().track_call(&id, &id, None);
        let method = tool_method(&dispatch);
        dispatch
            .invoke_user_app_view_call(
                "alice",
                &id,
                &binding,
                &method,
                serde_json::json!({"text":"approved"}),
                &mut tracked,
                ViewCaller::ApprovedAgent(&caller),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_invocations())
            .sum::<u64>()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(state.app_control().approved_operations().len(), 1);
    state.owned.kernel_browser_host.revoke_agent(agent.id());
    grant(&state, &agent, &view);
    let _ = tokio::time::timeout(Duration::from_secs(2), call).await;
    assert_eq!(state.app_control().approved_operations().len(), 0);
    cleanup_worker(&state).await;
}

/// MP-08/MP-11: SQLite queue checks retain the document and the exact grant
/// without taking its mutex recursively while an enqueue commit holds it.
#[tokio::test]
async fn mp11_app_view_budget_keeps_document_and_grant_cancellation() {
    for close_document in [false, true] {
        let ViewFixture {
            state,
            agent,
            view,
            _cleanup,
            ..
        } = prepare(Mode::ToolEcho);
        let grant_epoch = state
            .owned
            .kernel_browser_host
            .run_fence("alice", agent.id());
        let mut tracked = state.app_control().views().track_call(&view, &view, None);
        tracked.retain_run_fence(grant_epoch.clone());
        let budget = tracked.operation_budget();
        grant_epoch.commit(|| budget.check()).unwrap().unwrap();
        if close_document {
            state.app_control().views().forget_session(&view);
        } else {
            state.owned.kernel_browser_host.revoke_agent(agent.id());
            grant(&state, &agent, &view);
            assert!(
                grant_epoch.commit(|| ()).is_err(),
                "regrant cannot revive the old epoch"
            );
        }
        assert_eq!(
            budget.check(),
            Err(crate::runtime::app_operation_budget::AppOperationStopped::Cancelled)
        );
    }
}

// MP-08/MP-10/MP-11 review #1001 P1: installation revocation is independent of the retained browser grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mp11_app_installation_revoke_regrant_during_cold_lease_never_enqueues() {
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        observations,
        _cleanup,
    } = prepare(Mode::ToolEcho);
    let (entered, received) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    state
        .app_control()
        .lifecycle()
        .fixture_before_publication(Arc::new(move || {
            entered.send(()).unwrap();
            released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        }));
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    tokio::task::spawn_blocking(move || received.recv_timeout(Duration::from_secs(10)))
        .await
        .unwrap()
        .unwrap();
    let mut tracked = state.app_control().views().track_call(&view, &view, None);
    let method = tool_method(&state);
    let call = state.invoke_user_app_view_call(
        "alice",
        &view,
        &binding,
        &method,
        serde_json::json!({"text":"cold"}),
        &mut tracked,
        ViewCaller::Agent(&agent),
    );
    tokio::pin!(call);
    tokio::select! { biased;
        result = &mut call => panic!("call must await cold lease: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(100)) => {}
    }
    state
        .revoke_agent_extension(
            agent.id(),
            crate::extension::ExtensionKind::App,
            "installed",
            "alice",
        )
        .await
        .unwrap();
    state
        .grant_agent_extension(
            agent.id(),
            crate::extension::ExtensionGrant::app("installed"),
            "alice",
        )
        .await
        .unwrap();
    release.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), &mut call).await;
    cleanup_worker(&state).await;
    assert!(observations.lock().unwrap().iter().all(|o| o.was_reaped()));
    assert!(
        matches!(result, Ok(Err(ref error)) if error.code == "AGENT_APP_NOT_GRANTED"),
        "old admitted call must remain revoked: {result:?}"
    );
    assert_eq!(
        observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_invocations())
            .sum::<u64>(),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mp11_app_installation_revoke_regrant_cancels_a_pending_worker_reply() {
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        observations,
        _cleanup,
    } = prepare(Mode::ToolStall);
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait_worker(&state).await;
    let dispatch = state.clone();
    let caller = agent.clone();
    let id = view.clone();
    let mut call = tokio::spawn(async move {
        let mut tracked = dispatch.app_control().views().track_call(&id, &id, None);
        let method = tool_method(&dispatch);
        dispatch
            .invoke_user_app_view_call(
                "alice",
                &id,
                &binding,
                &method,
                serde_json::json!({"text":"pending"}),
                &mut tracked,
                ViewCaller::Agent(&caller),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_invocations())
            .sum::<u64>()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    state
        .revoke_agent_extension(
            agent.id(),
            crate::extension::ExtensionKind::App,
            "installed",
            "alice",
        )
        .await
        .unwrap();
    state
        .grant_agent_extension(
            agent.id(),
            crate::extension::ExtensionGrant::app("installed"),
            "alice",
        )
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), &mut call).await;
    if result.is_err() {
        call.abort();
        let _ = call.await;
    }
    let cancelled = tokio::time::timeout(Duration::from_secs(2), async {
        while observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_cancellations())
            .sum::<u64>()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    cleanup_worker(&state).await;
    assert!(observations.lock().unwrap().iter().all(|o| o.was_reaped()));
    assert!(
        matches!(result, Ok(Ok(Err(ref error))) if error.code == "AGENT_APP_NOT_GRANTED"),
        "pending reply must wake on grant revocation: {result:?}"
    );
    assert!(cancelled, "the worker receives Cancel");
}

#[tokio::test]
async fn execute_app_view_request_rejects_empty_session_inspect_for_non_terminal_caller() {
    let (state, _session, _cleanup) = fixture_for_owner_with_turn("alice", false);
    let request = LocalDaemonRequest::InspectAppView(crate::local::InspectAppViewRequest {
        session_id: String::new(),
        target_id: None,
    });
    let mut command =
        KernelCommand::from_local_request("inspect-non-terminal", None, None, &request);
    command.caller.user_id = Some("alice".into());
    command.caller.metaagent_id = Some("agent-1".into());
    assert!(!command.is_terminal_caller());

    let result = state
        .execute_app_view_request(&command, &request)
        .await
        .expect("InspectAppView must be handled");
    assert!(
        matches!(
            result,
            Err(DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted,
            })
        ),
        "handler-level InspectAppView guard must refuse empty session_id for non-terminal callers: {result:?}"
    );
}

#[path = "app_guest_consent_tests.rs"]
mod guest_consent_tests;
#[path = "app_host_concurrency_tests.rs"]
mod host_concurrency_tests;

/// Row 1176: an assistant holds no App grant; it calls in the person's view with the person's App
/// permissions (past the agent gates). The same agent without a grant and outside an assistant's
/// Room is refused, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_assistant_calls_the_persons_app_view_without_an_app_grant() {
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        observations: _,
        _cleanup,
    } = prepare(Mode::ToolEcho);
    let agent = state
        .owned
        .agent_store
        .revoke_extension(
            agent.id(),
            crate::extension::ExtensionKind::App,
            "installed",
        )
        .unwrap();
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait_worker(&state).await;
    let call = |caller: crate::agent::AgentInstance| {
        let (state, binding, view) = (state.clone(), binding.clone(), view.clone());
        async move {
            let mut tracked = state.app_control().views().track_call(&view, &view, None);
            let method = tool_method(&state);
            tokio::time::timeout(
                Duration::from_secs(5),
                state.invoke_user_app_view_call(
                    "alice",
                    &view,
                    &binding,
                    &method,
                    serde_json::json!({"text":"assistant"}),
                    &mut tracked,
                    ViewCaller::Agent(&caller),
                ),
            )
            .await
        }
    };
    let ordinary = call(agent.clone()).await;
    assert!(
        matches!(ordinary, Ok(Err(ref error)) if error.code == "AGENT_APP_NOT_GRANTED"),
        "{ordinary:?}"
    );
    {
        let mut sessions = state.owned.session_store.write();
        let mut room = sessions.get_session(agent.session_id()).unwrap();
        room.set_assistant(Some(crate::session::SessionAssistant::new(
            "Assistant".into(),
        )));
        sessions.restore_session(room);
    }
    let assistant = call(agent.clone()).await;
    cleanup_worker(&state).await;
    assert!(matches!(assistant, Ok(Ok(_))), "{assistant:?}");
}
