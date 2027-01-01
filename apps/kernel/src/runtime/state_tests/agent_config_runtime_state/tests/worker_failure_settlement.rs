// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::app::RemoteLeaseRuntime;
use crate::transport::relay_peer::{RelayPeerEvent, RemoteGitTurnContext};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_worker_failure_settlement_cases() {
    {
        eprintln!(
            "case: leased_worker_failure_settles_and_retains_completion_while_home_is_offline"
        );
        assert_offline_worker_failure_settlement(
            false,
            "You've hit your session limit",
            crate::provider::ProviderRunTermination::process_exit(17, 42),
            true,
        )
        .await;
    }
    {
        eprintln!("case: leased_worker_launch_failure_settles_without_contacting_home");
        assert_offline_worker_failure_settlement(
            true,
            "You've hit your session limit",
            crate::provider::ProviderRunTermination::process_exit(17, 42),
            true,
        )
        .await;
    }
    {
        eprintln!("case: leased_worker_signal_termination_survives_failed_turn_reconnect");
        assert_offline_worker_failure_settlement(
            false,
            "provider process was interrupted",
            crate::provider::ProviderRunTermination::signal("SIGTERM", 43),
            true,
        )
        .await;
        // MP-08 / MP-10 / MP-11: ordinary home and worker prompt IDs are different too.
    }
    {
        eprintln!("case: leased_ordinary_worker_signal_termination_survives_projection_and_replay");
        assert_offline_worker_failure_settlement(
            false,
            "provider process was interrupted",
            crate::provider::ProviderRunTermination::signal("SIGKILL", 44),
            false,
        )
        .await;
    }
}

async fn assert_offline_worker_failure_settlement(
    launch_failure: bool,
    diagnostic: &str,
    provider_termination: crate::provider::ProviderRunTermination,
    workflow: bool,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let relay_probe = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            observed.fetch_add(1, Ordering::SeqCst);
            let _ = stream
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.relay_url = Some(format!("ws://{address}"));
    config.relay_token = Some("offline-relay".to_string());
    let (app, runtime, _, _) = agent_config_runtime_with_config(config).await;
    let (leased_agent, provider_run_id) = {
        let mut app = app.lock().await;
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "offline-home",
                "home-room",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let context = crate::execution_lease::RemoteWorkflowTurnContext {
            home_kernel_id: "offline-home".into(),
            home_session_id: "home-room".into(),
            home_agent_id: "home-agent".into(),
            workflow_run_id: "home-run".into(),
            workflow_node_run_id: "home-node-run".into(),
            delivery_token: "home-turn-token".into(),
        };
        let git_context = RemoteGitTurnContext {
            home_session_id: "home-room".into(),
            home_agent_id: "home-agent".into(),
            home_prompt_id: "home-prompt-1".into(),
            home_turn_id: "home-prompt-1".into(),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            for_a_guest: None,
            prompt_origin: Some(crate::session::PromptOrigin::Chariox),
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: "failed review".into(),
        };
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, "home-prompt-1")
            .unwrap();
        let (run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "failed review",
                Vec::new(),
                workflow.then_some(context),
                Some(git_context),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .unwrap();
        assert!(matches!(
            outcome,
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));
        assert_eq!(
            RemoteLeaseRuntime::new(&mut app)
                .leased_workflow_turn_context_for_provider_run(&run_id)
                .is_some(),
            workflow
        );
        app.providers_mut()
            .record_terminal_diagnostic(&run_id, diagnostic.to_string())
            .unwrap();
        (leased, run_id)
    };
    if launch_failure {
        let run = app
            .lock()
            .await
            .providers()
            .get_run(&provider_run_id)
            .unwrap();
        runtime
            .fail_provider_launch(
                &crate::app::StartedProviderLaunch {
                    run,
                    previous_active_run_id: None,
                    older_launches: Vec::new(),
                    focus_generation: 0,
                    provider_credential_env: Default::default(),
                },
                &DaemonError::LocalTransport {
                    operation: "provider launch",
                    message: diagnostic.into(),
                },
            )
            .await;
    } else {
        runtime
            .fail_owned_provider_prompt_with_termination(
                &leased_agent.backing_session_id,
                &provider_run_id,
                diagnostic,
                true,
                Some(provider_termination.clone()),
            )
            .await
            .expect(
                "worker failure settlement must not require a home callback or relay connection",
            );
    }
    relay_probe.abort();
    assert_eq!(
        requests.load(Ordering::SeqCst),
        0,
        "worker failure settlement must not contact home"
    );
    let mut app = app.lock().await;
    assert!(app
        .prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id
        )
        .unwrap()
        .is_none());
    let (target, event) = RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection_with_recovery(
            &leased_agent.id,
            &provider_run_id,
            false,
            true,
        )
        .unwrap()
        .expect("settled failure must remain available for delivery to home");
    assert_eq!(target, "offline-home");
    let RelayPeerEvent::LeasedRuntimeProjection {
        provider_run,
        completions,
        ..
    } = event;
    assert!(provider_run
        .unwrap()
        .terminal_diagnostic()
        .unwrap()
        .contains(diagnostic));
    assert_eq!(completions.len(), 1);
    assert_eq!(
        completions[0].home_prompt_id.as_deref(),
        Some("home-prompt-1")
    );
    assert_eq!(
        completions[0].provider_termination,
        (!launch_failure).then_some(provider_termination.clone()),
        "provider termination must survive worker completion projection"
    );
    let (_, replay) = RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection_with_recovery(
            &leased_agent.id,
            &provider_run_id,
            false,
            true,
        )
        .unwrap()
        .expect("an unacknowledged completion must be recoverable");
    let RelayPeerEvent::LeasedRuntimeProjection {
        completions: retried,
        ..
    } = replay;
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].home_prompt_id, completions[0].home_prompt_id);
    assert_eq!(retried[0].message_id, completions[0].message_id);
    assert_eq!(
        retried[0].provider_termination,
        (!launch_failure).then_some(provider_termination),
        "provider termination must survive unacknowledged completion replay"
    );
}

