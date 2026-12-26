use super::*;

#[test]
fn usage_snapshot_reads_accounts_without_private_profile_fields() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let profile = harness.with_app_mut(|app| {
        app.provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Usage account",
            )
            .unwrap()
    });
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "GetProviderUsageSnapshot": {}
    }))
    .expect("public usage snapshot request must be supported");
    let response = harness.dispatch(request).expect("usage read succeeds");
    let value = serde_json::to_value(response).unwrap();
    let accounts = value["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap();
    let account = accounts
        .iter()
        .find(|a| a["profile_id"] == profile.profile_id)
        .unwrap();
    assert_eq!(account["label"], "Usage account");
    assert_eq!(account["usage"]["availability"], "unavailable");
    assert!(account["usage"].get("meters").is_none());
    assert_eq!(
        account
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            "account_id",
            "auth_state",
            "label",
            "profile_id",
            "provider",
            "services",
            "usage"
        ]
    );
}

#[test]
fn usage_snapshot_scopes_agent_context_and_route_to_the_requested_agent() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-snapshot");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "GetAgentUsageSnapshot": { "session_id": session.id(), "agent_id": agent.id() }
    }))
    .expect("agent usage snapshot request must be supported");
    let response = serde_json::to_value(harness.dispatch(request).unwrap()).unwrap();
    let snapshot = &response["AgentUsageSnapshot"]["snapshot"];
    assert_eq!(snapshot["agent_id"], agent.id());
    assert_eq!(snapshot["session_id"], session.id());
    assert_eq!(snapshot["models"], serde_json::json!([]));
    assert!(
        snapshot.get("context").is_none(),
        "no context estimate before a provider reports it"
    );
    assert_eq!(snapshot["route"]["target"], session.host_daemon_id());
    assert!(snapshot["route"].get("via").is_none());
}

#[test]
fn usage_snapshot_preserves_observed_windows_credits_and_account_ownership() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let now = crate::session::unix_epoch_ms();
    let expected = serde_json::json!({
        "profile_id": "assigned-by-registry", "provider": "codex", "availability": "available",
        "source": "codex.account.rateLimits", "observed_at_ms": now,
        "meters": [
            {"meter_id":"primary", "label":"5-hour", "kind":"rolling_limit", "scope":"account", "used_percent":0.0, "window_duration_minutes":300, "resets_at_ms":now+1000, "state":"healthy", "source":"codex.account.rateLimits", "observed_at_ms":now},
            {"meter_id":"secondary", "label":"Weekly", "kind":"rolling_limit", "scope":"account", "used_percent":42.0, "window_duration_minutes":10080, "resets_at_ms":now+2000, "state":"healthy", "source":"codex.account.rateLimits", "observed_at_ms":now},
            {"meter_id":"credits", "label":"Credits", "kind":"credit_balance", "scope":"account", "remaining":0.0, "unit":"credits", "state":"exhausted", "source":"codex.account.rateLimits", "observed_at_ms":now}
        ]
    });
    let profile = harness.with_app_mut(|app| {
        let registry = app.provider_account_profile_registry();
        let owned = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Owned usage",
            )
            .unwrap();
        registry
            .create_managed("foreign-owner", "codex", "Private account")
            .unwrap();
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &owned.profile_id,
                serde_json::from_value(expected.clone()).unwrap(),
            )
            .unwrap()
    });
    let response = harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap();
    let LocalDaemonResponse::ProviderUsageSnapshot { accounts } = response else {
        panic!("expected usage snapshot")
    };
    assert!(accounts
        .iter()
        .all(|account| account.label != "Private account"));
    let account = accounts
        .iter()
        .find(|account| account.profile_id == profile.profile_id)
        .unwrap();
    let mut expected = expected;
    expected["profile_id"] = serde_json::json!(profile.profile_id);
    expected["management_url"] = serde_json::json!("https://chatgpt.com/codex/settings/usage");
    assert_eq!(serde_json::to_value(&account.usage).unwrap(), expected);
}

#[test]
fn usage_snapshot_uses_agent_projection_and_never_serializes_remote_credentials() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-snapshot-agent");
    let mut config = DaemonConfig::for_tests();
    config.machine_name_for_tests = Some("PR reviewer".into());
    let harness = LocalRouterTestHarness::with_config(config);
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness.with_app_mut(|app| {
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "leased:usage-run",
            session.id().into(),
            Some(agent.id().into()),
            "codex".into(),
        );
        run.set_usage(crate::provider::ProviderRunTokenUsage {
            context_tokens: Some(500),
            context_window: Some(2000),
            ..Default::default()
        });
        app.provider_run_projection_store().update(run);
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "review-worker".into(),
                    worker_machine_id: "review-machine".into(),
                    execution_lease_id: "private-lease".into(),
                    leased_agent_id: "private-worker-agent".into(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: Some("fixture-private-value".into()),
                    relay_peer_protocol_version: Some(195),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
    });
    let request = || {
        LocalDaemonRequest::GetAgentUsageSnapshot(crate::local::GetAgentUsageSnapshotRequest {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
        })
    };
    let response = serde_json::to_value(harness.dispatch(request()).unwrap()).unwrap();
    let snapshot = &response["AgentUsageSnapshot"]["snapshot"];
    assert_eq!(snapshot["context"]["used_tokens"], 500);
    assert_eq!(snapshot["context"]["limit_tokens"], 2000);
    assert_eq!(snapshot["route"]["target"], "review-worker");
    assert_eq!(snapshot["route"]["via"], "PR reviewer");
    assert!(!response.to_string().contains("fixture-private-value"));
    assert_eq!(snapshot["route"].as_object().unwrap().len(), 4);
    let wrong =
        LocalDaemonRequest::GetAgentUsageSnapshot(crate::local::GetAgentUsageSnapshotRequest {
            session_id: session.id().into(),
            agent_id: "unknown-agent".into(),
        });
    assert!(harness.dispatch(wrong).is_err());
}

