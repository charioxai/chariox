use super::provider_output_runtime::{
    provider_run_allows_quiet_pty_settlement, provider_run_ids_for_owned_output_pump,
    provider_run_uses_structured_output_pump,
};
use super::*;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Mutex;

mod inert_pty;
mod native_pty_projection;
mod native_trust_card;
use inert_pty::{spawn_inert_pty_for_run, InertPtyCleanup};

async fn owned_runtime_state(app: &Arc<Mutex<DaemonApp>>) -> KernelRuntimeState {
    let (
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    ) = {
        let app_locked = app.lock().await;
        (
            app_locked.config_projection_store(),
            app_locked.session_state_store(),
            app_locked.agents().clone(),
            app_locked.attachments().clone(),
            app_locked.providers().clone(),
            app_locked.provider_process_tracking_store(),
            app_locked.slices(),
            app_locked.session_state_projection_store(),
            app_locked.provider_run_projection_store(),
            app_locked.operational_history_store(),
            app_locked.durable_state_store(),
            app_locked.prompt_state_owner(),
            app_locked.active_turn_store(),
            app_locked.prompt_activity_store(),
            app_locked.prompt_workspace_claim_store(),
            app_locked.structured_output_record_store(),
            app_locked.terminal_stream_store(),
            app_locked.workflow_design_event_store(),
            app_locked.metaagent_event_store(),
            app_locked.workspace_coordinator(),
        )
    };
    KernelRuntimeState::new_with_owned_state(
        Arc::clone(app),
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    )
}

fn sync_external_active_prompt_and_queue_chariox_prompt(
    app: &mut DaemonApp,
    session_id: &str,
    attachment_id: &str,
    agent_id: &str,
) -> (String, String) {
    let external_prompt_id = format!("external:claude:test-session:{agent_id}:user-1");
    let external_prompt = crate::session::PromptQueueItem::new(
        external_prompt_id.clone(),
        "external:claude",
        agent_id,
        "external prompt in progress",
        crate::session::PromptStatus::Running,
    )
    .with_prompt_origin(crate::session::PromptOrigin::External);
    app.prompt_owner_sync_external_active_prompt(session_id, agent_id, Some(external_prompt))
        .expect("external active prompt should sync");

    let queued_prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment_id,
        agent_id,
        "queued from Chariox\n",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Queued { prompt } = app
        .prompt_owner_submit_prepared_prompt(session_id, queued_prompt, false)
        .expect("Chariox prompt should queue behind external active prompt")
    else {
        panic!("Chariox prompt must not start while external prompt is active");
    };
    (external_prompt_id, prompt.id().to_string())
}

fn assert_external_active_prompt_and_queued_chariox_prompt(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    external_prompt_id: &str,
    queued_prompt_id: &str,
) {
    let session_state = runtime
        .owned
        .session_snapshot(session_id)
        .expect("session snapshot should exist");
    let active_prompt = session_state
        .active_prompt_for_agent(agent_id)
        .expect("external prompt should remain active");
    assert_eq!(active_prompt.id(), external_prompt_id);
    assert_eq!(
        active_prompt.prompt_origin(),
        crate::session::PromptOrigin::External
    );
    let queued_prompts = session_state
        .queued_prompts_for_agent(agent_id)
        .expect("queued prompts should be mirrored");
    assert!(
        queued_prompts
            .iter()
            .any(|prompt| prompt.id() == queued_prompt_id),
        "Chariox prompt should stay queued behind external active prompt"
    );
}

#[cfg(target_os = "linux")]
mod agent_memory_limit;
mod agent_peek;
mod agent_tree_state;
mod agent_wake_sources;
mod answer_other_room;
#[cfg(unix)]
mod antigravity_schedule_pause;
#[cfg(unix)]
mod antigravity_unclaimed_steer;
mod app_quiet_tool_guard;
mod approval_lifetime;
mod background_hold;
mod background_tool_settlement;
mod browser_import_execution_gate;
mod child_finished;
mod child_receipts;
mod claude_plan;
mod cleanup_liveness;
mod completion_settlement;
mod deadline_notices;
mod decisions;
mod detached_jobs_teardown;
mod detached_provider_run;
mod diagnostics_timeouts;
mod ended_run_compaction;
mod external_queue;
mod failed_turn_told;
mod finish_with_open_work;
mod finished_child_cleanup;
mod finished_publication;
mod focus_recovery_tests;
mod headless_turn_settlement;
mod history_projection;
mod inbox_sender;
mod large_codex_resume;
mod leased_background_hold;
mod leased_folder;
mod leased_model;
mod leased_output;
mod leased_refused_checkout;
mod mcp_catalog_reload;
mod peer_events;
mod peer_task_follow;
mod process_tool_settlement;
#[cfg(unix)]
mod project_environment_shell;
mod project_queued_environment;
mod prompt_cancellation;
mod prompt_parking;
mod provider_stall;
mod provider_turn_adoption;
mod publication_settlement;
mod pump_selection;
mod quiet_drain_workflow;
mod session_prompt_lock_order;
mod start_without_app_lock;
mod steered_prompt;
mod structured_exit_diagnostic;
mod structured_output;
mod subtree_cascade;
mod vault_notice_join;
#[cfg(unix)]
mod visual_tools;
mod whole_answer;

