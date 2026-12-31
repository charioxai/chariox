// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3213: an accepted message must never vanish when the agent's provider program restarts
//! during handover. Before the provider send boundary it goes out once on a fresh run (or the
//! reload defers); once half handed over (`Dispatching`), it is never auto-resent twice and
//! returns to the prompt bar with a plain non-retryable `interrupted_by_restart` explanation.

use super::*;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderRunState,
    RuntimeProviderRun,
};
use crate::session::{DurablePromptDeliveryPhase, PromptSubmissionOutcome};
use chariox_kernel_state::runtime::state::provider_reload::{
    ProviderReloadOutcome, ProviderReloadReason,
};
use std::time::Duration;

fn stub_launch_result(label: &str) -> ProviderLaunchResult {
    ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: label.to_string(),
        pty_target: None,
        pty_program: None,
        pty_args: Vec::new(),
        pty_env: Default::default(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: None,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting until {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Window 1: a prompt starting its provider run (`Starting`, before `active_prompt` exists)
/// must not have its starting run killed by a concurrent idle provider reload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_provider_reload_during_starting_handover_defers_instead_of_killing_prompt() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("row3213-starting-handover");
    let fake_claude = root.path().join("fake-claude");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").expect("fake claude should write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o700))
            .expect("fake claude should be executable");
    }
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

    let config = crate::config::DaemonConfig::for_tests();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            root.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("claude-p")
                    .with_model("claude-sonnet-5-5")
                    .with_effort("low"),
            ),
        )
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let account_id = agent.provider_account_profile().to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    crate::test_support::authenticate_provider_account(
        &runtime.owned.provider_account_profiles,
        owner,
        "claude",
        &account_id,
    )
    .expect("claude account should authenticate");
    let environment = runtime
        .owned
        .provider_account_profiles
        .resolve_environment(owner, "claude", &account_id)
        .expect("claude account environment should resolve");
    let config_dir = environment
        .get("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated_env_test sets HOME"))
                .join(".claude")
        });
    std::fs::create_dir_all(&config_dir).expect("claude config dir should exist");
    std::fs::write(
        config_dir.join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"synthetic-fixture"}}"#,
    )
    .expect("synthetic claude credentials fixture should write");

    // Simulate the cold-start handover window held by `prompt_dispatch.rs`: the run is
    // `Starting` and `begin_starting_prompt_run` is active, while `active_prompt` is still None.
    let start_request = LaunchProviderRequest::new(
        &session_id,
        "claude",
        "claude-p",
        &account_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&agent_id)
    .with_owner_user_id(owner)
    .with_variant(Some("low".to_string()));
    let starting_run = RuntimeProviderRun::new(
        "run-row3213-starting",
        &start_request,
        stub_launch_result("row3213-starting"),
    );
    assert_eq!(starting_run.state(), ProviderRunState::Starting);
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(starting_run.clone());
    let _starting_guard = runtime
        .owned
        .session_projection
        .begin_starting_prompt_run(&session_id, &agent_id);

    let outcome = runtime
        .reload_agent_provider_if_idle_for_reason(
            &session_id,
            &agent_id,
            &ProviderReloadReason::RuntimeToolCatalog,
        )
        .await
        .expect("reload check should succeed");

    assert_eq!(
        outcome,
        ProviderReloadOutcome::Deferred,
        "a reload during a prompt's Starting handover must defer instead of terminating the Starting run"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(starting_run.id())
            .expect("starting run still registered")
            .state(),
        ProviderRunState::Starting,
        "the Starting provider run must stay alive for the prompt starting it"
    );
}

/// Window 2: an accepted prompt (`DurablePromptDeliveryPhase::Accepted`, provably never written to
/// the provider) whose provider run restarts during handover after `dispatch_off_ended_run` and
/// before `enqueue_structured_prompt_submit` must reroute once to a fresh run instead of vanishing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_accepted_prompt_reroutes_once_when_provider_restarts_during_handover_before_send()
{
    let worktree = crate::test_support::TestWorktree::new("row3213-accepted-handover");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "slow-structured")
                .with_model("primary-model")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("agent should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    let first_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "slow-structured",
                "default",
                "primary-model",
            )
            .with_agent_id(agent.id())
            .with_working_directory(worktree.path().to_path_buf()),
        )
        .expect("first run should launch");
    app.update_provider_run_projection(first_run.clone());
    let first_run_id = first_run.id().to_string();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();

    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row3213-accepted-msg",
            &attachment_id,
            &agent_id,
            "do not drop this accepted message",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submission = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("prompt submission should succeed");
    let PromptSubmissionOutcome::Started { prompt } = submission.outcome else {
        panic!("prompt should start immediately: {:?}", submission.outcome);
    };
    let prompt_id = prompt.id().to_string();
    let dispatch = submission
        .dispatch
        .expect("dispatch envelope should be produced");
    assert_eq!(dispatch.provider_run_id, first_run_id);

    // Hold the Room secret-observation barrier awaited inside `submit_structured_prompt_with_handoff`
    // AFTER `dispatch_off_ended_run` already saw `first_run` Running, while the prompt is still
    // `Accepted` (provably never sent to any provider).
    let barrier_guard = runtime
        .owned
        .room_secret_observations
        .barrier(&session_id)
        .expect("room barrier should exist")
        .write_owned()
        .await;

    runtime.spawn_prompt_dispatch(dispatch, runtime.provider_runtime_lanes.clone());

    until(
        "dispatch passed dispatch_off_ended_run and entered handover",
        || {
            runtime
                .owned
                .prompt_activity
                .read()
                .contains_key(&first_run_id)
        },
    )
    .await;
    // Let the dispatch task progress to the room barrier await.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Confirm the prompt is still Accepted (never crossed into Dispatching).
    let session_snap = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let active_before_restart = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session_snap, &agent_id)
        .expect("prompt should still be active");
    assert_ne!(
        active_before_restart.durable_delivery_phase(),
        Some(DurablePromptDeliveryPhase::Dispatching),
        "prompt has not yet crossed the provider send boundary"
    );

    // Simulate the provider program restarting during the handover: `first_run` terminates.
    let ended = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &first_run_id)
        .expect("first run should terminate")
        .into_run();
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, ended.id())
        .expect("active pointer should clear");
    runtime.owned.provider_run_projection.update(ended);

    // Release the handover barrier so dispatch resumes against the ended run.
    drop(barrier_guard);

    until(
        "dispatch either submits on a fresh run or settles the prompt",
        || {
            let submitted = runtime
                .owned
                .provider_store
                .recorded_structured_submit_prompts()
                .iter()
                .any(|(_, pid, _)| pid == &prompt_id);
            let settled = runtime
                .owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .ok()
                .flatten()
                .is_some();
            submitted || settled
        },
    )
    .await;

    let submits: Vec<_> = runtime
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .into_iter()
        .filter(|(_, pid, _)| pid == &prompt_id)
        .collect();
    assert_eq!(
        submits.len(),
        1,
        "accepted prompt must be delivered exactly once onto a fresh run, never dropped (submits={submits:?})"
    );
    assert_ne!(
        submits[0].0, first_run_id,
        "rerouted prompt must run on the replacement provider run, not the ended run"
    );
}

