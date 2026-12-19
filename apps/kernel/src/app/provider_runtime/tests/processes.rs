use super::super::*;
use crate::agent::CreateAgentRequest;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::config::{
    DaemonConfig, UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialSourceConfig,
    UserCredentialUse,
};
use crate::provider::{LaunchProviderRequest, ProviderRunState};
use crate::session::{PromptOrigin, PromptQueueItem, PromptStatus, PromptSubmissionOutcome};

#[test]
fn provider_processes_list_and_teardown_safe_idle_managed_runs() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-list-teardown");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let run = app
        .launch_provider(LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        ))
        .expect("provider launch should succeed");

    let processes = app
        .list_provider_processes(None)
        .expect("provider processes should list");
    assert_eq!(processes.len(), 1);
    assert!(processes[0].teardown_safe);
    assert!(processes[0].attached_session_ids.is_empty());
    assert_eq!(
        processes[0].owner_provider_run_ids,
        vec![run.id().to_string()]
    );
    assert_eq!(app.provider_process_tracking.snapshot().processes.len(), 1);
    assert_eq!(
        app.provider_process_tracking.snapshot().run_processes.len(),
        1
    );
    assert_eq!(
        processes[0].pid,
        app.pty
            .process_id(run.id())
            .expect("pty pid should resolve")
    );

    let torn_down = app
        .teardown_provider_processes(None, false)
        .expect("safe teardown should succeed");
    assert_eq!(torn_down.len(), 1);
    crate::test_support::finish_provider_retirements(&mut app);
    assert!(app
        .list_provider_processes(None)
        .expect("provider processes should relist")
        .is_empty());
    assert!(app
        .provider_process_tracking
        .snapshot()
        .processes
        .is_empty());
    assert!(app
        .provider_process_tracking
        .snapshot()
        .run_processes
        .is_empty());
}

#[test]
fn removing_claude_native_process_cleans_hook_files() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let root = std::env::temp_dir().join(format!(
        "chariox-claude-remote-native-cleanup-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms(),
    ));
    // The kernel removes this root only while it sits directly under the temp dir.
    let _cleanup = crate::test_support::TestTempPath::new(root.clone());
    let context_response_dir = root.join("hook-context-responses");
    let permission_response_dir = root.join("permission-responses");
    std::fs::create_dir_all(&context_response_dir).expect("context response dir should exist");
    std::fs::create_dir_all(&permission_response_dir)
        .expect("permission response dir should exist");
    let events_file = root.join("events.jsonl");
    let context_file = root.join("hidden-context.txt");
    let usage_file = root.join("usage.json");
    std::fs::write(&events_file, "").expect("events file should exist");
    std::fs::write(&context_file, "").expect("context file should exist");
    let request = LaunchProviderRequest::new(
        "session-claude-cleanup",
        "claude",
        "claude",
        "default",
        "claude-sonnet",
    );
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-claude-cleanup",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "claude:native-tui".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec!["-lc".to_string(), "cat".to_string()],
            pty_env: std::collections::BTreeMap::from([
                (
                    "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
                    events_file.display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
                    context_file.display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES".to_string(),
                    context_response_dir.display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES".to_string(),
                    permission_response_dir.display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_USAGE_FILE".to_string(),
                    usage_file.display().to_string(),
                ),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    crate::app::ProviderLaunchProcessRuntime::new(&mut app)
        .spawn_for_launch(&run)
        .expect("Claude native process should start");

    // Removal is one attempt under the app lock; the hook root stays while it is pending.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match crate::app::ProviderLaunchProcessRuntime::new(&mut app).remove_run(run.id()) {
            Ok(_) => break,
            Err(error) if crate::pty::cleanup_retained_for_retry(&error) => {
                assert!(
                    app.pty().has_process(run.id()),
                    "a pending removal keeps the live PTY"
                );
                assert!(root.exists(), "the hook root outlives a pending removal");
                assert!(
                    std::time::Instant::now() < deadline,
                    "Claude native process should stop: {error}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => panic!("Claude native process should stop: {error}"),
        }
    }

    assert!(!app.pty().has_process(run.id()));
    assert!(!root.exists(), "Claude native hook root should be removed");
}

#[test]
fn provider_process_gc_reaps_idle_managed_run() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-gc-reap");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let run = app
        .launch_provider(LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        ))
        .expect("provider launch should succeed");
    let pid = app
        .pty
        .process_id(run.id())
        .expect("pty pid should resolve")
        .expect("managed run should have pid");

    let summary = app
        .reap_idle_provider_processes(crate::session::unix_epoch_ms(), 0)
        .expect("provider process gc should succeed");

    assert_eq!(summary.tracked_processes_reaped, 1);
    crate::test_support::finish_provider_retirements(&mut app);
    assert!(app
        .provider_process_tracking
        .snapshot()
        .processes
        .is_empty());
    assert!(app
        .provider_process_tracking
        .snapshot()
        .run_processes
        .is_empty());
    assert_eq!(
        app.providers()
            .get_run(run.id())
            .expect("run should still be stored")
            .state(),
        ProviderRunState::Ended,
    );
    assert!(!crate::runtime::process_health::process_running(pid));
}

