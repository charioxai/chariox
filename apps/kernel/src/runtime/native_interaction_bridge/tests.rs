// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::session::{RuntimeInteractionChoice, RuntimeInteractionLevel};

fn interaction(timeout_sec: Option<u64>) -> RuntimeInteraction {
    RuntimeInteraction::new(
        "interaction-1",
        "agent-1",
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        None,
        "Approve?",
        Vec::<RuntimeInteractionChoice>::new(),
        None,
        timeout_sec,
        None,
    )
}

#[test]
fn remote_response_timeout_outlives_the_user_interaction_deadline() {
    // The card's timeout, the longest the home holds it past that for the person at a provider
    // terminal, and the buffer for the answer to come back.
    let held = PROVIDER_TERMINAL_HOLD_LIMIT_SECS;
    assert_eq!(
        remote_native_interaction_response_timeout(&interaction(Some(300)), 60_000),
        Duration::from_secs(300 + held + 15)
    );
    assert_eq!(
        remote_native_interaction_response_timeout(&interaction(Some(5)), 60_000),
        Duration::from_secs(5 + held + 15)
    );
}

/// A leased child asks permission in its native-terminal parent's pane: the home holds the card
/// past its 300 s deadline, so the worker must still be waiting when the person answers late.
#[tokio::test(start_paused = true)]
async fn the_worker_keeps_waiting_while_the_home_holds_the_card() {
    let expires_at = tokio::time::Instant::now() + Duration::from_secs(300);
    let deadline = forwarding_deadline(expires_at);
    tokio::time::advance(Duration::from_secs(316)).await;
    assert!(
        tokio::time::Instant::now() < deadline,
        "a worker that gave up at the card's timeout plus the buffer loses a later answer"
    );
    tokio::time::advance(Duration::from_secs(PROVIDER_TERMINAL_HOLD_LIMIT_SECS - 300)).await;
    assert!(
            tokio::time::Instant::now() < deadline,
            "the home settles the card at the end of its hold: the worker is still there to receive that"
        );
    tokio::time::advance(deadline - tokio::time::Instant::now()).await;
    assert!(tokio::time::Instant::now() >= deadline);
}

fn ago(seconds: u64) -> Instant {
    Instant::now()
        .checked_sub(Duration::from_secs(seconds))
        .expect("the clock has run this long")
}

fn answered_decision(settled_ago: u64) -> ForwardedDecision {
    let (_sender, answer) =
        tokio::sync::watch::channel(Some(Ok(ProviderNativeInteractionResolution {
            status: "answered".into(),
            choice_id: Some("allow".into()),
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        })));
    ForwardedDecision {
        interaction: interaction(Some(300)),
        answer,
        settled_at: Some(ago(settled_ago)),
    }
}

/// A card the home held for half an hour and the person answered a minute ago: the worker's
/// retry after a lost reply must get that answer back, not open the permission again.
#[test]
fn an_answer_to_a_held_card_is_kept_for_the_retry_window_from_when_it_settled() {
    let key = |name: &str| {
        (
            "room".to_string(),
            "agent".to_string(),
            "lease".to_string(),
            "run".to_string(),
            name.to_string(),
        )
    };
    let mut decisions = HashMap::new();
    decisions.insert(key("held-then-answered"), answered_decision(60));
    decisions.insert(key("answered-long-ago"), answered_decision(700));
    decisions.insert(key("answered-just-now"), answered_decision(5));
    prune_forwarded_decisions(&mut decisions);
    let mut kept = decisions
        .keys()
        .map(|key| key.4.clone())
        .collect::<Vec<_>>();
    kept.sort();
    assert_eq!(kept, ["answered-just-now", "held-then-answered"]);
}