/// Review r10d sibling of #1849: a leased worker's Codex turn fails because its thread is gone
/// while the write that retires the thread fails. The turn is held with its thread and nothing is
/// announced; once storage recovers the settlement's retry retires the thread and ends the turn
/// failed once, and the home's completion keeps how the provider ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_turn_whose_thread_retirement_fails_is_finished_by_its_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.relay_url = Some(format!("ws://{address}"));
    config.relay_token = Some("offline-relay".to_string());
    let (app, runtime, _, _) = agent_config_runtime_with_config(config).await;
    let (leased_agent, provider_run_id) = {
        let mut app = app.lock().await;
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "offline-home",
                "home-room",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, "home-prompt-1")
            .unwrap();
        let (run_id, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "review on a gone thread",
                Vec::new(),
                Some(crate::execution_lease::RemoteWorkflowTurnContext {
                    home_kernel_id: "offline-home".into(),
                    home_session_id: "home-room".into(),
                    home_agent_id: "home-agent".into(),
                    workflow_run_id: "home-run".into(),
                    workflow_node_run_id: "home-node-run".into(),
                    delivery_token: "home-turn-token".into(),
                }),
                Some(RemoteGitTurnContext {
                    home_session_id: "home-room".into(),
                    home_agent_id: "home-agent".into(),
                    home_prompt_id: "home-prompt-1".into(),
                    home_turn_id: "home-prompt-1".into(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    for_a_guest: None,
                    prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "review on a gone thread".into(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .unwrap();
        // The worker's turn runs on Codex, resuming the thread `stale-thread`.
        app.agents
            .set_agent_runtime_profile(
                &leased.backing_agent_id,
                "codex",
                Some("gpt-5.5".to_string()),
                Some("default".to_string()),
                crate::provider::ProviderResumeState::from_codex_thread_id("stale-thread"),
            )
            .unwrap();
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            &run_id,
            leased.backing_session_id.clone(),
            Some(leased.backing_agent_id.clone()),
            "codex".to_string(),
        );
        run.set_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
            "stale-thread",
        ));
        run.mark_running();
        app.providers_mut().insert_run_for_test(run);
        assert!(RemoteLeaseRuntime::new(&mut app)
            .leased_workflow_turn_context_for_provider_run(&run_id)
            .is_some());
        (leased, run_id)
    };
    let (session_id, agent_id) = (
        leased_agent.backing_session_id.clone(),
        leased_agent.backing_agent_id.clone(),
    );
    let owned = runtime.owned.clone();
    let prompt_id = owned
        .session_snapshot(&session_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .expect("the leased turn is active")
        .id()
        .to_string();
    let connection = rusqlite::Connection::open(owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_thread_retirement
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.runtime_profile_updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected thread retirement failure');
             END;",
        )
        .expect("thread retirement failure trigger should install");
    let termination = crate::provider::ProviderRunTermination::process_exit(1, 45);
    let _ = runtime
        .fail_owned_provider_prompt_with_termination(
            &session_id,
            &provider_run_id,
            "no rollout found for thread id stale-thread",
            true,
            Some(termination.clone()),
        )
        .await;
    let thread = || {
        owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .provider_resume_state()
            .codex_thread_id()
            .map(str::to_string)
    };
    assert_eq!(thread(), Some("stale-thread".to_string()));
    assert!(
        owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .is_none(),
        "the turn's end waits for its thread's retirement"
    );

    connection
        .execute_batch("DROP TRIGGER fail_thread_retirement;")
        .expect("thread retirement failure trigger should be removed");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while owned
            .prompt_state_owner
            .held_ended_turn(&session_id, &agent_id)
            .is_some()
        {
            owned.reap_structured_prompt_jobs();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the settlement's retry ends the turn");
    assert_eq!(thread(), None, "the thread is retired");
    let settlement = owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .unwrap()
        .expect("the turn's end is stored");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str),
        Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str())
    );
    let mut app = app.lock().await;
    let (_, event) = RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection_with_recovery(
            &leased_agent.id,
            &provider_run_id,
            false,
            true,
        )
        .unwrap()
        .expect("the settled failure is ready for the home");
    let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = event;
    assert_eq!(completions.len(), 1, "the turn ends once");
    assert_eq!(
        completions[0].provider_termination,
        Some(termination),
        "the home learns how the provider ended"
    );
}