#[test]
fn provider_process_gc_keeps_a_run_whose_prompt_started_after_its_idle_check() {
    // The sweep decides from an earlier look; a prompt given to the run since
    // then must keep it (m3h: a Room's first run ended at its start).
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-gc-late-prompt");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    let idle = app
        .list_provider_processes(None)
        .expect("provider processes should list");
    assert_eq!(idle.len(), 1);
    assert!(idle[0].teardown_safe);

    let prompt = PromptQueueItem::new(
        "late-prompt",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id("late-run"),
        agent.id(),
        "first prompt",
        PromptStatus::Queued,
    );
    let PromptSubmissionOutcome::Started { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should be admitted")
    else {
        panic!("prompt should start");
    };
    crate::app::provider_processes::ProviderProcessTracker::new(&mut app)
        .reap_tracked_process(&idle[0])
        .expect("reap should succeed");

    assert_eq!(
        app.providers()
            .get_run(run.id())
            .expect("run should still exist")
            .state(),
        ProviderRunState::Running,
    );
}

#[test]
fn provider_process_gc_keeps_attached_managed_run() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-gc-attached");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let _attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    let run = app
        .launch_provider(LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        ))
        .expect("provider launch should succeed");
    let pid = app
        .pty
        .process_id(run.id())
        .expect("pty pid should resolve")
        .expect("managed run should have pid");

    let summary = app
        .reap_idle_provider_processes(crate::session::unix_epoch_ms(), 0)
        .expect("provider process gc should succeed");

    assert_eq!(summary.tracked_processes_reaped, 0);
    assert_eq!(app.provider_process_tracking.snapshot().processes.len(), 1);
    assert_eq!(
        app.providers()
            .get_run(run.id())
            .expect("run should still be stored")
            .state(),
        ProviderRunState::Running,
    );
    assert!(crate::runtime::process_health::process_running(pid));

    app.teardown_provider_processes(None, true)
        .expect("cleanup should succeed");
}

#[test]
fn provider_processes_do_not_teardown_with_per_agent_active_prompt() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-active-prompt");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    let run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "active prompt\n",
        Vec::new(),
    )
    .expect("prompt should start");
    app.detach(attachment.id())
        .expect("detaching should leave active prompt state");

    let processes = app
        .list_provider_processes(None)
        .expect("provider processes should list");
    assert_eq!(processes.len(), 1);
    assert!(!processes[0].teardown_safe);
    assert!(processes[0].attached_session_ids.is_empty());
    assert_eq!(processes[0].teardown_blockers, vec!["active prompt"]);

    let torn_down = app
        .teardown_provider_processes(None, false)
        .expect("safe teardown should succeed");
    assert!(torn_down.is_empty());
    assert_eq!(
        app.providers()
            .get_run(run.id())
            .expect("run should still exist")
            .state(),
        ProviderRunState::Running,
    );
}

#[test]
fn provider_processes_ignore_stale_session_prompt_mirror_when_owner_is_idle() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-stale-mirror");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    let active_prompt = PromptQueueItem::new(
        "stale-session-prompt",
        "attachment-1",
        agent.id(),
        "stale prompt",
        PromptStatus::Running,
    )
    .with_prompt_origin(PromptOrigin::External);
    app.prompt_owner_sync_external_active_prompt(session.id(), agent.id(), Some(active_prompt))
        .expect("prompt owner should accept active prompt");
    app.prompt_owner_sync_external_active_prompt(session.id(), agent.id(), None)
        .expect("prompt owner should become idle");
    app.sessions_mut()
        .mirror_agent_prompt_state(
            session.id(),
            agent.id(),
            Some(PromptQueueItem::new(
                "stale-session-prompt",
                "attachment-1",
                agent.id(),
                "stale prompt",
                PromptStatus::Running,
            )),
            std::collections::VecDeque::new(),
        )
        .expect("legacy session mirror should be made stale");
    assert!(
        app.sessions()
            .get_session(session.id())
            .expect("session should exist")
            .has_any_active_prompt(),
        "legacy session prompt mirror should be stale-active"
    );
    assert!(
        !app.prompt_owner_has_any_active_prompt(session.id())
            .expect("prompt owner should read session"),
        "prompt owner is authoritative and idle"
    );

    let processes = app
        .list_provider_processes(None)
        .expect("provider processes should list");

    assert_eq!(processes.len(), 1);
    assert!(processes[0].teardown_safe);
    assert!(processes[0].teardown_blockers.is_empty());
    assert_eq!(
        processes[0].owner_provider_run_ids,
        vec![run.id().to_string()]
    );
}