/// Window 3: once a prompt crosses into `Dispatching` (half handed over, uncertain whether the
/// restarted provider took it), it must NEVER be auto-resent twice (`dispatch_off_ended_run` must
/// refuse to replay it) and its failure settlement must carry non-retryable
/// `TurnOutcomeKind::InterruptedByRestart` so the UI returns it to the Prompt bar with a plain
/// explanation sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_half_handed_over_prompt_returns_to_prompt_bar_and_never_sends_twice() {
    let worktree = crate::test_support::TestWorktree::new("row3213-half-handover");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "lost-ack-structured")
                .with_model("primary-model")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("agent should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    let first_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "lost-ack-structured",
                "default",
                "primary-model",
            )
            .with_agent_id(agent.id())
            .with_working_directory(worktree.path().to_path_buf()),
        )
        .expect("first run should launch");
    app.update_provider_run_projection(first_run.clone());
    let first_run_id = first_run.id().to_string();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();

    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row3213-half-msg",
            &attachment_id,
            &agent_id,
            "half handed over message",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submission = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("prompt submission should succeed");
    let PromptSubmissionOutcome::Started { prompt } = submission.outcome else {
        panic!("prompt should start immediately: {:?}", submission.outcome);
    };
    let prompt_id = prompt.id().to_string();
    let dispatch = submission
        .dispatch
        .expect("dispatch envelope should be produced");

    // Dispatch crosses into `Dispatching` and submits to `lost-ack-structured` (which loses the
    // acknowledgement after taking the write).
    runtime.spawn_prompt_dispatch(dispatch.clone(), runtime.provider_runtime_lanes.clone());

    until(
        "prompt crossed into Dispatching and entered mailbox",
        || {
            runtime
                .owned
                .provider_store
                .recorded_structured_submit_prompts()
                .iter()
                .any(|(_, pid, _)| pid == &prompt_id)
        },
    )
    .await;

    // Even if the run terminates while the prompt is in `Dispatching`, `dispatch_off_ended_run`
    // must NEVER auto-replay a half-handed-over prompt onto a fresh run.
    let ended = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &first_run_id)
        .expect("first run should terminate")
        .into_run();
    runtime.owned.provider_run_projection.update(ended);

    let rerouted = runtime
        .dispatch_off_ended_run(&dispatch)
        .await
        .expect("dispatch_off_ended_run should not error");
    assert!(
        rerouted.is_none(),
        "a half-handed-over (Dispatching) prompt must NEVER be auto-rerouted to a second run"
    );

    // Wait for `lost-ack-structured`'s failed submit job to finish and reap it.
    until("lost-ack submit settled after reaping", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .ok()
            .flatten()
            .is_some()
    })
    .await;

    let submits: Vec<_> = runtime
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .into_iter()
        .filter(|(_, pid, _)| pid == &prompt_id)
        .collect();
    assert_eq!(
        submits.len(),
        1,
        "half-handed-over prompt must never be sent more than once (submits={submits:?})"
    );

    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .expect("history loads")
        .expect("settlement event should exist");
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"], "interrupted_by_restart",
        "half-handed-over prompt must settle as interrupted_by_restart so the UI returns it to the Prompt bar: {:?}",
        settlement.metadata
    );
    assert_eq!(
        settlement.metadata["turn_outcome"]["retryable"], false,
        "interrupted_by_restart for a half-handed-over prompt must be non-retryable (Row 2159 prompt-bar draft contract): {:?}",
        settlement.metadata
    );
}

/// Helper that creates an isolated Room with a `claude` agent and synthetic credentials so
/// policy reloads and profile updates can run without launching a real provider binary.
async fn claude_handover_fixture(
    name: &str,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    String,
) {
    let root = crate::test_support::TestWorktree::new(name);
    let fake_claude = root.path().join("fake-claude");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").expect("fake claude should write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o700))
            .expect("fake claude should be executable");
    }
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_string();
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            root.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("claude-p")
                    .with_model("claude-sonnet-5-5")
                    .with_effort("low"),
            ),
        )
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-claude-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let account_id = agent.provider_account_profile().to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    crate::test_support::authenticate_provider_account(
        &runtime.owned.provider_account_profiles,
        &owner,
        "claude",
        &account_id,
    )
    .expect("claude account should authenticate");
    let environment = runtime
        .owned
        .provider_account_profiles
        .resolve_environment(&owner, "claude", &account_id)
        .expect("claude account environment should resolve");
    let config_dir = environment
        .get("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated_env_test sets HOME"))
                .join(".claude")
        });
    std::fs::create_dir_all(&config_dir).expect("claude config dir should exist");
    std::fs::write(
        config_dir.join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"synthetic-fixture"}}"#,
    )
    .expect("synthetic claude credentials fixture should write");

    (
        root,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        account_id,
        owner,
    )
}

/// Point 1: a `Starting` run with NO message being handed over (neither `active_prompt` nor
/// `is_starting_prompt_run`) is NOT busy: changing model ends that idle start immediately, and
/// an idle reload ends it instead of spinning in `pending_provider_reloads`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_idle_starting_run_without_prompt_handover_ends_on_model_change_and_reload() {
    crate::test_support::isolated_env_test!();
    let (_root, runtime, session_id, agent_id, _attachment_id, account_id, owner) =
        claude_handover_fixture("row3213-idle-starting").await;

    // 1. Model change on a dev-stub agent ends an idle Starting run immediately.
    let model_agent = runtime
        .with_app_side_effect(|app| {
            crate::app::KernelSessionService::new(app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                        .with_model("primary-model"),
                )
                .expect("dev-stub agent should spawn")
        })
        .await;
    let model_agent_id = model_agent.id().to_string();
    let start_request = LaunchProviderRequest::new(
        &session_id,
        "dev-stub",
        "dev-stub",
        "default",
        "primary-model",
    )
    .with_agent_id(&model_agent_id)
    .with_owner_user_id(&owner);
    let idle_starting = RuntimeProviderRun::new(
        "run-row3213-idle-starting-model",
        &start_request,
        stub_launch_result("row3213-idle-starting-model"),
    );
    assert_eq!(idle_starting.state(), ProviderRunState::Starting);
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(idle_starting.clone());

    runtime
        .update_agent_profile(
            &session_id,
            &model_agent_id,
            &owner,
            None,
            None,
            Some("next-model".to_string()),
            None,
        )
        .await
        .expect("model change on idle Starting agent should succeed");
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(idle_starting.id())
            .expect("run stays in store")
            .state(),
        ProviderRunState::Ended,
        "an idle Starting run with no prompt handover must end immediately on model change"
    );

    // 2. Idle reload ends an idle Starting run immediately (no poller spin).
    let reload_request = LaunchProviderRequest::new(
        &session_id,
        "claude",
        "claude-p",
        &account_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&agent_id)
    .with_owner_user_id(&owner)
    .with_variant(Some("low".to_string()));
    let idle_starting_reload = RuntimeProviderRun::new(
        "run-row3213-idle-starting-reload",
        &reload_request,
        stub_launch_result("row3213-idle-starting-reload"),
    );
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(idle_starting_reload.clone());

    let outcome = runtime
        .reload_agent_provider_if_idle_for_reason(
            &session_id,
            &agent_id,
            &ProviderReloadReason::RuntimeToolCatalog,
        )
        .await
        .expect("idle reload should succeed");
    assert_eq!(
        outcome,
        ProviderReloadOutcome::Reloaded,
        "an idle Starting run without prompt handover must reload immediately, not defer"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(idle_starting_reload.id())
            .expect("run stays in store")
            .state(),
        ProviderRunState::Ended
    );
}