#[test]
fn dev_stub_runtime_mcp_fixture_keeps_its_turn_open_between_requests() {
    for (model, settles) in [("runtime-mcp-fixture", false), ("default", true)] {
        let request = crate::provider::LaunchProviderRequest::new(
            "session-1",
            "dev-stub",
            "dev-stub",
            "default",
            model,
        )
        .with_agent_id("agent-1");
        let run = crate::provider::RuntimeProviderRun::new(
            "provider-run-dev-stub",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "dev-stub-test".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        assert_eq!(
            provider_run_allows_quiet_pty_settlement(&run),
            settles,
            "{model}"
        );
    }
}

#[test]
fn claude_native_runs_never_use_quiet_pty_settlement() {
    let native_request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "claude",
        "claude",
        "default",
        "sonnet",
    )
    .with_agent_id("agent-1")
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let native_run = crate::provider::RuntimeProviderRun::new(
        "provider-run-native-claude",
        &native_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "native-claude-test".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );

    assert!(!provider_run_allows_quiet_pty_settlement(&native_run));
}

#[test]
fn native_client_codex_runs_keep_structured_output_authority() {
    let request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "codex",
        "codex",
        "default",
        "gpt-5.6-sol",
    )
    .with_agent_id("agent-1")
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let run = crate::provider::RuntimeProviderRun::new(
        "provider-run-native-codex",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "native-codex-test".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("ws://127.0.0.1:45000".to_string()),
        },
    );

    assert!(provider_run_uses_structured_output_pump(&run));
    assert!(!provider_run_allows_quiet_pty_settlement(&run));
}

mod app_card_places;
mod file_pick_revocation;

