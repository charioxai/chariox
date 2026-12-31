// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11: startup trust settlement runs through the mailbox owner.
use super::*;
use crate::app::{startup_readiness_run, StartupTrustBridge};
use crate::provider::ProviderNativeInteractionBridge;
use std::fs;

#[test]
fn claude_workspace_trust_rejection_settles_only_own_prompt_with_reason() {
    let worktree = crate::test_support::TestWorktree::new("claude-native-trust-rejection");
    let _tmp = crate::test_support::TestTempDir::new("claude-startup-trust-rejection");
    let root = _tmp.join(format!(
        "chariox-claude-startup-trust-rejection-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    fs::create_dir_all(&root).expect("test root should be created");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-startup-trust-rejection",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let (other_session, _other_default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace-unrelated-agent",
            root.display().to_string(),
        ))
        .expect("unrelated session should be created");
    let other_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(other_session.id(), "dev-stub")
                .with_alias("unrelated-test-agent")
                .with_model("test-model"),
        )
        .expect("self-contained unrelated test agent should be created");
    let other_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            other_session.id(),
            "client-unrelated-agent",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("unrelated attachment should attach");
    app.record_native_prompt_started_with_attachments(
        other_session.id(),
        other_attachment.id(),
        other_attachment.id(),
        other_agent.id(),
        "unrelated-agent-task",
        Vec::new(),
    )
    .expect("unrelated agent prompt should remain active");
    let context_file = root.join("hidden-context.txt");
    let events_file = root.join("events.jsonl");
    fs::write(&context_file, "").expect("context file should be created");
    fs::write(&events_file, "").expect("events file should be created");
    let capture_file = root.join("pty-input.log");
    let trust_frame =
        "Quick safety check\nDo you trust this folder?\n1. No, exit\n2. Yes, I trust this folder";
    let mut run = startup_readiness_run(
        session.id(),
        agent.id(),
        "provider-run-startup-trust-rejection",
        &context_file,
        &events_file,
        format!(
            "printf '%s' '{}'; tee {} >/dev/null",
            trust_frame,
            capture_file.display()
        ),
    );
    run.mark_running();
    app.pty_mut()
        .spawn_for_run(&run)
        .expect("test provider PTY should start");
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    let prompt = match app
        .record_native_prompt_started_with_attachments(
            session.id(),
            attachment.id(),
            attachment.id(),
            agent.id(),
            "rejected-startup-trust-task",
            Vec::new(),
        )
        .expect("rejected task should become active")
    {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        other => panic!("unexpected prompt outcome: {other:?}"),
    };
    // The replacement run is a stub process: a real Claude launch needs a login.
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .expect("the agent should switch to the stub provider");
    let queued = match app
        .record_native_prompt_started_with_attachments(
            session.id(),
            attachment.id(),
            attachment.id(),
            agent.id(),
            "queued-behind-startup-trust-task",
            Vec::new(),
        )
        .expect("a second task should queue behind the trust question")
    {
        crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt,
        other => panic!("unexpected prompt outcome: {other:?}"),
    };
    let bridge = StartupTrustBridge::default();
    let bridge_ref: std::sync::Arc<dyn ProviderNativeInteractionBridge> =
        std::sync::Arc::new(bridge.clone());
    app.providers()
        .set_native_interaction_bridge(bridge_ref.clone());
    let app = Arc::new(Mutex::new(app));
    let _cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().into(),
    };
    let executor = tokio::runtime::Runtime::new().unwrap();
    let runtime = executor.block_on(owned_runtime_state(&app));
    let interaction = bridge.wait_for_interaction_with_pump(|| {
        executor
            .block_on(runtime.pump_owned_provider_output(
                session.id(),
                run.id(),
                vec![attachment.id().to_string()],
                false,
            ))
            .expect("trust prompt should be projected by the kernel runtime pump");
    });
    assert_eq!(interaction.default_on_timeout(), Some("deny"));
    bridge.resolve_default_no();
    let mut settled = false;
    for _ in 0..500 {
        executor
            .block_on(runtime.pump_owned_provider_output(
                session.id(),
                run.id(),
                vec![attachment.id().to_string()],
                false,
            ))
            .expect("trust rejection should use the kernel runtime failure path");
        let primary_active = runtime
            .owned
            .session_snapshot(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .cloned();
        if primary_active.is_none_or(|active| active.id() != prompt.id()) {
            settled = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        settled,
        "rejected startup trust should settle its own prompt"
    );
    assert!(runtime
        .owned
        .session_snapshot(other_session.id())
        .unwrap()
        .active_prompt_for_agent(other_agent.id())
        .is_some());
    let rejected_run = runtime
        .owned
        .provider_store
        .get_run(run.id())
        .expect("rejected provider run should remain inspectable");
    let diagnostic = rejected_run
        .terminal_diagnostic()
        .expect("rejection should preserve a terminal diagnostic");
    assert!(
        diagnostic.contains("workspace trust timed out"),
        "{diagnostic}"
    );
    assert!(
        !diagnostic.contains("workspace trust was denied"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains(root.to_string_lossy().as_ref()));
    // The person sees the calm stopped state: no error row, the turn cancelled.
    let error_rows = runtime
        .owned
        .terminal_stream
        .output_records()
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .collect::<Vec<_>>();
    assert!(error_rows.is_empty(), "{error_rows:?}");
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("the declined turn settles");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::TURN_OUTCOME_METADATA_KEY),
        Some(&serde_json::to_value(crate::provider::TurnOutcome::cancelled()).unwrap())
    );
    assert_queued_prompt_runs_on_replacement(
        &runtime,
        session.id(),
        agent.id(),
        run.id(),
        queued.id(),
    );
    assert!(!fs::read_to_string(&capture_file)
        .unwrap_or_default()
        .contains("rejected-startup-trust-task"));
    let _ = executor
        .block_on(app.lock())
        .pty_mut()
        .remove_process_retrying(run.id());
    let _ = fs::remove_dir_all(root);
}