/// Condition 1: a person changing model while a message is being handed over (cold-start
/// `begin_starting_prompt_run`) must NOT kill the starting run; it commits the new model and
/// marks the live run stale so handover completes cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_model_change_during_starting_handover_keeps_run_and_marks_stale() {
    let worktree = crate::test_support::TestWorktree::new("row3213-model-during-handover");
    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_string();
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults::new("dev-stub").with_model("primary-model"),
        ))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let start_request = LaunchProviderRequest::new(
        &session_id,
        "dev-stub",
        "dev-stub",
        "default",
        "primary-model",
    )
    .with_agent_id(&agent_id)
    .with_owner_user_id(&owner);
    let starting_run = RuntimeProviderRun::new(
        "run-row3213-model-handover",
        &start_request,
        stub_launch_result("row3213-model-handover"),
    );
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(starting_run.clone());
    let _starting_guard = runtime
        .owned
        .session_projection
        .begin_starting_prompt_run(&session_id, &agent_id);

    runtime
        .update_agent_profile(
            &session_id,
            &agent_id,
            &owner,
            None,
            None,
            Some("next-model".to_string()),
            None,
        )
        .await
        .expect("model change during starting handover should succeed");

    let run = runtime
        .owned
        .provider_store
        .get_run(starting_run.id())
        .expect("starting run still registered");
    assert_eq!(
        run.state(),
        ProviderRunState::Starting,
        "changing model during a message's starting handover must keep the Starting run alive"
    );
    assert!(
        run.settings_stale(),
        "the Starting run must be marked stale so the new model applies cleanly"
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent exists")
            .model(),
        Some("next-model")
    );
}

/// Condition 2: a reload deferred because a message is starting waits through the turn, then
/// runs ONCE at the next idle moment (turn end) via the existing pending-reload mark, so the
/// old run ends and the next message goes to a new run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_deferred_reload_during_starting_handover_runs_once_at_turn_end_and_next_message_uses_new_run(
) {
    crate::test_support::isolated_env_test!();
    let (_root, runtime, session_id, agent_id, attachment_id, account_id, owner) =
        claude_handover_fixture("row3213-deferred-reload-fires").await;

    let start_request = LaunchProviderRequest::new(
        &session_id,
        "claude",
        "claude-p",
        &account_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&agent_id)
    .with_owner_user_id(&owner)
    .with_variant(Some("low".to_string()));
    let old_run = RuntimeProviderRun::new(
        "run-row3213-deferred-old",
        &start_request,
        stub_launch_result("row3213-deferred-old"),
    );
    let old_run_id = old_run.id().to_string();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(old_run);

    let starting_guard = runtime
        .owned
        .session_projection
        .begin_starting_prompt_run(&session_id, &agent_id);

    // 1. Trigger a catalog reload while the message is starting -> deferred and remembered.
    let outcome = runtime
        .refresh_agent_runtime_tool_catalog(&session_id, &agent_id)
        .await
        .expect("catalog refresh should defer cleanly");
    assert_eq!(outcome, ProviderReloadOutcome::Deferred);
    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(&agent_id),
        "deferred reload must leave the pending waiting mark"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&old_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Starting
    );

    // 2. Finish starting the run, admit the active prompt, drop starting guard; reload still waits.
    {
        let mut store = runtime.owned.provider_store.write();
        store.get_run_mut(&old_run_id).unwrap().mark_running();
    }
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            crate::session::PromptQueueItem::new(
                "row3213-first-turn",
                &attachment_id,
                &agent_id,
                "first message",
                crate::session::PromptStatus::Queued,
            ),
            false,
            true,
        )
        .expect("first turn should start");
    drop(starting_guard);

    // Confirm the reload stays pending while the turn is active.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&old_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Running,
        "deferred reload must keep waiting while the turn is active"
    );
    assert!(runtime
        .owned
        .pending_provider_reloads
        .write()
        .contains_key(&agent_id));

    // 3. End the turn -> kick_pending_provider_reload fires and retires old_run once.
    runtime
        .settle_owned_provider_prompt(&session_id, &old_run_id, true, false, true)
        .await
        .expect("turn settlement should succeed");

    until(
        "deferred reload ends old_run and clears pending mark",
        || {
            let ended = runtime
                .owned
                .provider_store
                .get_run(&old_run_id)
                .is_ok_and(|run| run.state() == ProviderRunState::Ended);
            let cleared = !runtime
                .owned
                .pending_provider_reloads
                .write()
                .contains_key(&agent_id);
            ended && cleared
        },
    )
    .await;

    // 4. Next message cannot bind to the retired old_run: it must go to a fresh run.
    let current_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id);
    assert!(
        current_run
            .as_ref()
            .is_none_or(|run| run.id() != old_run_id),
        "retired run must not remain active for the next message: {current_run:?}"
    );
    let fresh_run = RuntimeProviderRun::new(
        "run-row3213-deferred-new",
        &start_request,
        stub_launch_result("row3213-deferred-new"),
    );
    let fresh_run_id = fresh_run.id().to_string();
    {
        let mut store = runtime.owned.provider_store.write();
        let mut fresh = fresh_run;
        fresh.mark_running();
        store.insert_run_for_test(fresh);
    }
    let next = runtime
        .owned
        .submit_local_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-second-turn",
                &attachment_id,
                &agent_id,
                "second message",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("second message submission should succeed")
        .expect("local prompt should submit");
    assert_eq!(
        next.dispatch
            .as_ref()
            .map(|dispatch| dispatch.provider_run_id.as_str()),
        Some(fresh_run_id.as_str()),
        "next message must dispatch to the new run, not the retired run"
    );
}