// MP-08/MP-10: capability continuations survive the requesting client's detach.
#[tokio::test]
async fn mcp_catalog_continuation_uses_kernel_attachment_after_client_detach() {
    let scratch = std::env::temp_dir().join(format!(
        "chariox-extfix-continuation-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                scratch.to_string_lossy(),
                scratch.to_string_lossy(),
            )
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attachment = app
        .attach(crate::attachment::AttachRequest::for_user(
            session.id(),
            "extfix-client",
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
            agent.owner_user_id(),
        ))
        .unwrap();
    let continuation = PendingMcpContinuation {
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        source_prompt_id: None,
        mcp_name: "mid_session_script".into(),
        previous_prompt: "invoke the granted script".into(),
        reload_reason: ProviderReloadReason::RuntimeToolCatalog,
        added_runtime_tools: std::collections::BTreeSet::new(),
        armed_provider_tool_keys: std::collections::BTreeSet::new(),
        armed_provider_output_chars: 0,
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime.owned.detach(attachment.id()).unwrap();
    let source = runtime
        .ensure_mcp_continuation_attachment(&continuation)
        .unwrap();
    assert_ne!(source, attachment.id());
    assert_eq!(
        source,
        runtime
            .ensure_mcp_continuation_attachment(&continuation)
            .unwrap()
    );
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().into(),
        prompt: crate::session::PromptQueueItem::new(
            "extfix-continuation",
            &source,
            agent.id(),
            &continuation.previous_prompt,
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submission = runtime.submit_prepared_prompt(prepared).await.unwrap();
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let attribution = runtime
        .owned
        .ensure_attachment_in_session(session.id(), &source)
        .unwrap();
    assert_eq!(attribution.owner_user_id(), agent.owner_user_id());
    runtime.owned.detach(&source).unwrap();
    std::fs::remove_dir_all(scratch).unwrap();
}

// MP-08/MP-10/MP-11: admission journals a started prompt in one prompt-state
// commit, so publication and the reply wait for one fsync.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn started_local_prompt_commits_its_prompt_state_once() {
    let worktree = crate::test_support::TestWorktree::new("single-prompt-state-commit");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attachment = app
        .attach(crate::attachment::AttachRequest::for_user(
            session.id(),
            "single-commit-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            agent.owner_user_id(),
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let prompt_state_events = || {
        runtime
            .owned
            .durable_state_store
            .load_events_by_kind(crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND)
            .unwrap()
            .into_iter()
            .filter(|event| event.subject_id.as_deref() == Some(session.id()))
            .collect::<Vec<_>>()
    };
    let before = prompt_state_events().len();
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().into(),
            prompt: crate::session::PromptQueueItem::new(
                "single-commit",
                attachment.id(),
                agent.id(),
                "one durable prompt-state commit",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = submission.outcome else {
        panic!("prompt should start on the idle agent");
    };
    let events = prompt_state_events();
    assert_eq!(events.len(), before + 1, "{events:#?}");
    let committed: crate::durable_prompt_state::DurablePromptStateEventPayload =
        serde_json::from_value(events.last().unwrap().payload.clone()).unwrap();
    assert_eq!(
        committed
            .active_prompt
            .map(|active| active.id().to_string()),
        Some(prompt.id().to_string())
    );
}

// MP-08/MP-10: a completion check queued behind a running turn is agent-only;
// no notice may show its internal prompt id to the user's clients.
#[tokio::test]
async fn queued_completion_check_records_no_user_notice() {
    let scratch = std::env::temp_dir().join(format!(
        "chariox-amfix-check-notice-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                scratch.to_string_lossy(),
                scratch.to_string_lossy(),
            )
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attach = |app: &mut DaemonApp, client: &str| {
        app.attach(crate::attachment::AttachRequest::for_user(
            session.id(),
            client,
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
            agent.owner_user_id(),
        ))
        .unwrap()
    };
    let user = attach(&mut app, "amfix-user");
    let kernel = attach(&mut app, "amfix-kernel");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let submit = |id: &'static str, attachment: String| {
        let runtime = &runtime;
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        async move {
            runtime
                .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                    session_id,
                    prompt: crate::session::PromptQueueItem::new(
                        id,
                        &attachment,
                        &agent_id,
                        "text",
                        crate::session::PromptStatus::Queued,
                    )
                    .with_durable_operation(id, format!("task:{id}:1")),
                    force_queue: false,
                    refresh_projection: true,
                })
                .await
                .unwrap()
        }
    };
    let started = submit("amfix-running", user.id().to_string()).await;
    assert!(matches!(
        started.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    for id in ["goal-check-amfix-1-1", "amfix-queued"] {
        let queued = submit(id, kernel.id().to_string()).await;
        assert!(matches!(
            queued.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ));
    }
    let notices = runtime
        .drain_notice_records(session.id(), user.id())
        .await
        .into_iter()
        .map(|notice| notice.message)
        .collect::<Vec<_>>();
    assert!(
        notices.iter().any(|m| m.contains("amfix-queued")),
        "a user prompt queued by another client is still announced: {notices:?}"
    );
    assert!(
        !notices.iter().any(|m| m.contains("goal-check")),
        "the internal completion check must not be announced: {notices:?}"
    );
    std::fs::remove_dir_all(scratch).unwrap();
}

// MP-08/MP-10: a persistent grant does not make a newly registered definition live.
#[tokio::test]
async fn mcp_catalog_reregistration_marks_existing_grant_pending_synchronously() {
    let root = std::env::temp_dir().join(format!(
        "chariox-extfix-registration-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            )
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("opencode")),
        )
        .unwrap();
    app.launch_provider(
        crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "dev-stub",
            "default",
            "default",
        )
        .with_agent_id(agent.id()),
    )
    .unwrap();
    // The inert launch selects dev-stub; restore the provider policy under test
    // without launching or authenticating an official provider in this unit test.
    app.agents()
        .update_agent_profile(agent.id(), Some("opencode".into()), None, None)
        .unwrap();
    let agent = app
        .agents()
        .grant_extension(
            agent.id(),
            crate::extension::ExtensionGrant::script("extfix_registration", "extfix_python"),
        )
        .unwrap();
    assert_eq!(agent.provider(), "opencode");
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    // MP-08/MP-10: other daemon fixtures reuse agent IDs in the shared
    // continuation store. This catalog-only fixture owns an empty store.
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();
    let previous = runtime.runtime_catalog_signature_for_agent(&agent);
    assert_eq!(
        runtime.runtime_catalog_grant_effect(&agent, true),
        ("now", false)
    );
    let source = root.join("fixture.py");
    std::fs::write(&source, "def run() -> str:\n    \"\"\"Return a fixture result.\"\"\"\n    return 'ok'\n\ndef test_run():\n    \"\"\"Validate fixture.\"\"\"\n    assert run() == 'ok'\n").unwrap();
    let registry = crate::script::CharioxScriptRegistry::new(vec![
        crate::script::CharioxScriptRegistry::project_root(&root),
    ]);
    registry
        .install(
            &source,
            Some("extfix_registration"),
            &crate::script::CharioxEnvironmentConfig {
                name: "extfix_python".into(),
                runtime: crate::script::CharioxEnvironmentRuntime::Python {
                    python: "/usr/bin/python3".into(),
                },
            },
        )
        .unwrap();
    runtime.runtime_catalog_registration_changed(&agent, &previous);
    assert_eq!(
        runtime.runtime_catalog_grant_effect(&agent, true),
        ("after_provider_reload", true),
        "MP-08/MP-10 re-registration must report the outstanding reload"
    );
    runtime
        .owned
        .pending_provider_reloads
        .write()
        .remove(agent.id());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
mod credential_copy_recovery;

mod popup_notices;
mod restored_turn_settlement;

mod catalog_continuation;
mod catalog_continuation_nested_loader;
mod catalog_continuation_restart;

mod native_context_rejection;

mod claude_native_turn_poll;
mod ended_run_process_cleanup;
mod leased_answer_being_stored;
mod native_startup_trust;
mod row3053_stopped_reply_wait;