#[tokio::test(start_paused = true)]
async fn forwarded_interaction_restates_the_remaining_budget_at_every_rebase() {
    let expires_at = tokio::time::Instant::now() + Duration::from_secs(300);
    let mut forwarded = interaction(Some(300)).with_decision_expiry(expires_at);
    assert_eq!(forwarded.timeout_sec(), Some(300));
    tokio::time::advance(Duration::from_secs(40)).await;
    assert_eq!(forwarded.timeout_sec(), Some(300));
    forwarded.rebase_decision_budget();
    assert_eq!(forwarded.timeout_sec(), Some(260));
    tokio::time::advance(Duration::from_millis(259_500)).await;
    forwarded.rebase_decision_budget();
    assert_eq!(forwarded.timeout_sec(), Some(1));
    let mut open_ended = interaction(None);
    open_ended.rebase_decision_budget();
    assert_eq!(open_ended.timeout_sec(), None);
}

#[test]
fn only_transport_failures_repeat_a_forwarded_interaction() {
    let relay = |retryable| DaemonError::RelayTransport {
        operation: "read temporary relay peer response",
        code: "transport_error".into(),
        message: "relay hiccup".into(),
        retryable,
    };
    let local = |operation| DaemonError::LocalTransport {
        operation,
        message: "timed out waiting for relay peer response after 60000ms".into(),
    };
    assert!(remote_native_interaction_forward_is_retryable(&relay(true)));
    assert!(remote_native_interaction_forward_is_retryable(&local(
        "read temporary relay peer response"
    )));
    assert!(!remote_native_interaction_forward_is_retryable(&relay(
        false
    )));
    assert!(!remote_native_interaction_forward_is_retryable(&local(
        "provider_native_interaction_bridge"
    )));
}

#[test]
fn remote_response_timeout_uses_relay_default_without_interaction_deadline() {
    assert_eq!(
        remote_native_interaction_response_timeout(&interaction(None), 42_000),
        Duration::from_secs(42)
    );
}

#[tokio::test]
async fn native_interaction_bridge_releases_runtime_after_last_router_drops() {
    let config = crate::config::DaemonConfig::for_tests();
    let app = Arc::new(tokio::sync::Mutex::new(
        crate::app::DaemonApp::bootstrap(config.clone()).unwrap(),
    ));
    let weak_app = Arc::downgrade(&app);
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app, 1);
    let clone = router.clone();
    assert!(crate::app::DaemonApp::bootstrap(config.clone()).is_err());
    drop(router);
    assert!(weak_app.upgrade().is_some());
    assert!(crate::app::DaemonApp::bootstrap(config.clone()).is_err());
    drop(clone);
    assert!(
        weak_app.upgrade().is_none(),
        "permission bridge must not retain its own runtime"
    );
    assert!(crate::app::DaemonApp::bootstrap(config).is_ok());
}

async fn permission_queue_fixture() -> (
    crate::runtime::router::CommandRouter,
    String,
    String,
    std::path::PathBuf,
) {
    let root = crate::test_support::test_workspace_root().join(format!(
        "native-permission-queue-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut app =
        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let worktree = root.to_string_lossy().into_owned();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            &worktree, &worktree,
        ))
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    (router, session.id().into(), agent.id().into(), root)
}

fn queued_permission(id: &str, agent: &str, timeout: u64) -> RuntimeInteraction {
    RuntimeInteraction::new(
        id,
        agent,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some("Approve documentation fetch?".into()),
        "Fetch the requested public documentation",
        vec![
            RuntimeInteractionChoice::new("allow", "Allow once", "allow", None),
            RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
        ],
        None,
        Some(timeout),
        Some("deny".into()),
    )
}