// The worker's history fails to take a cancelled leased turn's event: the turn's own settlement
// still goes to the projection, so the home receives the exact cancellation while the reusable
// run stays healthy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_cancellation_whose_history_event_failed_still_reaches_the_home() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let (app, runtime, _, _) = agent_config_runtime_with_config(config).await;
    let (leased, run_id, prompt_id) = {
        let mut app = app.lock().await;
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "cancel-home",
                "home-room",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, "home-prompt-1")
            .unwrap();
        let (run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "work the person stops",
                Vec::new(),
                None,
                Some(RemoteGitTurnContext {
                    home_session_id: "home-room".into(),
                    home_agent_id: "home-agent".into(),
                    home_prompt_id: "home-prompt-1".into(),
                    home_turn_id: "home-prompt-1".into(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    for_a_guest: None,
                    prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "work the person stops".into(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("the leased prompt should start");
        };
        (leased, run_id, prompt.id().to_string())
    };
    let owned = &runtime.owned;
    assert!(owned.operational_history_store.capture_enabled());
    let session = owned
        .session_store
        .get_session(&leased.backing_session_id)
        .unwrap();
    owned
        .prompt_state_owner
        .begin_cancelling_prompt_if_matches(&session, &leased.backing_agent_id, Some(&prompt_id))
        .expect("the leased turn should begin its cancellation");
    let fault = rusqlite::Connection::open(owned.operational_history_store.path()).unwrap();
    fault
        .execute_batch(&format!(
            "CREATE TRIGGER fail_cancellation_event BEFORE INSERT ON history_events
             WHEN NEW.prompt_id = '{prompt_id}'
               AND json_extract(NEW.event_json, '$.metadata.{}') IS NOT NULL
             BEGIN SELECT RAISE(FAIL, 'injected cancellation event failure'); END;",
            crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY
        ))
        .unwrap();
    // The provider acknowledged the abort; its run stays up for the next turn.
    // The durable cancellation commits even when history persistence fails and schedules settlement retry.
    let Err(err) = runtime
        .finalize_cancelled_prompt(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            &prompt_id,
            Some(&run_id),
        )
        .await
    else {
        panic!("history write failure is reported while the durable cancellation stays held");
    };
    assert!(
        matches!(err, crate::error::DaemonError::SessionHistoryFailed { .. }),
        "unexpected error: {err:?}"
    );
    assert!(
        owned
            .operational_history_store
            .load_prompt_settlement_event(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                &prompt_id
            )
            .unwrap()
            .is_none(),
        "the injected fault kept the cancellation's history event out"
    );
    let mut app = app.lock().await;
    let (target, event) = RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection_with_recovery(&leased.id, &run_id, false, true)
        .unwrap()
        .expect("the cancellation must reach the home");
    assert_eq!(target, "cancel-home");
    let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = event;
    assert_eq!(completions.len(), 1, "the exact cancellation projects once");
    assert_eq!(
        completions[0].home_prompt_id.as_deref(),
        Some("home-prompt-1")
    );
    assert_eq!(
        completions[0].message_id,
        format!("prompt-complete:{prompt_id}")
    );
}

/// Row 1930: the provider of a leased turn stops answering. The worker ends the turn and does not
/// send the request again by itself: the home was told that the turn is over, and a stop for it
/// finds nothing to stop. The person reads nothing from the worker: the home repeats the turn or
/// says that it stopped. The agent is told to leave the failed request alone, but not when its home
/// sends it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_never_repeats_a_leased_turn_by_itself() {
    a_leased_turn_whose_provider_goes_quiet("repeat:home-prompt-1").await;
    a_leased_turn_whose_provider_goes_quiet("home-prompt-2").await;
}

async fn a_leased_turn_whose_provider_goes_quiet(next_home_prompt: &str) {
    const WORK: &str = "work whose provider goes quiet";
    let home_turn = |home_prompt_id: &str| RemoteGitTurnContext {
        home_session_id: "home-room".into(),
        home_agent_id: "home-agent".into(),
        home_prompt_id: home_prompt_id.into(),
        home_turn_id: home_prompt_id.into(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: Some(crate::session::PromptOrigin::Chariox),
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: WORK.into(),
    };
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.room_agent_tools = true;
    let (app, runtime, _, _) = agent_config_runtime_with_config(config).await;
    runtime
        .owned
        .goal_continuation_retry_base_ms
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let (leased, run_id) = {
        let mut app = app.lock().await;
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "quiet-home",
                "home-room",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, "home-prompt-1")
            .unwrap();
        let (run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                WORK,
                Vec::new(),
                None,
                Some(home_turn("home-prompt-1")),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .unwrap();
        assert!(matches!(
            outcome,
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));
        (leased, run_id)
    };
    let (session_id, agent_id) = (&leased.backing_session_id, &leased.backing_agent_id);
    let active = || {
        let session = runtime.owned.session_store.get_session(session_id).unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
    };
    assert!(active().is_some(), "the leased turn runs");
    let outcome = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::StreamEnded,
        true,
        "The provider stopped responding, so this request was stopped.",
    );
    // As the provider's adapter reports it.
    runtime
        .apply_owned_structured_output_batch(
            session_id,
            &run_id,
            vec![leased.backing_attachment_id.clone()],
            crate::provider::ProviderPromptSignalBatch {
                terminal_failure: Some(outcome.reason.clone()),
                turn_outcome: Some(outcome.clone()),
                prompt_completed: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(active().is_none(), "the leased turn has ended");

    assert!(
        !runtime
            .owned
            .unresponsive_turn_retries
            .lock()
            .unwrap()
            .contains_key(agent_id),
        "the worker plans no repeat"
    );
    let repeated = tokio::time::timeout(std::time::Duration::from_millis(300), async {
        while active().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(repeated.is_err(), "the request runs again: {:?}", active());

    let mut app = app.lock().await;
    let (_, event) = RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection_with_recovery(&leased.id, &run_id, false, true)
        .unwrap()
        .expect("the failure is ready for the home");
    let RelayPeerEvent::LeasedRuntimeProjection {
        completions,
        notices,
        output_chunks,
        ..
    } = event;
    assert!(
        notices
            .iter()
            .all(|notice| !notice.message.contains(" stopped: ")),
        "the home tells it: {notices:?}"
    );
    assert!(
        output_chunks
            .iter()
            .all(|chunk| chunk.kind != crate::terminal::TerminalOutputKind::ProviderError),
        "the home tells it: {output_chunks:?}"
    );
    assert_eq!(completions.len(), 1, "{completions:?}");
    assert_eq!(
        completions[0].home_prompt_id.as_deref(),
        Some("home-prompt-1")
    );
    assert_eq!(completions[0].failure, Some(outcome));
    let stopped = RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(
        &leased.id,
        "home-prompt-1",
        &run_id,
    );
    assert!(
        matches!(stopped, Err(DaemonError::NoActivePrompt { .. })),
        "the turn is over: {stopped:?}"
    );

    let note = |app: &crate::app::DaemonApp| {
        app.agents()
            .get_agent(agent_id)
            .unwrap()
            .failed_requests()
            .len()
    };
    assert_eq!(note(&app), 1, "the agent's next turn is told");
    let mut worker = RemoteLeaseRuntime::new(&mut app);
    worker
        .begin_leased_prompt_receipt(&leased.id, next_home_prompt)
        .unwrap();
    let prepared = worker
        .prepare_leased_prompt_submission(
            &leased.id,
            WORK,
            "",
            Vec::new(),
            None,
            Some(home_turn(next_home_prompt)),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )
        .unwrap();
    // Not handed to the provider yet: this is what it is going to be told.
    worker
        .finish_prepared_leased_prompt_submission_holding_dispatch(prepared, run_id)
        .unwrap();
    assert_eq!(
        note(&app),
        usize::from(!next_home_prompt.starts_with("repeat:")),
        "{next_home_prompt}"
    );
}
