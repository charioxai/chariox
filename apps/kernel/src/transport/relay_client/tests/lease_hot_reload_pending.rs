// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 832 review: what a worker holds for a leased agent between the home's requests goes over
//! its hot reload with the agent. An unacknowledged projection is answered again, a remote
//! workflow turn still reaches its home, and a steer accepted for a turn held for capacity is
//! delivered with that turn. The worker's program is replaced in process: its kernel stops under
//! a prepared hot reload and the next kernel starts from the handover it left.
use super::support::*;
use crate::execution_lease::{LeasedAgent, RemoteWorkflowTurnContext};
use crate::provider::{TurnOutcome, TurnOutcomeKind};
use crate::terminal::TerminalOutputKind;
use crate::transport::relay_peer::{RelayPeerEvent, RemoteGitTurnContext};
use std::time::Instant;

pub(super) fn worker_config(remote_lease_capacity: Option<usize>) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "lease-reload-pending-worker".into();
    config.accept_remote_leases = true;
    config.remote_lease_capacity = remote_lease_capacity;
    config
}

fn leased_agent(app: &mut DaemonApp, home_agent_id: &str) -> LeasedAgent {
    leased_agent_on(app, home_agent_id, "managed-dev-stub")
}

pub(super) fn leased_agent_on(
    app: &mut DaemonApp,
    home_agent_id: &str,
    provider: &str,
) -> LeasedAgent {
    let lease = RemoteLeaseRuntime::new(app)
        .create_execution_lease(
            "home-kernel",
            &format!("session-{home_agent_id}"),
            home_agent_id,
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    RemoteLeaseRuntime::new(app)
        .create_leased_agent(
            &lease.id, provider, "default", None, None, None, None, None, None, None,
        )
        .expect("leased agent should be created")
}

fn home_turn(home_agent_id: &str, home_prompt_id: &str) -> RemoteGitTurnContext {
    RemoteGitTurnContext {
        home_session_id: format!("session-{home_agent_id}"),
        home_agent_id: home_agent_id.to_string(),
        home_prompt_id: home_prompt_id.to_string(),
        home_turn_id: format!("turn-{home_prompt_id}"),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: Some(crate::session::PromptOrigin::Chariox),
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: "leased turn".to_string(),
    }
}

pub(super) fn submit(
    app: &mut DaemonApp,
    leased: &LeasedAgent,
    prompt: &str,
    home_prompt_id: &str,
    workflow_context: Option<RemoteWorkflowTurnContext>,
) -> String {
    let (run, _) = RemoteLeaseRuntime::new(app)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            prompt,
            Vec::new(),
            workflow_context,
            Some(home_turn(&leased.home_agent_id, home_prompt_id)),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .expect("the worker accepts the leased prompt");
    run
}

/// The worker stops under a prepared hot reload. `kept_runs` are runs whose provider process the
/// swap keeps (a Codex or Claude turn goes on); the stub provider keeps none itself.
pub(super) fn stop_for_hot_reload(
    app: &mut DaemonApp,
    kept_runs: &[String],
) -> (
    crate::hot_reload::PreparedForTests,
    Vec<crate::provider::RuntimeProviderRun>,
) {
    let kept = kept_runs
        .iter()
        .map(|run_id| {
            crate::hot_reload::run_after_handover_for_tests(
                &app.providers.get_run(run_id).expect("the kept run"),
            )
        })
        .collect::<Vec<_>>();
    let prepared = crate::hot_reload::PreparedForTests::new();
    app.shutdown_cleanup()
        .expect("the worker stops for the hot reload");
    (prepared, kept)
}

/// The next program starts from the handover, with the same state directory.
pub(super) fn next_program(
    config: &DaemonConfig,
    (prepared, kept): (
        crate::hot_reload::PreparedForTests,
        Vec<crate::provider::RuntimeProviderRun>,
    ),
) -> DaemonApp {
    crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
    for run in kept {
        crate::hot_reload::hold_unclaimed_run_for_tests(run);
    }
    let app = DaemonApp::bootstrap(config.clone()).expect("the next program starts");
    crate::app::daemon_lifecycle::adopt_handed_over_clients(&app);
    app
}

fn provider_output(event: RelayPeerEvent) -> Vec<String> {
    let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = event;
    output_chunks
        .into_iter()
        .filter(|chunk| chunk.kind == TerminalOutputKind::ProviderOutput)
        .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
        .collect()
}

fn drain(
    app: &mut DaemonApp,
    leased: &LeasedAgent,
    run: &str,
    acknowledged: u64,
) -> Option<(Vec<String>, u64)> {
    RemoteLeaseRuntime::new(app)
        .drain_acknowledged_leased_runtime_projection(&leased.id, run, false, true, acknowledged)
        .expect("the home's drain is answered")
        .map(|drained| (provider_output(drained.event), drained.sequence))
}

#[test]
fn a_drain_reply_lost_before_the_hot_reload_is_answered_again_after_it() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-lost-drain", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(None);
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let leased = leased_agent(&mut app, "agent-home-1");
        let run = submit(&mut app, &leased, "leased prompt\n", "home-prompt-1", None);
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            &run,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("output-part-done".into()),
            vec![leased.backing_attachment_id.clone()],
            b"PART_DONE",
        );
        let first = drain(&mut app, &leased, &run, 0).expect("the output is drained");
        assert_eq!(first, (vec!["PART_DONE".to_string()], 1));

        // The reply is lost on the way home; the worker's program is replaced before the retry.
        let swap = stop_for_hot_reload(&mut app, &[]);
        drop(app);
        let mut app = next_program(&config, swap);
        let again = drain(&mut app, &leased, &run, 0);
        // As restart recovery does when it ends: the leased agent's reserved run is let go.
        crate::hot_reload::end_unclaimed_providers();
        app.teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        assert_eq!(
            again,
            Some(first),
            "the home's retry gets the projection the lost reply carried, under the same number"
        );
    });
}

