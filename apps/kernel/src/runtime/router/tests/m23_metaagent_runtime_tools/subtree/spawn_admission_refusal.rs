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
use crate::local::{
    AgentTranscriptEntryKind, AgentTranscriptEntryStatus, AgentTranscriptPeek, AgentTree,
    AgentTreeState, GetSessionHistoryOutlineRequest, ListDescendantsRequest,
    PeekAgentTranscriptRequest, SessionHistoryOutlineAgent, SessionHistoryOutlineTurnLifecycle,
};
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
    let catalog_request = crate::local::GetProviderCatalogRequest {
        provider: Some("codex".to_string()),
        account_profiles: std::collections::BTreeMap::from([(
            "codex".to_string(),
            profile.profile_id.clone(),
        )]),
        ..Default::default()
    };
    let cache_key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(
        crate::session::DEFAULT_LOCAL_USER_ID,
        &catalog_request,
    );
    app.provider_catalog_projection_store().update_scoped(
        &cache_key,
        crate::provider::OpenCodeProviderCatalog {
            all: vec![crate::provider::OpenCodeProviderInfo {
                id: "codex".to_string(),
                name: "Codex".to_string(),
                remote_machine_aliases: Vec::new(),
                models: std::collections::BTreeMap::from([(
                    "gpt-5.4".to_string(),
                    crate::provider::OpenCodeProviderModel {
                        id: "gpt-5.4".to_string(),
                        name: "GPT-5.4".to_string(),
                        status: "active".to_string(),
                        limit: None,
                        variants: std::collections::BTreeMap::new(),
                        aliases: Vec::new(),
                        service_tiers: Vec::new(),
                        default_service_tier: None,
                    },
                )]),
            }],
            default: std::collections::BTreeMap::from([(
                "codex".to_string(),
                "gpt-5.4".to_string(),
            )]),
            connected: vec!["codex".to_string()],
        },
    );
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

async fn read_outline(
    router: &CommandRouter,
    room: &str,
    agent_id: &str,
) -> SessionHistoryOutlineAgent {
    let request = LocalDaemonRequest::GetSessionHistoryOutline(GetSessionHistoryOutlineRequest {
        session_id: room.to_owned(),
        agent_ids: Some(vec![agent_id.to_owned()]),
        latest_prompt_count: None,
        cursor: None,
        after_sequence: None,
        include_prefetched_content: true,
    });
    match router
        .dispatch(
            KernelCommand::from_local_request("outline-read", None, None, &request),
            request,
        )
        .await
        .unwrap()
    {
        LocalDaemonResponse::SessionHistoryOutline { mut agents } => {
            assert_eq!(agents.len(), 1, "expected 1 outline agent: {agents:?}");
            agents.remove(0)
        }
        other => panic!("expected SessionHistoryOutline, got {other:?}"),
    }
}

async fn peek_transcript(
    router: &CommandRouter,
    room: &str,
    agent_id: &str,
) -> AgentTranscriptPeek {
    let request = LocalDaemonRequest::PeekAgentTranscript(PeekAgentTranscriptRequest {
        session_id: room.to_owned(),
        agent_id: agent_id.to_owned(),
        limit: None,
        before: None,
    });
    match router
        .dispatch(
            KernelCommand::from_local_request("peek-read", None, None, &request),
            request,
        )
        .await
        .unwrap()
    {
        LocalDaemonResponse::AgentTranscriptPeek { peek } => peek,
        other => panic!("expected AgentTranscriptPeek, got {other:?}"),
    }
}