#[test]
fn account_usage_requests_stay_bounded_during_a_tick_with_a_busy_provider_service() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let profile = harness.with_app_mut(|app| {
        let registry = app.provider_account_profile_registry();
        let profile = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Busy service",
            )
            .unwrap();
        let now = crate::session::unix_epoch_ms();
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                serde_json::from_value(serde_json::json!({
                    "profile_id": profile.profile_id, "provider": "codex",
                    "availability": "available", "source": "provider", "observed_at_ms": now,
                    "meters": [{"meter_id": "primary", "label": "5-hour",
                        "kind": "rolling_limit", "scope": "account", "used_percent": 42.0,
                        "state": "healthy", "source": "provider", "observed_at_ms": now}]
                }))
                .unwrap(),
            )
            .unwrap()
    });
    for request in [
        LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ),
        LocalDaemonRequest::ListProviderAccountProfiles(
            crate::local::api::ListProviderAccountProfilesRequest {
                provider: Some("codex".into()),
            },
        ),
    ] {
        let providers = harness.with_app(|app| app.providers().clone());
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _unrelated_provider_operation = providers.write();
            locked_tx.send(()).unwrap();
            // Release even on the broken path so the test fails without hanging.
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(8));
        });
        locked_rx.recv().unwrap();
        let refresher = harness.runtime_state().provider_usage_refresher().clone();
        let (ticked_tx, ticked_rx) = std::sync::mpsc::channel();
        let tick = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(refresher.refresh_due());
            ticked_tx.send(()).unwrap();
        });
        let tick_finished = ticked_rx.recv_timeout(std::time::Duration::from_secs(1));
        let started = std::time::Instant::now();
        let response = harness.dispatch(request);
        let elapsed = started.elapsed();
        let _ = release_tx.send(());
        holder.join().unwrap();
        tick.join().unwrap();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "account usage request waited {elapsed:?} behind the provider service"
        );
        assert!(
            tick_finished.is_ok(),
            "scheduler tick waited for the provider service"
        );
        let value = serde_json::to_value(response.unwrap()).unwrap();
        assert!(value.to_string().contains(&profile.profile_id));
        assert!(value.to_string().contains("42.0"));
    }
}

#[test]
fn usage_snapshot_answers_from_the_projection_while_the_provider_service_is_busy() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-snapshot-busy-provider");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    let providers = harness.with_app_mut(|app| {
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "leased:busy-provider-run",
            session.id().into(),
            Some(agent.id().into()),
            "codex".into(),
        );
        run.set_usage(crate::provider::ProviderRunTokenUsage {
            context_tokens: Some(1200),
            context_window: Some(4000),
            ..Default::default()
        });
        app.provider_run_projection_store().update(run);
        app.providers().clone()
    });
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let holder = {
        let release = std::sync::Arc::clone(&release);
        std::thread::spawn(move || {
            let _unrelated_provider_operation = providers.read();
            locked_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !release.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        })
    };
    locked_rx.recv().unwrap();
    let started = std::time::Instant::now();
    let response = harness.dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
        crate::local::GetAgentUsageSnapshotRequest {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
        },
    ));
    let answered_in = started.elapsed();
    release.store(true, std::sync::atomic::Ordering::SeqCst);
    holder.join().unwrap();
    assert!(
        answered_in < std::time::Duration::from_secs(1),
        "usage read waited {answered_in:?} for an unrelated provider operation"
    );
    let response = serde_json::to_value(response.unwrap()).unwrap();
    let snapshot = &response["AgentUsageSnapshot"]["snapshot"];
    assert_eq!(snapshot["agent_id"], agent.id());
    assert_eq!(snapshot["context"]["used_tokens"], 1200);
    assert_eq!(snapshot["context"]["limit_tokens"], 4000);
}

#[test]
fn usage_snapshot_omits_unconfigured_defaults_and_reports_account_status() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let profile = harness.with_app_mut(|app| {
        app.provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Unlinked Claude",
            )
            .unwrap()
    });
    let value = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
                crate::local::GetProviderUsageSnapshotRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let accounts = value["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap();
    assert_eq!(
        accounts.len(),
        1,
        "empty native default profiles are not linked accounts"
    );
    assert_eq!(accounts[0]["auth_state"], "unknown");
    assert!(accounts[0]["account_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert_eq!(accounts[0]["profile_id"], profile.profile_id);
    assert!(accounts[0].get("services").is_some());
}

#[test]
fn usage_snapshot_projects_claude_identity_without_private_profile_fields() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let profile = harness.with_app_mut(|app| {
        let registry = app.provider_account_profile_registry();
        let profile = registry
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Work")
            .unwrap();
        registry
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("work@example.test".into()),
                Some("pro".into()),
                None,
                None,
            )
            .unwrap()
    });
    let response = harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap();
    let value = serde_json::to_value(response).unwrap();
    let account = value["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["profile_id"] == profile.profile_id)
        .unwrap();
    assert_eq!(account["identity_summary"], "work@example.test");
    assert_eq!(
        account
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec![
            "account_id",
            "auth_state",
            "identity_summary",
            "label",
            "profile_id",
            "provider",
            "services",
            "usage"
        ]
    );
}

#[test]
fn model_usage_report_prices_cached_tokens_and_marks_unpriced_models() {
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("model-usage-report");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    let usage = |model: &str, input, output| ModelTurnUsage {
        model: model.into(),
        tokens: ModelTokenCounts {
            input_tokens: input,
            output_tokens: output,
            cached_input_tokens: 20,
            cache_write_input_tokens: 30,
        },
    };
    harness.with_app_mut(|app| {
        let store = app.operational_history_store();
        for (prompt, rows) in [
            ("prompt-1", vec![usage("claude-haiku-5-5", 100, 10)]),
            ("prompt-1", vec![usage("claude-haiku-5-5", 100, 10)]),
            ("prompt-1", vec![usage("claude-haiku-5-5", 80, 5)]),
            (
                "prompt-2",
                vec![
                    usage("claude-haiku-5-5", 100, 10),
                    usage("unpriced-model", 100, 10),
                ],
            ),
        ] {
            store
                .save_model_usage(session.id(), agent.id(), prompt, "run", "claude", &rows)
                .unwrap();
        }
        store
            .save_model_usage(
                session.id(),
                "other-agent",
                "prompt-2",
                "run",
                "claude",
                &[usage("claude-haiku-5-5", 100, 10)],
            )
            .unwrap();
    });
    let response = harness
        .dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
            crate::local::GetAgentUsageSnapshotRequest {
                session_id: session.id().into(),
                agent_id: agent.id().into(),
            },
        ))
        .unwrap();
    let reported =
        &serde_json::to_value(response).unwrap()["AgentUsageSnapshot"]["snapshot"]["models"];
    assert_eq!(
        reported,
        &serde_json::json!([
            {
                "provider": "claude", "model": "claude-haiku-5-5",
                "input_tokens": 200, "output_tokens": 20, "cached_input_tokens": 40,
                "cache_write_input_tokens": 60, "api_equivalent_nanodollars": "27900"
            },
            {
                "provider": "claude", "model": "unpriced-model",
                "input_tokens": 100, "output_tokens": 10, "cached_input_tokens": 20,
                "cache_write_input_tokens": 30, "api_equivalent_nanodollars": null
            }
        ])
    );
}