/// What the previous program had stored of a turn that ended when it was replaced.
enum Stored {
    End(TurnOutcome),
    Answer,
    Nothing,
}

/// An end as the home learns it: the turn it belongs to and its failure.
type End = (Option<String>, Option<TurnOutcome>);

/// The ends the home learns for one leased turn when the worker's program
/// is replaced after the home fetched the answer and before it fetched the end. The second list
/// is what the agent's pane is told.
fn ends_after_the_hot_reload(
    provider: &str,
    answer: Option<&str>,
    stored: Stored,
) -> (Vec<End>, Vec<String>) {
    let config = worker_config(None);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
    let leased = leased_agent(&mut app, "agent-home-1");
    RemoteLeaseRuntime::new(&mut app)
        .begin_leased_prompt_receipt(&leased.id, "home-prompt-1")
        .expect("the turn is admitted");
    let run = submit(&mut app, &leased, "leased prompt\n", "home-prompt-1", None);
    RemoteLeaseRuntime::new(&mut app)
        .update_leased_prompt_receipt(
            &leased.id,
            "home-prompt-1",
            crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
            Some(&run),
        )
        .expect("the turn is accepted");
    // The stub runs the turn; how its end reaches the home follows the agent's provider.
    RemoteLeaseRuntime::new(&mut app).set_leased_agent_provider_for_test(&leased.id, provider);
    if let Some(answer) = answer {
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            &run,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("answer".into()),
            vec![leased.backing_attachment_id.clone()],
            answer.as_bytes(),
        );
    }
    let (fetched, sequence) = drain(&mut app, &leased, &run, 0).expect("the home's first drain");
    assert_eq!(fetched, Vec::from_iter(answer));
    let prompt = app
        .prompt_owner_active_prompt_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
        .unwrap()
        .expect("the turn runs");
    app.prompt_owner_complete_active_prompt_only(
        &leased.backing_session_id,
        &leased.backing_agent_id,
    )
    .unwrap();
    let history = app.operational_history_store();
    match stored {
        Stored::End(outcome) => history.record_prompt_settlement(
            app.history_archive_enabled(),
            &leased.backing_session_id,
            &leased.backing_agent_id,
            prompt.id(),
            Some(&run),
            crate::session::unix_epoch_ms(),
            if outcome.is_error() {
                "failed"
            } else {
                "completed"
            },
            Some(&outcome).filter(|outcome| outcome.is_error()),
        ),
        Stored::Answer => {
            history
                .append_operational_event(
                    crate::history::HistoryEventKind::ProviderOutput,
                    None,
                    Some("THE_ANSWER".to_string()),
                    Default::default(),
                    crate::history::HistoryEventTurnContext {
                        session_id: Some(leased.backing_session_id.clone()),
                        agent_id: Some(leased.backing_agent_id.clone()),
                        prompt_id: Some(prompt.id().to_string()),
                        ..Default::default()
                    },
                )
                .expect("the answer is stored");
        }
        Stored::Nothing => {}
    }

    let swap = stop_for_hot_reload(&mut app, &[]);
    drop(app);
    let mut app = next_program(&config, swap);
    let mut acknowledged = sequence;
    let (mut ended, mut told) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        let drained = RemoteLeaseRuntime::new(&mut app)
            .drain_acknowledged_leased_runtime_projection(
                &leased.id,
                &run,
                false,
                false,
                acknowledged,
            )
            .expect("the home's drain is answered");
        let Some(drained) = drained else { continue };
        acknowledged = drained.sequence;
        let RelayPeerEvent::LeasedRuntimeProjection {
            completions,
            notices,
            ..
        } = drained.event;
        ended.extend(
            completions
                .into_iter()
                .map(|end| (end.home_prompt_id, end.failure)),
        );
        told.extend(notices.into_iter().map(|notice| notice.message));
    }
    // As restart recovery does when it ends: the leased agent's reserved run is let go.
    crate::hot_reload::end_unclaimed_providers();
    app.teardown_provider_processes(Some("managed-dev-stub"), true)
        .expect("clean the fixture's provider processes");
    (ended, told)
}