fn assert_refused_transcript_visible(
    outline: &SessionHistoryOutlineAgent,
    peek: &AgentTranscriptPeek,
    expected_prompt: &str,
    expected_account_label: &str,
) {
    assert_eq!(
        outline.turns.len(),
        1,
        "GetSessionHistoryOutline must return 1 failed turn: {outline:?}"
    );
    let turn = &outline.turns[0];
    assert_eq!(
        turn.lifecycle,
        SessionHistoryOutlineTurnLifecycle::Failed,
        "{turn:?}"
    );
    assert_eq!(
        turn.outcome.as_ref().map(|outcome| outcome.kind),
        Some(TurnOutcomeKind::UsageLimit),
        "{turn:?}"
    );
    assert_eq!(
        turn.user_prompt.entry.text.trim(),
        expected_prompt,
        "{turn:?}"
    );
    assert!(
        turn.blobs.iter().any(|blob| {
            blob.kind == crate::history::SessionHistoryEntryKind::ProviderError
                && blob.summary.contains(expected_account_label)
                && blob
                    .summary
                    .contains("usage allowance and credits are exhausted")
        }),
        "turn blobs must include ProviderError with refusal summary: {turn:?}"
    );
    let prefetched = outline
        .prefetched_blobs
        .as_deref()
        .expect("include_prefetched_content must populate prefetched_blobs");
    assert!(
        prefetched.iter().any(|page| {
            page.entries.iter().any(|entry| {
                entry.entry.kind == crate::history::SessionHistoryEntryKind::ProviderError
                    && entry.entry.text.contains(expected_account_label)
                    && entry
                        .entry
                        .text
                        .contains("usage allowance and credits are exhausted")
            })
        }),
        "prefetched_blobs must include full ProviderError failure notice: {prefetched:?}"
    );

    assert!(
        peek.entries.iter().any(|entry| {
            entry.kind == AgentTranscriptEntryKind::Prompt
                && entry.status == AgentTranscriptEntryStatus::Failed
                && entry.title == expected_prompt
        }),
        "PeekAgentTranscript must include failed prompt row: {peek:?}"
    );
    assert!(
        peek.entries.iter().any(|entry| {
            entry.kind == AgentTranscriptEntryKind::Error
                && entry.title.contains(expected_account_label)
                && entry.title.contains("usage allowance and credits")
        }),
        "PeekAgentTranscript must include ProviderError failure notice: {peek:?}"
    );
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

                let recovered_outline = read_outline(&router, &room, &sub_id).await;
                assert!(
                    recovered_outline.turns.len() >= 2,
                    "refused and recovered turns should both be visible: {recovered_outline:?}"
                );
                assert_eq!(
                    recovered_outline.turns[0].lifecycle,
                    SessionHistoryOutlineTurnLifecycle::Failed,
                    "earlier refused attempt must stay failed: {recovered_outline:?}"
                );
                assert_eq!(
                    recovered_outline.turns[0]
                        .outcome
                        .as_ref()
                        .map(|outcome| outcome.kind),
                    Some(TurnOutcomeKind::UsageLimit),
                    "earlier refused attempt must keep its UsageLimit outcome after recovery: {recovered_outline:?}"
                );
                let latest_turn = recovered_outline.turns.last().expect("latest turn");
                assert_eq!(
                    latest_turn.lifecycle,
                    SessionHistoryOutlineTurnLifecycle::Completed,
                    "{latest_turn:?}"
                );
            });
            drop(env);
        })
        .expect("test thread should spawn")
        .join()
        .expect("test thread should not panic");
}