#[test]
fn detaching_attachment_with_queued_prompts_preserves_queue() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-queued-detach");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    app.launch_provider(
        LaunchProviderRequest::new(session.id(), "dev-stub", "claude-code", "default", "sonnet")
            .with_agent_id(agent.id()),
    )
    .expect("provider launch should succeed");
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "active prompt\n",
        Vec::new(),
    )
    .expect("prompt should start");
    let queued = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "queued prompt\n",
            Vec::new(),
        )
        .expect("second prompt should queue");
    let queued_prompt_id = match queued {
        PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        other => panic!("expected queued prompt, got {other:?}"),
    };

    crate::app::KernelSessionService::new(&mut app)
        .detach(attachment.id())
        .expect("detaching should preserve queued prompt state");

    let session_after_detach = app
        .sessions()
        .get_session(session.id())
        .expect("session should remain available");
    assert_eq!(session_after_detach.queued_prompts().len(), 1);
    assert_eq!(
        session_after_detach.queued_prompts()[0].id(),
        queued_prompt_id
    );
    assert_eq!(
        app.prompt_owner_queued_prompt_count_for_agent(session.id(), agent.id())
            .expect("prompt owner should remain available"),
        1,
    );
}

#[test]
fn queued_prompt_promotes_with_original_source_after_replacement_attaches() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-queued-promotion");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let original_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    let run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    app.submit_prompt(
        session.id(),
        original_attachment.id(),
        Some(agent.id()),
        "active prompt\n",
        Vec::new(),
    )
    .expect("prompt should start");
    let queued = app
        .submit_prompt(
            session.id(),
            original_attachment.id(),
            Some(agent.id()),
            "queued prompt\n",
            Vec::new(),
        )
        .expect("second prompt should queue");
    let queued_created_at_ms = match &queued {
        PromptSubmissionOutcome::Queued { prompt } => prompt.created_at_ms(),
        PromptSubmissionOutcome::Started { .. } => panic!("second prompt should queue: {queued:?}"),
    };
    std::thread::sleep(std::time::Duration::from_millis(10));

    crate::app::KernelSessionService::new(&mut app)
        .detach(original_attachment.id())
        .expect("detaching should preserve queued prompt state");
    let replacement_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-2",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("replacement client should attach");

    let promoted_at_ms = crate::session::unix_epoch_ms();
    let completion = app
        .complete_active_prompt(session.id(), agent.id(), Some(run.id()))
        .expect("queued prompt should promote through the replacement attachment");
    let started_next = completion
        .started_next
        .expect("queued prompt should become active");
    assert_eq!(started_next.prompt(), "queued prompt\n");
    assert_eq!(
        started_next.source_attachment_id(),
        original_attachment.id()
    );
    assert_eq!(
        started_next.source_client_id(),
        Some(original_attachment.client_id())
    );
    assert_eq!(
        started_next.source_user_id(),
        Some(original_attachment.owner_user_id())
    );
    assert_eq!(
        started_next.created_at_ms(),
        queued_created_at_ms,
        "promoting a queued prompt must retain its original acceptance timestamp"
    );

    let input_records = app.terminal().input_records();
    assert!(
        input_records.iter().any(|record| {
            record.source_attachment_id == original_attachment.id()
                && String::from_utf8_lossy(&record.bytes).contains("queued prompt")
        }),
        "promoted queued prompt should retain its admitted source attribution: {input_records:?}"
    );
    assert!(
        app.terminal().output_records().iter().any(|record| {
            record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                && record.source_attachment_id.as_deref() == Some(original_attachment.id())
                && record
                    .recipient_attachment_ids
                    .iter()
                    .any(|recipient| recipient == replacement_attachment.id())
        }),
        "the replacement attachment should still observe the promoted prompt echo"
    );

    let expected_merge_key = format!("prompt:{}", started_next.id());
    let operational_prompts = app
        .operational_history_store()
        .load_session_events(session.id(), Some(agent.id()))
        .expect("operational prompt history should load")
        .into_iter()
        .filter(|event| {
            event
                .metadata
                .get("merge_key")
                .and_then(serde_json::Value::as_str)
                == Some(expected_merge_key.as_str())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        operational_prompts.len(),
        1,
        "promoted queued prompt must have one canonical operational history event"
    );
    assert!(
        operational_prompts[0].timestamp_ms >= promoted_at_ms,
        "promoted prompt history must start when the queued prompt becomes active"
    );
}