/// The home learns the end from the next program, once.
#[test]
fn a_turn_that_ended_before_the_hot_reload_ends_at_the_home_after_it() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-ended-turn", || async {
        let _relay_guard = relay_client_test_guard().await;
        assert_eq!(
            ends_after_the_hot_reload(
                "managed-dev-stub",
                Some("THE_ANSWER"),
                Stored::End(TurnOutcome::completed())
            ),
            (vec![(Some("home-prompt-1".to_string()), None)], vec![])
        );
    });
}

/// The previous program removed the prompt and was replaced before it stored the end.
#[test]
fn a_turn_whose_end_was_not_stored_before_the_hot_reload_still_ends_at_the_home() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-unstored-end", || async {
        let _relay_guard = relay_client_test_guard().await;
        assert_eq!(
            ends_after_the_hot_reload("managed-dev-stub", Some("THE_ANSWER"), Stored::Nothing),
            (
                vec![(Some("home-prompt-1".to_string()), None)],
                vec![crate::app::ANSWER_MAY_BE_MISSING.to_string()]
            )
        );
    });
}

#[test]
fn a_turn_whose_answer_is_stored_ends_after_the_hot_reload_without_a_notice() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-stored-answer", || async {
        let _relay_guard = relay_client_test_guard().await;
        assert_eq!(
            ends_after_the_hot_reload("managed-dev-stub", Some("THE_ANSWER"), Stored::Answer),
            (vec![(Some("home-prompt-1".to_string()), None)], vec![])
        );
    });
}

/// Codex and OpenCode end a turn at the home only with a completion of their own or an answer.
#[test]
fn a_codex_turn_that_failed_without_an_answer_ends_at_the_home_after_the_hot_reload() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-codex-failed", || async {
        let _relay_guard = relay_client_test_guard().await;
        let failure = TurnOutcome::new(TurnOutcomeKind::Other, false, "the model refused");
        assert_eq!(
            ends_after_the_hot_reload("codex", None, Stored::End(failure.clone())),
            (
                vec![(Some("home-prompt-1".to_string()), Some(failure))],
                vec![]
            )
        );
    });
}