/// Point 2: if the first run ends during pre-send handover, dispatch reroutes ONCE to a second
/// run; if that second run ALSO ends before send, dispatch stops (never loops further) and
/// notifies BOTH the person (non-retryable `interrupted_by_restart` back to prompt bar) and
/// a bound agent sender (`source_lost` in inbox).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_second_run_ending_during_handover_stops_after_one_reroute_and_tells_sender() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    use crate::provider::ProviderInitializationHold;

    let worktree = crate::test_support::TestWorktree::new("row3213-second-run-ends");
    let config = crate::config::DaemonConfig::for_tests();
    let db_path = config.durable_state_path();
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, sender_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "slow-structured")
                .with_model("primary-model")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("agent should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-second-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    let first_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "slow-structured",
                "default",
                "primary-model",
            )
            .with_agent_id(agent.id())
            .with_working_directory(worktree.path().to_path_buf()),
        )
        .expect("first run should launch");
    app.update_provider_run_projection(first_run.clone());
    let first_run_id = first_run.id().to_string();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let sender_id = sender_agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();

    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row3213-two-ends-msg",
            &attachment_id,
            &agent_id,
            "message hitting two restarts",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submission = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("prompt submission should succeed");
    let PromptSubmissionOutcome::Started { prompt } = submission.outcome else {
        panic!("prompt should start immediately: {:?}", submission.outcome);
    };
    let prompt_id = prompt.id().to_string();
    let dispatch = submission.dispatch.expect("dispatch envelope should exist");

    // Bind an agent-sent inbox message to this prompt so we verify both person & agent notification.
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            room: session_id.clone(),
            owner: String::new(),
            agent: sender_id.clone(),
            prompt: "sender-turn-two-ends".into(),
            run: Some("sender-run-two-ends".into()),
            now,
        })
        .expect("sender task should start");
    let mut msg = occurrence(
        &session_id,
        &agent_id,
        &sender_id,
        "row3213-two-ends-inbox",
        "message",
        serde_json::json!({
            "message": "message hitting two restarts",
            "sender_room_id": session_id,
        }),
    );
    msg.urgent = true;
    let Outcome::Event(enqueued) = store
        .agent_lifecycle(Operation::Send {
            task: "sender-turn-two-ends".into(),
            prompt: "sender-turn-two-ends".into(),
            event: msg,
        })
        .expect("agent message should enqueue")
    else {
        panic!("expected enqueued event");
    };
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_id.clone(),
            sequence: enqueued.sequence,
            prompt: prompt_id.clone(),
            target: None,
            run: None,
            now,
            work: None,
            through: enqueued.sequence,
        })
        .expect("attempt should bind to prompt");

    // Hold handover #1 on first_run at the room barrier, then end first_run.
    let barrier_1 = runtime
        .owned
        .room_secret_observations
        .barrier(&session_id)
        .unwrap()
        .write_owned()
        .await;
    runtime.spawn_prompt_dispatch(dispatch, runtime.provider_runtime_lanes.clone());
    until("first run reached handover", || {
        runtime
            .owned
            .prompt_activity
            .read()
            .contains_key(&first_run_id)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let ended_1 = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &first_run_id)
        .unwrap()
        .into_run();
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, ended_1.id())
        .unwrap();
    runtime.owned.provider_run_projection.update(ended_1);

    // Pause the single reroute's replacement run during init so we can re-arm the barrier for it.
    let init_hold = ProviderInitializationHold::install(&agent_id, Duration::from_secs(10));
    drop(barrier_1);
    until("replacement run init held", || init_hold.holding()).await;

    let barrier_2 = runtime
        .owned
        .room_secret_observations
        .barrier(&session_id)
        .unwrap()
        .write_owned()
        .await;
    init_hold.release();
    drop(init_hold);

    let mut second_run_id = String::new();
    until("second run reached handover", || {
        if let Some(run) = runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .find(|r| r.agent_instance_id() == Some(agent_id.as_str()) && r.id() != first_run_id)
        {
            if runtime.owned.prompt_activity.read().contains_key(run.id()) {
                second_run_id = run.id().to_string();
                return true;
            }
        }
        false
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // End the second run too (marking it ended for profile change so the sentence says restarted).
    let mut ended_2 = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &second_run_id)
        .unwrap()
        .into_run();
    if let Ok(run) = runtime
        .owned
        .provider_store
        .write()
        .get_run_mut(&second_run_id)
    {
        run.mark_ended_for_profile_change();
        ended_2.mark_ended_for_profile_change();
    }
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, ended_2.id())
        .unwrap();
    runtime.owned.provider_run_projection.update(ended_2);
    drop(barrier_2);

    until("prompt settles after second run ends", || {
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .ok()
            .flatten()
            .is_some()
    })
    .await;

    // Must stop after 1 reroute (never create a 3rd run or submit).
    let agent_runs: Vec<_> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .filter(|r| r.agent_instance_id() == Some(agent_id.as_str()))
        .collect();
    assert_eq!(
        agent_runs.len(),
        2,
        "must stop after exactly one reroute (no third run): {agent_runs:?}"
    );
    assert!(runtime
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .is_empty());

    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"], "interrupted_by_restart",
        "{:?}",
        settlement.metadata
    );
    assert_eq!(
        settlement.metadata["turn_outcome"]["retryable"], false,
        "{:?}",
        settlement.metadata
    );
    assert!(
        settlement.metadata["turn_outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("restarted") && reason.contains("did not run")),
        "{:?}",
        settlement.metadata
    );

    // (a) Provably unwritten agent message returns to `pending` (never `failed`/`source_lost`),
    // survives a kernel restart (reopened durable store), and arrives once on the next run.
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(db_path).expect("store reopens");
    let row = reopened
        .agent_inbox(&session_id, &agent_id, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.sequence == enqueued.sequence)
        .expect("agent message row survives restart");
    assert_eq!(
        row.state, "pending",
        "provably unwritten agent message must stay pending across restart: {row:?}"
    );
    assert!(
        reopened
            .agent_inbox(&session_id, &sender_id, 0)
            .unwrap()
            .iter()
            .all(|e| e.kind != "source_lost"),
        "a message still pending for delivery must not falsely report source_lost"
    );

    let next_submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-two-ends-next",
                &attachment_id,
                &agent_id,
                "message hitting two restarts",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("next prompt should start on fresh run");
    let PromptSubmissionOutcome::Started {
        prompt: next_prompt,
    } = next_submission.outcome
    else {
        panic!("next prompt should start");
    };
    let next_prompt_id = next_prompt.id().to_string();
    let next_dispatch = next_submission.dispatch.expect("dispatch should exist");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_id.clone(),
            sequence: enqueued.sequence,
            prompt: next_prompt_id.clone(),
            target: None,
            run: None,
            now: now + 10,
            work: None,
            through: enqueued.sequence,
        })
        .expect("pending agent message can be attempted on next run");
    runtime.spawn_prompt_dispatch(next_dispatch, runtime.provider_runtime_lanes.clone());
    until("pending agent message arrives once on next run", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        store
            .agent_inbox(&session_id, &agent_id, 0)
            .ok()
            .and_then(|rows| rows.into_iter().find(|e| e.sequence == enqueued.sequence))
            .is_some_and(|e| e.state == "accepted")
    })
    .await;
    let total_submits: Vec<_> = runtime
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .into_iter()
        .filter(|(_, pid, _)| pid == &prompt_id || pid == &next_prompt_id)
        .collect();
    assert_eq!(
        total_submits.len(),
        1,
        "agent message must arrive exactly once across two pre-send restarts + restart: {total_submits:?}"
    );
}