#[test]
fn claude_model_usage_replays_do_not_rewind_the_session_baseline() {
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    harness.with_app_mut(|app| {
        let store = app.operational_history_store();
        let report = |prompt: &str, run: &str, input_tokens: u64| {
            store
                .save_claude_model_usage(
                    "room",
                    "agent",
                    prompt,
                    run,
                    "native-session",
                    &[ModelTurnUsage {
                        model: "claude-haiku-5-5".into(),
                        tokens: ModelTokenCounts {
                            input_tokens,
                            output_tokens: input_tokens / 5,
                            cached_input_tokens: input_tokens / 10,
                            cache_write_input_tokens: input_tokens / 20,
                        },
                    }],
                )
                .unwrap();
        };
        report("first", "original", 100);
        report("second", "original", 250);
        report("first", "original", 100);
        report("third", "resumed", 300);
        report("fourth", "resumed", 60);
        let delta = |prompt, run| {
            let usage = store
                .turn_model_usage("room", "agent", prompt, run)
                .unwrap();
            assert_eq!(usage.len(), 1);
            usage[0].tokens
        };
        assert_eq!(delta("second", "original").input_tokens, 150);
        assert_eq!(
            delta("third", "resumed"),
            ModelTokenCounts {
                input_tokens: 50,
                output_tokens: 10,
                cached_input_tokens: 5,
                cache_write_input_tokens: 3,
            }
        );
        assert_eq!(delta("fourth", "resumed").input_tokens, 60);
        assert_eq!(
            store.agent_model_usage("room", "agent").unwrap()[0].input_tokens,
            360
        );
    });
}

#[test]
fn row534_subscription_agent_and_account_summary_report_percent_burn_rate_and_tokens() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-row534-sub");
    let harness = LocalRouterTestHarness::new();
    let now = crate::session::unix_epoch_ms();
    let t0 = now.saturating_sub(30 * 60_000);
    let resets = now + 4 * 3_600_000;
    let profile = harness.with_app_mut(|app| {
        let profile = app
            .provider_account_profile_registry()
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Pro Sub")
            .unwrap();
        let sample = |pct: f64, at: u64| ProviderAccountUsageSnapshot {
            profile_id: profile.profile_id.clone(),
            provider: "claude".into(),
            availability: ProviderAccountUsageAvailability::Available,
            meters: vec![ProviderAccountUsageMeter {
                meter_id: "session_5h".into(),
                label: "5-hour window".into(),
                service_id: None,
                kind: ProviderAccountUsageMeterKind::RollingLimit,
                scope: ProviderAccountUsageMeterScope::Account,
                used_percent: Some(pct),
                used: None,
                remaining: None,
                total: None,
                unit: Some("percent".into()),
                window_duration_minutes: Some(300),
                resets_at_ms: Some(resets),
                state: ProviderAccountUsageMeterState::Healthy,
                source: "claude.native_usage".into(),
                observed_at_ms: at,
            }],
            observed_at_ms: Some(at),
            source: "claude.native_usage".into(),
            management_url: None,
        };
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                sample(10.0, t0),
            )
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                sample(18.0, now),
            )
            .unwrap();
        profile
    });

    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness.with_app_mut(|app| {
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-sonnet-5-5".into()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        app.operational_history_store()
            .save_model_usage_with_account(
                session.id(),
                agent.id(),
                "p1",
                "r1",
                "claude",
                Some(&profile.profile_id),
                t0 + 10 * 60_000,
                &[ModelTurnUsage {
                    model: "claude-sonnet-5-5".into(),
                    tokens: ModelTokenCounts {
                        input_tokens: 40_000,
                        output_tokens: 4_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                }],
            )
            .unwrap();
    });

    let agent_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    let consumption = &agent_resp["AgentUsageSnapshot"]["snapshot"]["consumption"];
    assert_eq!(consumption["unit_kind"], "subscription");
    assert_eq!(consumption["window_percent"], 8.0);
    assert!(consumption["window_percent_per_hour"].as_f64().unwrap() > 0.0);
    assert_eq!(consumption["total_tokens"], 44_000);
    assert!(consumption["tokens_per_hour"].as_u64().unwrap() > 0);

    let acct_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
                crate::local::GetProviderUsageSnapshotRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let acct = acct_resp["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["profile_id"] == profile.profile_id)
        .unwrap();
    assert_eq!(acct["summary"]["unit_kind"], "subscription");
    assert_eq!(acct["summary"]["used_percent"], 18.0);
    assert!(acct["summary"]["percent_per_hour"].as_f64().unwrap() >= 15.0);
    assert_eq!(acct["summary"]["total_tokens"], 44_000);
    let top_agents = acct["summary"]["top_agents"].as_array().unwrap();
    assert_eq!(top_agents.len(), 1);
    assert_eq!(top_agents[0]["agent_id"], agent.id());
    assert_eq!(top_agents[0]["share_percent"], 100.0);
    assert_eq!(top_agents[0]["window_percent"], 8.0);
}

#[test]
fn row534_credit_agent_reports_currency_cost_and_token_rate() {
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-row534-credit");
    let harness = LocalRouterTestHarness::new();
    let now = crate::session::unix_epoch_ms();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness.with_app_mut(|app| {
        app.operational_history_store()
            .save_model_usage_with_account(
                session.id(),
                agent.id(),
                "p1",
                "r1",
                "codex",
                Some("api-key-profile"),
                now.saturating_sub(15 * 60_000),
                &[ModelTurnUsage {
                    model: "gpt-6.2-sol".into(),
                    tokens: ModelTokenCounts {
                        input_tokens: 10_000,
                        output_tokens: 2_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                }],
            )
            .unwrap();
    });
    let resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    let consumption = &resp["AgentUsageSnapshot"]["snapshot"]["consumption"];
    assert_eq!(consumption["unit_kind"], "credit");
    assert_eq!(consumption["currency"], "USD");
    assert!(
        consumption["cost_nanodollars"]
            .as_str()
            .unwrap()
            .parse::<u128>()
            .unwrap()
            > 0
    );
    assert!(
        consumption["cost_nanodollars_per_hour"]
            .as_str()
            .unwrap()
            .parse::<u128>()
            .unwrap()
            > 0
    );
    assert_eq!(consumption["total_tokens"], 12_000);
}

#[test]
fn row534_get_agent_settings_self_resolves_calling_agent_and_refuses_non_agent() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-row534-self");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };

    // Human / non-agent caller gets a clear error for `self`.
    let non_agent = harness.dispatch(LocalDaemonRequest::GetAgentSettings(
        crate::local::GetAgentSettingsRequest {
            session_id: Some(session.id().into()),
            agent: "self".into(),
        },
    ));
    assert!(
        non_agent.is_err(),
        "non-agent caller should not resolve `self`"
    );

    // Agent caller (`caller.metaagent_id = Some(agent.id)`) resolves `self` cleanly.
    let resolved = harness
        .runtime_state()
        .read_agent_settings(
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some(agent.id()),
            crate::local::GetAgentSettingsRequest {
                session_id: None,
                agent: "self".into(),
            },
        )
        .unwrap();
    let LocalDaemonResponse::AgentSettings { agent: settings } = resolved else {
        panic!("expected AgentSettings");
    };
    assert_eq!(settings.id, agent.id());
    assert_eq!(settings.session_id, session.id());
}

#[test]
fn row534_idle_default_account_agent_retains_subscription_unit_kind() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-row534-default-idle");
    let harness = LocalRouterTestHarness::new();
    let now = crate::session::unix_epoch_ms();
    let t0 = now.saturating_sub(20 * 60_000);
    let resets = now + 4 * 3_600_000;
    let default_profile = harness.with_app_mut(|app| {
        let registry = app.provider_account_profile_registry();
        let profile = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Default Sub",
            )
            .unwrap();
        registry
            .set_default(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
            )
            .unwrap();
        let make_sample = |pct: f64, at: u64| ProviderAccountUsageSnapshot {
            profile_id: profile.profile_id.clone(),
            provider: "claude".into(),
            availability: ProviderAccountUsageAvailability::Available,
            meters: vec![ProviderAccountUsageMeter {
                meter_id: "session_5h".into(),
                label: "5-hour window".into(),
                service_id: None,
                kind: ProviderAccountUsageMeterKind::RollingLimit,
                scope: ProviderAccountUsageMeterScope::Account,
                used_percent: Some(pct),
                used: None,
                remaining: None,
                total: None,
                unit: Some("percent".into()),
                window_duration_minutes: Some(300),
                resets_at_ms: Some(resets),
                state: ProviderAccountUsageMeterState::Healthy,
                source: "claude.native_usage".into(),
                observed_at_ms: at,
            }],
            observed_at_ms: Some(at),
            source: "claude.native_usage".into(),
            management_url: None,
        };
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                make_sample(5.0, t0),
            )
            .unwrap();
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                make_sample(15.0, now),
            )
            .unwrap();
        profile
    });

    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness.with_app_mut(|app| {
        // Leave `account_profile` as `None` (ordinary default-account agent) with no live run.
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-sonnet-5-5".into()),
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        app.operational_history_store()
            .save_model_usage_with_account(
                session.id(),
                agent.id(),
                "p1",
                "r1",
                "claude",
                Some(&default_profile.profile_id),
                t0 + 10 * 60_000,
                &[ModelTurnUsage {
                    model: "claude-sonnet-5-5".into(),
                    tokens: ModelTokenCounts {
                        input_tokens: 20_000,
                        output_tokens: 2_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                }],
            )
            .unwrap();
    });

    let resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    let consumption = &resp["AgentUsageSnapshot"]["snapshot"]["consumption"];
    assert_eq!(consumption["unit_kind"], "subscription");
    assert_eq!(consumption["window_percent"], 10.0);
    assert_eq!(consumption["total_tokens"], 22_000);
}

