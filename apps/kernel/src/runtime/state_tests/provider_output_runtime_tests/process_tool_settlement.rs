use super::*;
use crate::provider::{ProviderPromptChunk, ProviderPromptSignalBatch, ProviderRunTermination};
use crate::terminal::TerminalOutputKind;

/// How the turn with an unfinished tool comes to its end.
#[derive(Clone, Copy, PartialEq)]
enum TurnEnd {
    MemoryLimit,
    OutsideEnd,
    /// A failure that says nothing about how the provider run ended.
    ErrorWithoutTermination,
    /// The turn stays open while the person signs in again.
    SignInRecovery,
    SignInExit,
    NetworkExit,
}

// MP-08 / MP-09 / MP-10 / MP-11: exercise the common failure entry after the
// provider's invocation has already reached a client and durable history.
async fn process_end_settles_tools(provider: &str, end: TurnEnd, large_output: bool) {
    let worktree = crate::test_support::TestWorktree::new("process-tool-settlement");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "process-tool-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "test",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "run a command",
        Vec::new(),
    )
    .unwrap();
    let signing_in = matches!(end, TurnEnd::SignInRecovery | TurnEnd::SignInExit);
    if signing_in {
        run_on_expired_claude_account(&mut app, session.id(), &agent, run.id());
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let tool = if provider == "claude" {
        "Bash"
    } else {
        "commandExecution"
    };
    let output = if large_output {
        format!(
            "old-leading-output{}latest-diagnostic-tail",
            "x".repeat(20 * 1024)
        )
    } else {
        "partial output".to_string()
    };
    let chunk = |id: &str, status: &str| ProviderPromptChunk {
        kind: TerminalOutputKind::ProviderTool,
        merge_key: Some(format!("merge-{id}")),
        bytes: serde_json::to_vec(&serde_json::json!({
            "id": id, "tool": tool, "status": status,
            "input": {"command":"sleep 30"}, "output":output,
        }))
        .unwrap(),
    };
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().into()],
            ProviderPromptSignalBatch {
                chunks: vec![chunk("pending", "running"), chunk("finished", "completed")],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let live = runtime
        .owned
        .terminal_stream
        .drain_output_records(session.id(), attachment.id());
    let live_tool = live
        .iter()
        .find(|r| r.merge_key.as_deref() == Some("merge-pending"))
        .expect("retention must not suppress the live tool update");
    let live_payload: serde_json::Value = serde_json::from_slice(&live_tool.bytes).unwrap();
    if large_output {
        let tail = live_payload["output"].as_str().unwrap();
        assert!(tail.ends_with("latest-diagnostic-tail"));
        assert!(!tail.contains("old-leading-output"));
    }
    let now = crate::session::unix_epoch_ms();
    let termination = match end {
        TurnEnd::MemoryLimit => Some(ProviderRunTermination::memory_limit(33554432, now)),
        TurnEnd::OutsideEnd => Some(ProviderRunTermination::outside_end(now)),
        TurnEnd::ErrorWithoutTermination => None,
        TurnEnd::NetworkExit => Some(
            ProviderRunTermination::process_exit(1, now).with_process_failure(Some(
                &crate::provider::TurnOutcome::classify("dev-stub", "Network is unreachable"),
            )),
        ),
        TurnEnd::SignInRecovery | TurnEnd::SignInExit => {
            Some(ProviderRunTermination::explicit_provider_error(
                "claude",
                "API Error: 401 refresh_token_expired",
                now,
            ))
        }
    };
    let message = termination
        .as_ref()
        .map_or("the provider is overloaded", |termination| {
            termination.reason.as_str()
        });
    let reason = termination.as_ref().map_or_else(
        || crate::provider::TurnOutcome::classify("dev-stub", message).reason,
        |termination| termination.reason.clone(),
    );
    if matches!(end, TurnEnd::SignInExit | TurnEnd::NetworkExit) {
        runtime
            .settle_unexpected_provider_run_exit_with_diagnostic(
                session.id(),
                run.id(),
                agent.id(),
                termination.clone().unwrap(),
                Some(message),
            )
            .await
            .unwrap();
        let expected: &[&str] = if signing_in {
            &[]
        } else {
            &["Provider CLI exited with status 1. Network is unreachable. Check the connection to the provider, then send the request again."]
        };
        crate::runtime::state::assert_exit_lines(
            &runtime,
            session.id(),
            agent.id(),
            run.id(),
            expected,
        );
    } else {
        runtime
            .fail_owned_provider_prompt_with_termination(
                session.id(),
                run.id(),
                message,
                true,
                termination.clone(),
            )
            .await
            .unwrap();
    }
    let records = runtime
        .owned
        .terminal_stream
        .drain_output_records(session.id(), attachment.id());
    let updates = records
        .iter()
        .filter(|r| r.kind == TerminalOutputKind::ProviderTool)
        .collect::<Vec<_>>();
    assert_eq!(
        updates.len(),
        1,
        "{provider}: process end must settle exactly the unfinished tool"
    );
    assert_eq!(updates[0].merge_key.as_deref(), Some("merge-pending"));
    let payload: serde_json::Value = serde_json::from_slice(&updates[0].bytes).unwrap();
    assert_eq!(payload["id"], "pending");
    assert_eq!(payload["tool"], tool);
    assert_eq!(payload["status"], "error");
    assert_eq!(payload["error"], reason);
    assert_eq!(
        payload["output"], live_payload["output"],
        "failure must retain the displayed tail"
    );
    assert_eq!(payload["input"]["command"], "sleep 30");
    runtime.flush_provider_history(run.id()).await.unwrap();
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry.merge_key.as_deref() == Some("merge-pending")
                && entry.text.contains(&reason)),
        "the terminal update must survive reconnect"
    );
    if large_output {
        let failure = entries
            .iter()
            .find(|entry| {
                entry.merge_key.as_deref() == Some("merge-pending") && entry.text.contains(&reason)
            })
            .expect("failure snapshot must be durable");
        let persisted: serde_json::Value = serde_json::from_str(&failure.text).unwrap();
        assert_eq!(
            persisted["output"], live_payload["output"],
            "replay must retain the displayed tail"
        );
    }
    let session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert_eq!(
        session.active_prompt_for_agent(agent.id()).is_some(),
        signing_in,
        "only a sign-in keeps the turn open"
    );
    assert_eq!(
        session.active_interaction_for_agent(agent.id()).is_some(),
        signing_in,
        "only a sign-in asks the person"
    );
}