/// Condition 3 + Point 5: a half-handed-over (`Dispatching`) message sent by another agent
/// settles its recipient inbox row to `failed` (never auto-replays) and delivers `source_lost`
/// (`interrupted_by_restart`) to the sending agent's inbox; and a run that crashed with its own
/// `terminal_diagnostic` preserves its own crash reason rather than claiming a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_half_handed_over_agent_message_tells_sending_agent_and_crash_keeps_own_reason() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};

    let worktree = crate::test_support::TestWorktree::new("row3213-agent-half-handover");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, sender_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "lost-ack-structured")
                .with_model("primary-model")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("agent should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-agent-msg-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    let first_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "lost-ack-structured",
                "default",
                "primary-model",
            )
            .with_agent_id(agent.id())
            .with_working_directory(worktree.path().to_path_buf()),
        )
        .expect("first run should launch");
    app.update_provider_run_projection(first_run.clone());
    let first_run_id = first_run.id().to_string();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let sender_id = sender_agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();

    store
        .agent_lifecycle(Operation::Begin {
            room: session_id.clone(),
            owner: String::new(),
            agent: sender_id.clone(),
            prompt: "sender-turn-half".into(),
            run: Some("sender-run-half".into()),
            now,
        })
        .expect("sender task should start");
    let mut msg = occurrence(
        &session_id,
        &agent_id,
        &sender_id,
        "row3213-half-agent-msg",
        "message",
        serde_json::json!({
            "message": "run migration once",
            "sender_room_id": session_id,
        }),
    );
    msg.urgent = true;
    let Outcome::Event(enqueued) = store
        .agent_lifecycle(Operation::Send {
            task: "sender-turn-half".into(),
            prompt: "sender-turn-half".into(),
            event: msg,
        })
        .expect("agent message should enqueue")
    else {
        panic!("expected enqueued event");
    };

    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row3213-agent-half-prompt",
            &attachment_id,
            &agent_id,
            "run migration once",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submission = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("prompt submission should succeed");
    let PromptSubmissionOutcome::Started { prompt } = submission.outcome else {
        panic!("prompt should start immediately: {:?}", submission.outcome);
    };
    let prompt_id = prompt.id().to_string();
    let dispatch = submission.dispatch.expect("dispatch envelope should exist");

    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_id.clone(),
            sequence: enqueued.sequence,
            prompt: prompt_id.clone(),
            target: None,
            run: None,
            now,
            work: None,
            through: enqueued.sequence,
        })
        .expect("attempt should bind to prompt");

    runtime.spawn_prompt_dispatch(dispatch, runtime.provider_runtime_lanes.clone());
    until("agent message crossed into Dispatching", || {
        runtime
            .owned
            .provider_store
            .recorded_structured_submit_prompts()
            .iter()
            .any(|(_, pid, _)| pid == &prompt_id)
    })
    .await;

    let mut ended = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &first_run_id)
        .unwrap()
        .into_run();
    if let Ok(run) = runtime
        .owned
        .provider_store
        .write()
        .get_run_mut(&first_run_id)
    {
        run.mark_ended_for_profile_change();
        ended.mark_ended_for_profile_change();
    }
    runtime.owned.provider_run_projection.update(ended);

    until(
        "sender agent receives source_lost and recipient inbox settles to failed",
        || {
            runtime.reap_structured_prompt_jobs_and_dispatch();
            let failed = store
                .agent_inbox(&session_id, &agent_id, 0)
                .ok()
                .and_then(|rows| rows.into_iter().find(|e| e.sequence == enqueued.sequence))
                .is_some_and(|e| e.state == "failed");
            let told = store
                .agent_inbox(&session_id, &sender_id, 0)
                .ok()
                .is_some_and(|rows| rows.iter().any(|e| e.kind == "source_lost"));
            failed && told
        },
    )
    .await;

    let submits: Vec<_> = runtime
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .into_iter()
        .filter(|(_, pid, _)| pid == &prompt_id)
        .collect();
    assert_eq!(submits.len(), 1, "agent message must never send twice");

    let sender_inbox = store.agent_inbox(&session_id, &sender_id, 0).unwrap();
    let lost = sender_inbox
        .iter()
        .find(|e| e.kind == "source_lost")
        .expect("sender must get source_lost");
    assert_eq!(
        lost.payload["public_answer"]["reason"],
        "interrupted_by_restart"
    );
    assert!(
        lost.payload["public_answer"]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("restarted while handing over")),
        "sender detail must carry the non-retryable restart sentence: {lost:?}"
    );

    // Point 5: a provider that crashed on its own with a terminal_diagnostic keeps its own reason.
    let crash_run = RuntimeProviderRun::new(
        "run-row3213-self-crash",
        &LaunchProviderRequest::new(
            &session_id,
            "dev-stub",
            "lost-ack-structured",
            "default",
            "primary-model",
        )
        .with_agent_id(&agent_id),
        stub_launch_result("row3213-self-crash"),
    );
    let crash_run_id = crash_run.id().to_string();
    {
        let mut store = runtime.owned.provider_store.write();
        let mut run = crash_run;
        run.mark_ended();
        run.set_terminal_diagnostic("API Error: 529 Overloaded");
        store.insert_run_for_test(run);
    }
    let session_snap = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session_snap,
            crate::session::PromptQueueItem::new(
                "row3213-crash-prompt",
                &attachment_id,
                &agent_id,
                "crashed handover",
                crate::session::PromptStatus::Queued,
            ),
            false,
            true,
        )
        .unwrap();
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &agent_id,
            "row3213-crash-prompt",
            DurablePromptDeliveryPhase::Dispatching,
            Some(crash_run_id.clone()),
            None,
        )
        .unwrap();
    let _ = runtime.owned.settle_failed_structured_prompt_submit(
        crate::provider::FinishedProviderPromptSubmitJob {
            session_id: session_id.clone(),
            provider_run_id: crash_run_id,
            agent_id: agent_id.clone(),
            prompt_id: "row3213-crash-prompt".into(),
            result: Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "provider acknowledgement lost".into(),
            }),
            settlement_retry_attempt: 0,
            failure: crate::provider::DeliveryFailureReport::Unreported,
        },
    );
    let crash_settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, "row3213-crash-prompt")
        .unwrap()
        .expect("crash settlement exists");
    assert_eq!(
        crash_settlement.metadata["turn_outcome"]["kind"], "overloaded",
        "a provider that crashed with its own diagnostic must keep its own reason, not claim a restart: {:?}",
        crash_settlement.metadata
    );
}