#[test]
fn refused_spawn_prompt_is_visible_in_outline_and_peek_before_and_after_restart() {
    std::thread::Builder::new()
        .name("row-564-outline-and-peek".to_string())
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
            let env = TestMetaRuntimeEnv::new("row-564-outline-and-peek");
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

            let (room, sub_id) = executor().block_on(async {
                let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
                let (session, parent) = crate::app::KernelSessionService::new(&mut app)
                    .create_session(CreateSessionRequest::new(
                        workspace.to_string_lossy(),
                        workspace.to_string_lossy(),
                    ))
                    .unwrap();
                let profile_id =
                    register_exhausted_codex_profile(&mut app, "Exhausted account 564");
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
                assert!(!spawned.ok, "exhausted account must refuse spawn: {spawned:?}");

                let tree = read_tree(&router, session.id(), parent.id()).await;
                let node = tree
                    .nodes
                    .iter()
                    .find(|node| node.alias.as_deref() == Some("sub564"))
                    .expect("sub564 should exist in ListDescendants");

                let outline = read_outline(&router, session.id(), &node.agent_id).await;
                let peek = peek_transcript(&router, session.id(), &node.agent_id).await;
                assert_refused_transcript_visible(
                    &outline,
                    &peek,
                    "Reply with ok",
                    "Exhausted account 564",
                );

                (session.id().to_owned(), node.agent_id.clone())
            });

            // Restart kernel and verify GetSessionHistoryOutline and PeekAgentTranscript still
            // show the failed turn and ProviderError failure notice from durable history.
            executor().block_on(async {
                let app = DaemonApp::bootstrap(config).unwrap();
                let app = Arc::new(Mutex::new(app));
                let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                let outline = read_outline(&router, &room, &sub_id).await;
                let peek = peek_transcript(&router, &room, &sub_id).await;
                assert_refused_transcript_visible(
                    &outline,
                    &peek,
                    "Reply with ok",
                    "Exhausted account 564",
                );
            });
            drop(env);
        })
        .expect("test thread should spawn")
        .join()
        .expect("test thread should not panic");
}