/// A prompt queued behind a denied trust question moves to a fresh provider run: the denied run
/// is over, so the queued prompt must not stay active on it.
fn assert_queued_prompt_runs_on_replacement(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    denied_run_id: &str,
    queued_prompt_id: &str,
) {
    let denied = runtime.owned.provider_store.get_run(denied_run_id).unwrap();
    assert_ne!(denied.state(), crate::provider::ProviderRunState::Running);
    let active = runtime
        .owned
        .session_snapshot(session_id)
        .unwrap()
        .active_prompt_for_agent(agent_id)
        .cloned()
        .expect("the queued prompt becomes the active prompt");
    assert_eq!(active.id(), queued_prompt_id);
    let replacement = runtime
        .owned
        .provider_store
        .get_run_for_agent(session_id, agent_id)
        .expect("the queued prompt has a provider run");
    assert_ne!(replacement.id(), denied_run_id);
    assert_eq!(
        replacement.state(),
        crate::provider::ProviderRunState::Running
    );
}

#[test]
fn declined_dispatch_with_queued_successor_cases() {
    {
        eprintln!(
        "case: a_trust_question_declined_during_dispatch_starts_the_queued_prompt_on_a_fresh_run"
    );
        declined_dispatch_with_queued_successor(false);
    }
    {
        eprintln!(
        "case: a_declined_trust_question_starts_a_queued_workflow_node_on_a_workflow_capable_run"
    );
        declined_dispatch_with_queued_successor(true);
    }
}