#[test]
fn row534_account_usage_samples_isolate_provider_and_owner_with_same_profile_id() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };

    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let now = crate::session::unix_epoch_ms();
    let make = |provider: &str, pct: f64| ProviderAccountUsageSnapshot {
        profile_id: "default".into(),
        provider: provider.into(),
        availability: ProviderAccountUsageAvailability::Available,
        meters: vec![ProviderAccountUsageMeter {
            meter_id: "primary".into(),
            label: "5-hour".into(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::RollingLimit,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: Some(pct),
            used: None,
            remaining: None,
            total: None,
            unit: Some("percent".into()),
            window_duration_minutes: Some(300),
            resets_at_ms: Some(now + 3_600_000),
            state: ProviderAccountUsageMeterState::Healthy,
            source: "test".into(),
            observed_at_ms: now,
        }],
        observed_at_ms: Some(now),
        source: "test".into(),
        management_url: None,
    };
    harness.with_app(|app| {
        let store = app.operational_history_store();
        store
            .record_account_usage_snapshot("owner-a", &make("claude", 12.0))
            .unwrap();
        store
            .record_account_usage_snapshot("owner-a", &make("codex", 45.0))
            .unwrap();
        store
            .record_account_usage_snapshot("owner-b", &make("claude", 88.0))
            .unwrap();

        let a_claude = store
            .account_usage_samples("owner-a", "claude", "default")
            .unwrap();
        let a_codex = store
            .account_usage_samples("owner-a", "codex", "default")
            .unwrap();
        let b_claude = store
            .account_usage_samples("owner-b", "claude", "default")
            .unwrap();
        assert_eq!(a_claude.len(), 1);
        assert_eq!(a_claude[0].used_percent, Some(12.0));
        assert_eq!(a_codex.len(), 1);
        assert_eq!(a_codex[0].used_percent, Some(45.0));
        assert_eq!(b_claude.len(), 1);
        assert_eq!(b_claude[0].used_percent, Some(88.0));
    });
}