#[test]
fn a_codex_turn_with_nothing_stored_ends_at_the_home_after_the_hot_reload() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-codex-unstored", || async {
        let _relay_guard = relay_client_test_guard().await;
        assert_eq!(
            ends_after_the_hot_reload("codex", None, Stored::Nothing),
            (
                vec![(Some("home-prompt-1".to_string()), None)],
                vec![crate::app::ANSWER_MAY_BE_MISSING.to_string()]
            )
        );
    });
}

#[test]
fn a_running_turn_whose_process_does_not_go_over_completes_under_the_homes_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-running-turn", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(None);
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        // A provider whose process a hot reload does not hand over (only Codex and Claude go
        // over), and whose turn restart recovery continues, as an OpenCode turn.
        let leased = leased_agent_on(&mut app, "agent-home-1", "dev-stub");
        // The run the home's receipt names for the running turn.
        let run = submit(&mut app, &leased, "running turn\n", "home-prompt-1", None);

        let swap = stop_for_hot_reload(&mut app, &[]);
        drop(app);
        let app = Arc::new(Mutex::new(next_program(&config, swap)));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let _recovery = router.runtime_state().spawn_durable_restart_recovery();

        // The home completes the turn under its receipt's run once recovery started its provider.
        let deadline = Instant::now() + Duration::from_secs(20);
        let completed =
            loop {
                let completed = RemoteLeaseRuntime::new(&mut *app.lock().await)
                    .complete_leased_prompt(&leased.id, "home-prompt-1", &run);
                if completed.is_ok() || Instant::now() >= deadline {
                    break completed;
                }
                sleep(Duration::from_millis(50)).await;
            };
        let again = RemoteLeaseRuntime::new(&mut *app.lock().await).complete_leased_prompt(
            &leased.id,
            "home-prompt-1",
            &run,
        );
        app.lock()
            .await
            .teardown_provider_processes(Some("dev-stub"), true)
            .expect("clean the fixture's provider processes");
        let completed = completed.unwrap_or_else(|error| {
            panic!("the running turn goes on under the home's run `{run}` after the hot reload: {error}")
        });
        assert_eq!(
            completed.completed.status(),
            crate::session::PromptStatus::Completed,
            "the turn completes, not ended by the hot reload"
        );
        assert!(
            again.is_err(),
            "the turn completes once at the home: {again:?}"
        );
    });
}

/// The workflow tool call a leased provider makes with its tool token, as the worker answers it.
async fn send_workflow_output(app: &Arc<Mutex<DaemonApp>>, token: &str) -> String {
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(app),
        1,
    );
    router
        .runtime_state()
        .dispatch_authenticated_runtime_tool_call(
            token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "workflow_output_json": serde_json::json!({"answer": "done"}).to_string(),
                "delivery_token": "workflow-ack:node-run-1",
            }),
        )
        .await
        .map(|result| format!("handled: {}", result.payload))
        .unwrap_or_else(|error| error.to_string())
}

#[test]
fn a_remote_workflow_turn_sends_its_output_home_after_the_hot_reload() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-workflow", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(None);
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let leased = leased_agent(&mut app, "agent-home-1");
        let context = RemoteWorkflowTurnContext {
            home_kernel_id: "home-kernel".into(),
            home_session_id: "session-agent-home-1".into(),
            home_agent_id: "agent-home-1".into(),
            workflow_run_id: "workflow-run-1".into(),
            workflow_node_run_id: "node-run-1".into(),
            delivery_token: "workflow-ack:node-run-1".into(),
        };
        let run = submit(
            &mut app,
            &leased,
            "workflow turn\n",
            "home-prompt-1",
            Some(context),
        );
        let token = app
            .providers
            .get_run(&run)
            .expect("the leased run")
            .runtime_mcp_auth_token()
            .expect("the leased run calls the kernel's tools")
            .to_string();
        let app = Arc::new(Mutex::new(app));
        // This worker has no relay: the call fails where it leaves for the home.
        let before = send_workflow_output(&app, &token).await;

        // The provider process goes on across the swap with its run id and tool token.
        let swap = stop_for_hot_reload(&mut *app.lock().await, std::slice::from_ref(&run));
        drop(app);
        let app = Arc::new(Mutex::new(next_program(&config, swap)));
        let after = send_workflow_output(&app, &token).await;
        crate::hot_reload::end_unclaimed_providers();
        app.lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        assert_eq!(
            after, before,
            "the workflow output takes the same way home after the hot reload as before it"
        );
    });
}