fn declined_dispatch_with_queued_successor(workflow_successor: bool) {
    let worktree = crate::test_support::TestWorktree::new("claude-native-trust-dispatch-denied");
    let _tmp = crate::test_support::TestTempDir::new("claude-trust-dispatch-denied");
    let root = _tmp.join(format!(
        "chariox-claude-trust-dispatch-denied-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    fs::create_dir_all(&root).expect("test root should be created");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-trust-dispatch-denied",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let workflow_run = workflow_successor.then(|| {
        // The node's run exists before the ordinary turn takes the agent; only the node queues.
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "dev-stub",
                None,
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .expect("the agent should switch to the stub provider");
        let workflow_id = app
            .sessions_mut()
            .create_workflow(session.id(), Some("wf-trust-denied".to_string()))
            .expect("workflow should exist")
            .id()
            .to_string();
        let node_id = app
            .sessions_mut()
            .add_workflow_node(session.id(), &workflow_id, agent.id())
            .expect("workflow node should be added")
            .id()
            .to_string();
        app.sessions_mut()
            .create_workflow_endpoint(session.id(), &workflow_id, &node_id, Some("entry".into()))
            .expect("workflow endpoint should exist");
        let (workflow_run, _, _) = app
            .invoke_workflow_endpoint_and_schedule(
                session.id(),
                &workflow_id,
                "entry",
                Some("start".to_string()),
            )
            .expect("workflow should invoke");
        app.prompt_owner_complete_active_prompt_only(session.id(), agent.id())
            .expect("the first node prompt should settle");
        app.end_agent_provider_run(session.id(), agent.id())
            .expect("the first node run should end");
        workflow_run
    });
    let context_file = root.join("hidden-context.txt");
    let events_file = root.join("events.jsonl");
    fs::write(&context_file, "").expect("context file should be created");
    fs::write(&events_file, "").expect("events file should be created");
    let mut run = startup_readiness_run(
        session.id(),
        agent.id(),
        "provider-run-trust-dispatch-denied",
        &context_file,
        &events_file,
        "sleep 30".to_string(),
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    // The replacement run is a stub process: a real Claude launch needs a login.
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            None,
            None,
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .expect("the agent should switch to the stub provider");
    let mut submit = |text: &str| {
        app.record_native_prompt_started_with_attachments(
            session.id(),
            attachment.id(),
            attachment.id(),
            agent.id(),
            text,
            Vec::new(),
        )
        .expect("prompt should be accepted")
    };
    let crate::session::PromptSubmissionOutcome::Started { prompt } = submit("denied-task") else {
        panic!("the first task should start");
    };
    let queued = if let Some(workflow_run) = &workflow_run {
        // A workflow node waits behind the ordinary turn that raised the trust question.
        let node_prompt = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
            agent.id(),
            "workflow node task",
            crate::session::PromptStatus::Queued,
        )
        .with_workflow_context(workflow_run.id(), workflow_run.node_runs()[0].id());
        let crate::session::PromptSubmissionOutcome::Queued { prompt: queued } = app
            .prompt_owner_submit_prepared_prompt(session.id(), node_prompt, false)
            .expect("the workflow node should queue")
        else {
            panic!("the workflow node should queue behind the ordinary turn");
        };
        queued
    } else {
        let crate::session::PromptSubmissionOutcome::Queued { prompt: queued } =
            submit("queued-task")
        else {
            panic!("the second task should queue");
        };
        queued
    };
    let app = Arc::new(Mutex::new(app));
    let _cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().into(),
    };
    let executor = tokio::runtime::Runtime::new().unwrap();
    let runtime = executor.block_on(owned_runtime_state(&app));
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id: run.id().to_string(),
        agent_id: agent.id().to_string(),
        prompt_id: prompt.id().to_string(),
        target_active_prompt_id: None,
        source_attachment_id: attachment.id().to_string(),
        prompt: "denied-task".to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: prompt.prompt_origin(),
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    let denied = DaemonError::ProviderProtocol {
        provider_run_id: run.id().to_string(),
        operation: "submit Claude headless prompt",
        message: "Claude Code workspace trust was denied before the queued task was dispatched."
            .to_string(),
    };
    executor
        .block_on(runtime.fail_prompt_dispatch(dispatch, denied))
        .expect("a declined trust question ends the turn without an error");
    assert_queued_prompt_runs_on_replacement(
        &runtime,
        session.id(),
        agent.id(),
        run.id(),
        queued.id(),
    );
    if workflow_successor {
        let replacement = runtime
            .owned
            .provider_store
            .get_run_for_agent(session.id(), agent.id())
            .expect("the queued node has a provider run");
        assert!(
            replacement.workflow_tools_enabled(),
            "a workflow node must start on a workflow-capable run"
        );
    }
    let _ = fs::remove_dir_all(root);
}

struct AgentMessageStartupTrustFixture {
    _worktree: crate::test_support::TestWorktree,
    _tmp: crate::test_support::TestTempDir,
    root: std::path::PathBuf,
    app: Arc<Mutex<DaemonApp>>,
    executor: tokio::runtime::Runtime,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    run_id: String,
    prompt_id: String,
    attachment_id: String,
    context_file: String,
    interaction_id: String,
    bridge: StartupTrustBridge,
    _bridge_ref: std::sync::Arc<dyn ProviderNativeInteractionBridge>,
    _cleanup: InertPtyCleanup,
}

fn agent_message_startup_trust_fixture(label: &str) -> AgentMessageStartupTrustFixture {
    let worktree = crate::test_support::TestWorktree::new(label);
    let tmp = crate::test_support::TestTempDir::new(label);
    let root = tmp.join(format!(
        "{label}-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    fs::create_dir_all(&root).expect("test root should be created");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::for_user(
            session.id(),
            format!("agent:{}:messages", agent.id()),
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
            agent.owner_user_id(),
        ))
        .expect("agent message attachment should attach");
    let context_file = root.join("hidden-context.txt");
    let events_file = root.join("events.jsonl");
    fs::write(&context_file, "").expect("context file should be created");
    fs::write(&events_file, "").expect("events file should be created");
    let trust_frame =
        "Quick safety check\nDo you trust this folder?\n1. No, exit\n2. Yes, I trust this folder";
    let mut run = startup_readiness_run(
        session.id(),
        agent.id(),
        &format!("provider-run-{label}"),
        &context_file,
        &events_file,
        format!("printf '%s' '{trust_frame}'; sleep 30"),
    );
    run.mark_running();
    app.pty_mut()
        .spawn_for_run(&run)
        .expect("test provider PTY should start");
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    let prompt_id = format!("agent-event-{}-16", agent.id());
    let prompt = crate::session::PromptQueueItem::new(
        &prompt_id,
        attachment.id(),
        agent.id(),
        "pong746 please: reply with exactly pong746",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("agent message prompt should start")
    else {
        panic!("agent message prompt should become active");
    };
    app.durable_state_store()
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .expect("agent message task should be admitted");
    let bridge = StartupTrustBridge::default();
    let bridge_ref: std::sync::Arc<dyn ProviderNativeInteractionBridge> =
        std::sync::Arc::new(bridge.clone());
    app.providers()
        .set_native_interaction_bridge(bridge_ref.clone());
    let app = Arc::new(Mutex::new(app));
    let cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().into(),
    };
    let executor = tokio::runtime::Runtime::new().unwrap();
    let runtime = executor.block_on(owned_runtime_state(&app));
    let interaction = bridge.wait_for_interaction_with_pump(|| {
        executor
            .block_on(runtime.pump_owned_provider_output(
                session.id(),
                run.id(),
                vec![attachment.id().to_string()],
                false,
            ))
            .expect("trust prompt should be projected");
    });
    AgentMessageStartupTrustFixture {
        _worktree: worktree,
        _tmp: tmp,
        root,
        app,
        executor,
        runtime,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        run_id: run.id().to_string(),
        prompt_id: prompt.id().to_string(),
        attachment_id: attachment.id().to_string(),
        context_file: context_file.to_string_lossy().into_owned(),
        interaction_id: interaction.id().to_string(),
        bridge,
        _bridge_ref: bridge_ref,
        _cleanup: cleanup,
    }
}

/// Row 746: withdrawing the workspace-trust card during kernel shutdown is not a denial;
/// the pump must not cancel the turn or stamp "Stopped by an agent" before the restart finishes.
#[test]
fn a_withdrawn_workspace_trust_card_at_shutdown_does_not_cancel_an_agent_message_turn() {
    let f = agent_message_startup_trust_fixture("claude-trust-withdrawn-shutdown");
    f.bridge.resolve_withdrawn();
    for _ in 0..40 {
        f.executor
            .block_on(f.runtime.pump_owned_provider_output(
                &f.session_id,
                &f.run_id,
                vec![f.attachment_id.clone()],
                false,
            ))
            .expect("withdrawn trust card must not fail the pump");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let active = f
        .runtime
        .owned
        .session_snapshot(&f.session_id)
        .unwrap()
        .active_prompt_for_agent(&f.agent_id)
        .cloned();
    assert_eq!(
        active.as_ref().map(|p| p.id()),
        Some(f.prompt_id.as_str()),
        "a withdrawn trust card must leave the active prompt for restart recovery"
    );
    let task = f
        .runtime
        .owned
        .durable_state_store
        .agent_turn_task(&f.session_id, &f.agent_id, &f.prompt_id)
        .unwrap()
        .expect("task exists");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Working,
        "a withdrawn trust card must not cancel the task: {task:?}"
    );
    assert_ne!(task.reason, "Stopped by an agent");
    let _ = f
        .executor
        .block_on(f.app.lock())
        .pty_mut()
        .remove_process_retrying(&f.run_id);
    let _ = fs::remove_dir_all(f.root);
}

/// Row 746: when the person declines Claude workspace trust on a turn started by an agent message,
/// the stop is the owner's, never "Stopped by an agent".
#[test]
fn declining_workspace_trust_on_an_agent_message_turn_is_never_stopped_by_an_agent() {
    let f = agent_message_startup_trust_fixture("claude-trust-declined-agent-msg");
    f.bridge.resolve_default_no();
    let mut settled = false;
    for _ in 0..500 {
        f.executor
            .block_on(f.runtime.pump_owned_provider_output(
                &f.session_id,
                &f.run_id,
                vec![f.attachment_id.clone()],
                false,
            ))
            .expect("declined trust should settle cleanly");
        let active = f
            .runtime
            .owned
            .session_snapshot(&f.session_id)
            .unwrap()
            .active_prompt_for_agent(&f.agent_id)
            .cloned();
        if active.is_none_or(|p| p.id() != f.prompt_id) {
            settled = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(settled, "declined workspace trust should settle the prompt");
    let task = f
        .runtime
        .owned
        .durable_state_store
        .agent_turn_task(&f.session_id, &f.agent_id, &f.prompt_id)
        .unwrap()
        .expect("task exists");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
    );
    assert_ne!(
        task.reason, "Stopped by an agent",
        "no agent stopped this turn: {task:?}"
    );
    assert!(
        task.stopped_by_owner(),
        "declining workspace trust is the person's stop: {task:?}"
    );
    let _ = f
        .executor
        .block_on(f.app.lock())
        .pty_mut()
        .remove_process_retrying(&f.run_id);
    let _ = fs::remove_dir_all(f.root);
}

/// Review P2 on #1942: a genuine post-deadline `timed_out` resolution with `choice_id: None` and
/// `reply: None` (when not shutting down and not withdrawn before its deadline) must still write
/// Ctrl+C, clear the workspace-trust marker, and settle the prompt instead of hanging dispatch
/// forever; a post-deadline withdrawal during kernel shutdown must leave the turn untouched.
#[test]
fn a_post_deadline_workspace_trust_timeout_denies_unless_shutdown_is_in_progress() {
    let f = agent_message_startup_trust_fixture("claude-trust-post-deadline-timeout");
    let output_ready = f.runtime.owned.provider_store.output_ready_signal();
    let timed_out_none = crate::provider::ProviderNativeInteractionResolution {
        status: "timed_out".to_string(),
        choice_id: None,
        reply: None,
        withdrawn: false,
        files: Vec::new(),
        site_login: false,
    };

    // Case 1: Post-deadline `timed_out` while shutdown is in progress is a withdrawal:
    // it must NOT write Ctrl+C or settle the active prompt.
    {
        let session_id = f.session_id.clone();
        let run_id = f.run_id.clone();
        let context_file = f.context_file.clone();
        let interaction_id = f.interaction_id.clone();
        let output_ready = output_ready.clone();
        let resolution = timed_out_none.clone();
        std::thread::spawn(move || {
            crate::shutdown::stop_begins_on_this_thread();
            crate::app::finish_claude_workspace_trust_resolution(
                &session_id,
                &run_id,
                &context_file,
                &interaction_id,
                &output_ready,
                Ok(resolution),
                std::time::Instant::now(),
            );
        })
        .join()
        .expect("shutdown resolution thread should finish");
    }
    for _ in 0..20 {
        f.executor
            .block_on(f.runtime.pump_owned_provider_output(
                &f.session_id,
                &f.run_id,
                vec![f.attachment_id.clone()],
                false,
            ))
            .expect("post-deadline shutdown withdrawal must not fail the pump");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let run_during_shutdown = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run_id)
        .expect("run exists");
    assert!(
        crate::app::claude_headless_owner_decision_pending(&run_during_shutdown),
        "post-deadline shutdown withdrawal should keep the trust marker for restart recovery"
    );
    assert_eq!(
        f.runtime
            .owned
            .session_snapshot(&f.session_id)
            .unwrap()
            .active_prompt_for_agent(&f.agent_id)
            .map(|p| p.id()),
        Some(f.prompt_id.as_str()),
        "post-deadline shutdown withdrawal must leave the active prompt intact"
    );

    // Case 2: Genuine post-deadline `timed_out` when NOT shutting down must write Ctrl+C,
    // clear the workspace-trust marker, and settle the prompt instead of hanging dispatch.
    crate::app::finish_claude_workspace_trust_resolution(
        &f.session_id,
        &f.run_id,
        &f.context_file,
        &f.interaction_id,
        &output_ready,
        Ok(timed_out_none),
        std::time::Instant::now(),
    );
    let mut settled = false;
    for _ in 0..200 {
        f.executor
            .block_on(f.runtime.pump_owned_provider_output(
                &f.session_id,
                &f.run_id,
                vec![f.attachment_id.clone()],
                false,
            ))
            .expect("genuine post-deadline timeout should settle cleanly");
        let active = f
            .runtime
            .owned
            .session_snapshot(&f.session_id)
            .unwrap()
            .active_prompt_for_agent(&f.agent_id)
            .cloned();
        if active.is_none_or(|p| p.id() != f.prompt_id) {
            settled = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        settled,
        "a genuine post-deadline timed_out resolution must settle the prompt, not hang dispatch"
    );
    let run_after_timeout = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run_id)
        .expect("run exists");
    assert!(
        !crate::app::claude_headless_owner_decision_pending(
            &run_after_timeout
        ),
        "a genuine post-deadline timed_out resolution must clear the workspace-trust pending marker"
    );

    f.bridge.resolve_withdrawn();
    let _ = f
        .executor
        .block_on(f.app.lock())
        .pty_mut()
        .remove_process_retrying(&f.run_id);
    let _ = fs::remove_dir_all(f.root);
}

/// If a Claude workspace-trust interaction fails with a shutdown refusal ("The kernel is stopping")
/// while kernel shutdown is in progress, `finish_claude_workspace_trust_resolution` must leave the
/// turn untouched so cold-restart recovery settles it as `interrupted_by_restart` instead of
/// cancelling it as user-declined during teardown.
#[test]
fn a_shutdown_refused_workspace_trust_interaction_does_not_cancel_an_agent_message_turn() {
    let f = agent_message_startup_trust_fixture("claude-trust-shutdown-refusal");
    let output_ready = f.runtime.owned.provider_store.output_ready_signal();
    {
        let session_id = f.session_id.clone();
        let run_id = f.run_id.clone();
        let context_file = f.context_file.clone();
        let interaction_id = f.interaction_id.clone();
        let output_ready = output_ready.clone();
        std::thread::spawn(move || {
            crate::shutdown::stop_begins_on_this_thread();
            crate::app::finish_claude_workspace_trust_resolution(
                &session_id,
                &run_id,
                &context_file,
                &interaction_id,
                &output_ready,
                Err(crate::error::DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "The kernel is stopping. Retry after it starts again.".to_string(),
                }),
                std::time::Instant::now() + std::time::Duration::from_secs(300),
            );
        })
        .join()
        .expect("shutdown refusal resolution thread should finish");
    }
    for _ in 0..20 {
        f.executor
            .block_on(f.runtime.pump_owned_provider_output(
                &f.session_id,
                &f.run_id,
                vec![f.attachment_id.clone()],
                false,
            ))
            .expect("shutdown-refused workspace trust must not fail the pump");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run_id)
        .expect("run exists");
    assert!(
        crate::app::claude_headless_owner_decision_pending(&run),
        "shutdown-refused workspace trust must keep the trust marker for restart recovery"
    );
    assert_eq!(
        f.runtime
            .owned
            .session_snapshot(&f.session_id)
            .unwrap()
            .active_prompt_for_agent(&f.agent_id)
            .map(|p| p.id()),
        Some(f.prompt_id.as_str()),
        "shutdown-refused workspace trust must not cancel the active prompt"
    );

    f.bridge.resolve_withdrawn();
    let _ = f
        .executor
        .block_on(f.app.lock())
        .pty_mut()
        .remove_process_retrying(&f.run_id);
    let _ = fs::remove_dir_all(f.root);
}

/// An admission-refused `ProviderStartup` workspace-trust interaction (ended session or non-live
/// agent/run) resolves through `RuntimeStateNativeInteractionBridge` with `status == "timed_out"`
/// and `withdrawn == false`, so `finish_claude_workspace_trust_resolution` must still write `0x03`
/// (Deny) instead of mistaking the early resolution for a withdrawn shutdown card.
#[test]
fn an_admission_refused_workspace_trust_interaction_writes_deny_through_real_bridge() {
    let worktree = crate::test_support::TestWorktree::new("claude-trust-admission-refusal");
    let tmp = crate::test_support::TestTempDir::new("claude-trust-admission-refusal");
    let context_file = tmp.join("hidden-context.txt");
    fs::write(&context_file, "").expect("context file should be created");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();

    let app = Arc::new(Mutex::new(app));
    let executor = tokio::runtime::Runtime::new().unwrap();
    let runtime = executor.block_on(owned_runtime_state(&app));
    let bridge = executor
        .block_on(async {
            crate::runtime::native_interaction_bridge::install_provider_native_interaction_bridge(
                runtime.clone(),
                &runtime.owned.provider_store,
            )
        })
        .expect("real RuntimeStateNativeInteractionBridge should install");

    let interaction_id = "claude-workspace-review-refused-admission";
    let run_id = "provider-run-refused-admission";
    let interaction = crate::session::RuntimeInteraction::new(
        interaction_id,
        agent_id,
        crate::session::RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Trust this Claude Code workspace?".to_string()),
        "Quick safety check",
        vec![
            crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Trust workspace",
                "allow",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            crate::session::RuntimeInteractionChoice::new(
                "deny",
                "Deny",
                "deny",
                Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
            ),
        ],
        None,
        Some(300),
        Some("deny".to_string()),
    )
    .with_native_origin(Some(
        crate::session::NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run_id.into(),
        },
    ));

    let resolution = bridge
        .request_blocking(&session_id, interaction)
        .expect("admission refusal resolves with timed_out rather than transport error");
    assert_eq!(resolution.status, "timed_out");
    assert_eq!(resolution.choice_id, None);
    assert_eq!(resolution.reply, None);
    assert!(
        !resolution.withdrawn,
        "admission refusal must not be flagged as withdrawn"
    );

    let output_ready = runtime.owned.provider_store.output_ready_signal();
    crate::app::finish_claude_workspace_trust_resolution(
        &session_id,
        run_id,
        &context_file.to_string_lossy(),
        interaction_id,
        &output_ready,
        Ok(resolution),
        std::time::Instant::now() + std::time::Duration::from_secs(300),
    );
    let written = fs::read(
        tmp.path()
            .join("permission-inputs")
            .join(format!("{interaction_id}.input")),
    )
    .expect("admission refusal must write Deny into the Claude permission mailbox");
    assert_eq!(written, vec![0x03]);
}