#[test]
fn row536_three_active_agents_provider_usage_snapshot_lists_top_agents_with_labels_and_sum() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-row536-top-agents");
    let harness = LocalRouterTestHarness::new();
    let now = crate::session::unix_epoch_ms();
    let t0 = now.saturating_sub(30 * 60_000);
    let resets = now + 4 * 3_600_000;
    let profile = harness.with_app_mut(|app| {
        let registry = app.provider_account_profile_registry();
        let profile = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Shared Pro",
            )
            .unwrap();
        let make = |pct: f64, at: u64| ProviderAccountUsageSnapshot {
            profile_id: profile.profile_id.clone(),
            provider: "claude".into(),
            availability: ProviderAccountUsageAvailability::Available,
            meters: vec![ProviderAccountUsageMeter {
                meter_id: "session_5h".into(),
                label: "5-hour window".into(),
                service_id: None,
                kind: ProviderAccountUsageMeterKind::RollingLimit,
                scope: ProviderAccountUsageMeterScope::Account,
                used_percent: Some(pct),
                used: None,
                remaining: None,
                total: None,
                unit: Some("percent".into()),
                window_duration_minutes: Some(300),
                resets_at_ms: Some(resets),
                state: ProviderAccountUsageMeterState::Healthy,
                source: "claude.native_usage".into(),
                observed_at_ms: at,
            }],
            observed_at_ms: Some(at),
            source: "claude.native_usage".into(),
            management_url: None,
        };
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                make(10.0, t0),
            )
            .unwrap();
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                make(40.0, now),
            )
            .unwrap();
        profile
    });

    let mut sessions = Vec::new();
    for (alias, agent_alias, input, output) in [
        ("RoomMid", "Builder", 30_000u64, 3_000u64),
        ("RoomTop", "Planner", 50_000u64, 5_000u64),
        ("RoomLow", "Reviewer", 20_000u64, 2_000u64),
    ] {
        let mut req = worktree.session_request();
        req.alias = Some(alias.into());
        let (session, agent) = match harness
            .dispatch(LocalDaemonRequest::CreateSession(req))
            .unwrap()
        {
            LocalDaemonResponse::SessionCreated {
                session,
                agent: Some(agent),
                ..
            } => (session, agent),
            _ => panic!("expected session"),
        };
        harness
            .dispatch(LocalDaemonRequest::AliasAgent(
                crate::local::AliasAgentRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                    alias: agent_alias.into(),
                },
            ))
            .unwrap();
        harness.with_app_mut(|app| {
            app.operational_history_store()
                .save_model_usage_with_account(
                    session.id(),
                    agent.id(),
                    "p1",
                    "r1",
                    "claude",
                    Some(&profile.profile_id),
                    t0 + 10 * 60_000,
                    &[ModelTurnUsage {
                        model: "claude-sonnet-5-5".into(),
                        tokens: ModelTokenCounts {
                            input_tokens: input,
                            output_tokens: output,
                            cached_input_tokens: 0,
                            cache_write_input_tokens: 0,
                        },
                    }],
                )
                .unwrap();
        });
        sessions.push((session, agent));
    }

    let acct_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
                crate::local::GetProviderUsageSnapshotRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let acct = acct_resp["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["profile_id"] == profile.profile_id)
        .unwrap();
    let top_agents = acct["summary"]["top_agents"].as_array().unwrap();
    assert_eq!(top_agents.len(), 3);
    assert_eq!(top_agents[0]["agent_label"], "Planner");
    assert_eq!(top_agents[0]["session_alias"], "roomtop");
    assert_eq!(top_agents[0]["share_percent"], 50.0);
    assert_eq!(top_agents[0]["window_percent"], 15.0);
    assert_eq!(top_agents[1]["agent_label"], "Builder");
    assert_eq!(top_agents[1]["share_percent"], 30.0);
    assert_eq!(top_agents[1]["window_percent"], 9.0);
    assert_eq!(top_agents[2]["agent_label"], "Reviewer");
    assert_eq!(top_agents[2]["share_percent"], 20.0);
    assert_eq!(top_agents[2]["window_percent"], 6.0);
    let _ = sessions;
}

#[test]
fn usage_snapshot_dispatch_offloads_sqlite_reads_off_async_worker() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("usage-snapshot-blocking");
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let worktree_path = worktree.path().to_string_lossy().to_string();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(&worktree_path, &worktree_path).with_alias("blocking"),
        )
        .expect("create session");
    let history = app.operational_history_store();
    let provider_runtime_lanes = app.provider_run_operation_lanes();
    let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity_and_provider_lanes(
            std::sync::Arc::clone(&app),
            16,
            provider_runtime_lanes,
        );

    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let released_holder = std::sync::Arc::clone(&released);
    let holder = std::thread::spawn(move || {
        let guards: Vec<_> = (0..4)
            .map(|_| history.lock_read_connection(None).unwrap())
            .collect();
        locked_tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        released_holder.store(true, std::sync::atomic::Ordering::Release);
        drop(guards);
    });
    locked_rx.recv().unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let request =
        LocalDaemonRequest::GetAgentUsageSnapshot(crate::local::GetAgentUsageSnapshotRequest {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
        });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "usage-snapshot-offload",
        None,
        None,
        &request,
    );
    let (dispatch_result, tick_ran_before_release) = rt.block_on(async {
        let released_tick = std::sync::Arc::clone(&released);
        let tick = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            !released_tick.load(std::sync::atomic::Ordering::Acquire)
        });
        let response = router.dispatch(command, request).await;
        let ran_before_release = tick.await.unwrap();
        (response, ran_before_release)
    });
    holder.join().unwrap();

    assert!(
        matches!(
            dispatch_result,
            Ok(LocalDaemonResponse::AgentUsageSnapshot { .. })
        ),
        "usage snapshot should succeed once read connections unlock: {dispatch_result:?}"
    );
    assert!(
        tick_ran_before_release,
        "GetAgentUsageSnapshot must offload synchronous SQLite reads via spawn_blocking so async tasks keep making progress"
    );
}

fn row537_subscription_usage_snapshot(
    provider: &str,
    profile_id: &str,
    used_percent: f64,
    observed_at_ms: u64,
    resets_at_ms: u64,
) -> crate::account_profile::ProviderAccountUsageSnapshot {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    ProviderAccountUsageSnapshot {
        profile_id: profile_id.into(),
        provider: provider.into(),
        availability: ProviderAccountUsageAvailability::Available,
        meters: vec![ProviderAccountUsageMeter {
            meter_id: "session_5h".into(),
            label: "5-hour window".into(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::RollingLimit,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: Some(used_percent),
            used: None,
            remaining: None,
            total: None,
            unit: Some("percent".into()),
            window_duration_minutes: Some(300),
            resets_at_ms: Some(resets_at_ms),
            state: ProviderAccountUsageMeterState::Healthy,
            source: "row537.test".into(),
            observed_at_ms,
        }],
        observed_at_ms: Some(observed_at_ms),
        source: "row537.test".into(),
        management_url: None,
    }
}

#[test]
fn row537_no_usage_notification_without_a_setting() {
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let worktree = crate::test_support::TestWorktree::new("row537-no-setting");
    let now_ms = crate::session::unix_epoch_ms();
    let t0 = now_ms - 30 * 60_000;
    let resets_at_ms = now_ms + 4 * 3_600_000;

    let profile = harness.with_app_mut(|app| {
        let p = app
            .provider_account_profile_registry()
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Quiet")
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &p.profile_id,
                row537_subscription_usage_snapshot("claude", &p.profile_id, 10.0, t0, resets_at_ms),
            )
            .unwrap();
        p
    });

    let req = worktree.session_request();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(req))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };

    harness.with_app_mut(|app| {
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-sonnet-5-5".into()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        app.operational_history_store()
            .save_model_usage_with_account(
                session.id(),
                agent.id(),
                "p1",
                "r1",
                "claude",
                Some(&profile.profile_id),
                t0 + 10 * 60_000,
                &[ModelTurnUsage {
                    model: "claude-sonnet-5-5".into(),
                    tokens: ModelTokenCounts {
                        input_tokens: 100_000,
                        output_tokens: 20_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                }],
            )
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "claude",
                    &profile.profile_id,
                    85.0,
                    now_ms,
                    resets_at_ms,
                ),
            )
            .unwrap();
    });

    let inbox = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(
                crate::local::GetPersonInboxRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    let cards = inbox["PersonInbox"]["cards"].as_array().unwrap();
    assert!(
        cards.is_empty(),
        "no usage notification may fire without a person-set rule; got {cards:?}"
    );
}