/// (c) Wake pair (timer wake + child-finished wake):
/// 1. Before send (two runs end in a row): timer wake returns to `pending`, survives a durable
///    store reload (kernel restart), and arrives once on the next run.
/// 2. Half handed over (`Dispatching` on an ended run): BOTH a timer wake and a `child_finished`
///    wake recover back to `pending` (never `failed`, so a sleeping agent never hangs) and arrive
///    on the next run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_timer_wake_before_send_stays_pending_and_half_handed_over_settles_once() {
    use crate::durable_state::agent_lifecycle::{occurrence, AgentWake, Operation, Outcome};
    use crate::provider::ProviderInitializationHold;

    let worktree = crate::test_support::TestWorktree::new("row3213-timer-wake-pair");
    let config = crate::config::DaemonConfig::for_tests();
    let db_path = config.durable_state_path();
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent_pre = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "slow-structured")
                .with_model("primary-model")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("pre-send agent should spawn");
    let agent_half = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "lost-ack-structured")
                .with_model("primary-model")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("half-handover agent should spawn");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-timer-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    let pre_run_1 = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "slow-structured",
                "default",
                "primary-model",
            )
            .with_agent_id(agent_pre.id())
            .with_working_directory(worktree.path().to_path_buf()),
        )
        .expect("pre run should launch");
    let half_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "lost-ack-structured",
                "default",
                "primary-model",
            )
            .with_agent_id(agent_half.id())
            .with_working_directory(worktree.path().to_path_buf()),
        )
        .expect("half run should launch");
    app.update_provider_run_projection(pre_run_1.clone());
    app.update_provider_run_projection(half_run.clone());
    let session_id = session.id().to_string();
    let agent_pre_id = agent_pre.id().to_string();
    let agent_half_id = agent_half.id().to_string();
    let attachment_id = attachment.id().to_string();
    let pre_run_1_id = pre_run_1.id().to_string();
    let half_run_id = half_run.id().to_string();

    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();

    let create_and_fire_timer = |agent_id: &str, task_id: &str, wake_id: &str| -> u64 {
        store
            .agent_lifecycle(Operation::Begin {
                room: session_id.clone(),
                owner: String::new(),
                agent: agent_id.to_string(),
                prompt: task_id.to_string(),
                run: Some(format!("run-{task_id}")),
                now,
            })
            .expect("task should begin");
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task_id.to_string(),
                prompt: task_id.to_string(),
                wake: AgentWake {
                    id: wake_id.to_string(),
                    task_id: task_id.to_string(),
                    room_id: session_id.clone(),
                    agent_id: agent_id.to_string(),
                    registration_id: format!("completion-{wake_id}"),
                    kind: "timer".into(),
                    label: format!("timer {wake_id}"),
                    state: String::new(),
                    created_at_ms: now,
                    verified_at_ms: Some(now),
                    next_due_ms: Some(now + 1),
                    interval_ms: None,
                    command: vec![],
                    match_text: None,
                    matched_at_ms: None,
                    pid: None,
                    exit_code: None,
                    summary: String::new(),
                    detail: serde_json::Value::Null,
                    fire_count: 0,
                    missed_fires: 0,
                    last_fired_at_ms: None,
                    last_sequence: None,
                    last_delivery: None,
                    last_delivered_at_ms: None,
                    last_acknowledged_at_ms: None,
                    alerted_sequence: None,
                },
            })
            .expect("timer wake should create");
        store
            .agent_lifecycle(Operation::Yield {
                task: task_id.to_string(),
                prompt: task_id.to_string(),
                registrations: vec![format!("completion-{wake_id}")],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "waiting for timer".into(),
                now: now + 1,
            })
            .expect("task should yield");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: agent_id.to_string(),
                prompt: task_id.to_string(),
                run: format!("run-{task_id}"),
                has_answer: true,
                cancelled: false,
                now: now + 2,
            })
            .expect("task should wait");
        store
            .agent_lifecycle(Operation::FireWakes { now: now + 5 })
            .expect("timer should fire");
        store
            .agent_inbox(&session_id, agent_id, 0)
            .unwrap()
            .into_iter()
            .find(|e| e.source_id == wake_id)
            .expect("fired timer row should be in inbox")
            .sequence
    };

    // Part 1: Timer wake whose run ends twice BEFORE send -> stays pending across restart, then delivers once.
    let pre_seq = create_and_fire_timer(&agent_pre_id, "timer-task-pre", "wake-row3213-pre");
    let pre_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-timer-pre-p1",
                &attachment_id,
                &agent_pre_id,
                "timer wake pre-send",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("timer prompt should submit");
    let PromptSubmissionOutcome::Started { prompt: pre_prompt } = pre_sub.outcome else {
        panic!("timer prompt should start");
    };
    let pre_prompt_id = pre_prompt.id().to_string();
    let pre_dispatch = pre_sub.dispatch.expect("dispatch exists");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_pre_id.clone(),
            sequence: pre_seq,
            prompt: pre_prompt_id.clone(),
            target: None,
            run: None,
            now: now + 6,
            work: None,
            through: pre_seq,
        })
        .expect("timer attempt should bind");

    let b1 = runtime
        .owned
        .room_secret_observations
        .barrier(&session_id)
        .unwrap()
        .write_owned()
        .await;
    runtime.spawn_prompt_dispatch(pre_dispatch, runtime.provider_runtime_lanes.clone());
    until("timer pre-send reached handover #1", || {
        runtime
            .owned
            .prompt_activity
            .read()
            .contains_key(&pre_run_1_id)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let e1 = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &pre_run_1_id)
        .unwrap()
        .into_run();
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, e1.id())
        .unwrap();
    runtime.owned.provider_run_projection.update(e1);

    let init_hold = ProviderInitializationHold::install(&agent_pre_id, Duration::from_secs(10));
    drop(b1);
    until("timer reroute run held", || init_hold.holding()).await;
    let b2 = runtime
        .owned
        .room_secret_observations
        .barrier(&session_id)
        .unwrap()
        .write_owned()
        .await;
    init_hold.release();
    drop(init_hold);

    let mut pre_run_2_id = String::new();
    until("timer pre-send reached handover #2", || {
        if let Some(run) = runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .find(|r| {
                r.agent_instance_id() == Some(agent_pre_id.as_str()) && r.id() != pre_run_1_id
            })
        {
            if runtime.owned.prompt_activity.read().contains_key(run.id()) {
                pre_run_2_id = run.id().to_string();
                return true;
            }
        }
        false
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let e2 = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &pre_run_2_id)
        .unwrap()
        .into_run();
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, e2.id())
        .unwrap();
    runtime.owned.provider_run_projection.update(e2);
    drop(b2);

    until("timer pre-send prompt settled", || {
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_pre_id, &pre_prompt_id)
            .ok()
            .flatten()
            .is_some()
    })
    .await;

    let reopened =
        crate::durable_state::DurableKernelStateStore::open(db_path).expect("store reopens");
    let pre_row = reopened
        .agent_inbox(&session_id, &agent_pre_id, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.sequence == pre_seq)
        .expect("timer row survives restart");
    assert_eq!(
        pre_row.state, "pending",
        "provably unwritten timer wake must stay pending across restart: {pre_row:?}"
    );

    let next_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-timer-pre-p2",
                &attachment_id,
                &agent_pre_id,
                "timer wake pre-send",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("next timer prompt should submit");
    let PromptSubmissionOutcome::Started {
        prompt: next_prompt,
    } = next_sub.outcome
    else {
        panic!("next timer prompt should start");
    };
    let next_prompt_id = next_prompt.id().to_string();
    let next_dispatch = next_sub.dispatch.expect("dispatch exists");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_pre_id.clone(),
            sequence: pre_seq,
            prompt: next_prompt_id.clone(),
            target: None,
            run: None,
            now: now + 20,
            work: None,
            through: pre_seq,
        })
        .expect("pending timer row attempts on next run");
    runtime.spawn_prompt_dispatch(next_dispatch, runtime.provider_runtime_lanes.clone());
    until("pending timer wake arrives once on next run", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        store
            .agent_inbox(&session_id, &agent_pre_id, 0)
            .ok()
            .and_then(|rows| rows.into_iter().find(|e| e.sequence == pre_seq))
            .is_some_and(|e| e.state == "accepted")
    })
    .await;
    let pre_submits: Vec<_> = runtime
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .into_iter()
        .filter(|(_, pid, _)| pid == &pre_prompt_id || pid == &next_prompt_id)
        .collect();
    assert_eq!(
        pre_submits.len(),
        1,
        "timer wake must arrive once: {pre_submits:?}"
    );

    // Part 2: Half-handed-over (`Dispatching`) timer wake recovers back to `pending` and arrives
    // on the next run (never settled as `failed`, so the waiting agent does not stall).
    let half_seq = create_and_fire_timer(&agent_half_id, "timer-task-half", "wake-row3213-half");
    let half_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-timer-half-p",
                &attachment_id,
                &agent_half_id,
                "timer wake half-handed-over",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("half timer prompt should submit");
    let PromptSubmissionOutcome::Started {
        prompt: half_prompt,
    } = half_sub.outcome
    else {
        panic!("half timer prompt should start");
    };
    let half_prompt_id = half_prompt.id().to_string();
    let half_dispatch = half_sub.dispatch.expect("dispatch exists");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_half_id.clone(),
            sequence: half_seq,
            prompt: half_prompt_id.clone(),
            target: None,
            run: None,
            now: now + 30,
            work: None,
            through: half_seq,
        })
        .expect("half timer attempt should bind");

    runtime.spawn_prompt_dispatch(half_dispatch, runtime.provider_runtime_lanes.clone());
    until("half timer wake crossed into Dispatching", || {
        runtime
            .owned
            .provider_store
            .recorded_structured_submit_prompts()
            .iter()
            .any(|(_, pid, _)| pid == &half_prompt_id)
    })
    .await;

    let mut ended_half = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, &half_run_id)
        .unwrap()
        .into_run();
    if let Ok(run) = runtime
        .owned
        .provider_store
        .write()
        .get_run_mut(&half_run_id)
    {
        run.mark_ended_for_profile_change();
        ended_half.mark_ended_for_profile_change();
    }
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, ended_half.id())
        .unwrap();
    runtime.owned.provider_run_projection.update(ended_half);

    until("half timer wake recovers back to pending", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        store
            .agent_inbox(&session_id, &agent_half_id, 0)
            .ok()
            .and_then(|rows| rows.into_iter().find(|e| e.sequence == half_seq))
            .is_some_and(|e| e.state == "pending")
    })
    .await;

    // Launch a fresh working run on agent_half so the recovered timer wake arrives.
    let recovered_run = runtime
        .with_app_side_effect(|app| {
            let run = app
                .launch_provider(
                    LaunchProviderRequest::new(
                        &session_id,
                        "dev-stub",
                        "slow-structured",
                        "default",
                        "primary-model",
                    )
                    .with_agent_id(&agent_half_id)
                    .with_working_directory(worktree.path().to_path_buf()),
                )
                .expect("fresh run should launch");
            app.update_provider_run_projection(run.clone());
            run
        })
        .await;
    let timer_retry_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-timer-half-retry",
                &attachment_id,
                &agent_half_id,
                "timer wake retry",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("timer retry prompt should submit");
    let PromptSubmissionOutcome::Started {
        prompt: timer_retry_prompt,
    } = timer_retry_sub.outcome
    else {
        panic!("timer retry prompt should start");
    };
    let timer_retry_dispatch = timer_retry_sub.dispatch.expect("dispatch exists");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_half_id.clone(),
            sequence: half_seq,
            prompt: timer_retry_prompt.id().to_string(),
            target: None,
            run: None,
            now: now + 40,
            work: None,
            through: half_seq,
        })
        .expect("recovered timer wake attempts on next run");
    runtime.spawn_prompt_dispatch(timer_retry_dispatch, runtime.provider_runtime_lanes.clone());
    until("recovered timer wake arrives on next run", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        store
            .agent_inbox(&session_id, &agent_half_id, 0)
            .ok()
            .and_then(|rows| rows.into_iter().find(|e| e.sequence == half_seq))
            .is_some_and(|e| e.state == "accepted")
    })
    .await;
    runtime
        .settle_owned_provider_prompt(&session_id, recovered_run.id(), true, false, true)
        .await
        .expect("timer retry turn settles");

    // Part 3: Half-handed-over (`Dispatching`) child_finished wake also recovers back to `pending`
    // and arrives on the next run.
    let child_lost_run = runtime
        .with_app_side_effect(|app| {
            let _ = app
                .providers()
                .terminate_run_provider_only(&session_id, recovered_run.id());
            let run = app
                .launch_provider(
                    LaunchProviderRequest::new(
                        &session_id,
                        "dev-stub",
                        "lost-ack-structured",
                        "default",
                        "primary-model",
                    )
                    .with_agent_id(&agent_half_id)
                    .with_working_directory(worktree.path().to_path_buf()),
                )
                .expect("lost-ack run for child_finished should launch");
            app.update_provider_run_projection(run.clone());
            run
        })
        .await;
    let Outcome::Event(child_event) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &session_id,
            &agent_half_id,
            "child-agent-row3213",
            "child-finished-row3213",
            "child_finished",
            serde_json::json!({
                "child_agent_id": "child-agent-row3213",
                "summary": "child finished work",
            }),
        )))
        .expect("child_finished event should occur")
    else {
        panic!("expected child_finished event");
    };
    let child_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-child-half-p",
                &attachment_id,
                &agent_half_id,
                "child finished half-handed-over",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("child_finished prompt should submit");
    let PromptSubmissionOutcome::Started {
        prompt: child_prompt,
    } = child_sub.outcome
    else {
        panic!("child_finished prompt should start");
    };
    let child_prompt_id = child_prompt.id().to_string();
    let child_dispatch = child_sub.dispatch.expect("dispatch exists");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_half_id.clone(),
            sequence: child_event.sequence,
            prompt: child_prompt_id.clone(),
            target: None,
            run: None,
            now: now + 50,
            work: None,
            through: child_event.sequence,
        })
        .expect("child_finished attempt should bind");
    runtime.spawn_prompt_dispatch(child_dispatch, runtime.provider_runtime_lanes.clone());
    until("half child_finished wake crossed into Dispatching", || {
        runtime
            .owned
            .provider_store
            .recorded_structured_submit_prompts()
            .iter()
            .any(|(_, pid, _)| pid == &child_prompt_id)
    })
    .await;
    let mut ended_child_run = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, child_lost_run.id())
        .unwrap()
        .into_run();
    if let Ok(run) = runtime
        .owned
        .provider_store
        .write()
        .get_run_mut(child_lost_run.id())
    {
        run.mark_ended_for_profile_change();
        ended_child_run.mark_ended_for_profile_change();
    }
    runtime
        .owned
        .clear_active_provider_run_session_pointer(&session_id, ended_child_run.id())
        .unwrap();
    runtime
        .owned
        .provider_run_projection
        .update(ended_child_run);

    until("half child_finished wake recovers back to pending", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        store
            .agent_inbox(&session_id, &agent_half_id, 0)
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|e| e.sequence == child_event.sequence)
            })
            .is_some_and(|e| e.state == "pending")
    })
    .await;

    let _child_retry_run = runtime
        .with_app_side_effect(|app| {
            let run = app
                .launch_provider(
                    LaunchProviderRequest::new(
                        &session_id,
                        "dev-stub",
                        "slow-structured",
                        "default",
                        "primary-model",
                    )
                    .with_agent_id(&agent_half_id)
                    .with_working_directory(worktree.path().to_path_buf()),
                )
                .expect("fresh run for child_finished retry should launch");
            app.update_provider_run_projection(run.clone());
            run
        })
        .await;
    let child_retry_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row3213-child-half-retry",
                &attachment_id,
                &agent_half_id,
                "child finished retry",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("child_finished retry prompt should submit");
    let PromptSubmissionOutcome::Started {
        prompt: child_retry_prompt,
    } = child_retry_sub.outcome
    else {
        panic!("child_finished retry prompt should start");
    };
    let child_retry_dispatch = child_retry_sub.dispatch.expect("dispatch exists");
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: agent_half_id.clone(),
            sequence: child_event.sequence,
            prompt: child_retry_prompt.id().to_string(),
            target: None,
            run: None,
            now: now + 60,
            work: None,
            through: child_event.sequence,
        })
        .expect("recovered child_finished attempts on next run");
    runtime.spawn_prompt_dispatch(child_retry_dispatch, runtime.provider_runtime_lanes.clone());
    until("recovered child_finished wake arrives on next run", || {
        runtime.reap_structured_prompt_jobs_and_dispatch();
        store
            .agent_inbox(&session_id, &agent_half_id, 0)
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|e| e.sequence == child_event.sequence)
            })
            .is_some_and(|e| e.state == "accepted")
    })
    .await;
}