#[test]
fn subsequent_inbox_admission_refusal_projects_new_failed_turn_without_polluting_prior_turn() {
    std::thread::Builder::new()
        .name("row-564-subsequent-inbox-refusal".to_string())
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
            let env = TestMetaRuntimeEnv::new("row-564-subsequent-inbox-refusal");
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

            let (room, parent_id, sub_id) = executor().block_on(async {
                let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
                let (session, parent) = crate::app::KernelSessionService::new(&mut app)
                    .create_session(CreateSessionRequest::new(
                        workspace.to_string_lossy(),
                        workspace.to_string_lossy(),
                    ))
                    .unwrap();
                let owner = session.owner_user_id().to_owned();
                let codex_profile = app
                    .provider_account_profile_registry()
                    .get(&owner, "codex", "default")
                    .expect("default codex profile should exist")
                    .profile_id;
                app.provider_account_profile_registry()
                    .mark_logged_out(&owner, "codex", &codex_profile)
                    .expect("default codex profile should mark logged out");
                let app = Arc::new(Mutex::new(app));
                let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                let parent_token = launch(&app, session.id(), parent.id()).await;

                let spawned = router
                    .dispatch_authenticated_runtime_tool_call(
                        &parent_token,
                        "chariox.room.run_command",
                        serde_json::json!({
                            "command": "agent spawn sub564 --provider dev-stub --task \"First completed turn\""
                        }),
                    )
                    .await
                    .unwrap();
                assert!(spawned.ok, "working dev-stub spawn must succeed: {spawned:?}");

                let tree = read_tree(&router, session.id(), parent.id()).await;
                let sub_id = tree
                    .nodes
                    .iter()
                    .find(|node| node.alias.as_deref() == Some("sub564"))
                    .expect("sub564 should exist in ListDescendants")
                    .agent_id
                    .clone();
                router
                    .runtime_state
                    .end_agent_turn_for_tests(session.id(), &sub_id, false)
                    .await
                    .expect("first turn should settle completed");

                let update =
                    LocalDaemonRequest::UpdateAgentProfile(crate::local::UpdateAgentProfileRequest {
                        session_id: session.id().to_owned(),
                        agent_id: sub_id.clone(),
                        provider: Some("codex".to_string()),
                        account_profile: Some(codex_profile),
                        model: None,
                        effort: None,
                        clear_effort: true,
                        service_tier: None,
                        clear_service_tier: true,
                        reason: None,
                    });
                router
                    .dispatch(
                        KernelCommand::from_local_request("switch-sub564-codex", None, None, &update),
                        update,
                    )
                    .await
                    .unwrap();

                let now = crate::session::unix_epoch_ms();
                let store = app.lock().await.durable_state_store();
                store
                    .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                        owner,
                        room: session.id().to_owned(),
                        agent: parent.id().to_owned(),
                        prompt: "parent-inbox-turn".into(),
                        run: None,
                        now,
                    })
                    .unwrap();
                store
                    .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Send {
                        task: "parent-inbox-turn".into(),
                        prompt: "parent-inbox-turn".into(),
                        event: crate::durable_state::agent_lifecycle::InboxEvent {
                            sequence: 0,
                            room_id: session.id().to_owned(),
                            agent_id: sub_id.clone(),
                            source_id: parent.id().to_owned(),
                            occurrence_id: "inbox-refusal-follow-up".into(),
                            kind: "message".into(),
                            payload: serde_json::json!({
                                "message": "Follow up on logged-out account"
                            }),
                            urgent: true,
                            reply_requested: true,
                            state: "pending".into(),
                            prompt_id: None,
                            target_prompt_id: None,
                            provider_run_id: None,
                            arrived_at_ms: None,
                            attempted_at_ms: None,
                            submit_epoch: None,
                            resumed_at_ms: None,
                        },
                    })
                    .unwrap();

                let err = router
                    .runtime_state
                    .deliver_agent_inbox_for_test(session.id(), &sub_id)
                    .await
                    .expect_err("logged-out inbox delivery must refuse admission");
                assert!(
                    matches!(
                        err,
                        crate::error::DaemonError::ProviderProfileRefused {
                            reason: crate::error::ProviderProfileRefusal::Unauthenticated,
                            ..
                        }
                    ),
                    "expected unauthenticated refusal, got {err}"
                );

                let assert_two_turns = |tree: &AgentTree,
                                        outline: &SessionHistoryOutlineAgent,
                                        peek: &AgentTranscriptPeek| {
                    let node = tree
                        .nodes
                        .iter()
                        .find(|node| node.agent_id == sub_id)
                        .expect("sub564 should exist in ListDescendants");
                    assert_eq!(node.state, AgentTreeState::Error, "{node:?}");
                    assert_eq!(
                        node.outcome,
                        Some(TurnOutcomeKind::SignInRequired),
                        "{node:?}"
                    );
                    assert!(
                        node.reason
                            .as_deref()
                            .unwrap_or_default()
                            .contains("not authenticated"),
                        "{node:?}"
                    );
                    assert_eq!(tree.totals.live, 0, "{:?}", tree.totals);
                    assert_eq!(tree.totals.running, 0, "{:?}", tree.totals);

                    assert_eq!(
                        outline.turns.len(),
                        2,
                        "outline must keep turn 1 and add failed turn 2 separately: {outline:?}"
                    );
                    assert_eq!(
                        outline.turns[0].lifecycle,
                        SessionHistoryOutlineTurnLifecycle::Completed,
                        "prior turn must stay Completed: {outline:?}"
                    );
                    assert_eq!(
                        outline.turns[0].user_prompt.entry.text.trim(),
                        "First completed turn",
                        "{:?}",
                        outline.turns[0]
                    );
                    assert!(
                        outline.turns[0]
                            .blobs
                            .iter()
                            .all(|blob| blob.kind != crate::history::SessionHistoryEntryKind::ProviderError),
                        "subsequent inbox refusal must not pollute prior turn: {:?}",
                        outline.turns[0]
                    );

                    assert_eq!(
                        outline.turns[1].lifecycle,
                        SessionHistoryOutlineTurnLifecycle::Failed,
                        "refused inbox prompt must project as its own Failed turn: {:?}",
                        outline.turns[1]
                    );
                    assert_eq!(
                        outline.turns[1]
                            .outcome
                            .as_ref()
                            .map(|outcome| outcome.kind),
                        Some(TurnOutcomeKind::SignInRequired),
                        "{:?}",
                        outline.turns[1]
                    );
                    assert!(
                        outline.turns[1]
                            .user_prompt
                            .entry
                            .text
                            .contains("Follow up on logged-out account"),
                        "{:?}",
                        outline.turns[1]
                    );
                    assert!(
                        outline.turns[1].blobs.iter().any(|blob| {
                            blob.kind == crate::history::SessionHistoryEntryKind::ProviderError
                                && blob.summary.contains("not authenticated")
                        }),
                        "turn 2 blobs must carry ProviderError refusal summary: {:?}",
                        outline.turns[1]
                    );
                    let prefetched = outline
                        .prefetched_blobs
                        .as_deref()
                        .expect("include_prefetched_content must populate prefetched_blobs");
                    assert!(
                        prefetched.iter().any(|page| {
                            page.entries.iter().any(|entry| {
                                entry.entry.kind
                                    == crate::history::SessionHistoryEntryKind::ProviderError
                                    && entry.entry.text.contains("not authenticated")
                            })
                        }),
                        "prefetched_blobs must include turn 2 ProviderError text: {prefetched:?}"
                    );
                    assert!(
                        peek.entries.iter().any(|entry| {
                            entry.kind == AgentTranscriptEntryKind::Prompt
                                && entry.status == AgentTranscriptEntryStatus::Failed
                                && entry.title.starts_with("Inbox: 1 new event")
                        }),
                        "PeekAgentTranscript must include the failed inbox prompt: {peek:?}"
                    );
                    assert!(
                        peek.entries.iter().any(|entry| {
                            entry.kind == AgentTranscriptEntryKind::Error
                                && entry.title.contains("not authenticated")
                        }),
                        "PeekAgentTranscript must surface the refused inbox notice: {peek:?}"
                    );
                };

                let tree = read_tree(&router, session.id(), parent.id()).await;
                let outline = read_outline(&router, session.id(), &sub_id).await;
                let peek = peek_transcript(&router, session.id(), &sub_id).await;
                assert_two_turns(&tree, &outline, &peek);

                (session.id().to_owned(), parent.id().to_owned(), sub_id)
            });

            // Restart kernel and confirm both turns remain cleanly separated in durable history.
            executor().block_on(async {
                let app = DaemonApp::bootstrap(config).unwrap();
                let app = Arc::new(Mutex::new(app));
                let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                let tree = read_tree(&router, &room, &parent_id).await;
                let outline = read_outline(&router, &room, &sub_id).await;
                let peek = peek_transcript(&router, &room, &sub_id).await;
                let node = tree
                    .nodes
                    .iter()
                    .find(|node| node.agent_id == sub_id)
                    .expect("sub564 should survive restart");
                assert_eq!(node.state, AgentTreeState::Error, "{node:?}");
                assert_eq!(
                    node.outcome,
                    Some(TurnOutcomeKind::SignInRequired),
                    "{node:?}"
                );
                assert_eq!(outline.turns.len(), 2, "{outline:?}");
                assert_eq!(
                    outline.turns[0].lifecycle,
                    SessionHistoryOutlineTurnLifecycle::Completed
                );
                assert!(outline.turns[0]
                    .blobs
                    .iter()
                    .all(|blob| blob.kind != crate::history::SessionHistoryEntryKind::ProviderError));
                assert_eq!(
                    outline.turns[1].lifecycle,
                    SessionHistoryOutlineTurnLifecycle::Failed
                );
                assert!(peek.entries.iter().any(|entry| {
                    entry.kind == AgentTranscriptEntryKind::Prompt
                        && entry.status == AgentTranscriptEntryStatus::Failed
                        && entry.title.starts_with("Inbox: 1 new event")
                }));
                assert!(peek.entries.iter().any(|entry| {
                    entry.kind == AgentTranscriptEntryKind::Error
                        && entry.title.contains("not authenticated")
                }));
            });
            drop(env);
        })
        .expect("test thread should spawn")
        .join()
        .expect("test thread should not panic");
}