#[test]
fn detaching_last_attachment_keeps_background_active_prompt_run_running() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-background-prompt");
    let (session, focused_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let background_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("background"))
        .expect("background agent should spawn");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    let background_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(background_agent.id()),
        )
        .expect("background provider launch should succeed");
    app.prompt_owner_submit_prepared_prompt(
        session.id(),
        PromptQueueItem::new(
            "prompt-background-active",
            attachment.id(),
            background_agent.id(),
            "background active prompt",
            PromptStatus::Queued,
        ),
        false,
    )
    .expect("background prompt should start");
    app.focus_agent(session.id(), focused_agent.id())
        .expect("focused agent should be restored");
    app.prompt_owner_submit_prepared_prompt(
        session.id(),
        PromptQueueItem::new(
            "prompt-focused-queued",
            attachment.id(),
            focused_agent.id(),
            "focused queued prompt",
            PromptStatus::Queued,
        ),
        true,
    )
    .expect("focused prompt should queue");
    app.sessions
        .set_active_provider_run(session.id(), Some(background_run.id().to_string()))
        .expect("background run should be active");
    let projected_session = app
        .sessions()
        .get_session(session.id())
        .expect("session should exist");
    assert!(
        projected_session.active_prompt().is_none(),
        "legacy focused prompt projection intentionally has no active prompt"
    );
    assert!(
        projected_session.has_any_active_prompt(),
        "per-agent prompt state still has active work"
    );
    assert!(
        app.prompt_owner_has_any_active_prompt(session.id())
            .expect("prompt owner should read session"),
        "prompt owner should still have background active work before detach"
    );

    app.detach(attachment.id())
        .expect("detaching should leave background active prompt state");

    assert_eq!(
        app.providers()
            .get_run(background_run.id())
            .expect("background run should remain")
            .state(),
        ProviderRunState::Running
    );
    assert_eq!(
        app.sessions()
            .get_session(session.id())
            .expect("session should remain")
            .active_provider_run_id(),
        Some(background_run.id())
    );
}

#[test]
fn focus_change_ignores_stale_processing_without_active_prompt() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-focus-change");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let second_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("second"))
        .expect("second agent should spawn");
    let first_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(first_agent.id()),
        )
        .expect("first provider launch should succeed");
    let second_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(second_agent.id()),
        )
        .expect("second provider launch should succeed");
    app.focus_agent(session.id(), first_agent.id())
        .expect("first agent should be focused");
    app.sessions
        .set_active_provider_run(session.id(), Some(first_run.id().to_string()))
        .expect("first run should be active");
    app.agents_mut()
        .set_agent_processing(first_agent.id(), true)
        .expect("stale processing should be set");

    app.focus_agent(session.id(), second_agent.id())
        .expect("focus should switch");

    assert_eq!(
        app.sessions()
            .get_session(session.id())
            .expect("session should exist")
            .active_provider_run_id(),
        Some(second_run.id())
    );
}

#[test]
fn provider_process_projection_invalidates_after_app_prompt_owner_change() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-projection-invalidation");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    app.launch_provider(
        LaunchProviderRequest::new(session.id(), "dev-stub", "claude-code", "default", "sonnet")
            .with_agent_id(agent.id()),
    )
    .expect("provider launch should succeed");
    app.list_provider_processes(None)
        .expect("provider processes should warm projection");
    assert!(app.provider_process_projection_store().list(None).is_some());

    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "active prompt\n",
        Vec::new(),
    )
    .expect("prompt should start");

    assert!(
        app.provider_process_projection_store().list(None).is_none(),
        "app-level prompt-owner changes should invalidate provider-process projection"
    );
}

#[test]
fn provider_launch_runtime_profile_survives_kernel_restart() {
    let config = DaemonConfig::for_tests();
    let (agent_id, run_model) = {
        let worktree = crate::test_support::TestWorktree::new("process-profile-restart");
        let mut app =
            DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session create should succeed");
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider launch should succeed");
        (agent.id().to_string(), run.model().to_string())
    };

    let app = DaemonApp::bootstrap(config).expect("daemon bootstrap after restart should succeed");
    let restored_agent = app
        .agents
        .get_agent(&agent_id)
        .expect("agent should restore");
    assert_eq!(restored_agent.provider(), "claude-code");
    assert_eq!(restored_agent.model(), Some(run_model.as_str()));
}