#[test]
fn row537_agent_rate_alert_notifies_once_in_inbox_and_clears_cleanly() {
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let worktree = crate::test_support::TestWorktree::new("row537-agent-rate");
    let now_ms = crate::session::unix_epoch_ms();
    let t0 = now_ms - 30 * 60_000;
    let resets_at_ms = now_ms + 4 * 3_600_000;

    let profile = harness.with_app_mut(|app| {
        let p = app
            .provider_account_profile_registry()
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Work")
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &p.profile_id,
                row537_subscription_usage_snapshot("claude", &p.profile_id, 10.0, t0, resets_at_ms),
            )
            .unwrap();
        p
    });

    let req = worktree.session_request();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(req))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness
        .dispatch(LocalDaemonRequest::AliasAgent(
            crate::local::AliasAgentRequest {
                session_id: session.id().into(),
                agent_id: agent.id().into(),
                alias: "Builder".into(),
            },
        ))
        .unwrap();
    harness.with_app_mut(|app| {
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-sonnet-5-5".into()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
    });

    // Set 5%/h while rate is still below threshold.
    let set_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::SetUsageAlert(
                crate::local::SetUsageAlertRequest {
                    target: crate::local::UsageAlertTarget::Agent {
                        session_id: session.id().into(),
                        agent_id: agent.id().into(),
                    },
                    unit: crate::local::UsageAlertUnit::PercentPerHour,
                    threshold: Some(5.0),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(set_resp["UsageAlertUpdated"]["rule"]["threshold"], 5.0);

    let snap = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        snap["AgentUsageSnapshot"]["snapshot"]["alert"]["threshold"],
        5.0
    );

    // No notice before crossing.
    let inbox_before = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(
                crate::local::GetPersonInboxRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    assert!(inbox_before["PersonInbox"]["cards"]
        .as_array()
        .unwrap()
        .is_empty());

    // Record work and push account delta +10% over 30 min (~20%/h >> 5%/h).
    harness.with_app_mut(|app| {
        app.operational_history_store()
            .save_model_usage_with_account(
                session.id(),
                agent.id(),
                "p1",
                "r1",
                "claude",
                Some(&profile.profile_id),
                t0 + 10 * 60_000,
                &[ModelTurnUsage {
                    model: "claude-sonnet-5-5".into(),
                    tokens: ModelTokenCounts {
                        input_tokens: 100_000,
                        output_tokens: 20_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                }],
            )
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "claude",
                    &profile.profile_id,
                    20.0,
                    now_ms - 5_000,
                    resets_at_ms,
                ),
            )
            .unwrap();
        // Second sample still well above 5%/h must NOT duplicate the notification.
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "claude",
                    &profile.profile_id,
                    24.0,
                    now_ms,
                    resets_at_ms,
                ),
            )
            .unwrap();
    });

    let inbox_after = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(
                crate::local::GetPersonInboxRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    let cards = inbox_after["PersonInbox"]["cards"].as_array().unwrap();
    assert_eq!(
        cards.len(),
        1,
        "expected exactly 1 notification, got {cards:?}"
    );
    assert_eq!(cards[0]["session_id"], session.id());
    let notice = &cards[0]["body"]["notice"];
    assert_eq!(notice["card_type"], "notify_person_notice_origin_agent");
    assert_eq!(notice["origin"], "agent");
    assert_eq!(notice["agent_id"], agent.id());
    assert_eq!(notice["title"], "Builder passed 5%/h");
    assert!(!notice["read"].as_bool().unwrap());

    // Clearing the rule removes alert from GetAgentUsageSnapshot.
    let cleared = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::SetUsageAlert(
                crate::local::SetUsageAlertRequest {
                    target: crate::local::UsageAlertTarget::Agent {
                        session_id: session.id().into(),
                        agent_id: agent.id().into(),
                    },
                    unit: crate::local::UsageAlertUnit::PercentPerHour,
                    threshold: None,
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert!(cleared["UsageAlertUpdated"]["rule"].is_null());
    let snap_after = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetAgentUsageSnapshot(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert!(snap_after["AgentUsageSnapshot"]["snapshot"]
        .get("alert")
        .is_none());
}

#[test]
fn row537_account_window_alert_notifies_once_rearms_and_validates() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let now_ms = crate::session::unix_epoch_ms();
    let resets_at_ms = now_ms + 4 * 3_600_000;

    let profile = harness.with_app_mut(|app| {
        let p = app
            .provider_account_profile_registry()
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "codex", "Team")
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &p.profile_id,
                row537_subscription_usage_snapshot(
                    "codex",
                    &p.profile_id,
                    20.0,
                    now_ms - 60_000,
                    resets_at_ms,
                ),
            )
            .unwrap();
        p
    });

    // Validation rejects <=0, >100% for window_percent, and mismatched target/unit.
    assert!(harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Account {
                    provider: "codex".into(),
                    profile_id: profile.profile_id.clone(),
                },
                unit: crate::local::UsageAlertUnit::WindowPercent,
                threshold: Some(0.0),
            },
        ))
        .is_err());
    assert!(harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Account {
                    provider: "codex".into(),
                    profile_id: profile.profile_id.clone(),
                },
                unit: crate::local::UsageAlertUnit::WindowPercent,
                threshold: Some(101.0),
            },
        ))
        .is_err());
    assert!(harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Account {
                    provider: "codex".into(),
                    profile_id: profile.profile_id.clone(),
                },
                unit: crate::local::UsageAlertUnit::PercentPerHour,
                threshold: Some(5.0),
            },
        ))
        .is_err());

    // Set 50% account window alert.
    harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Account {
                    provider: "codex".into(),
                    profile_id: profile.profile_id.clone(),
                },
                unit: crate::local::UsageAlertUnit::WindowPercent,
                threshold: Some(50.0),
            },
        ))
        .unwrap();

    let usage_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
                crate::local::GetProviderUsageSnapshotRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let acct = usage_resp["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["profile_id"] == profile.profile_id)
        .unwrap();
    assert_eq!(acct["alert"]["threshold"], 50.0);
    assert_eq!(acct["alert"]["unit"], "window_percent");

    // Cross 50% twice -> only 1 notification.
    harness.with_app_mut(|app| {
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "codex",
                    &profile.profile_id,
                    55.0,
                    now_ms - 30_000,
                    resets_at_ms,
                ),
            )
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "codex",
                    &profile.profile_id,
                    62.0,
                    now_ms - 20_000,
                    resets_at_ms,
                ),
            )
            .unwrap();
    });
    let inbox1 = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(
                crate::local::GetPersonInboxRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(inbox1["PersonInbox"]["cards"].as_array().unwrap().len(), 1);
    assert_eq!(
        inbox1["PersonInbox"]["cards"][0]["body"]["notice"]["title"],
        "Team passed 50%"
    );

    // Drop below 50% (window reset) and cross again -> re-arms and emits 1 more (total 2).
    harness.with_app_mut(|app| {
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "codex",
                    &profile.profile_id,
                    10.0,
                    now_ms - 10_000,
                    resets_at_ms,
                ),
            )
            .unwrap();
        app.provider_account_profile_registry()
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                row537_subscription_usage_snapshot(
                    "codex",
                    &profile.profile_id,
                    51.0,
                    now_ms,
                    resets_at_ms,
                ),
            )
            .unwrap();
    });
    let inbox2 = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(
                crate::local::GetPersonInboxRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(inbox2["PersonInbox"]["cards"].as_array().unwrap().len(), 2);
}