/// Put the running turn on a Claude account whose sign-in can be renewed only by the person.
fn run_on_expired_claude_account(
    app: &mut DaemonApp,
    session_id: &str,
    agent: &crate::agent::AgentInstance,
    run_id: &str,
) {
    let owner = crate::account_profile::provider_account_authority_owner_user_id(
        app.config(),
        agent.owner_user_id(),
    );
    let account = app
        .provider_account_profile_registry()
        .create_managed(&owner, "claude", "Primary")
        .unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        session_id,
        "claude",
        "claude",
        &account.profile_id,
        "claude-sonnet-4-6",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-claude".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-claude-runtime".into()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run);
}

#[tokio::test]
async fn row2950_sign_in_recovery_owns_the_card_and_network_gets_one_line() {
    // Each kernel leaves its first run's sign-in card open in a process-wide store.
    crate::test_support::isolated_env_test!();
    process_end_settles_tools("claude", TurnEnd::SignInExit, false).await;
    process_end_settles_tools("codex", TurnEnd::NetworkExit, false).await;
}

#[tokio::test]
async fn process_end_settles_tools_cases() {
    // Each kernel leaves its first run's sign-in card open in a process-wide store.
    crate::test_support::isolated_env_test!();
    {
        eprintln!("case: claude_memory_limit_settles_pending_tool");
        process_end_settles_tools("claude", TurnEnd::MemoryLimit, false).await;
    }
    {
        eprintln!("case: claude_outside_end_settles_pending_tool");
        process_end_settles_tools("claude", TurnEnd::OutsideEnd, false).await;
    }
    {
        eprintln!("case: codex_memory_limit_settles_pending_tool");
        process_end_settles_tools("codex", TurnEnd::MemoryLimit, false).await;
    }
    {
        eprintln!("case: codex_outside_end_settles_pending_tool");
        process_end_settles_tools("codex", TurnEnd::OutsideEnd, false).await;
    }
    {
        eprintln!("case: process_tool_settlement_keeps_live_tail_after_memory_limit");
        process_end_settles_tools("codex", TurnEnd::MemoryLimit, true).await;
    }
    {
        eprintln!("case: process_tool_settlement_keeps_live_tail_after_outside_end");
        process_end_settles_tools("claude", TurnEnd::OutsideEnd, true).await;
    }
    {
        eprintln!("case: error_without_termination_settles_pending_tool");
        process_end_settles_tools("codex", TurnEnd::ErrorWithoutTermination, false).await;
    }
    {
        eprintln!("case: sign_in_recovery_settles_pending_tool");
        process_end_settles_tools("claude", TurnEnd::SignInRecovery, false).await;
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: retirement may wait for the app while
// another observer sees an ended run with its original prompt still active.
#[tokio::test]
async fn concurrent_process_exit_reports_one_diagnostic() {
    let worktree = crate::test_support::TestWorktree::new("concurrent-process-exit");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "exit-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "test",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "run a command",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let app_guard = app.lock().await;
    let release_app = async move {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        drop(app_guard);
    };
    let original = ProviderRunTermination::outside_end(crate::session::unix_epoch_ms());
    let repeated = ProviderRunTermination::runtime_failure(
        "provider run was already ended during liveness reconciliation",
        crate::session::unix_epoch_ms(),
    );
    let (first, second, ()) = tokio::join!(
        runtime.settle_unexpected_provider_run_exit(session.id(), run.id(), agent.id(), original),
        runtime.settle_unexpected_provider_run_exit(session.id(), run.id(), agent.id(), repeated),
        release_app,
    );
    first.unwrap();
    second.unwrap();
    let records = runtime
        .owned
        .terminal_stream
        .drain_output_records(session.id(), attachment.id());
    let diagnostics = records
        .iter()
        .filter(|record| {
            record.kind == TerminalOutputKind::ProviderError
                && !record.bytes.starts_with(b"Request not carried out:")
        })
        .count();
    assert_eq!(
        diagnostics, 1,
        "one ended process must produce one diagnostic"
    );
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|event| {
                event.kind == crate::history::HistoryEventKind::ProviderError
                    && !event
                        .content
                        .as_deref()
                        .unwrap_or("")
                        .starts_with("Request not carried out:")
            })
            .count(),
        1,
        "replay must retain only the original exit diagnostic"
    );
    let state = runtime.owned.session_snapshot(session.id()).unwrap();
    let activity = runtime.agent_activity_for_session(&state);
    assert_eq!(
        activity[agent.id()]
            .last_completed_turn
            .as_ref()
            .unwrap()
            .provider_termination
            .as_ref()
            .unwrap()
            .category,
        crate::provider::ProviderRunTerminationCategory::OutsideEnd
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: a stop from Health is a deliberate stop, so the
// turn ends cancelled and the agent history reads in plain words, whichever of the
// two settlement entries (output pump or liveness) sees the tree end.
async fn stopped_from_health_ends_cancelled(via_liveness: bool) {
    let worktree = crate::test_support::TestWorktree::new("stop-from-health");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "stop-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "test",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "run a command",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let termination = ProviderRunTermination::outside_end(crate::session::unix_epoch_ms());
    if via_liveness {
        runtime
            .settle_unexpected_provider_run_exit_with_diagnostic(
                session.id(),
                run.id(),
                agent.id(),
                termination,
                Some("ERROR codex_app_server: tree stopped"),
            )
            .await
            .unwrap();
    } else {
        runtime
            .fail_owned_provider_prompt_with_termination(
                session.id(),
                run.id(),
                "provider process tree stopped by a session controller",
                true,
                Some(termination),
            )
            .await
            .unwrap();
    }
    assert_stopped_from_health_read_plainly(
        &runtime,
        session.id(),
        agent.id(),
        attachment.id(),
        run.id(),
    )
    .await;
}

async fn assert_stopped_from_health_read_plainly(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    attachment_id: &str,
    run_id: &str,
) {
    runtime.flush_provider_history(run_id).await.unwrap();
    let state = runtime.owned.session_snapshot(session_id).unwrap();
    let activity = runtime.agent_activity_for_session(&state);
    let turn = activity[agent_id].last_completed_turn.as_ref().unwrap();
    assert!(
        turn.settlement_status == crate::git_observer::CompletedTurnSettlementStatus::Cancelled,
        "a stop from Health ends the turn cancelled, not failed"
    );
    assert!(
        turn.outcome.as_ref().unwrap().kind == crate::provider::TurnOutcomeKind::Cancelled,
        "the turn outcome is cancelled"
    );
    assert!(
        turn.provider_termination.as_ref().unwrap().category
            == crate::provider::ProviderRunTerminationCategory::OutsideEnd,
        "the stop stays recorded as the termination evidence"
    );
    let shown = runtime
        .owned
        .terminal_stream
        .drain_output_records(session_id, attachment_id)
        .iter()
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .chain(
            runtime
                .owned
                .operational_history_store
                .load_session_events(session_id, Some(agent_id))
                .unwrap()
                .into_iter()
                .filter_map(|event| event.content),
        )
        .collect::<Vec<_>>()
        .join("\n");
    let tasks = format!(
        "{:?}",
        runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))
            .unwrap()
    );
    assert!(
        !tasks.contains("Provider run failed"),
        "the stopped turn's task is cancelled, not failed: {tasks}"
    );
    for internal in [
        "Provider error",
        "session controller",
        "Provider terminal diagnostic",
        "codex_app_server",
        "ended unexpectedly",
        "liveness reconciliation",
        "Request not carried out",
    ] {
        assert!(
            !shown.contains(internal),
            "the person must not read {internal:?}: {shown}"
        );
    }
}