/// Real end-to-end `submit_prepared_prompt` + `ProviderInitializationHold`: an idle provider
/// reload arriving while the prompt's cold provider run is `Starting` (inside
/// `await_prompt_provider_start`) must defer instead of killing the run and failing the
/// submission with `cannot perform \`finish prompt provider start\` while ended`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_submit_prompt_during_reload_never_fails_finish_prompt_provider_start() {
    let worktree = crate::test_support::TestWorktree::new("row3213-finish-start-reload");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            },
        ))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            &session_id,
            "row3213-finish-start-reload",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should succeed");
    let attachment_id = attachment.id().to_string();

    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();

    let hold = crate::provider::ProviderInitializationHold::install(
        &agent_id,
        std::time::Duration::from_secs(20),
    );
    let submit_runtime = runtime.clone();
    let submit_session = session_id.clone();
    let submit_attachment = attachment_id.clone();
    let submit_agent = agent_id.clone();
    let submit_task = tokio::spawn(async move {
        submit_runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: submit_session,
                prompt: crate::session::PromptQueueItem::new(
                    "row3213-finish-start-prompt",
                    &submit_attachment,
                    &submit_agent,
                    "message arriving during cold start",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
    });

    until(
        "the prompt's cold provider start is held in Starting",
        || hold.holding(),
    )
    .await;
    let starting_run_id = runtime
        .starting_run_id_without_active_prompt(&session_id, &agent_id)
        .expect("held cold start is in Starting state");

    let _updated = runtime
        .update_agent_profile(
            &session_id,
            &agent_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("next-model".to_string()),
            None,
        )
        .await
        .expect("profile update during held start should not error");

    hold.release();
    drop(hold);

    let submission = tokio::time::timeout(std::time::Duration::from_secs(20), submit_task)
        .await
        .expect("submit_prepared_prompt should complete after hold release")
        .expect("submit task should not panic")
        .unwrap_or_else(|error| {
            panic!(
                "submit_prepared_prompt must not fail when an idle reload arrives during cold start (got: {error})"
            )
        });

    assert!(
        matches!(
            submission.outcome,
            crate::session::PromptSubmissionOutcome::Started { .. }
        ),
        "prompt must start cleanly on the held run: {:?}",
        submission.outcome
    );
    let run = runtime
        .owned
        .provider_store
        .get_run(&starting_run_id)
        .expect("starting run still registered");
    assert_eq!(
        run.state(),
        ProviderRunState::Running,
        "the cold-started run must finish starting into Running"
    );
    assert!(
        run.settings_stale(),
        "the profile update during cold start must defer as settings_stale instead of killing {starting_run_id}"
    );
}