#[test]
fn row537_guest_cannot_set_or_see_owner_agent_alert_and_default_alias_canonicalizes() {
    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let worktree = crate::test_support::TestWorktree::new("row537-guest-and-default");
    let now_ms = crate::session::unix_epoch_ms();
    let resets_at_ms = now_ms + 4 * 3_600_000;

    let profile = harness.with_app_mut(|app| {
        let registry = app.provider_account_profile_registry();
        let p = registry
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "Primary")
            .unwrap();
        registry
            .set_default(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &p.profile_id,
            )
            .unwrap();
        registry
            .update_usage(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &p.profile_id,
                row537_subscription_usage_snapshot(
                    "claude",
                    &p.profile_id,
                    20.0,
                    now_ms,
                    resets_at_ms,
                ),
            )
            .unwrap();
        p
    });

    // Setting an account alert via "default" alias canonicalizes to profile.profile_id.
    let set_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::SetUsageAlert(
                crate::local::SetUsageAlertRequest {
                    target: crate::local::UsageAlertTarget::Account {
                        provider: "claude".into(),
                        profile_id: "default".into(),
                    },
                    unit: crate::local::UsageAlertUnit::WindowPercent,
                    threshold: Some(75.0),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        set_resp["UsageAlertUpdated"]["rule"]["target"]["profile_id"],
        profile.profile_id
    );
    let usage_resp = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
                crate::local::GetProviderUsageSnapshotRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let acct = usage_resp["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["profile_id"] == profile.profile_id)
        .unwrap();
    assert_eq!(acct["alert"]["threshold"], 75.0);

    // Clearing via "default" removes the canonicalized rule.
    harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Account {
                    provider: "claude".into(),
                    profile_id: "default".into(),
                },
                unit: crate::local::UsageAlertUnit::WindowPercent,
                threshold: None,
            },
        ))
        .unwrap();
    let usage_after = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
                crate::local::GetProviderUsageSnapshotRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let acct_after = usage_after["ProviderUsageSnapshot"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["profile_id"] == profile.profile_id)
        .unwrap();
    assert!(acct_after.get("alert").is_none());

    // Owner sets agent alert; a guest caller cannot change it and does not see it in snapshot.
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Agent {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
                unit: crate::local::UsageAlertUnit::PercentPerHour,
                threshold: Some(12.0),
            },
        ))
        .unwrap();
    assert!(harness
        .dispatch_as_user(
            "guest-user",
            LocalDaemonRequest::SetUsageAlert(crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Agent {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
                unit: crate::local::UsageAlertUnit::PercentPerHour,
                threshold: Some(99.0),
            }),
        )
        .is_err());
    let guest_snap = serde_json::to_value(
        harness
            .runtime_state()
            .agent_usage_snapshot_response(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
                &[],
                "guest-user",
            )
            .unwrap(),
    )
    .unwrap();
    assert!(
        guest_snap["AgentUsageSnapshot"]["snapshot"]
            .get("alert")
            .is_none(),
        "guest must not see Room owner's personal agent alert"
    );
    let owner_snap = serde_json::to_value(
        harness
            .runtime_state()
            .agent_usage_snapshot_response(
                crate::local::GetAgentUsageSnapshotRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
                &[],
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        owner_snap["AgentUsageSnapshot"]["snapshot"]["alert"]["threshold"],
        12.0
    );
}

#[test]
fn row537_registered_card_copy_and_optimistic_trigger_guard() {
    crate::test_support::isolated_env_test!();
    for key in [
        "usage_alert_agent_rate_title",
        "usage_alert_agent_rate_body",
        "usage_alert_account_window_title",
        "usage_alert_account_window_body",
        "usage_alert_account_spend_title",
        "usage_alert_account_spend_body",
    ] {
        assert!(
            crate::session::runtime_card_copy("notify_person_notice_origin_agent", key).is_some(),
            "missing registered card copy key {key}"
        );
    }

    let harness = LocalRouterTestHarness::new();
    let target = crate::local::UsageAlertTarget::Account {
        provider: "claude".into(),
        profile_id: "work".into(),
    };
    let durable = harness.runtime_state().durable_state_store().clone();
    let old_rule = durable
        .set_usage_alert_rule(
            "local",
            target.clone(),
            crate::local::UsageAlertUnit::WindowPercent,
            10.0,
            1000,
        )
        .unwrap();
    let new_rule = durable
        .set_usage_alert_rule(
            "local",
            target,
            crate::local::UsageAlertUnit::WindowPercent,
            90.0,
            2000,
        )
        .unwrap();
    assert!(
        !durable
            .try_trigger_usage_alert(&old_rule.rule_id, old_rule.updated_at_ms, 2500)
            .unwrap(),
        "stale evaluation holding old updated_at_ms must not trigger updated rule"
    );
    assert!(
        durable
            .try_trigger_usage_alert(&new_rule.rule_id, new_rule.updated_at_ms, 2500)
            .unwrap(),
        "current updated_at_ms triggers rule once"
    );
}