#[test]
fn a_held_turn_runs_with_its_steer_under_the_homes_run_after_the_hot_reload() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-held-steer", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(Some(1));
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let first = leased_agent(&mut app, "agent-first");
        let second = leased_agent(&mut app, "agent-second");
        submit(&mut app, &first, "first turn\n", "home-prompt-first", None);
        // The run the home's receipt names for the held turn.
        let held_run = submit(
            &mut app,
            &second,
            "held remote prompt\n",
            "home-prompt-second",
            None,
        );
        assert!(RemoteLeaseRuntime::new(&mut app).leased_turn_is_waiting_for_capacity(&second.id));
        let (_, steer_dispatch) = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &second.id,
                "steer-1",
                "home-prompt-second",
                "more context",
                "",
                Vec::new(),
            )
            .expect("the worker accepts the steer for the held turn");
        assert!(
            steer_dispatch.is_none(),
            "the steer rides with the held turn"
        );

        // No provider process goes on across the swap: a Codex or Claude provider whose turn never
        // started is not handed over, and the running turn ends, so a slot opens.
        let swap = stop_for_hot_reload(&mut app, &[]);
        drop(app);
        let app = Arc::new(Mutex::new(next_program(&config, swap)));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let _recovery = router.runtime_state().spawn_durable_restart_recovery();

        // The home drains the held turn under its receipt's run; its provider echoes what it gets.
        let mut output = String::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut settle_until = None;
        loop {
            {
                let mut app = app.lock().await;
                if let Ok(Some((_, event))) = RemoteLeaseRuntime::new(&mut app)
                    .drain_leased_runtime_projection(&second.id, &held_run, true)
                {
                    output.extend(provider_output(event));
                }
            }
            if settle_until.is_none() && output.contains("held remote prompt") {
                settle_until = Some(Instant::now() + Duration::from_millis(500));
            }
            if settle_until.is_some_and(|until| Instant::now() >= until)
                || Instant::now() >= deadline
            {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let agent_run = app
            .lock()
            .await
            .providers
            .get_latest_run_for_agent(&second.backing_session_id, &second.backing_agent_id)
            .map(|run| run.id().to_string());
        app.lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        let prompts = output.matches("held remote prompt").count();
        assert!(
            prompts > 0,
            "the held turn starts after the hot reload: {output:?}"
        );
        assert_eq!(
            agent_run.as_deref(),
            Some(held_run.as_str()),
            "the held turn's provider runs under the run the home's receipt names"
        );
        assert_eq!(
            output.matches("more context").count(),
            prompts,
            "the steer accepted before the hot reload is delivered once, with its turn: {output:?}"
        );
    });
}