/// An agent in a bound `/sudo` turn granting an MCP to another, idle agent must not re-enter
/// `prompt_state_owner` from inside `try_terminate_idle_run_for_profile_change` and deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3213_sudo_mcp_grant_to_idle_agent_never_deadlocks_provider_reload() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("row3213-sudo-mcp-reload");
    let fake_claude = root.path().join("fake-claude");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").expect("fake claude should write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o700))
            .expect("fake claude should be executable");
    }
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

    let config = crate::config::DaemonConfig::for_tests();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, sudo_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            root.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("claude-p")
                    .with_model("claude-sonnet-5-5")
                    .with_effort("low"),
            ),
        )
        .expect("session should be created");
    let idle_agent = app
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "claude-p")
                .with_model("claude-sonnet-5-5")
                .with_owner_user_id(owner)
                .with_alias("idle-target"),
        )
        .expect("second agent should spawn");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3213-sudo-mcp-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should join session");
    let session_id = session.id().to_string();
    let sudo_agent_id = sudo_agent.id().to_string();
    let idle_agent_id = idle_agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let account_id = idle_agent.provider_account_profile().to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    crate::test_support::authenticate_provider_account(
        &runtime.owned.provider_account_profiles,
        owner,
        "claude",
        &account_id,
    )
    .expect("claude account should authenticate");
    let environment = runtime
        .owned
        .provider_account_profiles
        .resolve_environment(owner, "claude", &account_id)
        .expect("claude account environment should resolve");
    let config_dir = environment
        .get("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated_env_test sets HOME"))
                .join(".claude")
        });
    std::fs::create_dir_all(&config_dir).expect("claude config dir should exist");
    std::fs::write(
        config_dir.join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"synthetic-fixture"}}"#,
    )
    .expect("synthetic claude credentials fixture should write");

    let sudo_run_req = LaunchProviderRequest::new(
        &session_id,
        "claude",
        "claude-p",
        sudo_agent.provider_account_profile(),
        "claude-sonnet-5-5",
    )
    .with_agent_id(&sudo_agent_id)
    .with_owner_user_id(owner)
    .with_variant(Some("low".to_string()));
    let mut sudo_run = RuntimeProviderRun::new(
        "run-row3213-sudo-caller",
        &sudo_run_req,
        stub_launch_result("row3213-sudo-caller"),
    );
    sudo_run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(sudo_run.clone());

    let idle_run_req = LaunchProviderRequest::new(
        &session_id,
        "claude",
        "claude-p",
        &account_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&idle_agent_id)
    .with_owner_user_id(owner);
    let mut idle_run = RuntimeProviderRun::new(
        "run-row3213-idle-target",
        &idle_run_req,
        stub_launch_result("row3213-idle-target"),
    );
    idle_run.mark_running();
    idle_run.set_mcp_servers_for_tests(vec![crate::mcp::CharioxMcpServerConfig::stdio(
        "stale-mcp",
        "true",
        vec![],
    )]);
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(idle_run.clone());

    let snapshot = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should exist");
    let sudo_prompt_outcome = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &snapshot,
            crate::session::PromptQueueItem::new(
                "prompt-row3213-sudo-caller",
                &attachment_id,
                &sudo_agent_id,
                "grant mcp to idle peer",
                crate::session::PromptStatus::Queued,
            ),
            false,
            true,
        )
        .expect("sudo caller prompt should admit");
    let PromptSubmissionOutcome::Started {
        prompt: sudo_prompt,
    } = sudo_prompt_outcome
    else {
        panic!("expected sudo caller prompt to start, got {sudo_prompt_outcome:?}");
    };
    let sudo_entry_id = "sudo:row3213-grant-mcp".to_string();
    assert!(
        runtime.owned.prompt_state_owner.bind_sudo_turn(
            &snapshot,
            &sudo_agent_id,
            sudo_prompt.id(),
            &sudo_entry_id,
        ),
        "running prompt should bind to sudo turn"
    );
    runtime.owned.sudo_turns.lock().unwrap().insert(
        sudo_entry_id.clone(),
        crate::local::KernelSudoTurn {
            entry_id: sudo_entry_id.clone(),
            session_id: session_id.clone(),
            agent_id: sudo_agent_id.clone(),
            owner_user_id: owner.to_string(),
            terminal_id: "term-row3213".to_string(),
            requester: None,
            prompt_id: Some(sudo_prompt.id().to_string()),
            provider_run_id: Some(sudo_run.id().to_string()),
            task_id: None,
            duration_minutes: 60,
            expires_at_ms: Some(crate::session::unix_epoch_ms() + 3_600_000),
            revision: 1,
            warning_sent: false,
            deadline: Some(std::time::Instant::now() + Duration::from_secs(600)),
            placement: None,
            limit_grant: None,
        },
    );

    let grant_request = crate::local::LocalDaemonRequest::GrantAgentExtension(
        crate::local::GrantAgentExtensionRequest {
            workspace_id: None,
            agent_ref: idle_agent_id.clone(),
            kind: crate::local::ExtensionKind::Mcp,
            name: "row3213-mcp".to_string(),
            environment: None,
            credential: None,
            max_safety: None,
        },
    );
    let scoped = runtime
        .with_external_command_authority(Some((&sudo_entry_id, &grant_request)))
        .with_sudo_binding(Some((
            sudo_prompt.id().to_string(),
            sudo_run.id().to_string(),
        )));
    scoped
        .authorize_current_external_command()
        .expect("bound sudo turn must authorize before reload");

    let handle = tokio::runtime::Handle::current();
    let target_id = idle_agent_id.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result =
            handle.block_on(scoped.grant_agent_mcp(&target_id, "row3213-mcp".to_string(), owner));
        let _ = tx.send(result);
    });

    let granted = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("grant_agent_mcp under bound /sudo turn must not deadlock inside provider reload")
        .expect("grant_agent_mcp under bound /sudo turn should succeed");
    assert!(
        granted
            .mcp_grants()
            .iter()
            .any(|name| name == "row3213-mcp"),
        "idle agent should receive granted MCP: {:?}",
        granted.mcp_grants()
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(idle_run.id())
            .expect("idle run still tracked")
            .state(),
        ProviderRunState::Ended,
        "idle target run should terminate for reload after MCP grant"
    );
}