#[test]
fn provider_launch_scrubs_configured_credential_env_names() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let old_home = std::env::var_os("HOME");
    let _tmp = crate::test_support::TestTempDir::new("provider-env-credential-test");
    let temp_home = _tmp.join("chariox-provider-env-credential-test");
    std::env::set_var("HOME", &temp_home);
    let source = temp_home.join("credential.yaml");
    std::fs::create_dir_all(&temp_home).unwrap();
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let credential = UserCredentialConfig {
        id: "github".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Env {
            name: "CHARIOX_TEST_GH_TOKEN".to_string(),
        },
        allowed_hosts: Vec::new(),
        allowed_uses: vec![UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "authorization".to_string(),
            value: "Bearer ${secret}".to_string(),
        },
        metadata: None,
    };
    std::fs::write(&source, serde_yaml::to_string(&credential).unwrap()).unwrap();
    registry.install_from_file(&source).unwrap();
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-credential-env");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");

    let run = app
        .launch_provider(LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        ))
        .expect("provider launch should succeed");

    assert!(run
        .pty_env_remove()
        .contains(&"CHARIOX_TEST_GH_TOKEN".to_string()));
    match old_home {
        Some(value) => std::env::set_var("HOME", value),
        None => std::env::remove_var("HOME"),
    }
    let _ = std::fs::remove_dir_all(&temp_home);
}

#[test]
fn provider_processes_do_not_teardown_when_session_is_attached() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-session-attached");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let _attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("session should attach");
    let run = app
        .launch_provider(LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        ))
        .expect("provider launch should succeed");

    let processes = app
        .list_provider_processes(None)
        .expect("provider processes should list");
    assert_eq!(processes.len(), 1);
    assert!(!processes[0].teardown_safe);
    assert_eq!(
        processes[0].attached_session_ids,
        vec![session.id().to_string()]
    );
    assert_eq!(
        processes[0].teardown_blockers,
        vec![format!("attached sessions: {}", session.id())]
    );

    let torn_down = app
        .teardown_provider_processes(None, false)
        .expect("safe teardown should succeed");
    assert!(torn_down.is_empty());
    assert_eq!(
        app.providers()
            .get_run(run.id())
            .expect("run should still exist")
            .state(),
        crate::provider::ProviderRunState::Running,
    );

    let torn_down = app
        .teardown_provider_processes(None, true)
        .expect("forced teardown should succeed without active prompts");
    assert_eq!(torn_down.len(), 1);
    crate::test_support::finish_provider_retirements(&mut app);
    assert!(app
        .list_provider_processes(None)
        .expect("provider processes should relist")
        .is_empty());
}

#[test]
fn ending_session_clears_tracked_provider_processes() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-ending-session");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session create should succeed");
    let run = app
        .launch_provider(LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        ))
        .expect("provider launch should succeed");

    assert!(app
        .provider_process_tracking
        .snapshot()
        .processes
        .values()
        .any(|process| { process.owner_provider_run_ids == vec![run.id().to_string()] }));

    let _ = crate::app::KernelSessionService::new(&mut app)
        .end_session(session.id())
        .expect("session should end");
    crate::test_support::finish_provider_retirements(&mut app);

    assert!(app
        .provider_process_tracking
        .snapshot()
        .processes
        .is_empty());
    assert!(app
        .provider_process_tracking
        .snapshot()
        .run_processes
        .is_empty());
    assert!(app
        .list_provider_processes(None)
        .expect("provider processes should list")
        .is_empty());
}

#[test]
fn provider_process_gc_reaps_idle_external_assistant_run_even_when_attached() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("process-gc-external-assistant");
    let mut request = worktree.session_request().with_hidden(true);
    request.assistant = Some(crate::session::SessionAssistant::new("Assistant".into()));
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(request)
        .expect("assistant session create should succeed");
    let _attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "assistant-client-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("assistant session should attach");

    let run_request = LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude",
        "default",
        "claude-sonnet-5-5",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-external-assistant-idle",
        &run_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "claude:stream-json".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    app.providers.write().insert_run_for_test(run.clone());

    let future_now = run.last_activity_at_ms().saturating_add(500);
    let summary = app
        .reap_idle_provider_processes(future_now, 50)
        .expect("provider process gc should succeed");

    assert_eq!(summary.tracked_processes_reaped, 1);
    assert_eq!(
        app.providers()
            .get_run(run.id())
            .expect("external assistant run should remain stored")
            .state(),
        ProviderRunState::Ended,
        "idle external assistant run (like Claude) must retire after provider_process_idle_ttl_ms"
    );
}