#[tokio::test]
async fn native_permission_queue_waits_for_the_existing_subject_decision() {
    let (router, session, agent, root) = permission_queue_fixture().await;
    let state = router.runtime_state();
    let first_id = format!("native-queue-{session}-first");
    let second_id = format!("native-queue-{session}-second");
    let first = state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session,
            queued_permission(&first_id, &agent, 10),
        )
        .await
        .unwrap();
    let pending_state = state.clone();
    let pending_session = session.clone();
    let pending_second_id = second_id.clone();
    let second_task = tokio::spawn(async move {
        request_runtime_interaction_with_timeout(
            &pending_state,
            &pending_session,
            queued_permission(&pending_second_id, &agent, 5),
            "native_permission_queue_test",
            None,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !second_task.is_finished(),
        "MP-10/MP-11 parallel permission must wait for the current decision"
    );
    state
        .resolve_runtime_interaction(&session, &first_id, "allow", None)
        .await
        .unwrap();
    assert_eq!(first.await.unwrap().choice_id.as_deref(), Some("allow"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if state
            .resolve_runtime_interaction(&session, &second_id, "deny", None)
            .await
            .is_ok()
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let resolution = second_task.await.unwrap().unwrap();
    assert_eq!(resolution.choice_id.as_deref(), Some("deny"));
    std::fs::remove_dir_all(root).unwrap();
}

/// A Room whose top agent a provider terminal runs, with a Chariox-run sub-agent below it.
async fn native_terminal_fixture() -> (
    crate::runtime::router::CommandRouter,
    String,
    String,
    String,
    std::path::PathBuf,
) {
    let root = crate::test_support::test_workspace_root().join(format!(
        "native-permission-terminal-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut app =
        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let worktree = root.to_string_lossy().into_owned();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            &worktree, &worktree,
        ))
        .unwrap();
    let (session, parent) = (session.id().to_string(), agent.id().to_string());
    let child = format!("child-{:016x}", rand::random::<u64>());
    let mut child_agent = crate::agent::AgentInstance::new(
        child.clone(),
        "child",
        session.clone(),
        None,
        "dev-stub",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 1, 1, 1),
    );
    child_agent.set_parent_agent(Some(crate::agent::AgentRef::local(parent.clone())));
    app.agents_mut().restore_agent(child_agent);
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &session,
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(&parent)
            .with_client_interface(crate::provider::ProviderClientInterface::NativeTui),
        )
        .unwrap();
    app.update_provider_run_projection(run);
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    (router, session, parent, child, root)
}

fn wait_for_permission(
    state: &KernelRuntimeState,
    session: &str,
    id: &str,
    agent: &str,
    hold_limit: Duration,
) -> tokio::task::JoinHandle<Result<ProviderNativeInteractionResolution, DaemonError>> {
    let (state, session, id, agent) = (
        state.clone(),
        session.to_owned(),
        id.to_owned(),
        agent.to_owned(),
    );
    tokio::spawn(async move {
        request_runtime_interaction_holding(
            &state,
            &session,
            queued_permission(&id, &agent, 1),
            "native_permission_terminal_test",
            None,
            None,
            hold_limit,
        )
        .await
    })
}

#[tokio::test]
async fn a_permission_card_has_no_deadline_while_a_provider_terminal_runs_its_pane() {
    let (router, session, parent, _child, root) = native_terminal_fixture().await;
    let state = router.runtime_state();
    let id = format!("native-terminal-{session}");
    let waiting = wait_for_permission(&state, &session, &id, &parent, PROVIDER_TERMINAL_HOLD_LIMIT);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !waiting.is_finished(),
        "the person at the provider terminal answers; the 1 s deadline does not deny for them"
    );
    state
        .resolve_runtime_interaction(&session, &id, "allow", None)
        .await
        .unwrap();
    let resolution = waiting.await.unwrap().unwrap();
    assert_eq!(resolution.choice_id.as_deref(), Some("allow"));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_sub_agent_card_shown_in_a_provider_terminal_pane_waits_for_its_person() {
    let (router, session, parent, child, root) = native_terminal_fixture().await;
    let state = router.runtime_state();
    let id = format!("native-terminal-child-{session}");
    let waiting = wait_for_permission(&state, &session, &id, &child, PROVIDER_TERMINAL_HOLD_LIMIT);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let shown_in = state
        .list_session_health_snapshots()
        .into_iter()
        .find(|room| room.id() == session)
        .unwrap()
        .active_interactions()
        .iter()
        .find(|interaction| interaction.id() == id)
        .and_then(|interaction| interaction.shown_in_agent_id().map(str::to_owned));
    assert_eq!(
        shown_in.as_deref(),
        Some(parent.as_str()),
        "the child's card shows in its top parent's pane"
    );
    assert!(
            !waiting.is_finished(),
            "the parent's provider terminal holds the card its pane shows, though the child runs in Chariox"
        );
    state
        .resolve_runtime_interaction(&session, &id, "deny", None)
        .await
        .unwrap();
    assert_eq!(
        waiting.await.unwrap().unwrap().choice_id.as_deref(),
        Some("deny")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_held_card_is_settled_by_the_kernel_once_the_hold_limit_passes() {
    let (router, session, parent, _child, root) = native_terminal_fixture().await;
    let state = router.runtime_state();
    let id = format!("native-terminal-limit-{session}");
    // 1 s deadline + 1 s hold stands in for the 300 s timeout and the 23 h hold: the provider's
    // handler outwaits both, so the kernel's settlement is what it reads.
    let waiting = wait_for_permission(&state, &session, &id, &parent, Duration::from_secs(1));
    let resolution = tokio::time::timeout(Duration::from_secs(6), waiting)
        .await
        .expect("the kernel settles a held card at the hold limit; no card waits for nobody")
        .unwrap()
        .unwrap();
    assert_eq!(resolution.choice_id.as_deref(), Some("deny"));
    assert!(!state
        .list_session_health_snapshots()
        .into_iter()
        .find(|room| room.id() == session)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|interaction| interaction.id() == id));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_claude_permission_hook_outwaits_every_card_the_kernel_holds() {
    let handler = include_str!("../../../base/src/provider/claude/native_tui_hook.mjs");
    let wait_ms = crate::provider::CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS * 1000;
    assert!(handler.contains(&format!(r#"const deadline = input.tool_name === "AskUserQuestion" ? Infinity : Date.now() + {wait_ms}"#)));
    assert!(
        Duration::from_millis(wait_ms)
            > PROVIDER_TERMINAL_HOLD_LIMIT
                + Duration::from_secs(crate::provider::CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS)
                + REMOTE_NATIVE_INTERACTION_RESPONSE_BUFFER,
        "the hook still waits when the kernel settles a held card"
    );
}

#[tokio::test]
async fn native_permission_queue_counts_waiting_time_against_its_deadline() {
    let (router, session, agent, root) = permission_queue_fixture().await;
    let state = router.runtime_state();
    let first_id = format!("native-queue-{session}-first");
    let second_id = format!("native-queue-{session}-second");
    let _first = state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session,
            queued_permission(&first_id, &agent, 10),
        )
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let resolution = request_runtime_interaction_with_timeout(
        &state,
        &session,
        queued_permission(&second_id, &agent, 1),
        "native_permission_queue_test",
        None,
    )
    .await
    .unwrap();
    assert_eq!(resolution.status, "timed_out");
    assert!(started.elapsed() < Duration::from_millis(1500));
    state
        .resolve_runtime_interaction(&session, &first_id, "deny", None)
        .await
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_permission_queue_cancellation_keeps_the_existing_decision() {
    let (router, session, agent, root) = permission_queue_fixture().await;
    let state = router.runtime_state();
    let shared = format!("shared-{agent}");
    let first = state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session,
            queued_permission(&shared, &agent, 10),
        )
        .await
        .unwrap();
    let waiting_state = state.clone();
    let waiting_session = session.clone();
    let waiting_shared = shared.clone();
    let waiting = tokio::spawn(async move {
        request_runtime_interaction_with_timeout(
            &waiting_state,
            &waiting_session,
            queued_permission(&waiting_shared, &agent, 5),
            "native_permission_queue_test",
            None,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    tokio::task::yield_now().await;
    state
        .resolve_runtime_interaction(&session, &shared, "allow", None)
        .await
        .unwrap();
    assert_eq!(first.await.unwrap().choice_id.as_deref(), Some("allow"));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_permission_queue_does_not_retry_foreign_session_admission() {
    let (router, session, agent, root) = permission_queue_fixture().await;
    let state = router.runtime_state();
    let started = tokio::time::Instant::now();
    let result = request_runtime_interaction_with_timeout(
        &state,
        &format!("{session}-foreign"),
        queued_permission("foreign", &agent, 30),
        "native_permission_queue_test",
        None,
    )
    .await;
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_millis(500));
    std::fs::remove_dir_all(root).unwrap();
}