#[test]
fn row537_provider_alias_and_app_turn_evaluation_fire_registered_inbox_notices() {
    use crate::provider::{ModelTokenCounts, ModelTurnUsage};

    crate::test_support::isolated_env_test!();
    let harness = LocalRouterTestHarness::new();
    let worktree = crate::test_support::TestWorktree::new("row537-app-alias");
    let now = crate::session::unix_epoch_ms();
    let profile = harness.with_app_mut(|app| {
        app.provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Work Claude",
            )
            .unwrap()
    });
    let mut req = worktree.session_request();
    req.alias = Some("Leased".into());
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(req))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    harness.with_app_mut(|app| {
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude-headless",
                Some("claude-sonnet-4-6".into()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
    });
    harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Agent {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                },
                unit: crate::local::UsageAlertUnit::UsdPerHour,
                threshold: Some(1.0),
            },
        ))
        .unwrap();
    harness
        .dispatch(LocalDaemonRequest::SetUsageAlert(
            crate::local::SetUsageAlertRequest {
                target: crate::local::UsageAlertTarget::Account {
                    provider: "claude".into(),
                    profile_id: profile.profile_id.clone(),
                },
                unit: crate::local::UsageAlertUnit::SpendUsd,
                threshold: Some(0.5),
            },
        ))
        .unwrap();

    harness.with_app(|app| {
        let before_seq = app.person_inbox_changes.sequence();
        app.operational_history_store()
            .save_model_usage_with_account(
                session.id(),
                agent.id(),
                "prompt-1",
                "run-1",
                "claude",
                Some(&profile.profile_id),
                now,
                &[ModelTurnUsage {
                    model: "claude-sonnet-4-6".into(),
                    tokens: ModelTokenCounts {
                        input_tokens: 1_000_000,
                        output_tokens: 200_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                }],
            )
            .unwrap();
        crate::runtime::usage_alerts::evaluate_turn_usage_alerts_from_app(
            app,
            session.id(),
            agent.id(),
            "claude-headless",
            Some(&profile.profile_id),
            crate::session::DEFAULT_LOCAL_USER_ID,
            now + 10 * 60_000,
        );
        assert!(
            app.person_inbox_changes.sequence() > before_seq,
            "evaluate_turn_usage_alerts_from_app must signal person_inbox_changes"
        );
    });
    let inbox = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(
                crate::local::GetPersonInboxRequest {},
            ))
            .unwrap(),
    )
    .unwrap();
    let cards = inbox["PersonInbox"]["cards"].as_array().unwrap();
    assert!(
        cards.iter().any(|c| {
            c["body"]["notice"]["title"]
                .as_str()
                .is_some_and(|t| t.ends_with("passed $1.00/h"))
                && c["session_id"].as_str() == Some(session.id())
        }),
        "expected agent alert notice, got: {cards:?}"
    );
    assert!(
        cards.iter().any(|c| {
            c["body"]["notice"]["title"].as_str() == Some("Work Claude passed $0.50")
                && c["session_id"].as_str().unwrap_or_default().is_empty()
        }),
        "expected account spend alert notice, got: {cards:?}"
    );
}

#[cfg(unix)]
#[test]
fn row2336_unlock_usage_snapshot_starts_no_provider() {
    use std::os::unix::fs::PermissionsExt;

    crate::test_support::isolated_env_test!();
    let temp = crate::test_support::TestTempDir::new("row2336-usage-unlock");
    let starts_log = temp.path().join("opencode-starts.log");
    let opencode_bin = temp.path().join("opencode");
    std::fs::write(
        &opencode_bin,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$1\" in\n  --version) echo 'opencode v2.6.7' ;;\n  auth) echo '[{{\"id\":\"cred_openai\",\"integrationID\":\"openai\",\"label\":\"API key\",\"active\":true,\"value\":{{\"type\":\"key\",\"key\":\"sk-test\"}}}}]' ;;\n  stats) echo '{{\"tokens\":{{\"input\":100,\"output\":20,\"reasoning\":3}}}}' ;;\n  *) exit 0 ;;\nesac\n",
            starts_log.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&opencode_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&opencode_bin, perms).unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", &opencode_bin);
    std::env::set_var("CHARIOX_CLAUDE_BIN", temp.path().join("no-claude"));
    std::env::set_var("CHARIOX_CODEX_BIN", temp.path().join("no-codex"));
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", temp.path().join("no-agy"));

    let harness = LocalRouterTestHarness::new();
    let stale_observed_at = crate::session::unix_epoch_ms().saturating_sub(10 * 60_000);
    harness.with_app(|app| {
        let registry = app.provider_account_profile_registry();
        let profile = registry
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "opencode", "Usage")
            .unwrap();
        registry
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "opencode",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("usage@example.com".into()),
                None,
                None,
                Some(
                    serde_json::from_value(serde_json::json!({
                        "profile_id": profile.profile_id,
                        "provider": "opencode",
                        "availability": "available",
                        "source": "opencode",
                        "observed_at_ms": stale_observed_at,
                        "meters": [{
                            "meter_id": "local/tokens",
                            "label": "Local token usage",
                            "kind": "token_usage",
                            "scope": "account",
                            "used": 10.0,
                            "unit": "tokens",
                            "state": "healthy",
                            "source": "opencode",
                            "observed_at_ms": stale_observed_at
                        }]
                    }))
                    .unwrap(),
                ),
            )
            .unwrap();
    });

    let response = harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap();
    assert!(matches!(
        response,
        crate::local::LocalDaemonResponse::ProviderUsageSnapshot { .. }
    ));
    let starts = std::fs::read_to_string(&starts_log).unwrap_or_default();
    assert!(
        starts.trim().is_empty(),
        "unlock GetProviderUsageSnapshot must start 0 provider binaries, got:\n{starts}"
    );

    // Opening Accounts / Usage sends ListProviderAccountProfiles before reading the snapshot,
    // which renews stale usage (> 5 min) once.
    let listed = harness
        .dispatch(LocalDaemonRequest::ListProviderAccountProfiles(
            crate::local::ListProviderAccountProfilesRequest { provider: None },
        ))
        .unwrap();
    assert!(matches!(
        listed,
        crate::local::LocalDaemonResponse::ProviderAccountProfilesListed { .. }
    ));
    let starts_after_open = std::fs::read_to_string(&starts_log).unwrap_or_default();
    assert!(
        starts_after_open.contains("stats"),
        "opening Accounts/Usage must renew stale OpenCode usage via `opencode stats`, got:\n{starts_after_open}"
    );
    let renewed = match harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap()
    {
        crate::local::LocalDaemonResponse::ProviderUsageSnapshot { accounts } => accounts,
        other => panic!("unexpected {other:?}"),
    };
    let used = renewed
        .iter()
        .find(|acct| acct.provider == "opencode")
        .and_then(|acct| {
            acct.usage
                .meters
                .iter()
                .find(|m| m.meter_id == "local/tokens")
        })
        .and_then(|m| m.used);
    assert_eq!(used, Some(123.0), "renewed usage reading must be visible");
}
