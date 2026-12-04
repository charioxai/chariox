//! Row 564: when a sub-agent's first prompt is refused at admission (e.g. an exhausted Codex
//! account), the sub-agent enters `error` with its typed `TurnOutcome` and public reason in
//! `ListDescendants`, `get_session_agent`, and its transcript, survives kernel restart, and
//! clears cleanly once a subsequent turn succeeds.
use super::*;
use crate::account_profile::{
    ProviderAccountAuthState, ProviderAccountUsageAvailability, ProviderAccountUsageMeter,
    ProviderAccountUsageMeterKind, ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
    ProviderAccountUsageSnapshot,
};
use crate::local::{AgentTree, AgentTreeState, ListDescendantsRequest};
use crate::provider::TurnOutcomeKind;

fn register_exhausted_codex_profile(app: &mut DaemonApp, label: &str) -> String {
    let profile = app
        .provider_account_profile_registry()
        .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "codex", label)
        .expect("exhausted account profile should register");
    let now_ms = crate::session::unix_epoch_ms();
    app.provider_account_profile_registry()
        .update_observation(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &profile.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            Some(ProviderAccountUsageSnapshot {
                profile_id: profile.profile_id.clone(),
                provider: "codex".to_string(),
                availability: ProviderAccountUsageAvailability::Available,
                meters: vec![
                    ProviderAccountUsageMeter {
                        meter_id: "weekly".to_string(),
                        label: "Monthly".to_string(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::RollingLimit,
                        scope: ProviderAccountUsageMeterScope::Plan,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: None,
                        resets_at_ms: Some(now_ms + 60_000),
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "test".to_string(),
                        observed_at_ms: now_ms,
                    },
                    ProviderAccountUsageMeter {
                        meter_id: "credits".to_string(),
                        label: "Credits".to_string(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::CreditBalance,
                        scope: ProviderAccountUsageMeterScope::Plan,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: None,
                        resets_at_ms: Some(now_ms + 60_000),
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "test".to_string(),
                        observed_at_ms: now_ms,
                    },
                ],
                observed_at_ms: Some(now_ms),
                source: "test".to_string(),
                management_url: None,
            }),
        )
        .expect("exhausted account observation should persist");
    profile.profile_id
}

async fn read_tree(router: &CommandRouter, room: &str, root: &str) -> AgentTree {
    let request = LocalDaemonRequest::ListDescendants(ListDescendantsRequest {
        session_id: room.to_owned(),
        agent_id: root.to_owned(),
    });
    match router
        .dispatch(
            KernelCommand::from_local_request("tree-read", None, None, &request),
            request,
        )
        .await
        .unwrap()
    {
        LocalDaemonResponse::AgentTree { tree } => tree,
        other => panic!("expected AgentTree, got {other:?}"),
    }
}

#[test]
fn spawn_with_exhausted_codex_account_reports_error_and_reason_in_tree_and_survives_restart() {
    std::thread::Builder::new()
        .name("row-564-spawn-admission-refusal".to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let executor = || {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_stack_size(64 * 1024 * 1024)
                    .enable_all()
                    .build()
                    .expect("test runtime should build")
            };
            let env = TestMetaRuntimeEnv::new("row-564-spawn-admission-refusal");
            let workspace = env.root.join("workspace");
            std::fs::create_dir_all(&workspace).unwrap();
            let mut config =
                DaemonConfig::for_tests().with_session_history_root(env.root.join("history"));
            config.room_agent_tools = true;
            config.user_config.state.path = Some(env.root.join("state.db").display().to_string());
            config.user_config.history.operational.path =
                Some(env.root.join("events.db").display().to_string());
            config.user_config.credential_vault.path =
                env.root.join("vault.json").display().to_string();

            let (room, parent_id, sub_id, profile_id) = executor().block_on(async {
            let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
            let (session, parent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    workspace.to_string_lossy(),
                    workspace.to_string_lossy(),
                ))
                .unwrap();
            let profile_id = register_exhausted_codex_profile(&mut app, "Copied account 30fea6f9");
            let app = Arc::new(Mutex::new(app));
            let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
            let parent_token = launch(&app, session.id(), parent.id()).await;

            let spawned = router
                .dispatch_authenticated_runtime_tool_call(
                    &parent_token,
                    "chariox.room.run_command",
                    serde_json::json!({
                        "command": format!(
                            "agent spawn sub564 --provider codex --account-profile {profile_id} --task \"Reply with ok\""
                        )
                    }),
                )
                .await
                .unwrap();
            assert!(
                !spawned.ok,
                "exhausted account must refuse first prompt: {spawned:?}"
            );
            let err = spawned.payload["error"].as_str().unwrap_or_default();
            assert!(
                err.contains("usage allowance and credits are exhausted"),
                "unexpected spawn error: {err}"
            );

            let tree = read_tree(&router, session.id(), parent.id()).await;
            let node = tree
                .nodes
                .iter()
                .find(|node| node.alias.as_deref() == Some("sub564"))
                .expect("sub564 should exist in ListDescendants");
            assert_eq!(node.state, AgentTreeState::Error, "{node:?}");
            assert_eq!(node.outcome, Some(TurnOutcomeKind::UsageLimit), "{node:?}");
            let reason = node.reason.as_deref().unwrap_or_default();
            assert!(
                reason.contains("Copied account 30fea6f9")
                    && reason.contains("usage allowance and credits are exhausted"),
                "expected public refusal reason in ListDescendants, got: {node:?}"
            );
            assert_eq!(tree.totals.running, 0, "{:?}", tree.totals);
            assert_eq!(tree.totals.live, 0, "{:?}", tree.totals);

            let inspected = router
                .dispatch_authenticated_runtime_tool_call(
                    &parent_token,
                    crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                    serde_json::json!({"agent": "@sub564"}),
                )
                .await
                .unwrap();
            assert!(inspected.ok, "{inspected:?}");
            assert_eq!(
                inspected.payload["agent"]["state"], "error",
                "{inspected:?}"
            );
            assert_eq!(
                inspected.payload["agent"]["failure"]["outcome"]["kind"], "usage_limit",
                "{inspected:?}"
            );
            assert!(
                inspected.payload["agent"]["failure"]["outcome"]["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("usage allowance and credits are exhausted"),
                "{inspected:?}"
            );

            let history = router
                .operational_history_store
                .load_session_history_entries(session.id(), Some(&node.agent_id))
                .unwrap();
            assert!(
                history.iter().any(|entry| {
                    entry.kind == crate::history::SessionHistoryEntryKind::ProviderError
                        && entry
                            .text
                            .contains("usage allowance and credits are exhausted")
                }),
                "sub564 transcript should show the refusal notice: {history:?}"
            );

            // Retrying start_spawn_prompt while the account is still exhausted must still fail
            // rather than returning Ok(()) because of the failed settlement event.
            let (_, sub_agent) = router
                .runtime_state
                .session_agent_snapshot(session.id(), &node.agent_id)
                .unwrap();
            let retry_err = router
                .runtime_state
                .start_spawn_prompt(&sub_agent, "parent", "Reply with ok".to_string())
                .await
                .expect_err("retry with still-exhausted account must still fail");
            assert!(
                retry_err
                    .to_string()
                    .contains("usage allowance and credits are exhausted"),
                "{retry_err}"
            );

            (
                session.id().to_owned(),
                parent.id().to_owned(),
                node.agent_id.clone(),
                profile_id,
            )
            });

            // Restart the kernel without an explicit snapshot: ListDescendants must still show
            // error and the refusal reason from durable operational history.
            executor().block_on(async {
                let app = DaemonApp::bootstrap(config).unwrap();
                let app = Arc::new(Mutex::new(app));
                let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                let restarted_tree = read_tree(&router, &room, &parent_id).await;
                let node = restarted_tree
                    .nodes
                    .iter()
                    .find(|node| node.agent_id == sub_id)
                    .expect("sub564 should survive restart");
                assert_eq!(node.state, AgentTreeState::Error, "{node:?}");
                assert_eq!(node.outcome, Some(TurnOutcomeKind::UsageLimit), "{node:?}");
                assert!(
                    node.reason
                        .as_deref()
                        .unwrap_or_default()
                        .contains("usage allowance and credits are exhausted"),
                    "reason must survive kernel restart: {node:?}"
                );
                assert_eq!(restarted_tree.totals.running, 0);
                assert_eq!(restarted_tree.totals.live, 0);

                // Switching the sub-agent to a working provider and settling a new turn clears the error.
                let update =
                    LocalDaemonRequest::UpdateAgentProfile(crate::local::UpdateAgentProfileRequest {
                        session_id: room.clone(),
                        agent_id: sub_id.clone(),
                        provider: Some("dev-stub".to_string()),
                        account_profile: None,
                        model: None,
                        effort: None,
                        clear_effort: true,
                        service_tier: None,
                        clear_service_tier: true,
                        reason: None,
                    });
                router
                    .dispatch(
                        KernelCommand::from_local_request("fix-sub564", None, None, &update),
                        update,
                    )
                    .await
                    .unwrap();
                let (_, sub_agent) = router
                    .runtime_state
                    .session_agent_snapshot(&room, &sub_id)
                    .unwrap();
                router
                    .runtime_state
                    .start_spawn_prompt(&sub_agent, "parent", "Reply with ok".to_string())
                    .await
                    .expect("retry after switching to a working provider must succeed");
                router
                    .runtime_state
                    .end_agent_turn_for_tests(&room, &sub_id, false)
                    .await
                    .unwrap();
                let recovered_tree = read_tree(&router, &room, &parent_id).await;
                let recovered = recovered_tree
                    .nodes
                    .iter()
                    .find(|node| node.agent_id == sub_id)
                    .expect("sub564 should remain in tree after recovery");
                assert_eq!(recovered.state, AgentTreeState::Idle, "{recovered:?}");
                assert_eq!(
                    recovered.outcome,
                    Some(TurnOutcomeKind::Completed),
                    "{recovered:?}"
                );
                assert_eq!(recovered.reason, None, "{recovered:?}");
                assert!(!profile_id.is_empty());
            });
            drop(env);
        })
        .expect("test thread should spawn")
        .join()
        .expect("test thread should not panic");
}