#[test]
fn a_held_turn_keeps_the_homes_run_and_its_steer_across_a_second_hot_reload_before_recovery() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-held-twice", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(Some(1));
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let first = leased_agent(&mut app, "agent-first");
        let second = leased_agent(&mut app, "agent-second");
        submit(&mut app, &first, "first turn\n", "home-prompt-first", None);
        let held_run = submit(
            &mut app,
            &second,
            "held remote prompt\n",
            "home-prompt-second",
            None,
        );
        RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &second.id,
                "steer-1",
                "home-prompt-second",
                "more context",
                "",
                Vec::new(),
            )
            .expect("the worker accepts the steer for the held turn");

        // The worker is replaced, and replaced again before its recovery claims the run it
        // reserved for the held turn.
        let swap = stop_for_hot_reload(&mut app, &[]);
        drop(app);
        let mut app = next_program(&config, swap);
        let swap = stop_for_hot_reload(&mut app, &[]);
        drop(app);
        let app = Arc::new(Mutex::new(next_program(&config, swap)));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let _recovery = router.runtime_state().spawn_durable_restart_recovery();

        let mut output = String::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut settle_until = None;
        loop {
            {
                let mut app = app.lock().await;
                if let Ok(Some((_, event))) = RemoteLeaseRuntime::new(&mut app)
                    .drain_leased_runtime_projection(&second.id, &held_run, true)
                {
                    output.extend(provider_output(event));
                }
            }
            if settle_until.is_none() && output.contains("held remote prompt") {
                settle_until = Some(Instant::now() + Duration::from_millis(500));
            }
            if settle_until.is_some_and(|until| Instant::now() >= until)
                || Instant::now() >= deadline
            {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let agent_run = app
            .lock()
            .await
            .providers
            .get_latest_run_for_agent(&second.backing_session_id, &second.backing_agent_id)
            .map(|run| run.id().to_string());
        app.lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        assert_eq!(
            agent_run.as_deref(),
            Some(held_run.as_str()),
            "after both hot reloads the held turn's provider runs under the run the home's receipt names"
        );
        let prompts = output.matches("held remote prompt").count();
        assert!(
            prompts > 0,
            "the held turn starts after the hot reloads: {output:?}"
        );
        assert_eq!(
            output.matches("more context").count(),
            prompts,
            "the steer accepted before the hot reloads is delivered once, with its turn: {output:?}"
        );
    });
}

#[test]
fn a_second_recovery_pass_leaves_a_restored_held_turn_in_its_place() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-held-second-pass", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(Some(1));
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let first = leased_agent(&mut app, "agent-first");
        let second = leased_agent(&mut app, "agent-second");
        let third = leased_agent(&mut app, "agent-third");
        submit(&mut app, &first, "first turn\n", "home-prompt-first", None);
        let second_run = submit(
            &mut app,
            &second,
            "second held prompt\n",
            "home-prompt-second",
            None,
        );
        let third_run = submit(
            &mut app,
            &third,
            "third held prompt\n",
            "home-prompt-third",
            None,
        );
        assert!(RemoteLeaseRuntime::new(&mut app).leased_turn_is_waiting_for_capacity(&third.id));

        // The held runs' launch identities come over, so the first pass gives both held turns
        // their runs; this covers what a later pass does with them.
        let kept = [second_run, third_run];
        let swap = stop_for_hot_reload(&mut app, &kept);
        drop(app);
        let app = Arc::new(Mutex::new(next_program(&config, swap)));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        runtime.recover_durable_runtime_after_restart().await;
        // Recovery passes again, as it does while another target is still failing, with the
        // first turn still in the one slot: the held turns wait where they are.
        let second_pass = runtime.recover_durable_runtime_after_restart().await;

        let mut output = String::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            {
                let mut app = app.lock().await;
                let run = app
                    .providers
                    .get_run_for_agent(&third.backing_session_id, &third.backing_agent_id)
                    .map(|run| run.id().to_string());
                if let Some(run) = run {
                    if let Ok(Some((_, event))) = RemoteLeaseRuntime::new(&mut app)
                        .drain_leased_runtime_projection(&third.id, &run, true)
                    {
                        output.extend(provider_output(event));
                    }
                }
            }
            sleep(Duration::from_millis(50)).await;
        }
        let still_held = RemoteLeaseRuntime::new(&mut *app.lock().await)
            .leased_turn_is_waiting_for_capacity(&third.id);
        for run in &kept {
            crate::hot_reload::forget_unclaimed_run_for_test(run);
        }
        app.lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        assert!(
            !output.contains("third held prompt"),
            "a later recovery pass does not start a held turn past the worker's capacity: {output:?}"
        );
        assert!(
            still_held,
            "the third turn still waits for capacity in its place"
        );
        assert_eq!(
            second_pass.failed_reconciliations, 0,
            "a later pass leaves the held turns waiting instead of recovering their providers again: {second_pass:?}"
        );
    });
}