#[tokio::test]
async fn stopped_from_health_ends_cancelled_cases() {
    {
        eprintln!("case: stopped_from_health_ends_cancelled_through_the_output_pump");
        stopped_from_health_ends_cancelled(false).await;
    }
    {
        eprintln!("case: stopped_from_health_ends_cancelled_through_liveness");
        stopped_from_health_ends_cancelled(true).await;
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: the stop from Health marks the tree before the
// provider's process is reaped, and liveness removes the run (and with it that
// mark) before it settles the turn. The settlement must still read the stop.
async fn stopped_from_health_run_exit_ends_cancelled(provider_ended_first: bool) {
    let worktree = crate::test_support::TestWorktree::new("stop-from-health-exit");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "stop-exit-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "test",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "run a command",
        Vec::new(),
    )
    .unwrap();
    crate::runtime::process_resources::stop_for_key(run.id(), None)
        .expect("the run's process tree should stop from Health");
    assert!(crate::runtime::process_resources::outside_ended_for_key(
        run.id()
    ));
    if provider_ended_first {
        let ended = app
            .providers_mut()
            .mark_run_ended_provider_only(session.id(), run.id())
            .unwrap()
            .into_run();
        app.update_provider_run_projection(ended);
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !runtime
        .reconcile_provider_run_exit(session.id(), run.id())
        .await
        .unwrap()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the stopped run's exit should be reconciled"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_stopped_from_health_read_plainly(
        &runtime,
        session.id(),
        agent.id(),
        attachment.id(),
        run.id(),
    )
    .await;
}

#[tokio::test]
async fn stopped_from_health_run_exit_ends_cancelled_cases() {
    {
        eprintln!("case: stopped_from_health_ends_cancelled_when_the_run_was_already_ended");
        stopped_from_health_run_exit_ends_cancelled(true).await;
    }
    {
        eprintln!("case: stopped_from_health_ends_cancelled_when_liveness_reaps_the_process");
        stopped_from_health_run_exit_ends_cancelled(false).await;
    }
}
