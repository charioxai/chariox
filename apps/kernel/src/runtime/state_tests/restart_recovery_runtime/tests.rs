use super::*;

#[test]
fn accepted_recovery_continuation_repeats_request_only_without_native_session() {
    let native = accepted_recovery_continuation_prompt("chariox-recovery:p1:1", None);
    assert!(native.starts_with(
            "[Chariox recovery operation chariox-recovery:p1:1] Continue the active task from the current provider session state. Do not repeat completed tool calls or external side effects."
        ));
    assert!(!native.contains("The request you are working on"));

    let carried =
        accepted_recovery_continuation_prompt("chariox-recovery:p1:1", Some("fix the bug"));
    assert!(carried.starts_with(
            "[Chariox recovery operation chariox-recovery:p1:1] Continue the active task from the current state. Do not repeat completed tool calls or external side effects."
        ));
    assert!(carried.ends_with("The request you are working on:\nfix the bug"));
}

// A launch the synchronous redelivery cannot complete because the Vault is locked must be
// handed to the unlock prompt; any other failure must not open one.
#[test]
fn only_a_locked_vault_failure_asks_the_owner_to_unlock() {
    let mut summary = DurableRestartRecoverySummary::default();
    summary.note_vault_locked(
        "session",
        "other",
        &DaemonError::LocalTransport {
            operation: "provider_launch",
            message: "provider could not start".into(),
        },
    );
    assert!(summary.agents_awaiting_vault.is_empty());
    summary.note_vault_locked(
        "session",
        "agent",
        &DaemonError::LocalTransport {
            operation: "credential_vault_locked",
            message: "Chariox vault is locked".into(),
        },
    );
    assert_eq!(
        summary.agents_awaiting_vault,
        BTreeSet::from([("session".to_string(), "agent".to_string())])
    );
}
use crate::agent::CreateAgentRequest;
use crate::app::KernelSessionService;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::config::DaemonConfig;
use crate::provider::LaunchProviderRequest;
use crate::session::{CreateSessionRequest, PromptQueueItem, PromptStatus};
use std::sync::Arc;
use tokio::sync::Mutex;

#[test]
fn only_a_launch_the_locked_vault_refused_names_the_vault() {
    let target = (
        "session".to_string(),
        "agent".to_string(),
        "prompt".to_string(),
    );
    assert!(!unrecoverable_reason(&BTreeSet::new(), &target).contains("Vault"));
    let awaiting = BTreeSet::from([("session".to_string(), "agent".to_string())]);
    assert!(unrecoverable_reason(&awaiting, &target).contains("Vault stayed locked"));
    let other = (
        "session".to_string(),
        "other".to_string(),
        "prompt".to_string(),
    );
    assert!(!unrecoverable_reason(&awaiting, &other).contains("Vault"));
}

fn runtime_with_active_prompt(
    delivery_phase: crate::session::DurablePromptDeliveryPhase,
) -> (KernelRuntimeState, String, String, String) {
    runtime_with_active_prompt_in_worktree(
        delivery_phase,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
    )
}

fn runtime_with_active_prompt_in_worktree(
    delivery_phase: crate::session::DurablePromptDeliveryPhase,
    worktree: &str,
) -> (KernelRuntimeState, String, String, String) {
    runtime_with_active_prompt_config(delivery_phase, worktree, DaemonConfig::for_tests())
}

fn runtime_with_active_prompt_config(
    delivery_phase: crate::session::DurablePromptDeliveryPhase,
    worktree: &str,
    config: DaemonConfig,
) -> (KernelRuntimeState, String, String, String) {
    runtime_with_active_prompt_setup(delivery_phase, worktree, config, false)
}

fn runtime_with_active_prompt_setup(
    delivery_phase: crate::session::DurablePromptDeliveryPhase,
    worktree: &str,
    config: DaemonConfig,
    workflow_node: bool,
) -> (KernelRuntimeState, String, String, String) {
    runtime_with_active_prompt_named(
        delivery_phase,
        worktree,
        config,
        workflow_node,
        ("pending-restart-recovery", "fingerprint-restart-recovery"),
    )
}

fn runtime_with_active_prompt_named(
    delivery_phase: crate::session::DurablePromptDeliveryPhase,
    worktree: &str,
    config: DaemonConfig,
    workflow_node: bool,
    (prompt_name, fingerprint): (&str, &str),
) -> (KernelRuntimeState, String, String, String) {
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-restart-recovery",
            worktree,
        ))
        .expect("session should create");
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(worktree))
        .expect("agent should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-restart-recovery",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let provider_run = app
        .launch_provider(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "sonnet")
                .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    let prompt = PromptQueueItem::new(
        prompt_name,
        attachment.id(),
        agent.id(),
        "continue after restart",
        PromptStatus::Queued,
    )
    .with_durable_operation("command-restart-recovery", fingerprint);
    let prompt = if workflow_node {
        let (workflow_run_id, node_run_id) =
            start_restart_workflow_node(&mut app, session.id(), &agent, true);
        prompt.with_workflow_context(&workflow_run_id, &node_run_id)
    } else {
        prompt
    };
    let outcome = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should be accepted");
    let prompt = match outcome {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        crate::session::PromptSubmissionOutcome::Queued { .. } => {
            panic!("prompt should start")
        }
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        delivery_phase,
        (delivery_phase != crate::session::DurablePromptDeliveryPhase::Accepted)
            .then(|| provider_run.id().to_string()),
        None,
    )
    .expect("delivery phase should persist");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let prompt_id = prompt.id().to_string();
    app.attachments().remove_session_attachments(&session_id);
    let mut restored = app
        .sessions()
        .get_session(&session_id)
        .expect("session should load before simulated restart");
    restored.reconcile_after_kernel_restart();
    app.sessions_mut().restore_session(restored);
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    (router.runtime_state(), session_id, agent_id, prompt_id)
}

#[test]
fn workflow_restart_recovery_never_uses_an_agent_level_session() {
    assert_eq!(
        preferred_restart_recovery_provider_session_id(
            None,
            Some("prompt-session"),
            Some("stale-agent-session"),
            true,
        ),
        Some("prompt-session".to_string())
    );
    assert_eq!(
        preferred_restart_recovery_provider_session_id(
            None,
            None,
            Some("stale-agent-session"),
            true,
        ),
        None
    );
    assert_eq!(
        preferred_restart_recovery_provider_session_id(
            Some("observed-session"),
            Some("prompt-session"),
            Some("stale-agent-session"),
            true,
        ),
        Some("observed-session".to_string())
    );
}

#[test]
fn a_delivered_turn_repeats_its_request_unless_its_session_holds_it() {
    use crate::session::DurablePromptDeliveryPhase::{Delivered, Dispatching};
    let delivered_to = |session: Option<&str>| {
        let mut prompt = PromptQueueItem::new(
            "p1",
            "attachment",
            "agent",
            "fix the bug",
            PromptStatus::Queued,
        );
        prompt.set_durable_delivery(Delivered, Some("run".into()), session.map(Into::into));
        prompt
    };
    let request = Some("fix the bug".to_string());
    // Delivered to the second account's session, resumed in the first account's.
    let elsewhere = delivered_to(Some("second"));
    assert_eq!(request_to_repeat(&elsewhere, "first", None), request);
    // The session the turn was delivered to holds the request already.
    let mut here = delivered_to(Some("first"));
    assert_eq!(request_to_repeat(&here, "first", None), None);
    // A record that names no session: only the transcript can show the request.
    let unnamed = delivered_to(None);
    assert_eq!(request_to_repeat(&unnamed, "first", None), request);
    assert_eq!(
        request_to_repeat(&unnamed, "first", Some(("second", false))),
        request
    );
    assert_eq!(
        request_to_repeat(&unnamed, "first", Some(("first", false))),
        None
    );
    // An earlier recovery moved the record here; its text counts once the provider took it.
    let operation = here.begin_durable_recovery_operation();
    here.mark_durable_recovery_phase(&operation, Dispatching);
    assert_eq!(request_to_repeat(&here, "first", None), request);
    assert_eq!(
        request_to_repeat(&here, "first", Some(("first", true))),
        None
    );
    here.mark_durable_recovery_phase(&operation, Delivered);
    assert_eq!(request_to_repeat(&here, "first", None), None);

    let operation = "chariox-recovery:p1:1";
    let carried = delivered_recovery_continuation_prompt(operation, true, request.as_deref());
    assert!(carried.starts_with(&provider_restart_continuation_prompt(operation)));
    assert!(carried.contains(crate::app::FOREGROUND_COMMAND_RESTART_REASON));
    assert!(carried.ends_with("The request you are working on:\nfix the bug"));
    assert_eq!(
        delivered_recovery_continuation_prompt(operation, false, None),
        provider_restart_continuation_prompt(operation)
    );
}

/// A restart while an agent was back on its first account's session: the turn's delivery names
/// no session, the second account's, or, after a recovery that failed to start the provider,
/// already the resumed one. The provider gets the request each time.
#[tokio::test]
async fn a_restarted_turn_sends_its_request_to_a_session_that_never_had_it() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let worktree = worktree.to_string_lossy().into_owned();
    for (case, delivered_to, failed_before) in [
        ("first-turn", None, false),
        ("second-account", Some("claude-second"), false),
        ("failed-recovery", Some("claude-first"), true),
        ("ordinary", Some("claude-first"), false),
    ] {
        let mut app = crate::test_support::bootstrap_authenticated_app(DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.as_str(),
                worktree.as_str(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                format!("attachment-{case}"),
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("test-model".to_string()),
                None,
                Some("default".to_string()),
                crate::provider::ProviderResumeState::from_claude_session_id("claude-first"),
            )
            .expect("resume state should seed");
        let prompt = PromptQueueItem::new(
            format!("prompt-{case}"),
            attachment.id(),
            agent.id(),
            format!("fix the bug of {case}"),
            PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start")
        else {
            panic!("prompt should start immediately");
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(format!("run-before-{case}")),
            delivered_to.map(str::to_string),
        )
        .expect("delivery should persist");
        insert_running_test_provider_run(
            &mut app,
            "claude",
            session.id(),
            agent.id(),
            &format!("run-after-{case}"),
            "claude-first",
        );
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        if failed_before {
            // The operation stays Accepted when its provider did not start.
            runtime
                .owned
                .begin_active_prompt_recovery(session.id(), agent.id(), prompt.id())
                .expect("recovery should begin");
        }
        let agent = runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain");
        let current = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&current, agent.id())
            .expect("turn should remain active");
        // Every case starts a kernel of its own, and each one calls its first turn the same.
        SENT_CONTINUATIONS.lock().unwrap().clear();
        let outcome = runtime
            .reconcile_uncertain_local_prompt(
                session.id(),
                &agent,
                &prompt,
                crate::session::DurablePromptDeliveryPhase::Delivered,
            )
            .await
            .expect("recovery should run");
        assert!(
            matches!(
                outcome,
                UncertainLocalRecoveryOutcome::ContinuationDispatched
            ),
            "{case}"
        );
        let sent = SENT_CONTINUATIONS
            .lock()
            .unwrap()
            .iter()
            .filter(|(prompt_id, _)| prompt_id == prompt.id())
            .map(|(_, text)| text.clone())
            .collect::<Vec<_>>();
        assert_eq!(sent.len(), 1, "{case}");
        assert_eq!(
            sent[0].contains(&format!("fix the bug of {case}")),
            case != "ordinary",
            "{case}: {}",
            sent[0]
        );
    }
}

#[test]
fn interactive_restart_recovery_prefers_the_durable_agent_session() {
    assert_eq!(
        preferred_restart_recovery_provider_session_id(
            Some("observed-session"),
            Some("dispatch-session"),
            Some("acknowledged-agent-session"),
            false,
        ),
        Some("acknowledged-agent-session".to_string())
    );
}

#[test]
fn workflow_restart_recovery_preserves_durable_context_and_attachments() {
    let attachment = crate::session::PromptAttachment::new(
        "file:///tmp/review.patch",
        "text/plain",
        Some("review.patch".to_string()),
    );
    let prompt = PromptQueueItem::new(
        "pending-workflow-recovery",
        "workflow-run:test",
        "agent-1",
        "raw queued prompt",
        PromptStatus::Running,
    )
    .with_hidden_system_context("existing hidden context")
    .with_attachments(vec![attachment.clone()]);

    let material = restart_recovery_prompt_material(
        &prompt,
        Some("authoritative rendered workflow turn"),
        Some("current delivery copy"),
    );

    assert_eq!(
        material.transcript_match_text,
        "authoritative rendered workflow turn"
    );
    assert!(material
        .hidden_system_context
        .starts_with("existing hidden context\n\n"));
    assert!(material
        .hidden_system_context
        .contains("current delivery copy"));
    assert!(!material
        .hidden_system_context
        .contains("authoritative rendered workflow turn"));
    assert_eq!(material.attachments, vec![attachment]);
}

fn runtime_with_queued_metaagent_task() -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
) {
    let worktree = crate::test_support::TestWorktree::new("restart-recovery-meta-queue");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-restart-meta-queue",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    app.launch_provider(
        LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "sonnet")
            .with_agent_id(agent.id()),
    )
    .expect("provider should launch");
    app.sessions_mut()
        .enqueue_metaagent_task(
            session.id(),
            agent.id(),
            attachment.id(),
            "resume queued Meta work",
            Vec::new(),
        )
        .expect("Meta task should queue");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    (worktree, router.runtime_state(), session_id, agent_id)
}

/// Creates a workflow with one node on `agent`, starts a run (through a publication when
/// `published`) and prepares its first turn; returns the run and node-run ids.
fn start_restart_workflow_node(
    app: &mut DaemonApp,
    session_id: &str,
    agent: &crate::agent::AgentInstance,
    published: bool,
) -> (String, String) {
    let agent_id = agent.id();
    let mut session = app
        .sessions()
        .get_session(session_id)
        .expect("session should load");
    if !session
        .agents()
        .iter()
        .any(|listed| listed.id() == agent_id)
    {
        let mut agents = session.agents().to_vec();
        agents.push(agent.clone());
        session.set_agents(agents);
        app.sessions_mut().restore_session(session);
    }
    let workflow = app
        .sessions_mut()
        .create_workflow(session_id, Some(format!("restart-{agent_id}")))
        .expect("workflow should create");
    let node = app
        .sessions_mut()
        .add_workflow_node(session_id, workflow.id(), agent_id)
        .expect("workflow node should create");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session_id,
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should create");
    let workflow_run = if published {
        let publication = app
            .sessions_mut()
            .create_workflow_publication(
                session_id,
                workflow.id(),
                endpoint.id(),
                Some("default".to_string()),
                Some("restart-publication".to_string()),
                Some(crate::session::WORKFLOW_PUBLICATION_KIND_INGRESS.to_string()),
                Some("/restart".to_string()),
                vec!["POST".to_string()],
                None,
                None,
                None,
                None,
                Some("async".to_string()),
                None,
                None,
                "local".to_string(),
            )
            .expect("workflow publication should create");
        let publication_invocation = crate::session::WorkflowPublicationInvocationEnvelope {
            http_method: None,
            publication_id: publication.id().to_string(),
            hook_id: None,
            invocation_id: "invocation-restart".to_string(),
            transport: "event".to_string(),
            endpoint_id: endpoint.id().to_string(),
            queue_ref: Some("default".to_string()),
            input: serde_json::json!({"prompt": "resume queued work"}),
            artifacts: Vec::new(),
            mode: None,
            caller: serde_json::json!({"type": "event"}),
        };
        app.sessions_mut()
            .invoke_workflow_endpoint_with_publication_invocation(
                session_id,
                workflow.id(),
                endpoint.id(),
                Some("resume queued work".to_string()),
                Some(publication_invocation),
            )
            .expect("published workflow run should create")
    } else {
        app.sessions_mut()
            .invoke_workflow_endpoint(
                session_id,
                workflow.id(),
                endpoint.id(),
                Some("resume queued work".to_string()),
            )
            .expect("manual workflow run should create")
    };
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session_id,
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            "resume queued work".to_string(),
            None,
            None,
        )
        .expect("workflow turn should prepare");
    (workflow_run.id().to_string(), node_run_id)
}

fn runtime_with_queued_workflow_prompt(published: bool) -> (KernelRuntimeState, String, String) {
    runtime_with_workflow_prompt(published, false)
}

fn runtime_with_workflow_prompt(
    published: bool,
    active: bool,
) -> (KernelRuntimeState, String, String) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let workspace = std::env::current_dir().expect("test workspace should resolve");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    provider: "dev-stub".into(),
                    ..Default::default()
                }),
        )
        .expect("session should create");
    let mut session_with_agents = session.clone();
    session_with_agents.set_agents(vec![agent.clone()]);
    app.sessions_mut().restore_session(session_with_agents);
    let _attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-restart-prompt-queue",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let (workflow_run_id, node_run_id) =
        start_restart_workflow_node(&mut app, session.id(), &agent, published);
    let prompt = PromptQueueItem::new(
        "pending-restart-prompt-queue",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&workflow_run_id),
        agent.id(),
        "resume queued work",
        PromptStatus::Queued,
    )
    .with_workflow_context(&workflow_run_id, &node_run_id)
    .with_durable_operation("workflow-restart", "workflow-restart");
    let outcome = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, !active)
        .expect("workflow prompt should be admitted");
    if active {
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("workflow prompt should start");
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )
        .expect("accepted delivery should persist");
    } else {
        assert!(matches!(
            outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ));
    }
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    (router.runtime_state(), session_id, agent_id)
}

#[tokio::test]
async fn queued_metaagent_task_starts_after_restart_without_an_active_prompt() {
    let (_worktree, runtime, session_id, agent_id) = runtime_with_queued_metaagent_task();

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary, DurableRestartRecoverySummary::default());
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should remain available");
            if session.queued_metaagent_tasks().is_empty()
                && session.metaagent_task(&agent_id).is_some_and(|task| {
                    task.status() == crate::session::MetaagentTaskStatus::Active
                })
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("queued Meta task should restart");
}

#[tokio::test]
async fn queued_user_started_workflow_prompt_starts_provider_after_restart() {
    // MP-08/MP-10/MP-11: a kernel killed between creating a user-started workflow run and
    // delivering its prompt left the run Created and the prompt Queued forever.
    let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(false);

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.queued_local_prompts_started, 1);
    assert_eq!(summary.failed_reconciliations, 0);
    runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("queued workflow prompt recovery should launch its provider");
}

#[tokio::test]
async fn queued_prompt_recovers_while_another_agents_move_is_stalled() {
    use crate::agent_move::{AgentMoveIdentity, HomeMoveOperation, HomeMovePhase};
    let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(true);
    let moving = runtime
        .with_app_side_effect(|app| {
            KernelSessionService::new(app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    &session_id,
                    "dev-stub",
                ))
                .expect("second agent should spawn")
        })
        .await;
    let daemon_id = runtime.owned.config_projection.snapshot().daemon_id.clone();
    runtime
        .owned
        .agent_moves
        .save_home(HomeMoveOperation {
            composition: Default::default(),
            identity: AgentMoveIdentity {
                operation_id: format!("move-{:032x}", 1),
                generation: 1,
                home_kernel_id: daemon_id.clone(),
                home_session_id: session_id.clone(),
                home_agent_id: moving.id().into(),
                owner_user_id: moving.owner_user_id().into(),
                source_kernel_id: daemon_id,
                target_kernel_id: "target".into(),
                home_key_thumbprint: "home-key".into(),
                source_key_thumbprint: "home-key".into(),
                target_key_thumbprint: "target-key".into(),
                target_public_key: "target-public".into(),
            },
            revision: 0,
            original_agent: moving.clone(),
            target_ref: Some("target".into()),
            source_remote: None,
            phase: HomeMovePhase::Fenced,
        })
        .expect("pending Move should journal");
    // The Move waits on target setup or a peer for as long as its operation lock is held.
    let _stalled = runtime
        .owned
        .agent_moves
        .operation(format!("home:{session_id}:{}", moving.id()))
        .await;

    let recovery = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
    };
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .is_none()
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    recovery.abort();
    assert!(
        recovered.is_ok(),
        "an unrelated agent's queued prompt must not wait for a stalled Move"
    );
    assert!(
        runtime
            .owned
            .agent_moves
            .dispatch_fenced(&session_id, moving.id()),
        "the stalled Move's own agent stays fenced"
    );
}

#[tokio::test]
async fn queued_local_prompt_starts_provider_after_restart() {
    let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(true);

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.queued_local_prompts_started, 1);
    assert_eq!(summary.failed_reconciliations, 0);
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("queued prompt recovery should launch its provider");
    assert!(matches!(
        run.state(),
        crate::provider::ProviderRunState::Starting | crate::provider::ProviderRunState::Running
    ));
}

#[tokio::test]
async fn queued_manual_workflow_prompt_starts_provider_after_restart() {
    let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(false);

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.queued_local_prompts_started, 1);
    assert_eq!(summary.failed_reconciliations, 0);
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("queued workflow recovery should launch its provider");
    assert!(run.workflow_tools_enabled());
    assert!(matches!(
        run.state(),
        crate::provider::ProviderRunState::Starting | crate::provider::ProviderRunState::Running
    ));
}

#[tokio::test]
async fn accepted_workflow_restart_keeps_its_runtime_tools() {
    let (runtime, session_id, agent_id) = runtime_with_workflow_prompt(false, true);
    let before = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let original = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&before, &agent_id)
        .unwrap();
    let original_binding = (
        original.workflow_run_id().unwrap().to_string(),
        original.workflow_node_run_id().unwrap().to_string(),
    );

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.accepted_local_redispatched, 1, "{summary:?}");
    assert_eq!(summary.failed_reconciliations, 0);
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .unwrap();
    assert!(
        run.workflow_tools_enabled(),
        "recovered node needs its runtime tools before dispatch"
    );
    let tools = runtime.runtime_tool_specs_for_auth_token(run.runtime_mcp_auth_token().unwrap());
    for name in [
        "ack_workflow_turn",
        "validate_workflow_handoff",
        "validate_and_submit_workflow_run_output",
    ] {
        assert!(tools.iter().any(|tool| tool.name == name), "missing {name}");
    }
    let after = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let recovered = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&after, &agent_id)
        .unwrap();
    assert_eq!(recovered.id(), original.id());
    assert_eq!(
        recovered.workflow_run_id(),
        Some(original_binding.0.as_str())
    );
    assert_eq!(
        recovered.workflow_node_run_id(),
        Some(original_binding.1.as_str())
    );
    assert_eq!(after.workflow_runs().len(), 1);
    assert_eq!(after.workflow_runs()[0].node_runs().len(), 1);
}

#[tokio::test]
async fn accepted_prompt_is_redispatched_after_restart() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Accepted);

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.accepted_local_redispatched, 1);
    assert_eq!(summary.failed_reconciliations, 0);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("prompt should remain active");
    assert_eq!(prompt.id(), prompt_id);
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered)
    );
}

#[tokio::test]
async fn restart_recovery_retry_ignores_prompt_outside_startup_snapshot() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Accepted);

    let summary = runtime
        .recover_durable_runtime_after_restart_targets(&BTreeSet::new(), &BTreeSet::new())
        .await;

    assert_eq!(summary, DurableRestartRecoverySummary::default());
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("post-startup prompt should remain active");
    assert_eq!(prompt.id(), prompt_id);
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Accepted)
    );
}

#[tokio::test]
async fn restart_recovery_skips_local_prompt_when_its_workspace_is_gone() {
    let missing_worktree =
        crate::test_support::TestWorktree::new("restart-recovery-missing-workspace");
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_in_worktree(
        crate::session::DurablePromptDeliveryPhase::Delivered,
        missing_worktree.path().to_string_lossy().as_ref(),
    );
    drop(missing_worktree);

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary, DurableRestartRecoverySummary::default());
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("unrecoverable prompt should remain preserved");
    assert_eq!(prompt.id(), prompt_id);
}

// Cancelling the recovery's Vault unlock must stay cancelled for the rest of the recovery:
// the next pass finds the same locked Vault and must not open the same popup again.
#[tokio::test]
async fn a_dismissed_recovery_vault_unlock_is_not_asked_again_by_later_passes() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let worktree = crate::test_support::TestWorktree::new("restart-recovery-vault-dismissed");
    let vault = worktree.path().join("recovery.vault");
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, "recovery passphrase")
        .expect("vault should create");
    crate::secret::lock_chariox_encrypted_vault(&vault).expect("vault should lock");
    let mut config = DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    let (runtime, session_id, agent_id, _prompt_id) = runtime_with_active_prompt_config(
        crate::session::DurablePromptDeliveryPhase::Accepted,
        worktree.path().to_string_lossy().as_ref(),
        config,
    );
    let mut summary = DurableRestartRecoverySummary::default();
    summary.note_vault_locked(
        &session_id,
        &agent_id,
        &DaemonError::LocalTransport {
            operation: "credential_vault_locked",
            message: "Chariox vault is locked".into(),
        },
    );
    let mut declined = BTreeSet::new();
    let mut asked = 0;
    for pass in 0..3 {
        let unlock = runtime.unlock_vault_for_failed_recoveries(&summary, &mut declined);
        let dismiss = async {
            for _ in 0..40 {
                let session = runtime
                    .session_snapshot(&session_id)
                    .await
                    .expect("session should project");
                if let Some(interaction) = session.active_interaction_for_agent(&agent_id) {
                    runtime
                        .answer_terminal_runtime_interaction(
                            &session_id,
                            interaction.id(),
                            "cancel",
                            None,
                            Some("local"),
                            None,
                            None,
                            Some(crate::local::KernelConnectionClass::Terminal),
                        )
                        .await
                        .expect("owner can dismiss the unlock");
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            false
        };
        let (unlocks, dismissed) = tokio::join!(unlock, dismiss);
        assert!(
            unlocks.is_empty(),
            "pass {pass}: a dismissed unlock holds nothing"
        );
        asked += usize::from(dismissed);
    }
    assert_eq!(asked, 1, "the dismissed unlock came back in a later pass");
}

#[tokio::test]
async fn restart_recovery_cancels_a_prompt_that_cannot_be_redispatched() {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
        crate::session::DurablePromptDeliveryPhase::Accepted,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
    );
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "local".into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now: 1,
        })
        .expect("task should begin");
    // A provider whose account is not signed in cannot launch, whatever the retry count.
    runtime
        .owned
        .agent_store
        .update_agent_profile(&agent_id, Some("claude".into()), None, None)
        .expect("agent provider should change");
    let targets = runtime.durable_restart_recovery_targets();

    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    assert_eq!(summary.failed_reconciliations, 1, "{summary:?}");
    assert_eq!(summary.unrecoverable_local_prompts_cancelled, 1);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none_or(|prompt| prompt.id() != prompt_id),
        "a prompt that restart recovery cannot redeliver must settle, not stay active"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .expect("tasks should load")
        .into_iter()
        .find(|task| task.prompt_id == prompt_id)
        .expect("task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
        "the task must carry the definitive outcome: {task:?}"
    );
    assert!(
        !task.reason.contains("Vault"),
        "the kernel did not see a locked Vault, so the receipt must not name one: {}",
        task.reason
    );
    assert!(
        task.reason.contains("could not be restored"),
        "{}",
        task.reason
    );
}

/// The turn yields on a one-minute timer, its provider turn settles to the wait, and the
/// timer fires, all while the session still holds the prompt active.
fn yield_to_a_fired_timer(
    store: &crate::durable_state::DurableKernelStateStore,
    session_id: &str,
    agent_id: &str,
    task_id: &str,
    prompt_id: &str,
    now: u64,
) {
    use crate::durable_state::agent_lifecycle::Operation;
    let wake: crate::durable_state::agent_lifecycle::AgentWake =
        serde_json::from_value(serde_json::json!({
            "id": "g13-timer", "task_id": task_id, "room_id": session_id,
            "agent_id": agent_id, "registration_id": "completion-g13-timer",
            "kind": "timer", "label": "one-minute timer", "state": "",
            "created_at_ms": now, "verified_at_ms": null, "next_due_ms": now + 1,
            "interval_ms": null, "command": [], "match_text": null,
            "matched_at_ms": null, "pid": null, "exit_code": null, "summary": "",
            "detail": null, "fire_count": 0, "missed_fires": 0,
            "last_fired_at_ms": null, "last_sequence": null, "last_delivery": null,
            "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .expect("wake should parse");
    store
        .agent_lifecycle(Operation::CreateWake {
            task: task_id.into(),
            prompt: prompt_id.into(),
            wake,
        })
        .expect("wake should register");
    store
        .agent_lifecycle(Operation::Yield {
            task: task_id.into(),
            prompt: prompt_id.into(),
            registrations: vec!["completion-g13-timer".into()],
            cursor: 0,
            deadline: Some(now + 120_000),
            reason: "Wait for the one-minute timer".into(),
            now,
        })
        .expect("the turn yields");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.into(),
            agent: agent_id.into(),
            prompt: prompt_id.into(),
            run: "provider-run-yielded".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("the yielded turn settles to its wait");
    store
        .agent_lifecycle(Operation::FireWakes { now: now + 1_000 })
        .expect("the timer fires");
    assert_eq!(
        store
            .agent_wake("g13-timer")
            .expect("wake should load")
            .expect("wake exists")
            .last_delivery
            .as_deref(),
        Some("pending"),
        "the timer fired before the restart"
    );
}

// MP-08 / MP-09 / MP-10 G13 (accam r12): the kernel stopped right after a turn yielded,
// while its prompt was still active. Recovery retried redispatching that prompt for the
// whole window ("non-working task cannot dispatch a provider turn"), so the wake that had
// already fired stayed pending for about five minutes after the restart.
#[tokio::test]
async fn a_prompt_whose_turn_yielded_before_the_restart_ends_and_its_wake_is_delivered() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
    for (phase, workflow_node) in [
        (crate::session::DurablePromptDeliveryPhase::Accepted, false),
        (crate::session::DurablePromptDeliveryPhase::Delivered, false),
        (crate::session::DurablePromptDeliveryPhase::Delivered, true),
    ] {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_setup(
            phase,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
            workflow_node,
        );
        let workflow_run_id = {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should load");
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .and_then(|prompt| prompt.workflow_run_id().map(str::to_string))
        };
        assert_eq!(workflow_run_id.is_some(), workflow_node, "{phase:?}");
        if workflow_node {
            // A restart leaves no provider process: the wake launches a cold one.
            let cold_run = runtime
                .owned
                .provider_store
                .get_run_for_agent(&session_id, &agent_id)
                .expect("the fixture launched a provider run");
            runtime
                .owned
                .provider_store
                .mark_run_ended_provider_only(&session_id, cold_run.id())
                .expect("the fixture's provider run ends");
        }
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now,
            })
            .expect("task should begin")
        else {
            panic!("begin returns the task");
        };
        if let Some(workflow_run_id) = workflow_run_id.as_deref() {
            let node_run_id = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(
                    &runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .expect("session should load"),
                    &agent_id,
                )
                .and_then(|prompt| prompt.workflow_node_run_id().map(str::to_string))
                .expect("the workflow prompt names its node run");
            store
                .agent_lifecycle(Operation::BindWorkflow {
                    task: task.task_id.clone(),
                    prompt: prompt_id.clone(),
                    run: workflow_run_id.to_string(),
                    node: node_run_id,
                })
                .expect("the task binds to its workflow node");
        }
        yield_to_a_fired_timer(
            store,
            &session_id,
            &agent_id,
            &task.task_id,
            &prompt_id,
            now,
        );
        let targets = runtime.durable_restart_recovery_targets();

        let window = std::time::Duration::from_secs(2);
        let started = std::time::Instant::now();
        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                window,
                std::time::Duration::from_millis(1),
            )
            .await;

        assert!(
            started.elapsed() < window,
            "{phase:?}: recovery must not spend its window on a turn that yielded: {summary:?}"
        );
        assert_eq!(summary.failed_reconciliations, 0, "{phase:?}: {summary:?}");
        assert_eq!(
            summary.unrecoverable_local_prompts_cancelled, 0,
            "{phase:?}"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none_or(|prompt| prompt.id() != prompt_id),
            "{phase:?}: the yielded prompt ends: {summary:?} {:?}",
            store.agent_tasks(Some(&session_id), Some(&agent_id))
        );
        if let Some(workflow_run_id) = workflow_run_id.as_deref() {
            let run = session
                .workflow_run(workflow_run_id)
                .expect("the workflow run stays");
            assert!(
                    !run.status().is_terminal()
                        && run
                            .node_runs()
                            .iter()
                            .all(|node| node.status()
                                != crate::session::WorkflowNodeRunStatus::Stopped),
                    "{phase:?}: ending the yielded prompt keeps its workflow node live: {run:?}"
                );
        }
        let task = store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .expect("tasks should load")
            .into_iter()
            .find(|candidate| candidate.task_id == task.task_id)
            .expect("task should exist");
        assert!(
            task.state == ExecutionState::Working && task.prompt_id != prompt_id,
            "{phase:?}: the fired timer is delivered as the task's next turn: {task:?}"
        );
    }
}

// Restart recovery found the prompt a yielded turn left active while the task's fired wake
// had already queued its continuation: the task then names the continuation prompt, so
// redispatching the old one failed ("superseded turn or conflicting task identity") for the
// whole window and ended it as interrupted by the restart, with a card for a turn that went on.
#[tokio::test]
async fn a_prompt_its_task_continued_without_ends_silently_after_the_restart() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_setup(
        crate::session::DurablePromptDeliveryPhase::Delivered,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
        false,
    );
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now,
        })
        .expect("task should begin")
    else {
        panic!("begin returns the task");
    };
    // The owner resumes the blocked task while its prompt is still active: the continuation
    // queues behind that prompt, and admitting it moves the task onto the continuation.
    store
        .agent_lifecycle(Operation::Block {
            task: task.task_id.clone(),
            prompt: prompt_id.clone(),
            reason: "Waiting for the owner".into(),
        })
        .expect("the task blocks");
    let Outcome::Task(blocked) = store
        .agent_lifecycle(Operation::OwnerResponse {
            task: task.task_id.clone(),
            revision: store
                .agent_task(&task.task_id)
                .expect("task should load")
                .expect("task exists")
                .blocked_revision,
            resume: true,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now,
        })
        .expect("the owner resumes the task")
    else {
        panic!("owner response returns the task");
    };
    store
        .agent_lifecycle(Operation::BeginContinuation {
            task: task.task_id.clone(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: blocked
                .pending_prompt_id
                .clone()
                .expect("resume names its continuation prompt"),
            run: None,
            now,
        })
        .expect("the queued continuation is admitted");
    let continued = store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .expect("tasks should load")
        .into_iter()
        .find(|candidate| candidate.task_id == task.task_id)
        .expect("task should exist");
    assert!(
        continued.state == ExecutionState::Working && continued.prompt_id != prompt_id,
        "the task moved onto its continuation: {continued:?}"
    );
    assert_recovery_retires_the_superseded_prompt(
        &runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        &task.task_id,
    )
    .await;
}

// The task continued under C1, then blocked and was resumed again: C2 is admitted while C1
// is still the session's active prompt, so the task names C2 and C1 is neither the task's
// id nor its prompt. C1 still carries the `task:T:revision` fingerprint of the task that
// handed it off, and recovery must retire it instead of redispatching it as a new task.
#[tokio::test]
async fn a_continuation_its_task_resumed_past_ends_silently_after_the_restart() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let task_id = "origin-prompt-1";
    let first_continuation = format!("task-resume-{task_id}-3");
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_named(
        crate::session::DurablePromptDeliveryPhase::Delivered,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
        false,
        (&first_continuation, &format!("task:{task_id}:3")),
    );
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: task_id.into(),
            run: None,
            now,
        })
        .expect("task should begin")
    else {
        panic!("begin returns the task");
    };
    let resume_and_continue = |blocked_prompt: &str| {
        store
            .agent_lifecycle(Operation::Block {
                task: task.task_id.clone(),
                prompt: blocked_prompt.into(),
                reason: "Waiting for the owner".into(),
            })
            .expect("the task blocks");
        let Outcome::Task(resumed) = store
            .agent_lifecycle(Operation::OwnerResponse {
                task: task.task_id.clone(),
                revision: store
                    .agent_task(&task.task_id)
                    .expect("task should load")
                    .expect("task exists")
                    .blocked_revision,
                resume: true,
                initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
                now,
            })
            .expect("the owner resumes the task")
        else {
            panic!("owner response returns the task");
        };
        let continuation = resumed
            .pending_prompt_id
            .clone()
            .expect("resume names its continuation prompt");
        store
            .agent_lifecycle(Operation::BeginContinuation {
                task: task.task_id.clone(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: continuation.clone(),
                run: None,
                now,
            })
            .expect("the queued continuation is admitted");
        continuation
    };
    assert_eq!(resume_and_continue(task_id), prompt_id);
    let second_continuation = resume_and_continue(&prompt_id);
    let current = store
        .agent_task(&task.task_id)
        .expect("task should load")
        .expect("task exists");
    assert!(
        current.state == ExecutionState::Working
            && current.prompt_id == second_continuation
            && current.prompt_id != prompt_id,
        "the task moved past the continuation the session still holds: {current:?}"
    );
    let tasks_before = store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .expect("tasks should load")
        .len();

    assert_recovery_retires_the_superseded_prompt(
        &runtime,
        &session_id,
        &agent_id,
        &prompt_id,
        &task.task_id,
    )
    .await;
    assert_eq!(
        store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .expect("tasks should load")
            .len(),
        tasks_before,
        "retiring the obsolete turn admits no new task"
    );
    let task = store
        .agent_task(&task.task_id)
        .expect("task should load")
        .expect("task exists");
    assert_eq!(task.prompt_id, second_continuation, "{task:?}");
}

/// Restarts recovery over the session and asserts that the prompt its task went on from ends
/// without a card, a redispatch or a spent window, and that the task keeps working.
async fn assert_recovery_retires_the_superseded_prompt(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
    task_id: &str,
) {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let store = &runtime.owned.durable_state_store;
    let notices_before = runtime.agent_notices_for_test(session_id, agent_id);
    let targets = runtime.durable_restart_recovery_targets();

    let window = std::time::Duration::from_secs(2);
    let started = std::time::Instant::now();
    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            window,
            std::time::Duration::from_millis(1),
        )
        .await;

    assert!(
        started.elapsed() < window,
        "recovery must not spend its window on a prompt its task left: {summary:?}"
    );
    assert_eq!(summary.accepted_local_redispatched, 0, "{summary:?}");
    assert_eq!(summary.uncertain_original_redispatched, 0, "{summary:?}");
    assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
    assert_eq!(summary.unrecoverable_local_prompts_cancelled, 0);
    assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
    let session = runtime
        .owned
        .session_store
        .get_session(session_id)
        .expect("session should load");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_none_or(|prompt| prompt.id() != prompt_id),
        "the superseded prompt ends: {summary:?}"
    );
    assert_eq!(
        runtime.agent_notices_for_test(session_id, agent_id),
        notices_before,
        "a superseded turn settles without a card"
    );
    let task = store
        .agent_tasks(Some(session_id), Some(agent_id))
        .expect("tasks should load")
        .into_iter()
        .find(|candidate| candidate.task_id == task_id)
        .expect("task should exist");
    assert_eq!(
        task.state,
        ExecutionState::Working,
        "the continuation keeps running: {task:?}"
    );
}

async fn runtime_blocked_on_native_interaction(
    kind: crate::session::RuntimeInteractionKind,
) -> (KernelRuntimeState, String, String, String) {
    use crate::session::{
        DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
    };

    let phase = match kind {
        RuntimeInteractionKind::Choice => DurablePromptDeliveryPhase::Accepted,
        RuntimeInteractionKind::Permission => DurablePromptDeliveryPhase::Dispatching,
    };
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
        phase,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
    );
    let run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("the agent has a run")
        .id()
        .to_owned();
    let origin = match kind {
        RuntimeInteractionKind::Choice => NativeInteractionOrigin::Prompt {
            provider_run_id: run_id,
            prompt_id: prompt_id.clone(),
        },
        RuntimeInteractionKind::Permission => NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run_id,
        },
    };
    let popup = crate::session::RuntimeInteraction::new(
        "popup-before-restart",
        agent_id.clone(),
        kind,
        crate::session::RuntimeInteractionLevel::Info,
        Some("Which one?".into()),
        "Pick a branch",
        vec![crate::session::RuntimeInteractionChoice::new(
            "a", "A", "a", None,
        )],
        None,
        Some(280),
        None,
    )
    .with_native_origin(Some(origin));
    let _pending = runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            popup,
        )
        .await
        .expect("the popup is pending when the kernel stops");
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the real admission creates its task before dispatch");
    (runtime, session_id, agent_id, prompt_id)
}

async fn assert_recovery_ends_the_turn_as_interrupted(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
) {
    let targets = runtime.durable_restart_recovery_targets();
    runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session_id, agent_id, prompt_id)
        .expect("history loads")
        .expect("the turn has settlement history");
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"], "interrupted_by_restart",
        "{:?}",
        settlement.metadata
    );
    assert!(
        settlement.metadata["turn_outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("waited for an answer")),
        "{:?}",
        settlement.metadata
    );
}

/// ORCH-15: a turn blocked on a question when the kernel crashed is ended as
/// interrupted by the restart; the model is not resumed into a refusal nobody gave.
#[tokio::test]
async fn a_restart_with_a_pending_popup_ends_the_turn_as_interrupted_by_restart() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_blocked_on_native_interaction(crate::session::RuntimeInteractionKind::Choice).await;
    assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
        .await;
}

/// ORCH-15 live: the graceful stop withdraws the popup before recovery runs, so the
/// withdrawal itself leaves the mark that ends the turn as interrupted by the restart.
#[tokio::test]
async fn a_graceful_stop_with_a_pending_popup_ends_the_turn_as_interrupted_by_restart() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_blocked_on_native_interaction(crate::session::RuntimeInteractionKind::Choice).await;
    runtime
        .owned
        .withdraw_agent_interactions_for_shutdown(&session_id)
        .expect("the stop withdraws the turn's popup");
    assert!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session")
            .active_interaction_for_agent(&agent_id)
            .is_none(),
        "the withdrawn popup is no card after the stop"
    );
    assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
        .await;
}

/// Row 862: the owner stops a running turn and the kernel stops before the provider
/// acknowledges that Stop. Restart recovery ends the turn and its task as the owner's Stop;
/// the task is not left Working for the supervision sweep to end as interrupted.
#[tokio::test]
async fn an_owner_stop_a_restart_caught_before_it_settled_ends_stopped_by_the_owner() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
        crate::session::DurablePromptDeliveryPhase::Delivered,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
    );
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the real admission creates its task before dispatch");
    let owner = runtime
        .attach(AttachRequest::new(
            &session_id,
            "owner-client-row862",
            ClientCapabilityLevel::FullTerminal,
        ))
        .await
        .expect("the owner's client attaches");
    let stop = runtime
        .cancel_agent_prompt_if_matches_with_external_authority(
            &session_id,
            &agent_id,
            owner.id(),
            Some(&prompt_id),
            None,
        )
        .await
        .expect("the owner's Stop is accepted");
    assert!(
        stop.dispatch.is_some(),
        "the Stop still has to reach the provider when the kernel stops"
    );

    let targets = runtime.durable_restart_recovery_targets();
    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    assert_eq!(summary.cancelled_local_prompts_finalized, 1, "{summary:?}");
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .expect("history loads")
        .expect("the stopped turn has settlement history");
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"], "cancelled",
        "{:?}",
        settlement.metadata
    );
    let task = store
        .agent_turn_task(&session_id, &agent_id, &prompt_id)
        .expect("tasks load")
        .expect("the turn has its task");
    assert_eq!(
        (&task.state, task.reason.as_str()),
        (&ExecutionState::Cancelled, "Stopped by you"),
        "{task:?}"
    );
}

#[tokio::test]
async fn a_graceful_stop_with_a_pending_startup_permission_ends_the_turn_as_interrupted() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_blocked_on_native_interaction(crate::session::RuntimeInteractionKind::Permission)
            .await;
    runtime
        .owned
        .withdraw_agent_interactions_for_shutdown(&session_id)
        .expect("the stop withdraws the startup permission");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    assert!(session.active_interaction_for_agent(&agent_id).is_none());
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("the interrupted prompt is still active")
            .question_wait_stopped(),
        "the pending startup permission must leave a durable interruption mark"
    );
    assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
        .await;
}

/// The shutdown path holds the interaction store's admission guard while it records the
/// interruption and withdraws the cards: marking a turn must not take that guard again.
async fn assert_closing_provider_decisions_does_not_hang(
    kind: crate::session::RuntimeInteractionKind,
) {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_blocked_on_native_interaction(kind).await;
    let (done, finished) = std::sync::mpsc::channel();
    let closing = runtime.as_kernel();
    std::thread::spawn(move || {
        let _ = done.send(closing.close_provider_decisions_for_shutdown());
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("closing the provider decisions at shutdown must not hang")
        .expect("shutdown withdraws the pending decision");
    assert!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session")
            .active_interaction_for_agent(&agent_id)
            .is_none(),
        "the pending decision is withdrawn"
    );
    assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
        .await;
}

#[tokio::test]
async fn closing_provider_decisions_does_not_hang_cases() {
    {
        eprintln!("case: shutdown_closing_a_pending_native_question_does_not_hang");
        assert_closing_provider_decisions_does_not_hang(
            crate::session::RuntimeInteractionKind::Choice,
        )
        .await;
    }
    {
        eprintln!("case: shutdown_closing_a_pending_startup_permission_does_not_hang");
        assert_closing_provider_decisions_does_not_hang(
            crate::session::RuntimeInteractionKind::Permission,
        )
        .await;
    }
}

/// Row 746 (2nd half): an agent message to an idle peer interrupted by a cold restart
/// while waiting on a startup permission (such as Claude workspace trust) must end as
/// interrupted by the restart (not "Stopped by an agent"), fail its unsettled inbox
/// delivery instead of silently marking it accepted, and notify the sender.
#[tokio::test]
async fn a_cold_restart_interrupting_a_starting_agent_message_fails_the_delivery_and_tells_the_sender(
) {
    use crate::durable_state::agent_lifecycle::{
        occurrence, DelegateGoneReason, ExecutionState, Operation, Outcome, DELIVERY_TIMEOUT_MS,
    };
    use crate::session::{
        DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
    };

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let (runtime, session_id, recipient_id, _initial_prompt_id) = runtime_with_active_prompt_config(
        DurablePromptDeliveryPhase::Dispatching,
        &workspace,
        config,
    );
    // Clear the fixture's generic active prompt so we can admit the real agent-event prompt.
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let sender = runtime
        .owned
        .agent_store
        .create_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "dev-stub").with_alias("sender-746"),
            &mut runtime.owned.session_store.write(),
        )
        .expect("peer sender agent should be created");
    let sender_id = sender.id().to_string();
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    // Give the peer sender a finished task so delivery_failure::tell_sender knows it.
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: sender_id.clone(),
            prompt: "sender-turn-1".into(),
            run: Some("sender-run-1".into()),
            now,
        })
        .expect("sender task should admit");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: sender_id.clone(),
            prompt: "sender-turn-1".into(),
            run: "sender-run-1".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("sender task should finish");
    let Outcome::Event(message) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &session_id,
            &recipient_id,
            &sender_id,
            "pong746-occurrence",
            "message",
            serde_json::json!({
                "sender_agent_id": sender_id,
                "sender_room_id": session_id,
                "message": "pong746 please: reply with exactly pong746",
            }),
        )))
        .expect("message should enter recipient inbox")
    else {
        panic!("message event expected");
    };
    let prompt_id = message.transport_prompt_id(false);
    let run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &recipient_id)
        .expect("recipient has a provider run")
        .id()
        .to_owned();
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: message.sequence,
            prompt: prompt_id.clone(),
            target: None,
            run: Some(run_id.clone()),
            now,
            work: None,
            through: message.sequence,
        })
        .expect("message delivery attempt should be recorded");
    let recipient = runtime
        .owned
        .agent_store
        .get_agent(&recipient_id)
        .expect("recipient");
    let msg_attachment = runtime
        .ensure_agent_message_attachment(&session_id, &recipient)
        .expect("message attachment");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let prompt = crate::session::PromptQueueItem::new(
        &prompt_id,
        &msg_attachment,
        &recipient_id,
        "pong746 please: reply with exactly pong746",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, prompt, false)
        .expect("agent message prompt should start")
    else {
        panic!("agent message prompt should become active");
    };
    runtime
        .owned
        .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
        .expect("prompt state should mirror");
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &recipient_id,
            &prompt_id,
            DurablePromptDeliveryPhase::Dispatching,
            Some(run_id.clone()),
            None,
        )
        .expect("delivery phase should mark Dispatching");
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: prompt_id.clone(),
            run: Some(run_id.clone()),
            now,
        })
        .expect("recipient task should admit");
    let trust_card = crate::session::RuntimeInteraction::new(
        "trust-before-restart",
        recipient_id.clone(),
        RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Trust this Claude Code workspace?".into()),
        "Trust folder?",
        vec![crate::session::RuntimeInteractionChoice::new(
            "allow_once",
            "Trust workspace",
            "allow",
            None,
        )],
        None,
        Some(300),
        Some("deny".into()),
    )
    .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
        provider_run_id: run_id.clone(),
    }));
    let _pending = runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            trust_card,
        )
        .await
        .expect("startup trust card should register");

    // Waiting past DELIVERY_TIMEOUT_MS on startup must not mark the message accepted.
    runtime
        .settle_interrupted_deliveries(now + DELIVERY_TIMEOUT_MS + 1_000)
        .expect("sweep while waiting on startup");
    let after_wait = store
        .agent_inbox_event(message.sequence)
        .expect("load event")
        .expect("event exists")
        .0;
    assert_eq!(
        after_wait.state, "submitting",
        "an in-flight startup delivery must not be marked accepted before provider acceptance"
    );

    // Cold stop withdraws the card and marks question_wait_stopped.
    runtime
        .close_provider_decisions_for_shutdown()
        .expect("shutdown withdraws startup permission");

    // Even if the lifecycle sweep runs after boot before restart recovery, it must not
    // prematurely mark the interrupted delivery accepted.
    runtime
        .settle_interrupted_deliveries(now + DELIVERY_TIMEOUT_MS + 2_000)
        .expect("boot sweep before recovery");
    let before_recovery = store
        .agent_inbox_event(message.sequence)
        .expect("load event")
        .expect("event exists")
        .0;
    assert_eq!(
        before_recovery.state, "submitting",
        "boot sweep must leave interrupted startup delivery for restart recovery"
    );

    let targets = runtime.durable_restart_recovery_targets();
    runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &recipient_id, &prompt_id)
        .expect("history loads")
        .expect("turn has settlement history");
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"], "interrupted_by_restart",
        "{:?}",
        settlement.metadata
    );
    let task = store
        .agent_turn_task(&session_id, &recipient_id, &prompt_id)
        .expect("task loads")
        .expect("task exists");
    assert_eq!(
        task.state,
        ExecutionState::Blocked,
        "interrupted turn task should be Blocked, not Stopped by an agent: {task:?}"
    );
    assert_ne!(task.reason, "Stopped by an agent");

    let final_event = store
        .agent_inbox_event(message.sequence)
        .expect("load event")
        .expect("event exists")
        .0;
    assert_eq!(
        final_event.state, "failed",
        "undelivered message interrupted by restart must be failed, not accepted: {final_event:?}"
    );

    let sender_inbox = store
        .agent_inbox(&session_id, &sender_id, 0)
        .expect("sender inbox loads");
    assert!(
        sender_inbox.iter().any(|event| {
            event.kind == "source_lost"
                && event.occurrence_id == format!("undelivered-{}", message.sequence)
                && event.payload["public_answer"]
                    == DelegateGoneReason::FailedStart.answer(&recipient_id)
        }),
        "the sender must be told its message was not delivered: {sender_inbox:?}"
    );
}

/// Row 746 shutdown-race regression: when Boot 1 shuts down while an agent-event dispatch is
/// still unwinding, clearing in-memory active_prompt during daemon shutdown must NOT cause the
/// unwinding dispatch to write `Operation::Receipt { state: "rejected" }` and wipe `prompt_id`.
/// Leaving the inbox row in `submitting` lets Boot 2 restart recovery immediately fail it and
/// wake the sender with `source_lost` — with zero retries and zero spurious `cancelled`
/// settlements.
#[tokio::test]
async fn an_unwinding_agent_event_dispatch_during_shutdown_preserves_submitting_inbox_state_for_restart_recovery(
) {
    use crate::durable_state::agent_lifecycle::{
        occurrence, DelegateGoneReason, ExecutionState, Operation, Outcome,
    };
    use crate::session::{
        DurablePromptDeliveryPhase, NativeInteractionOrigin, PromptOrigin, RuntimeInteractionKind,
    };

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let now = crate::session::unix_epoch_ms();

    let (session_id, recipient_id, sender_id, message_seq, prompt_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("boot 1 daemon");
        let (session, recipient) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(&workspace, &workspace))
            .expect("session should create");
        let session_id = session.id().to_string();
        let recipient_id = recipient.id().to_string();
        let run_id = "provider-run-boot1-race".to_string();
        let launch_request = LaunchProviderRequest::new(
            &session_id,
            "dev-stub",
            "claude-headless",
            "default",
            "default",
        )
        .with_agent_id(&recipient_id);
        let mut provider_run = crate::provider::RuntimeProviderRun::new(
            &run_id,
            &launch_request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-claude-headless".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        provider_run.mark_running();
        app.providers_mut().insert_run_for_test(provider_run);
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let sender = runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                    .with_alias("sender-746-race"),
                &mut runtime.owned.session_store.write(),
            )
            .expect("sender agent should create");
        let sender_id = sender.id().to_string();
        runtime
            .owned
            .durable_state_store
            .append_event(
                "agent.created",
                Some(sender_id.clone()),
                serde_json::json!({ "agent": &sender }),
            )
            .expect("sender agent should persist");
        let store = &runtime.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-turn-race".into(),
                run: Some("sender-run-race".into()),
                now,
            })
            .expect("sender task should admit");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-turn-race".into(),
                run: "sender-run-race".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .expect("sender task should settle");

        let Outcome::Event(message) = store
            .agent_lifecycle(Operation::Occur(occurrence(
                &session_id,
                &recipient_id,
                &sender_id,
                "race-746-occurrence",
                "message",
                serde_json::json!({
                    "sender_agent_id": sender_id,
                    "sender_room_id": session_id,
                    "message": "ping across cold stop",
                }),
            )))
            .expect("message should enter recipient inbox")
        else {
            panic!("message event expected");
        };
        let prompt_id = message.transport_prompt_id(false);
        store
            .agent_lifecycle(Operation::Attempt {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: message.sequence,
                prompt: prompt_id.clone(),
                target: None,
                run: Some(run_id.clone()),
                now,
                work: None,
                through: message.sequence,
            })
            .expect("message delivery attempt should be recorded");
        let recipient_agent = runtime
            .owned
            .agent_store
            .get_agent(&recipient_id)
            .expect("recipient");
        let msg_attachment = runtime
            .ensure_agent_message_attachment(&session_id, &recipient_agent)
            .expect("message attachment");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let prompt = crate::session::PromptQueueItem::new(
            &prompt_id,
            &msg_attachment,
            &recipient_id,
            "ping across cold stop",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .expect("agent message prompt should start")
        else {
            panic!("agent message prompt should become active");
        };
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
            .expect("prompt state should mirror");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &recipient_id,
                &prompt_id,
                DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.clone()),
                None,
            )
            .expect("delivery phase should mark Dispatching");
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: prompt_id.clone(),
                run: Some(run_id.clone()),
                now,
            })
            .expect("recipient task should admit");
        let trust_card = crate::session::RuntimeInteraction::new(
            "trust-before-shutdown-race",
            recipient_id.clone(),
            RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Trust this Claude Code workspace?".into()),
            "Trust folder?",
            vec![crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Trust workspace",
                "allow",
                None,
            )],
            None,
            Some(300),
            Some("deny".into()),
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run_id.clone(),
        }));
        let _pending = runtime
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &session_id,
                trust_card,
            )
            .await
            .expect("startup trust card should register");

        // Boot 1 shutdown: withdraw open provider decisions and clear in-memory active_prompt.
        runtime
            .close_provider_decisions_for_shutdown()
            .expect("shutdown withdraws startup permission");
        runtime
            .shutdown_cleanup()
            .await
            .expect("shutdown cleanup cleans runtime state");

        // Now the still-in-flight dispatch unwinds after active_prompt was cleared for shutdown.
        let dispatch = crate::app::KernelPromptDispatch {
            session_id: session_id.clone(),
            provider_run_id: run_id,
            agent_id: recipient_id.clone(),
            prompt_id: prompt_id.clone(),
            target_active_prompt_id: None,
            source_attachment_id: msg_attachment,
            prompt: "ping across cold stop".into(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            prompt_origin: PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            steering: false,
        };
        runtime
            .dispatch_agent_event_prompt(dispatch)
            .await
            .expect("unwinding dispatch during shutdown should succeed cleanly");

        let after_shutdown_unwind = store
            .agent_inbox_event(message.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
                after_shutdown_unwind.state, "submitting",
                "unwinding dispatch during shutdown must NOT revert inbox row to pending: {after_shutdown_unwind:?}"
            );
        assert_eq!(
                after_shutdown_unwind.prompt_id.as_deref(),
                Some(prompt_id.as_str()),
                "unwinding dispatch during shutdown must NOT clear prompt_id: {after_shutdown_unwind:?}"
            );

        (
            session_id,
            recipient_id,
            sender_id,
            message.sequence,
            prompt_id,
        )
    };

    // Boot 2: fresh daemon boots from durable state and runs restart recovery.
    let app2 = DaemonApp::bootstrap(config).expect("boot 2 daemon");
    let app2 = Arc::new(Mutex::new(app2));
    let router2 = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app2,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime2 = router2.runtime_state();
    let targets = runtime2.durable_restart_recovery_targets();
    runtime2
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    let store2 = &runtime2.owned.durable_state_store;
    let final_event = store2
        .agent_inbox_event(message_seq)
        .expect("load event")
        .expect("event exists")
        .0;
    assert_eq!(
        final_event.state, "failed",
        "Boot 2 restart recovery must immediately fail the interrupted delivery: {final_event:?}"
    );
    let task = store2
        .agent_turn_task(&session_id, &recipient_id, &prompt_id)
        .expect("task loads")
        .expect("task exists");
    assert_eq!(task.state, ExecutionState::Blocked);
    assert_ne!(task.reason, "Stopped by an agent");

    let sender_inbox = store2
        .agent_inbox(&session_id, &sender_id, 0)
        .expect("sender inbox loads");
    assert!(
        sender_inbox.iter().any(|event| {
            event.kind == "source_lost"
                && event.occurrence_id == format!("undelivered-{message_seq}")
                && event.payload["public_answer"]
                    == DelegateGoneReason::FailedStart.answer(&recipient_id)
        }),
        "Boot 2 must immediately notify sender with source_lost: {sender_inbox:?}"
    );

    // Sweep must not retry or emit any cancelled settlements.
    runtime2
        .sweep_agent_lifecycle()
        .await
        .expect("post-recovery sweep succeeds");
    let settlements: Vec<_> = runtime2
        .owned
        .operational_history_store
        .load_session_events(&session_id, Some(&recipient_id))
        .expect("operational history loads")
        .into_iter()
        .filter(|event| {
            event.prompt_id.as_deref() == Some(prompt_id.as_str())
                && event.metadata.contains_key("prompt_settled_at_ms")
        })
        .collect();
    assert_eq!(
            settlements.len(),
            1,
            "must have exactly 1 settlement (no retry storm / no cancelled settlements): {settlements:?}"
        );
    assert_eq!(
        settlements[0].metadata["turn_outcome"]["kind"],
        "interrupted_by_restart"
    );
}

/// Defense in depth: if a pending inbox row's deterministic transport prompt_id already has a
/// settled task (Blocked / Cancelled / Done) in `agent_tasks`, `deliver_agent_inbox` must
/// reconcile it directly instead of starting a stale-settlement retry storm.
#[tokio::test]
async fn retrying_a_pending_inbox_event_whose_prompt_already_settled_reconciles_without_cancelled_storm(
) {
    use crate::durable_state::agent_lifecycle::{
        occurrence, DelegateGoneReason, Operation, Outcome,
    };
    use crate::session::DurablePromptDeliveryPhase;

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let (runtime, session_id, recipient_id, _initial_prompt_id) = runtime_with_active_prompt_config(
        DurablePromptDeliveryPhase::Dispatching,
        &workspace,
        config,
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let sender = runtime
        .owned
        .agent_store
        .create_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                .with_alias("sender-storm"),
            &mut runtime.owned.session_store.write(),
        )
        .expect("sender agent");
    let sender_id = sender.id().to_string();
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: sender_id.clone(),
            prompt: "sender-turn-storm".into(),
            run: Some("sender-run-storm".into()),
            now,
        })
        .expect("sender task admits");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: sender_id.clone(),
            prompt: "sender-turn-storm".into(),
            run: "sender-run-storm".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("sender task settles");

    // Case 1: Blocked task -> pending inbox row reconciles to failed + notifies sender, 0 cancelled settlements.
    let mut blocked_event = occurrence(
        &session_id,
        &recipient_id,
        &sender_id,
        "storm-blocked-occurrence",
        "message",
        serde_json::json!({
            "sender_agent_id": sender_id,
            "sender_room_id": session_id,
            "message": "already interrupted",
        }),
    );
    blocked_event.urgent = true;
    let Outcome::Event(blocked_msg) = store
        .agent_lifecycle(Operation::Occur(blocked_event))
        .expect("blocked message enters inbox")
    else {
        panic!("message expected");
    };
    let blocked_prompt_id = blocked_msg.transport_prompt_id(false);
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: blocked_prompt_id.clone(),
            run: Some("old-provider-run".into()),
            now,
        })
        .expect("recipient task admits");
    store
        .agent_lifecycle(Operation::BlockInterrupted {
            task: blocked_prompt_id.clone(),
            prompt: blocked_prompt_id.clone(),
            reason: "interrupted by restart".into(),
        })
        .expect("recipient task blocks");

    runtime
        .deliver_agent_inbox(&session_id, &recipient_id)
        .await
        .expect("deliver_agent_inbox should reconcile settled blocked prompt");

    let reconciled_blocked = store
        .agent_inbox_event(blocked_msg.sequence)
        .expect("load event")
        .expect("event exists")
        .0;
    assert_eq!(
            reconciled_blocked.state, "failed",
            "pending inbox row for already-blocked prompt must reconcile to failed: {reconciled_blocked:?}"
        );
    let sender_inbox = store
        .agent_inbox(&session_id, &sender_id, 0)
        .expect("sender inbox");
    assert!(
        sender_inbox.iter().any(|event| {
            event.kind == "source_lost"
                && event.occurrence_id == format!("undelivered-{}", blocked_msg.sequence)
                && event.payload["public_answer"]
                    == DelegateGoneReason::FailedStart.answer(&recipient_id)
        }),
        "sender must receive source_lost for reconciled blocked delivery: {sender_inbox:?}"
    );
    let cancelled_settlements: Vec<_> = runtime
        .owned
        .operational_history_store
        .load_session_events(&session_id, Some(&recipient_id))
        .expect("operational history")
        .into_iter()
        .filter(|event| {
            event.prompt_id.as_deref() == Some(blocked_prompt_id.as_str())
                && event.metadata.contains_key("prompt_settled_at_ms")
        })
        .collect();
    assert!(
        cancelled_settlements.is_empty(),
        "reconciling settled prompt must emit zero spurious settlements: {cancelled_settlements:?}"
    );

    // Case 2: Done task -> pending inbox row reconciles to accepted, 0 spurious settlements.
    let mut done_event = occurrence(
        &session_id,
        &recipient_id,
        &sender_id,
        "storm-done-occurrence",
        "message",
        serde_json::json!({
            "sender_agent_id": sender_id,
            "sender_room_id": session_id,
            "message": "already completed",
        }),
    );
    done_event.urgent = true;
    let Outcome::Event(done_msg) = store
        .agent_lifecycle(Operation::Occur(done_event))
        .expect("done message enters inbox")
    else {
        panic!("message expected");
    };
    let done_prompt_id = done_msg.transport_prompt_id(false);
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: done_prompt_id.clone(),
            run: Some("old-provider-run-2".into()),
            now,
        })
        .expect("done task admits");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: done_prompt_id.clone(),
            run: "old-provider-run-2".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("done task settles");

    runtime
        .deliver_agent_inbox(&session_id, &recipient_id)
        .await
        .expect("deliver_agent_inbox should reconcile settled done prompt");

    let reconciled_done = store
        .agent_inbox_event(done_msg.sequence)
        .expect("load event")
        .expect("event exists")
        .0;
    assert_eq!(
        reconciled_done.state, "accepted",
        "pending inbox row for already-done prompt must reconcile to accepted: {reconciled_done:?}"
    );
}

/// Review P1 #2 on #1942: a non-message wake (such as `source_completed` for an open
/// obligation on a `Waiting` task) on a startup prompt interrupted by restart recovery must be
/// settled back via `"recovered"` (NOT `"failed"`), so `task_settle_steps`, `is_open`, and
/// `Operation::Ack` continue to settle the obligation after owner Resume.
#[tokio::test]
async fn a_cold_restart_interrupting_a_non_message_wake_keeps_the_obligation_settleable_after_resume(
) {
    use crate::durable_state::agent_lifecycle::{
        is_open, CancelInitiator, ExecutionState, Operation, Registration,
    };
    use crate::session::{
        DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
    };

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let (runtime, session_id, recipient_id, _initial_prompt_id) = runtime_with_active_prompt_config(
        DurablePromptDeliveryPhase::Dispatching,
        &workspace,
        config,
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &recipient_id)
        .expect("recipient has a provider run")
        .id()
        .to_owned();

    // Create a Waiting task with an open obligation subscribed to a child source.
    let parent_task_id = "waiting-obligation-task";
    let source_id = "child-source-746";
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: parent_task_id.into(),
            run: Some(run_id.clone()),
            now,
        })
        .expect("parent task admits");
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: parent_task_id.into(),
            run: Some(run_id.clone()),
            id: "obl-child-746".into(),
            kind: "delegate".into(),
            resource: Some(source_id.into()),
            now,
        })
        .expect("obligation registers");
    store
        .agent_lifecycle(Operation::Subscribe {
            task: parent_task_id.into(),
            prompt: parent_task_id.into(),
            registration: Registration {
                id: "reg-child-746".into(),
                task_id: parent_task_id.into(),
                source_id: source_id.into(),
                obligation_id: Some("obl-child-746".into()),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .expect("subscription registers");
    store
        .agent_lifecycle(Operation::Yield {
            task: parent_task_id.into(),
            prompt: parent_task_id.into(),
            registrations: vec!["reg-child-746".into()],
            cursor: 0,
            deadline: None,
            reason: "wait for child completion".into(),
            now,
        })
        .expect("parent task yields");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: parent_task_id.into(),
            run: run_id.clone(),
            has_answer: false,
            cancelled: false,
            now: now + 5,
        })
        .expect("parent task enters Waiting");

    // Child source completes -> non-message wake enters inbox, obligation moves to `settling`.
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: session_id.clone(),
            source: source_id.into(),
            occurrence: "child-done-746".into(),
            success: true,
            public_answer: Some(serde_json::json!("child finished cleanly")),
            now: now + 10,
        })
        .expect("source outcome recorded");
    let wake = store
        .agent_inbox(&session_id, &recipient_id, 0)
        .expect("inbox loads")
        .into_iter()
        .find(|event| event.source_id == source_id)
        .expect("non-message wake exists in inbox");
    assert_ne!(wake.kind, "message");
    let wake_prompt_id = wake.transport_prompt_id(false);

    // Admit the wake into a startup prompt that gets blocked on Claude workspace trust.
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: wake.sequence,
            prompt: wake_prompt_id.clone(),
            target: None,
            run: Some(run_id.clone()),
            now: now + 20,
            work: None,
            through: wake.sequence,
        })
        .expect("wake delivery attempt recorded");
    let recipient = runtime
        .owned
        .agent_store
        .get_agent(&recipient_id)
        .expect("recipient");
    let msg_attachment = runtime
        .ensure_agent_message_attachment(&session_id, &recipient)
        .expect("message attachment");
    let prompt = crate::session::PromptQueueItem::new(
        &wake_prompt_id,
        &msg_attachment,
        &recipient_id,
        "Child completed",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, prompt, false)
        .expect("wake prompt starts")
    else {
        panic!("wake prompt should become active");
    };
    runtime
        .owned
        .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
        .expect("prompt state mirrors");
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &recipient_id,
            &wake_prompt_id,
            DurablePromptDeliveryPhase::Dispatching,
            Some(run_id.clone()),
            None,
        )
        .expect("delivery marks Dispatching");
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: wake_prompt_id.clone(),
            run: Some(run_id.clone()),
            now: now + 20,
        })
        .expect("wake continues waiting task");
    let trust_card = crate::session::RuntimeInteraction::new(
        "trust-before-restart-wake",
        recipient_id.clone(),
        RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Trust this Claude Code workspace?".into()),
        "Trust folder?",
        vec![crate::session::RuntimeInteractionChoice::new(
            "allow_once",
            "Trust workspace",
            "allow",
            None,
        )],
        None,
        Some(300),
        Some("deny".into()),
    )
    .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
        provider_run_id: run_id.clone(),
    }));
    let _pending = runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            trust_card,
        )
        .await
        .expect("startup trust card registers");

    runtime
        .close_provider_decisions_for_shutdown()
        .expect("shutdown withdraws startup permission");
    let targets = runtime.durable_restart_recovery_targets();
    runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    let blocked_task = store
        .agent_tasks(Some(&session_id), Some(&recipient_id))
        .expect("tasks load")
        .into_iter()
        .find(|task| task.task_id == parent_task_id)
        .expect("parent task exists");
    assert_eq!(
        blocked_task.state,
        ExecutionState::Blocked,
        "interrupted wake task should move to Blocked: {blocked_task:?}"
    );

    let recovered_wake = store
        .agent_inbox_event(wake.sequence)
        .expect("load wake")
        .expect("wake exists")
        .0;
    assert_eq!(
            recovered_wake.state, "pending",
            "non-message wake on interrupted prompt must be settled back via recovered (pending), not failed: {recovered_wake:?}"
        );
    assert!(
        is_open(&recovered_wake),
        "recovered non-message wake must remain open for events.inbox: {recovered_wake:?}"
    );
    let steps = runtime
        .owned
        .task_settle_steps(&blocked_task)
        .expect("task_settle_steps computes");
    let expected_ack_hint = format!(
        "chariox.events.ack with sequence {} and handled:true",
        wake.sequence
    );
    assert!(
        steps.iter().any(|step| step.contains(&expected_ack_hint)),
        "task_settle_steps must name the recovered wake sequence: {steps:?}"
    );

    // Delivery pass while Blocked must hold (or expire) the wake — never fail it.
    runtime
        .deliver_agent_inbox(&session_id, &recipient_id)
        .await
        .expect("deliver_agent_inbox succeeds");
    let after_delivery = store
        .agent_inbox_event(wake.sequence)
        .expect("load wake")
        .expect("wake exists")
        .0;
    assert_ne!(
        after_delivery.state, "failed",
        "deliver_agent_inbox must never mark a non-message wake failed: {after_delivery:?}"
    );

    // Owner Resume + Operation::Ack must satisfy the obligation cleanly.
    store
        .agent_lifecycle(Operation::OwnerResponse {
            task: blocked_task.task_id.clone(),
            revision: blocked_task.blocked_revision,
            resume: true,
            initiator: CancelInitiator::Owner,
            now: now + 100,
        })
        .expect("owner resume succeeds");
    store
        .agent_lifecycle(Operation::Ack {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: wake.sequence,
            handled: true,
            now: now + 110,
            reader: None,
        })
        .expect("ack succeeds after resume");
    let resumed_task = store
        .agent_tasks(Some(&session_id), Some(&recipient_id))
        .expect("tasks load")
        .into_iter()
        .find(|task| task.task_id == parent_task_id)
        .expect("parent task exists");
    assert_eq!(
        resumed_task.obligations[0].status, "satisfied",
        "obligation must settle to satisfied after owner Resume + Ack: {resumed_task:?}"
    );
}

/// Review P1 #2 on #1942: in a mixed batch sharing one startup `prompt_id` (a `"message"` + a
/// non-message wake), restart recovery must fail ONLY the `"message"` and wake its sender,
/// while recovering the non-message sibling so its task's obligation remains settleable after
/// owner Resume.
#[tokio::test]
async fn a_cold_restart_interrupting_a_mixed_batch_fails_the_message_and_recovers_the_wake() {
    use crate::durable_state::agent_lifecycle::{
        is_open, occurrence, CancelInitiator, DelegateGoneReason, ExecutionState, Operation,
        Outcome, Registration,
    };
    use crate::session::{
        DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
    };

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let (runtime, session_id, recipient_id, _initial_prompt_id) = runtime_with_active_prompt_config(
        DurablePromptDeliveryPhase::Dispatching,
        &workspace,
        config,
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let sender = runtime
        .owned
        .agent_store
        .create_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                .with_alias("sender-mixed-746"),
            &mut runtime.owned.session_store.write(),
        )
        .expect("sender agent created");
    let sender_id = sender.id().to_string();
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &recipient_id)
        .expect("recipient has a provider run")
        .id()
        .to_owned();

    // Give sender a finished task so delivery_failure::tell_sender notifies it.
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: sender_id.clone(),
            prompt: "sender-mixed-turn".into(),
            run: Some("sender-mixed-run".into()),
            now,
        })
        .expect("sender task admits");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: sender_id.clone(),
            prompt: "sender-mixed-turn".into(),
            run: "sender-mixed-run".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("sender task settles");

    // Recipient has a Waiting task with an open obligation.
    let parent_task_id = "mixed-waiting-task";
    let source_id = "child-source-mixed-746";
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: parent_task_id.into(),
            run: Some(run_id.clone()),
            now,
        })
        .expect("parent task admits");
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: parent_task_id.into(),
            run: Some(run_id.clone()),
            id: "obl-mixed-746".into(),
            kind: "delegate".into(),
            resource: Some(source_id.into()),
            now,
        })
        .expect("obligation registers");
    store
        .agent_lifecycle(Operation::Subscribe {
            task: parent_task_id.into(),
            prompt: parent_task_id.into(),
            registration: Registration {
                id: "reg-mixed-746".into(),
                task_id: parent_task_id.into(),
                source_id: source_id.into(),
                obligation_id: Some("obl-mixed-746".into()),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .expect("subscription registers");
    store
        .agent_lifecycle(Operation::Yield {
            task: parent_task_id.into(),
            prompt: parent_task_id.into(),
            registrations: vec!["reg-mixed-746".into()],
            cursor: 0,
            deadline: None,
            reason: "wait for mixed child".into(),
            now,
        })
        .expect("parent task yields");
    store
        .agent_lifecycle(Operation::Settle {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: parent_task_id.into(),
            run: run_id.clone(),
            has_answer: false,
            cancelled: false,
            now: now + 5,
        })
        .expect("parent task enters Waiting");

    // Enqueue a message FIRST and a non-message wake SECOND so the lead is a `"message"` and
    // the sibling in the same batch is a non-message `source_completed` wake.
    let mut msg_event = occurrence(
        &session_id,
        &recipient_id,
        &sender_id,
        "mixed-msg-746",
        "message",
        serde_json::json!({
            "sender_agent_id": sender_id,
            "sender_room_id": session_id,
            "message": "ping in mixed batch",
        }),
    );
    msg_event.urgent = true;
    let Outcome::Event(message) = store
        .agent_lifecycle(Operation::Occur(msg_event))
        .expect("message enters inbox")
    else {
        panic!("message expected");
    };
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: session_id.clone(),
            source: source_id.into(),
            occurrence: "child-mixed-done-746".into(),
            success: true,
            public_answer: Some(serde_json::json!("mixed child finished")),
            now: now + 10,
        })
        .expect("source outcome recorded");
    let wake = store
        .agent_inbox(&session_id, &recipient_id, 0)
        .expect("inbox loads")
        .into_iter()
        .find(|event| event.source_id == source_id)
        .expect("wake exists in inbox");
    assert!(wake.sequence > message.sequence);

    let batch_prompt_id = message.transport_prompt_id(false);
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: message.sequence,
            prompt: batch_prompt_id.clone(),
            target: None,
            run: Some(run_id.clone()),
            now: now + 20,
            work: None,
            through: wake.sequence,
        })
        .expect("mixed batch attempt recorded");
    // Verify both rows share the same prompt_id before the restart.
    assert_eq!(
        store
            .agent_inbox_event(wake.sequence)
            .unwrap()
            .unwrap()
            .0
            .prompt_id
            .as_deref(),
        Some(batch_prompt_id.as_str())
    );

    let recipient = runtime
        .owned
        .agent_store
        .get_agent(&recipient_id)
        .expect("recipient");
    let msg_attachment = runtime
        .ensure_agent_message_attachment(&session_id, &recipient)
        .expect("message attachment");
    let prompt = crate::session::PromptQueueItem::new(
        &batch_prompt_id,
        &msg_attachment,
        &recipient_id,
        "Mixed batch prompt",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, prompt, false)
        .expect("mixed prompt starts")
    else {
        panic!("mixed prompt should become active");
    };
    runtime
        .owned
        .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
        .expect("prompt state mirrors");
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &recipient_id,
            &batch_prompt_id,
            DurablePromptDeliveryPhase::Dispatching,
            Some(run_id.clone()),
            None,
        )
        .expect("delivery marks Dispatching");
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: batch_prompt_id.clone(),
            run: Some(run_id.clone()),
            now: now + 20,
        })
        .expect("mixed batch continues waiting task");
    let trust_card = crate::session::RuntimeInteraction::new(
        "trust-before-restart-mixed",
        recipient_id.clone(),
        RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Trust this Claude Code workspace?".into()),
        "Trust folder?",
        vec![crate::session::RuntimeInteractionChoice::new(
            "allow_once",
            "Trust workspace",
            "allow",
            None,
        )],
        None,
        Some(300),
        Some("deny".into()),
    )
    .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
        provider_run_id: run_id.clone(),
    }));
    let _pending = runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            trust_card,
        )
        .await
        .expect("startup trust card registers");

    runtime
        .close_provider_decisions_for_shutdown()
        .expect("shutdown withdraws startup permission");
    let targets = runtime.durable_restart_recovery_targets();
    runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    // The message row MUST be failed and its sender notified with source_lost.
    let final_message = store
        .agent_inbox_event(message.sequence)
        .expect("load message")
        .expect("message exists")
        .0;
    assert_eq!(
        final_message.state, "failed",
        "message row in mixed batch must settle failed: {final_message:?}"
    );
    let sender_inbox = store
        .agent_inbox(&session_id, &sender_id, 0)
        .expect("sender inbox loads");
    assert!(
        sender_inbox.iter().any(|event| {
            event.kind == "source_lost"
                && event.occurrence_id == format!("undelivered-{}", message.sequence)
                && event.payload["public_answer"]
                    == DelegateGoneReason::FailedStart.answer(&recipient_id)
        }),
        "sender of failed message in mixed batch must receive source_lost: {sender_inbox:?}"
    );

    // The non-message wake sibling MUST be recovered (`pending`), NOT `failed`.
    let final_wake = store
        .agent_inbox_event(wake.sequence)
        .expect("load wake")
        .expect("wake exists")
        .0;
    assert_eq!(
            final_wake.state, "pending",
            "non-message sibling in mixed batch must be recovered (pending), not failed: {final_wake:?}"
        );
    assert!(is_open(&final_wake));

    let blocked_task = store
        .agent_tasks(Some(&session_id), Some(&recipient_id))
        .expect("tasks load")
        .into_iter()
        .find(|task| task.task_id == parent_task_id)
        .expect("parent task exists");
    assert_eq!(blocked_task.state, ExecutionState::Blocked);
    let steps = runtime
        .owned
        .task_settle_steps(&blocked_task)
        .expect("task_settle_steps computes");
    let expected_ack_hint = format!(
        "chariox.events.ack with sequence {} and handled:true",
        wake.sequence
    );
    assert!(
        steps.iter().any(|step| step.contains(&expected_ack_hint)),
        "task_settle_steps must still include the mixed-batch wake sequence: {steps:?}"
    );

    store
        .agent_lifecycle(Operation::OwnerResponse {
            task: blocked_task.task_id.clone(),
            revision: blocked_task.blocked_revision,
            resume: true,
            initiator: CancelInitiator::Owner,
            now: now + 100,
        })
        .expect("owner resume succeeds");
    store
        .agent_lifecycle(Operation::Ack {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: wake.sequence,
            handled: true,
            now: now + 110,
            reader: None,
        })
        .expect("ack succeeds after resume");
    let resumed_task = store
        .agent_tasks(Some(&session_id), Some(&recipient_id))
        .expect("tasks load")
        .into_iter()
        .find(|task| task.task_id == parent_task_id)
        .expect("parent task exists");
    assert_eq!(
            resumed_task.obligations[0].status, "satisfied",
            "mixed-batch wake obligation must settle to satisfied after owner Resume + Ack: {resumed_task:?}"
        );
}

/// Review P1 #2 on #1942: a pending non-message event that bypasses `wake_disposition`'s
/// `Hold`/`Retire` (such as `after_turn: true`) and whose deterministic transport prompt already
/// settled as `Blocked` must reconcile to `"expired"` rather than `"failed"`, preserving
/// `task_settle_steps` and `Operation::Ack` after owner Resume.
#[tokio::test]
async fn a_settled_non_message_wake_reconciles_to_expired_instead_of_failed() {
    use crate::durable_state::agent_lifecycle::{
        occurrence, CancelInitiator, ExecutionState, Operation, Outcome,
    };
    use crate::session::DurablePromptDeliveryPhase;

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let (runtime, session_id, recipient_id, _initial_prompt_id) = runtime_with_active_prompt_config(
        DurablePromptDeliveryPhase::Dispatching,
        &workspace,
        config,
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();

    let source_id = "after-turn-source-746";
    let Outcome::Event(wake) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &session_id,
            &recipient_id,
            source_id,
            "after-turn-occ-746",
            "source_completed",
            serde_json::json!({
                "source_id": source_id,
                "after_turn": true,
                "success": true,
            }),
        )))
        .expect("non-message wake enters inbox")
    else {
        panic!("wake expected");
    };
    let wake_prompt_id = wake.transport_prompt_id(false);

    // Admit a task under the wake's deterministic transport prompt with a settling obligation
    // on that same source, then block it (as if interrupted by restart).
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: wake_prompt_id.clone(),
            run: Some("old-run-746".into()),
            now,
        })
        .expect("task admits");
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: wake_prompt_id.clone(),
            run: Some("old-run-746".into()),
            id: "obl-after-turn-746".into(),
            kind: "delegate".into(),
            resource: Some(source_id.into()),
            now,
        })
        .expect("obligation registers");
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: session_id.clone(),
            source: source_id.into(),
            occurrence: "after-turn-outcome-746".into(),
            success: true,
            public_answer: Some(serde_json::json!("done")),
            now: now + 5,
        })
        .expect("obligation moves to settling");
    store
        .agent_lifecycle(Operation::BlockInterrupted {
            task: wake_prompt_id.clone(),
            prompt: wake_prompt_id.clone(),
            reason: "interrupted by restart".into(),
        })
        .expect("task blocks");

    runtime
        .deliver_agent_inbox(&session_id, &recipient_id)
        .await
        .expect("deliver_agent_inbox reconciles settled non-message wake");

    let reconciled = store
        .agent_inbox_event(wake.sequence)
        .expect("load wake")
        .expect("wake exists")
        .0;
    assert_eq!(
        reconciled.state, "expired",
        "settled non-message wake must expire rather than fail: {reconciled:?}"
    );

    let blocked_task = store
        .agent_turn_task(&session_id, &recipient_id, &wake_prompt_id)
        .expect("task loads")
        .expect("task exists");
    assert_eq!(blocked_task.state, ExecutionState::Blocked);
    let steps = runtime
        .owned
        .task_settle_steps(&blocked_task)
        .expect("task_settle_steps computes");
    let expected_ack_hint = format!(
        "chariox.events.ack with sequence {} and handled:true",
        wake.sequence
    );
    assert!(
        steps.iter().any(|step| step.contains(&expected_ack_hint)),
        "task_settle_steps must still name expired wake sequence: {steps:?}"
    );

    store
        .agent_lifecycle(Operation::OwnerResponse {
            task: blocked_task.task_id.clone(),
            revision: blocked_task.blocked_revision,
            resume: true,
            initiator: CancelInitiator::Owner,
            now: now + 100,
        })
        .expect("owner resume succeeds");
    store
        .agent_lifecycle(Operation::Ack {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: wake.sequence,
            handled: true,
            now: now + 110,
            reader: None,
        })
        .expect("ack succeeds on expired wake after resume");
    let resumed_task = store
        .agent_turn_task(&session_id, &recipient_id, &wake_prompt_id)
        .expect("task loads")
        .expect("task exists");
    assert_eq!(
        resumed_task.obligations[0].status, "satisfied",
        "expired wake must settle obligation to satisfied after Resume + Ack: {resumed_task:?}"
    );
}

/// Row 746 (2nd half): when a cold restart interrupts an idle agent's starting message
/// before provider submission (phase Accepted, no blocking question), restart recovery
/// redispatches the turn and settles its inbox event as accepted.
#[tokio::test]
async fn a_cold_restart_of_an_accepted_starting_agent_message_redispatches_and_accepts_its_inbox_event(
) {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    use crate::session::DurablePromptDeliveryPhase;

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let workspace = std::env::current_dir()
        .expect("test workspace should resolve")
        .to_string_lossy()
        .into_owned();
    let (runtime, session_id, recipient_id, _initial_prompt_id) =
        runtime_with_active_prompt_config(DurablePromptDeliveryPhase::Accepted, &workspace, config);
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let Outcome::Event(message) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &session_id,
            &recipient_id,
            "peer-sender",
            "pong746-accepted-occurrence",
            "message",
            serde_json::json!({
                "sender_agent_id": "peer-sender",
                "sender_room_id": session_id,
                "message": "pong746 please: reply with exactly pong746",
            }),
        )))
        .expect("message should enter recipient inbox")
    else {
        panic!("message event expected");
    };
    let prompt_id = message.transport_prompt_id(false);
    store
        .agent_lifecycle(Operation::Attempt {
            room: session_id.clone(),
            agent: recipient_id.clone(),
            sequence: message.sequence,
            prompt: prompt_id.clone(),
            target: None,
            run: None,
            now,
            work: None,
            through: message.sequence,
        })
        .expect("attempt should be recorded");
    let recipient = runtime
        .owned
        .agent_store
        .get_agent(&recipient_id)
        .expect("recipient");
    let msg_attachment = runtime
        .ensure_agent_message_attachment(&session_id, &recipient)
        .expect("message attachment");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &recipient_id);
    let prompt = crate::session::PromptQueueItem::new(
        &prompt_id,
        &msg_attachment,
        &recipient_id,
        "pong746 please: reply with exactly pong746",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, prompt, false)
        .expect("agent message prompt should start")
    else {
        panic!("agent message prompt should become active");
    };
    runtime
        .owned
        .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
        .expect("prompt state should mirror");
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &recipient_id,
            &prompt_id,
            DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )
        .expect("delivery phase should mark Accepted");
    store
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: recipient_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now,
        })
        .expect("recipient task should admit");

    let targets = runtime.durable_restart_recovery_targets();
    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(50),
            std::time::Duration::from_millis(1),
        )
        .await;
    assert_eq!(summary.accepted_local_redispatched, 1, "{summary:?}");
    let after = store
        .agent_inbox_event(message.sequence)
        .expect("load event")
        .expect("event exists")
        .0;
    assert!(
        matches!(after.state.as_str(), "accepted" | "acknowledged"),
        "redispatched agent message must settle its inbox event immediately: {after:?}"
    );
}

#[tokio::test]
async fn restart_owner_prompt_retires_failure_cases() {
    {
        eprintln!("case: a_turn_recovery_gives_up_on_ends_failed_as_interrupted_by_restart");
        assert_restart_owner_prompt_retires_failure(false).await;
    }
    {
        eprintln!("case: queued_restart_owner_prompt_retires_failure_after_source_detaches");
        assert_restart_owner_prompt_retires_failure(true).await;
    }
}

async fn assert_restart_owner_prompt_retires_failure(detach_source: bool) {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
        crate::session::DurablePromptDeliveryPhase::Accepted,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
    );
    // A provider whose account is not signed in cannot launch.
    runtime
        .owned
        .agent_store
        .update_agent_profile(&agent_id, Some("claude".into()), None, None)
        .expect("agent provider should change");
    runtime
        .outside_part_request(
            "follower",
            true,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            &crate::local::LocalDaemonRequest::SubscribeEvents(
                crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel: runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: session_id.clone(),
                        agent_id: Some(agent_id.clone()),
                    }],
                    sources: Vec::new(),
                    like: None,
                },
            ),
        )
        .expect("the follower subscribes");
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the real admission creates its task before dispatch");
    let targets = runtime.durable_restart_recovery_targets();

    runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    runtime.owned.publish_outside_run_states(None);
    runtime
        .outside_store()
        .outside_settled()
        .expect("the follower's state is published");
    let events: Vec<serde_json::Value> = runtime
        .outside_store()
        .outside_list("follower", None, 100)
        .expect("events list")
        .expect("the follower has events")
        .events
        .into_iter()
        .map(|event| serde_json::to_value(event.value).expect("event serializes"))
        .filter(|value| value["type"] == "agent" && value["value"]["run_state"].is_string())
        .map(|value| value["value"].clone())
        .collect();
    let ended = events.last().expect("the follower hears the turn end");
    assert_eq!(ended["run_state"], "error", "{ended}");
    assert_eq!(
        ended["outcome"]["kind"], "interrupted_by_restart",
        "{ended}"
    );
    assert_eq!(ended["outcome"]["retryable"], true, "{ended}");
    assert!(
        ended["outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("could not be restored")),
        "{ended}"
    );
    assert_eq!(ended["prompt_id"], prompt_id.as_str(), "{ended}");
    assert_eq!(ended["turn_id"], prompt_id.as_str(), "{ended}");
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .expect("history loads")
        .expect("the turn has settlement history");
    assert_eq!(
        settlement.metadata["prompt_settlement_status"], "failed",
        "an interrupted turn is not a cancelled one"
    );
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"],
        "interrupted_by_restart"
    );
    let turn = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(&session_id, &agent_id)
        .expect("the turn is in the state");
    assert_eq!(
        serde_json::to_value(turn).expect("turn serializes")["outcome"]["kind"],
        "interrupted_by_restart"
    );

    // A later owner prompt replaces this failed attempt; its owner decision must
    // not keep the agent blocked after the new turn completes or is stopped.
    let old_task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == prompt_id)
        .unwrap();
    runtime
        .ensure_task_owner_interaction(old_task.clone())
        .await
        .unwrap();
    // An attempt interrupted before it, which later turns have already moved past, is stranded
    // the same way: it is not the latest turn, so only a rule over all of the agent's tasks finds it.
    let stranded = {
        let store = &runtime.owned.durable_state_store;
        let task = format!("{prompt_id}-stranded");
        store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: task.clone(),
                run: None,
                now: 1,
            })
            .unwrap();
        let crate::durable_state::agent_lifecycle::Outcome::Task(blocked) = store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::BlockInterrupted {
                    task: task.clone(),
                    prompt: task,
                    reason: "Interrupted before it finished.".into(),
                },
            )
            .unwrap()
        else {
            panic!()
        };
        blocked
    };
    runtime
        .ensure_task_owner_interaction(stranded.clone())
        .await
        .unwrap();
    let attachment = runtime
        .with_app_side_effect(|app| {
            KernelSessionService::new(app).attach(AttachRequest::new(
                &session_id,
                "owner-continue",
                ClientCapabilityLevel::FullTerminal,
            ))
        })
        .await
        .unwrap();
    runtime
        .owned
        .agent_store
        .update_agent_profile(&agent_id, Some("dev-stub".into()), None, None)
        .unwrap();
    let run = runtime
        .with_app_side_effect(|app| {
            let run = app.launch_provider(
                LaunchProviderRequest::new(
                    &session_id,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&agent_id),
            )?;
            app.update_provider_run_projection(run.clone());
            Ok::<_, DaemonError>(run)
        })
        .await
        .unwrap();
    let mut prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: PromptQueueItem::new(
            "owner-continue",
            attachment.id(),
            &agent_id,
            "Continue",
            PromptStatus::Queued,
        ),
        force_queue: true,
        refresh_projection: true,
    };
    prepared
        .prepare_task_prompt_identity(|| "owner-continue".into())
        .unwrap();
    let started = runtime.submit_prepared_prompt(prepared).await.unwrap();
    assert!(matches!(
        started.outcome,
        crate::session::PromptSubmissionOutcome::Queued { .. }
    ));
    // The interrupted attempt is status on the row, not a card, until the turn replaces it.
    assert!(started
        .session
        .active_interactions()
        .iter()
        .all(|interaction| !interaction.id().starts_with("work-blocked-")));
    assert!(
        runtime
            .owned
            .blocked_task_for_command(&session_id, &agent_id)
            .unwrap()
            .is_some(),
        "the owner can still settle the interrupted attempt before the turn replaces it"
    );
    if detach_source {
        runtime
            .with_app_side_effect(|app| {
                KernelSessionService::new(app).attach(AttachRequest::new(
                    &session_id,
                    "owner-observer",
                    ClientCapabilityLevel::FullTerminal,
                ))
            })
            .await
            .expect("a second terminal keeps the provider active");
        runtime
            .with_app_side_effect(|app| KernelSessionService::new(app).detach(attachment.id()))
            .await
            .expect("the submitting terminal detaches before provider readiness");
        assert!(runtime
            .owned
            .attachment_store
            .get_attachment(attachment.id())
            .is_err());
    }
    let dispatch = runtime
        .owned
        .advance_next_queued_prompt_dispatch(&session_id, &agent_id, run.id())
        .unwrap()
        .expect("the queued owner turn promotes when the provider is ready");
    assert!(runtime
        .enqueue_prompt_dispatch_with_acceptance(&dispatch)
        .await
        .unwrap());
    let retired = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == old_task.task_id)
        .unwrap();
    assert_eq!(
        retired.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "a superseded restart attempt must not keep the agent blocked"
    );
    let older = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == stranded.task_id)
        .unwrap();
    assert_eq!(
        older.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "an older interrupted attempt is superseded by the agent's later turn too"
    );
    assert!(!runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|interaction| interaction
            .id()
            .starts_with(&format!("work-blocked-{}-", stranded.task_id))));
    assert!(!runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|interaction| interaction
            .id()
            .starts_with(&format!("work-blocked-{}-", old_task.task_id))));
}

#[tokio::test]
async fn restart_recovery_ends_a_turn_no_provider_session_identifies() {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .as_ref(),
        config,
    );
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "local".into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt_id.clone(),
            run: None,
            now: 1,
        })
        .expect("task should begin");
    // The turn may have reached its provider, but nothing names a session to resume.
    runtime
        .owned
        .agent_store
        .update_agent_profile(&agent_id, Some("claude".into()), None, None)
        .expect("agent provider should change");
    let targets = runtime.durable_restart_recovery_targets();

    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    assert_eq!(
        summary.unrecoverable_local_prompts_cancelled, 1,
        "{summary:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none_or(|prompt| prompt.id() != prompt_id),
        "a turn that stays unidentified must not stay active with no provider run"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .expect("tasks should load")
        .into_iter()
        .find(|task| task.prompt_id == prompt_id)
        .expect("task should exist");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
        "the holder must see the definitive outcome: {task:?}"
    );
    assert!(
        task.reason.contains("could not be resumed"),
        "{}",
        task.reason
    );
}

/// A turn recovery keeps (its provider has no transcript to identify it by)
/// but no provider run takes over is not left showing as running: once
/// recovery is done it ends as interrupted with its reason, so the prompts
/// queued behind it can start.
#[tokio::test]
async fn restart_recovery_ends_a_kept_turn_that_no_provider_run_took_over() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);
    runtime
        .owned
        .agent_store
        .update_agent_profile(&agent_id, Some("unobserved-harness".into()), None, None)
        .expect("agent provider should change");
    // After a cold restart no provider process of the old kernel runs.
    if let Some(run) = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
    {
        runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&session_id, run.id())
            .expect("the old run should end");
    }
    let targets = runtime.durable_restart_recovery_targets();

    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await;

    assert_eq!(summary.uncertain_local_prompts_preserved, 1, "{summary:?}");
    assert_eq!(
        summary.unrecoverable_local_prompts_cancelled, 1,
        "{summary:?}"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none_or(|prompt| prompt.id() != prompt_id),
        "a turn no provider run took over must not stay active"
    );
}

#[tokio::test]
async fn uncertain_dev_stub_prompt_is_redispatched_after_restart() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.accepted_local_redispatched, 0);
    assert_eq!(summary.uncertain_original_redispatched, 1);
    assert_eq!(summary.uncertain_local_prompts_preserved, 0);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("redispatched prompt should remain active");
    assert_eq!(prompt.id(), prompt_id);
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered)
    );
}

#[tokio::test]
async fn uncertain_remote_workflow_prompt_is_reconciled_before_orphan_finalization() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-uncertain-workflow-restart",
            "worktree-uncertain-workflow-restart",
        ))
        .expect("session should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "uncertain-workflow-restart-client",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-orphaned-workflow".to_string(),
                worker_machine_id: "machine-orphaned-workflow".to_string(),
                execution_lease_id: "lease-orphaned-workflow".to_string(),
                leased_agent_id: "leased-orphaned-workflow".to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("agent should bind to the remote worker");

    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let started = runtime
        .owned
        .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt: PromptQueueItem::new(
                "uncertain-orphaned-workflow",
                attachment.id(),
                agent.id(),
                "prompt that may have been accepted by the worker",
                PromptStatus::Queued,
            )
            .with_workflow_context("missing-workflow-run", "missing-workflow-node"),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("remote prompt should be accepted")
        .expect("remote binding should produce a dispatch");
    let dispatch = started
        .remote_dispatch
        .expect("remote dispatch should exist");
    runtime
        .owned
        .mark_active_prompt_delivery(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            None,
            None,
        )
        .expect("dispatching phase should be durable before send");
    let queued_submission = runtime
        .owned
        .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt: PromptQueueItem::new(
                "queued-after-uncertain-orphaned-workflow",
                attachment.id(),
                agent.id(),
                "successor must stay queued",
                PromptStatus::Queued,
            ),
            force_queue: true,
            refresh_projection: true,
        })
        .expect("successor should remain queued");

    let targets = BTreeSet::from([(
        session.id().to_string(),
        agent.id().to_string(),
        dispatch.prompt_id.clone(),
    )]);
    let summary = runtime
        .recover_durable_runtime_after_restart_targets(&targets, &BTreeSet::new())
        .await;

    assert_eq!(summary.remote_reconciliations_started, 1);
    assert_eq!(summary.orphaned_workflow_prompts_finalized, 0);
    assert_eq!(summary.failed_reconciliations, 0);
    let session_after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain available");
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session_after, agent.id());
    let active = active.expect("the uncertain prompt should stay active");
    assert_eq!(active.id(), dispatch.prompt_id);
    assert_eq!(
        active.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
    );
    assert!(active.durable_delivery_reconciliation_pending());
    assert_eq!(queued.len(), 1, "successor must not be promoted");
    let crate::session::PromptSubmissionOutcome::Queued {
        prompt: expected_queued,
    } = queued_submission
        .expect("remote binding should produce queued admission")
        .outcome
    else {
        panic!("successor should queue");
    };
    assert_eq!(queued[0].id(), expected_queued.id());
    assert_eq!(queued[0].prompt(), "successor must stay queued");
}

#[tokio::test]
async fn cancelling_local_prompt_is_finalized_instead_of_resumed_after_restart() {
    let (runtime, session_id, agent_id, _prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Delivered);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    runtime
        .owned
        .prompt_state_owner
        .begin_cancelling_active_prompt(&session, &agent_id)
        .expect("prompt should begin cancelling");
    runtime
        .owned
        .mirror_prompt_owner_agent_state(&session_id, &agent_id)
        .expect("cancelling state should persist");

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.cancelled_local_prompts_finalized, 1);
    assert_eq!(summary.provider_continuations_dispatched, 0);
    assert_eq!(summary.failed_reconciliations, 0);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none(),
        "cancelled prompt must not be resumed after restart"
    );
}

#[tokio::test]
async fn failed_delivery_intent_recovers_after_fresh_bootstrap_without_provider_run() {
    let config = DaemonConfig::for_tests();
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let (session_id, agent_id, provider_run_id, prompt_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.to_string_lossy(),
                worktree.to_string_lossy(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-fresh-bootstrap-failed-delivery",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let updated_agent = app
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "codex",
                Some("gpt-5.5".to_string()),
                None,
                Some("default".to_string()),
                crate::provider::ProviderResumeState::from_codex_thread_id(
                    "codex-thread-failed-before-restart",
                ),
            )
            .expect("failed resume should seed");
        app.durable_state_store()
            .append_event(
                "agent.runtime_profile_updated",
                Some(updated_agent.id().to_string()),
                serde_json::json!({
                    "agent": &updated_agent,
                    "reason": "test_failed_delivery_resume_seeded",
                }),
            )
            .expect("failed resume should persist");
        let request =
            LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "gpt-5.5")
                .with_agent_id(agent.id())
                .with_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
                    "codex-thread-failed-before-restart",
                ));
        let mut provider_run = crate::provider::RuntimeProviderRun::new(
            "provider-run-failed-before-restart",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-codex".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-codex-runtime".to_string()),
            },
        );
        provider_run.mark_running();
        app.providers_mut()
            .insert_run_for_test(provider_run.clone());
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
            .expect("failed run should be active");
        app.update_provider_run_projection(provider_run.clone());
        let prompt = PromptQueueItem::new(
            "prompt-failed-before-restart",
            attachment.id(),
            agent.id(),
            "do not replay this failed delivery",
            PromptStatus::Queued,
        );
        let prompt = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("prompt should start immediately")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(provider_run.id().to_string()),
            Some("codex-thread-failed-before-restart".to_string()),
        )
        .expect("dispatch identity should persist");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let provider_run_id = provider_run.id().to_string();
        let prompt_id = prompt.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let active_status = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available")
            .active_prompt_for_agent(&agent_id)
            .expect("prompt should remain active")
            .status();
        runtime
            .owned
            .compare_and_mark_active_prompt_delivery_failure(
                &session_id,
                &agent_id,
                &prompt_id,
                &provider_run_id,
                "codex-thread-failed-before-restart",
                (active_status, PromptStatus::Cancelling),
                "Provider prompt dispatch failed: no rollout found",
            )
            .expect("failure intent should persist")
            .expect("failure intent should match");
        (session_id, agent_id, provider_run_id, prompt_id)
    };

    let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
    assert!(
        app.providers().get_run(&provider_run_id).is_err(),
        "process-local provider runs must not survive a fresh bootstrap",
    );
    assert_eq!(
        app.sessions()
            .get_session(&session_id)
            .expect("session should restore")
            .active_provider_run_id(),
        None,
    );
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let restored_session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should restore");
    let restored_prompt = restored_session
        .active_prompt_for_agent(&agent_id)
        .expect("failure intent should restore")
        .clone();
    assert_eq!(restored_prompt.id(), prompt_id);
    assert_eq!(restored_prompt.status(), PromptStatus::Cancelling);
    assert!(restored_prompt.durable_delivery_failure_pending());
    assert_eq!(
        restored_prompt.delivery_failure_reason(),
        Some("Provider prompt dispatch failed: no rollout found"),
        "the kernel's failure reason survives the restart"
    );

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.failed_reconciliations, 0);
    assert_eq!(summary.cancelled_local_prompts_finalized, 1);
    assert!(runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available")
        .active_prompt_for_agent(&agent_id)
        .is_none(),);
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .provider_resume_state()
            .codex_thread_id(),
        None,
    );
}

async fn assert_restart_prefers_durable_agent_session_over_prompt_session(
    delivery_phase: crate::session::DurablePromptDeliveryPhase,
    persist_provider_run_id: bool,
) {
    let config = DaemonConfig::for_tests();
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let (session_id, agent_id, prompt_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.to_string_lossy(),
                worktree.to_string_lossy(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-structured-ack-crash-prefix",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let updated_agent = app
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "codex",
                Some("gpt-5.5".to_string()),
                None,
                Some("default".to_string()),
                crate::provider::ProviderResumeState::from_codex_thread_id(
                    "codex-thread-acknowledged-s2",
                ),
            )
            .expect("acknowledged resume should seed");
        app.durable_state_store()
            .append_event(
                "agent.runtime_profile_updated",
                Some(updated_agent.id().to_string()),
                serde_json::json!({
                    "agent": &updated_agent,
                    "reason": "test_structured_ack_crash_prefix",
                }),
            )
            .expect("acknowledged resume should persist");
        let mut prompt = PromptQueueItem::new(
            "prompt-structured-ack-crash-prefix",
            attachment.id(),
            agent.id(),
            "continue the acknowledged provider session",
            PromptStatus::Queued,
        );
        let recovery_operation_id = prompt.begin_durable_recovery_operation();
        assert!(prompt.mark_durable_recovery_phase(
            &recovery_operation_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
        ));
        let prompt = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("prompt should start immediately")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            delivery_phase,
            persist_provider_run_id.then(|| "provider-run-structured-ack-crash-prefix".to_string()),
            Some("codex-thread-dispatch-s1".to_string()),
        )
        .expect("dispatch identity should persist");
        (
            session.id().to_string(),
            agent.id().to_string(),
            prompt.id().to_string(),
        )
    };

    let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
    let restored_agent = app
        .agents()
        .get_agent(&agent_id)
        .expect("agent should restore");
    assert_eq!(
        restored_agent.provider_resume_state().codex_thread_id(),
        Some("codex-thread-acknowledged-s2"),
    );
    let restored_session = app
        .sessions()
        .get_session(&session_id)
        .expect("session should restore");
    assert_eq!(
        restored_session
            .active_prompt_for_agent(&agent_id)
            .expect("prompt should restore")
            .durable_delivery_provider_session_id(),
        Some("codex-thread-dispatch-s1"),
    );
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    // The prompt's recovery operation is in flight in this kernel life: recovery must wait for
    // it and reconcile only the session identity.
    runtime
        .restart_recovery_dispatched
        .lock()
        .expect("recovery dispatches should lock")
        .insert("chariox-recovery:prompt-structured-ack-crash-prefix:1".to_string());

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.failed_reconciliations, 0);
    if persist_provider_run_id {
        assert_eq!(summary.provider_continuations_in_flight, 1);
        assert_eq!(summary.transcript_recovery_pending, 0);
    } else {
        assert_eq!(summary.transcript_recovery_pending, 1);
    }
    let restored_agent = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent should remain available");
    assert_eq!(
        restored_agent.provider_resume_state().codex_thread_id(),
        Some("codex-thread-acknowledged-s2"),
        "restart recovery must not downgrade the durable acknowledgement to dispatch S1",
    );
    let restored_session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let restored_prompt = restored_session
        .active_prompt_for_agent(&agent_id)
        .expect("uncertain prompt should remain active");
    assert_eq!(restored_prompt.id(), prompt_id);
    assert_eq!(
        restored_prompt.durable_delivery_provider_session_id(),
        if persist_provider_run_id {
            Some("codex-thread-acknowledged-s2")
        } else {
            Some("codex-thread-dispatch-s1")
        },
        "the prompt may converge only when its durable provider run identifies the delivery",
    );
    assert_eq!(
        restored_prompt.durable_delivery_phase(),
        Some(delivery_phase),
        "reconciling the session identity must preserve the established delivery phase",
    );
}

#[tokio::test]
async fn restart_prefers_durable_agent_session_over_prompt_session_cases() {
    {
        eprintln!(
            "case: structured_ack_restart_prefers_durable_agent_session_over_dispatch_session"
        );
        assert_restart_prefers_durable_agent_session_over_prompt_session(
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            true,
        )
        .await;
    }
    {
        eprintln!(
            "case: structured_output_restart_updates_delivered_prompt_to_durable_agent_session"
        );
        assert_restart_prefers_durable_agent_session_over_prompt_session(
            crate::session::DurablePromptDeliveryPhase::Delivered,
            true,
        )
        .await;
    }
    {
        eprintln!("case: restart_session_mismatch_without_a_provider_run_remains_pending");
        assert_restart_prefers_durable_agent_session_over_prompt_session(
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            false,
        )
        .await;
    }
}

#[tokio::test]
async fn restart_recovery_preserves_superseding_resume_as_uncertain_delivery() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut app = crate::test_support::bootstrap_authenticated_app(DaemonConfig::for_tests())
        .expect("daemon should boot");
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            worktree.to_string_lossy(),
            worktree.to_string_lossy(),
        ))
        .expect("session should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-restart-superseded-resume",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let updated_agent = app
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "codex",
            Some("current-model".to_string()),
            None,
            Some("default".to_string()),
            crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-current"),
        )
        .expect("superseding resume should update");
    app.durable_state_store()
        .append_event(
            "agent.runtime_profile_updated",
            Some(updated_agent.id().to_string()),
            serde_json::json!({
                "agent": &updated_agent,
                "reason": "test_superseding_resume_seeded",
            }),
        )
        .expect("superseding resume should persist");
    let request = LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "gpt-5.5")
        .with_agent_id(agent.id())
        .with_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
            "codex-thread-current",
        ));
    let mut provider_run = crate::provider::RuntimeProviderRun::new(
        "provider-run-restart-superseded-resume",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-codex-runtime".to_string()),
        },
    );
    provider_run.mark_running();
    app.providers_mut()
        .insert_run_for_test(provider_run.clone());
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
        .expect("failed provider run should be active");
    app.update_provider_run_projection(provider_run.clone());
    let prompt = PromptQueueItem::new(
        "prompt-restart-superseded-resume",
        attachment.id(),
        agent.id(),
        "recover without replaying this prompt",
        PromptStatus::Queued,
    );
    let prompt = match app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start")
    {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        crate::session::PromptSubmissionOutcome::Queued { .. } => {
            panic!("prompt should start immediately")
        }
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(provider_run.id().to_string()),
        Some("codex-thread-failed".to_string()),
    )
    .expect("dispatch identity should persist");
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should remain available"),
            agent.id(),
        )
        .expect("prompt should remain active");
    runtime
        .owned
        .compare_and_mark_active_prompt_delivery_failure(
            session.id(),
            agent.id(),
            active.id(),
            provider_run.id(),
            "codex-thread-failed",
            (active.status(), PromptStatus::Cancelling),
            "Provider prompt dispatch failed: no rollout found",
        )
        .expect("failure intent should persist")
        .expect("failure intent should match the active prompt");

    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.failed_reconciliations, 0);
    assert_eq!(summary.cancelled_local_prompts_finalized, 0);
    assert_eq!(summary.uncertain_local_prompts_preserved, 0);
    assert_eq!(summary.provider_continuations_dispatched, 1);
    let session_state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain available");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session_state, agent.id())
        .expect("uncertain prompt should remain active");
    assert_eq!(prompt.status(), PromptStatus::Dispatching);
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
    );
    assert_eq!(
        prompt.durable_delivery_provider_session_id(),
        Some("codex-thread-current"),
    );
    assert!(!prompt.durable_delivery_failure_pending());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("superseded provider run should remain recoverable")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
}

/// A fixture process that is ended and reaped when the test ends, even on a failed assertion.
#[cfg(target_os = "linux")]
struct FixtureProcess(std::process::Child);

#[cfg(target_os = "linux")]
impl FixtureProcess {
    fn sleeping(owner: Option<&str>) -> Self {
        let mut command = crate::process_spawn::command("sleep");
        command.arg("300");
        if let Some(owner) = owner {
            command.env(crate::provider::process_owner::OWNER_ENV, owner);
        }
        Self(command.spawn().expect("fixture process should start"))
    }

    fn id(&self) -> u32 {
        self.0.id()
    }

    fn exited_within(&mut self, timeout: std::time::Duration) -> bool {
        let started = std::time::Instant::now();
        while started.elapsed() < timeout {
            if self
                .0
                .try_wait()
                .expect("fixture process should poll")
                .is_some()
            {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }
}

#[cfg(target_os = "linux")]
impl Drop for FixtureProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// Recovery ends a dead kernel's leftovers only where `dead_kernel_leftovers` can find them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn restart_recovery_ends_only_the_processes_a_dead_kernel_launched() {
    crate::test_support::isolated_env_test!();
    let mut dead_kernel = FixtureProcess::sleeping(None);
    let dead_owner = crate::provider::process_owner::marker_for_pid(dead_kernel.id()).unwrap();
    // The interrupted turn's tool process, and a copy from a second tool call of the same run.
    let mut tool = FixtureProcess::sleeping(Some(&dead_owner));
    let mut second_tool = FixtureProcess::sleeping(Some(&dead_owner));
    dead_kernel.0.kill().unwrap();
    dead_kernel.0.wait().unwrap();
    // Another kernel that is still alive, and a tool process it launched.
    let live_kernel = FixtureProcess::sleeping(None);
    let mut live_kernel_tool = FixtureProcess::sleeping(
        crate::provider::process_owner::marker_for_pid(live_kernel.id()).as_deref(),
    );
    // A process no kernel launched, and one this kernel launched in this life.
    let mut unrelated = FixtureProcess::sleeping(None);
    let mut own_tool =
        FixtureProcess::sleeping(crate::provider::process_owner::current_marker().as_deref());
    let (runtime, _session_id, _agent_id, _prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Accepted);
    let targets = runtime.durable_restart_recovery_targets();

    runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_secs(5),
            std::time::Duration::from_millis(1),
        )
        .await;

    let gone = std::time::Duration::from_secs(5);
    assert!(
        tool.exited_within(gone),
        "the dead kernel's tool process must be ended"
    );
    assert!(
        second_tool.exited_within(gone),
        "every process of the dead kernel must be ended"
    );
    let survives = std::time::Duration::from_millis(300);
    assert!(
        !live_kernel_tool.exited_within(survives),
        "a live kernel's process survives"
    );
    assert!(
        !unrelated.exited_within(survives),
        "an unrelated process survives"
    );
    assert!(
        !own_tool.exited_within(survives),
        "this kernel's own process survives"
    );
}

/// One life of a kernel: boot from the durable state, give the agent the provider run a
/// restored kernel would have started for it, and run one restart recovery pass.
async fn restart_and_recover_once(
    config: &DaemonConfig,
    adapter: &str,
    session_id: &str,
    agent_id: &str,
    resume_session_id: &str,
    life: usize,
) -> (
    crate::runtime::router::CommandRouter,
    KernelRuntimeState,
    DurableRestartRecoverySummary,
) {
    let mut app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    insert_running_test_provider_run(
        &mut app,
        adapter,
        session_id,
        agent_id,
        &format!("provider-run-life-{life}"),
        resume_session_id,
    );
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let targets = runtime.durable_restart_recovery_targets();
    let summary = runtime
        .drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_secs(20),
            std::time::Duration::from_millis(1),
        )
        .await;
    (router, runtime, summary)
}

/// The restarted kernel holds a running provider run for the agent that resumes its session.
fn insert_running_test_provider_run(
    app: &mut DaemonApp,
    adapter: &str,
    session_id: &str,
    agent_id: &str,
    provider_run_id: &str,
    resume_session_id: &str,
) {
    let session = app
        .sessions()
        .get_session(session_id)
        .expect("session should restore");
    let agent = app
        .agents()
        .get_agent(agent_id)
        .expect("agent should restore");
    let request = LaunchProviderRequest::new(
        session.id(),
        adapter,
        adapter,
        "default",
        agent.model().unwrap_or("default"),
    )
    .with_agent_id(agent.id())
    .with_resume_state(agent.provider_resume_state().clone());
    let mut provider_run = crate::provider::RuntimeProviderRun::new(
        provider_run_id.to_string(),
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: format!("test-{adapter}"),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(format!("test-{adapter}-runtime")),
        },
    );
    provider_run.set_provider_session_id(Some(resume_session_id.to_string()));
    provider_run.mark_running();
    app.providers_mut()
        .insert_run_for_test(provider_run.clone());
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
        .expect("restored provider run should be active");
    app.update_provider_run_projection(provider_run);
}

/// `provider_output_seen`: the resumed provider produced output before the next restart,
/// which settles the continuation as Delivered; otherwise it was still Dispatching.
async fn a_resumed_turn_is_resumed_again_on_every_restart(
    adapter: &str,
    resume_state: crate::provider::ProviderResumeState,
    resume_session_id: &str,
    provider_output_seen: bool,
) {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = DaemonConfig::for_tests();
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let (session_id, agent_id, prompt_id) = {
        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.to_string_lossy(),
                worktree.to_string_lossy(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-resumed-again",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let updated_agent = app
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                adapter,
                Some("test-model".to_string()),
                None,
                Some("default".to_string()),
                resume_state,
            )
            .expect("resume state should seed");
        app.durable_state_store()
            .append_event(
                "agent.runtime_profile_updated",
                Some(updated_agent.id().to_string()),
                serde_json::json!({
                    "agent": &updated_agent,
                    "reason": "test_resumed_again",
                }),
            )
            .expect("resume state should persist");
        let prompt = PromptQueueItem::new(
            "prompt-resumed-again",
            attachment.id(),
            agent.id(),
            "build the whole thing, one commit at a time",
            PromptStatus::Queued,
        );
        let prompt = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("prompt should start immediately")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some("provider-run-life-0".to_string()),
            Some(resume_session_id.to_string()),
        )
        .expect("delivery should persist");
        (
            session.id().to_string(),
            agent.id().to_string(),
            prompt.id().to_string(),
        )
    };

    for life in 1..=3 {
        let (router, runtime, summary) = restart_and_recover_once(
            &config,
            adapter,
            &session_id,
            &agent_id,
            resume_session_id,
            life,
        )
        .await;

        assert_eq!(
            summary.failed_reconciliations, 0,
            "restart {life}: {summary:?}"
        );
        assert_eq!(
            summary.transcript_recovery_pending, 0,
            "restart {life} must resume the turn, not wait for a transcript: {summary:?}"
        );
        assert_eq!(
            summary.provider_continuations_dispatched + summary.provider_continuations_in_flight,
            1,
            "restart {life}: {summary:?}"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should restore");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("the turn must still be active");
        assert_eq!(prompt.id(), prompt_id);
        let run_id = format!("provider-run-life-{life}");
        assert_eq!(
            prompt.durable_delivery_provider_run_id(),
            Some(run_id.as_str()),
            "restart {life}: the resumed process must be the prompt's durable delivery",
        );
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(&run_id)
                .expect("the prompt's provider run must exist")
                .state(),
            crate::provider::ProviderRunState::Running,
            "restart {life}: an active turn must be held by a live provider run",
        );
        assert_eq!(
            prompt.durable_recovery_operation_id(),
            Some(format!("chariox-recovery:{prompt_id}:{life}").as_str()),
        );

        // One continuation per kernel life: a later pass waits for it, it does not start a
        // second beside it.
        let again = runtime.recover_durable_runtime_after_restart().await;
        assert_eq!(
            again.provider_continuations_dispatched, 0,
            "restart {life}: {again:?}"
        );
        assert_eq!(
            again.provider_continuations_in_flight, 1,
            "restart {life}: {again:?}"
        );
        assert_eq!(
            again.transcript_recovery_pending, 0,
            "restart {life}: {again:?}"
        );
        if provider_output_seen {
            let operation_id = format!("chariox-recovery:{prompt_id}:{life}");
            runtime
                .owned
                .mark_active_prompt_recovery_phase(
                    &session_id,
                    &agent_id,
                    &prompt_id,
                    &operation_id,
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                )
                .expect("provider output settles the continuation");
        }
        // The kernel stops here; the next life boots over the same durable state.
        drop(runtime);
        drop(router);
    }
}

/// What the old kernel left of a turn when it stopped.
#[derive(Clone, Copy, PartialEq)]
enum StoppedTurn {
    /// The provider had ended it and the history holds the whole answer.
    Finished,
    /// The provider had ended it, but the history misses the end of the answer.
    AnswerCutShort,
    /// The answer is there and a command still ran in the background.
    BackgroundCommandRuns,
    /// The provider had not reported the end.
    StillWorking,
    /// Claude Code wrote that the sign-in expired in place of an answer.
    SignInExpired,
}

const FINISHED_ANSWER: &str = "All three files are written.\n\nThe tests pass.";
const SIGN_IN_EXPIRED: &str = "Login expired · Please run /login";

/// The provider's own record of one turn, in the shape Claude Code and Codex write it.
fn write_provider_record(
    provider: &str,
    root: &std::path::Path,
    provider_session_id: &str,
    worktree: &str,
    prompt: &str,
    left: StoppedTurn,
) {
    let ended = left != StoppedTurn::StillWorking;
    let now = chrono::Utc::now();
    let at = |ms: i64| {
        (now + chrono::Duration::milliseconds(ms))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    let (folder, lines) = if provider == "claude" {
        let stop_reason = if ended { "end_turn" } else { "tool_use" };
        let mut answer = serde_json::json!({"type": "assistant", "uuid": "a-1",
                "sessionId": provider_session_id, "cwd": worktree, "timestamp": at(2),
                "message": {"role": "assistant", "stop_reason": stop_reason,
                    "content": [{"type": "text", "text": FINISHED_ANSWER}]}});
        if left == StoppedTurn::SignInExpired {
            answer["isApiErrorMessage"] = true.into();
            answer["error"] = "authentication_failed".into();
            answer["message"]["model"] = "<synthetic>".into();
            answer["message"]["stop_reason"] = "stop_sequence".into();
            answer["message"]["content"][0]["text"] = SIGN_IN_EXPIRED.into();
        }
        (
            root.join("projects/-work"),
            vec![
                serde_json::json!({"type": "user", "uuid": "u-1", "sessionId": provider_session_id,
                        "cwd": worktree, "timestamp": at(1),
                        "message": {"role": "user", "content": [{"type": "text", "text": prompt}]}}),
                answer,
                serde_json::json!({"type": "last-prompt", "sessionId": provider_session_id,
                        "timestamp": at(3)}),
            ],
        )
    } else {
        let mut lines = vec![
            serde_json::json!({"type": "session_meta", "timestamp": at(0),
                    "payload": {"id": provider_session_id, "cwd": worktree}}),
            serde_json::json!({"type": "event_msg", "timestamp": at(1),
                    "payload": {"type": "user_message", "message": prompt}}),
            serde_json::json!({"type": "event_msg", "timestamp": at(2),
                    "payload": {"type": "agent_message", "message": FINISHED_ANSWER}}),
            serde_json::json!({"type": "event_msg", "timestamp": at(2),
                    "payload": {"type": "item_completed", "turn_id": "turn-1"}}),
            serde_json::json!({"type": "response_item", "timestamp": at(2),
                    "payload": {"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": FINISHED_ANSWER}]}}),
            serde_json::json!({"type": "event_msg", "timestamp": at(3),
                    "payload": {"type": "token_count", "info": {}}}),
        ];
        if ended {
            lines.push(serde_json::json!({"type": "event_msg", "timestamp": at(4),
                    "payload": {"type": "task_complete", "turn_id": "turn-1",
                        "last_agent_message": FINISHED_ANSWER}}));
        }
        (root.join("sessions"), lines)
    };
    std::fs::create_dir_all(&folder).unwrap();
    let text = lines
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    std::fs::write(folder.join(format!("{provider_session_id}.jsonl")), text).unwrap();
}

/// The kernel stops after the provider answered but before the turn's end is stored. The next
/// kernel asks the agent to go on only when the turn had not finished.
async fn a_turn_stopped_at_its_end(provider: &str, left: StoppedTurn) {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let worktree = worktree.to_string_lossy();
    let request = "write the three files and test them";
    let provider_session_id = format!("{provider}-session-1644");
    let run_id = "provider-run-life-0";
    let (session_id, agent_id, prompt_id) = {
        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.as_ref(),
                worktree.as_ref(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-stopped-at-its-end",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        // An account of its own: its sessions are not where the provider keeps them by default.
        let registry = app.provider_account_profile_registry().clone();
        let account = registry
            .create_managed(agent.owner_user_id(), provider, "Work")
            .expect("account should create");
        let environment = registry
            .resolve_environment(agent.owner_user_id(), provider, &account.profile_id)
            .expect("account should resolve");
        let root = &environment[if provider == "claude" {
            "CLAUDE_CONFIG_DIR"
        } else {
            "CODEX_HOME"
        }];
        let resume_state = if provider == "claude" {
            crate::provider::ProviderResumeState::from_claude_session_id(&provider_session_id)
        } else {
            crate::provider::ProviderResumeState::from_codex_thread_id(&provider_session_id)
        };
        let updated_agent = app
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                provider,
                Some("test-model".to_string()),
                None,
                Some(account.profile_id.clone()),
                resume_state,
            )
            .expect("resume state should seed");
        app.durable_state_store()
            .append_event(
                "agent.runtime_profile_updated",
                Some(updated_agent.id().to_string()),
                serde_json::json!({
                    "agent": &updated_agent,
                    "reason": "test_stopped_at_its_end",
                }),
            )
            .expect("resume state should persist");
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(
                session.id(),
                PromptQueueItem::new(
                    "prompt-stopped-at-its-end",
                    attachment.id(),
                    agent.id(),
                    request,
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("prompt should start")
        else {
            panic!("prompt should start immediately")
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run_id.to_string()),
            Some(provider_session_id.clone()),
        )
        .expect("delivery should persist");

        let mut boundary = crate::history::SessionHistoryEntry::user_prompt(
            session.id(),
            attachment.id(),
            agent.id(),
            request,
        );
        boundary.merge_key = Some(format!("prompt:{}", prompt.id()));
        let mut rows = vec![boundary];
        let shown = match left {
            StoppedTurn::AnswerCutShort => "All three files are written.",
            StoppedTurn::SignInExpired => SIGN_IN_EXPIRED,
            _ => FINISHED_ANSWER,
        };
        let output = |kind, key: &str, text: String| {
            crate::history::SessionHistoryEntry::provider_output(
                session.id(),
                run_id,
                Some(agent.id()),
                kind,
                Some(key.to_string()),
                text,
            )
        };
        if left == StoppedTurn::BackgroundCommandRuns {
            rows.push(output(
                crate::terminal::TerminalOutputKind::ProviderTool,
                "tool-1",
                serde_json::json!({"id": "tool-1", "tool": "bash", "status": "completed",
                        "background": true, "finished_at_ms": null})
                .to_string(),
            ));
        }
        rows.push(output(
            crate::terminal::TerminalOutputKind::ProviderOutput,
            "answer-1",
            shown.to_string(),
        ));
        for row in &rows {
            app.operational_history_store()
                .append_transcript(row, Default::default())
                .expect("history should append");
        }
        write_provider_record(
            provider,
            std::path::Path::new(root),
            &provider_session_id,
            &worktree,
            request,
            left,
        );
        (
            session.id().to_string(),
            agent.id().to_string(),
            prompt.id().to_string(),
        )
    };

    let (_router, runtime, summary) = restart_and_recover_once(
        &config,
        provider,
        &session_id,
        &agent_id,
        &provider_session_id,
        1,
    )
    .await;

    assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should restore");
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id);
    if left != StoppedTurn::Finished {
        assert_eq!(
            summary.provider_continuations_dispatched, 1,
            "an unfinished turn goes on: {summary:?}"
        );
        assert!(active.is_some(), "the turn is still active");
        return;
    }
    assert_eq!(
        summary.provider_continuations_dispatched + summary.uncertain_original_redispatched,
        0,
        "the agent was asked for finished work again: {summary:?}"
    );
    assert!(active.is_none(), "the finished turn has ended: {active:?}");
    let settled = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .expect("the settlement should load")
        .expect("the turn's end is in the history");
    assert_eq!(
        settled.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["kind"],
        "completed"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&prompt_id)
        .expect("the task should load")
        .expect("the turn has a task");
    assert_ne!(task.state, ExecutionState::Working, "{task:?}");
    assert_ne!(task.state, ExecutionState::Blocked, "{task:?}");
    // A second look finds nothing left to do.
    let again = runtime.recover_durable_runtime_after_restart().await;
    assert_eq!(again.provider_continuations_dispatched, 0, "{again:?}");
}

#[tokio::test]
async fn a_claude_turn_that_finished_before_the_restart_is_not_asked_again() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    a_turn_stopped_at_its_end("claude", StoppedTurn::Finished).await;
}

#[tokio::test]
async fn a_codex_turn_that_finished_before_the_restart_is_not_asked_again() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    a_turn_stopped_at_its_end("codex", StoppedTurn::Finished).await;
}

#[tokio::test]
async fn a_turn_that_had_not_finished_before_the_restart_goes_on() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    for provider in ["claude", "codex"] {
        for left in [
            StoppedTurn::AnswerCutShort,
            StoppedTurn::BackgroundCommandRuns,
            StoppedTurn::StillWorking,
        ] {
            a_turn_stopped_at_its_end(provider, left).await;
        }
    }
    a_turn_stopped_at_its_end("claude", StoppedTurn::SignInExpired).await;
}

/// Row 361: after a cold restart every agent's turn resumes at once. No transcript names
/// these Claude turns, so each waits out its whole transcript scan before its continuation:
/// agents recovered one after another would start their continuations a scan apart.
#[tokio::test]
async fn restart_recovery_resumes_each_agents_turn_without_waiting_on_the_others() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let config = DaemonConfig::for_tests();
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let worktree = worktree.to_string_lossy().into_owned();
    let mut turns = Vec::new();
    {
        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
            .expect("daemon should boot");
        for index in 0..3 {
            let (session, agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    worktree.as_str(),
                    worktree.as_str(),
                ))
                .expect("session should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    format!("attachment-parallel-{index}"),
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let resume_session_id = format!("claude-session-{index}");
            let updated_agent = app
                .agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    "claude",
                    Some("test-model".to_string()),
                    None,
                    Some("default".to_string()),
                    crate::provider::ProviderResumeState::from_claude_session_id(
                        &resume_session_id,
                    ),
                )
                .expect("resume state should seed");
            app.durable_state_store()
                .append_event(
                    "agent.runtime_profile_updated",
                    Some(updated_agent.id().to_string()),
                    serde_json::json!({
                        "agent": &updated_agent,
                        "reason": "test_parallel_recovery",
                    }),
                )
                .expect("resume state should persist");
            let prompt = PromptQueueItem::new(
                format!("prompt-parallel-{index}"),
                attachment.id(),
                agent.id(),
                format!("work on part {index}"),
                PromptStatus::Queued,
            );
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("prompt should start")
            else {
                panic!("prompt should start immediately");
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(format!("provider-run-before-restart-{index}")),
                Some(resume_session_id.clone()),
            )
            .expect("delivery should persist");
            turns.push((
                session.id().to_string(),
                agent.id().to_string(),
                resume_session_id,
            ));
        }
    }
    let mut app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    for (index, (session_id, agent_id, resume_session_id)) in turns.iter().enumerate() {
        insert_running_test_provider_run(
            &mut app,
            "claude",
            session_id,
            agent_id,
            &format!("provider-run-restored-{index}"),
            resume_session_id,
        );
    }
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let targets = runtime.durable_restart_recovery_targets();
    assert_eq!(targets.len(), turns.len());
    let recovery = {
        let runtime = runtime.clone();
        tokio::spawn(async move {
            runtime
                .drive_durable_restart_recovery(
                    &targets,
                    &BTreeSet::new(),
                    std::time::Duration::from_secs(60),
                    std::time::Duration::from_millis(1),
                )
                .await
        })
    };
    // When each turn's continuation began.
    let mut continued = vec![None; turns.len()];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while continued.iter().any(Option::is_none) && std::time::Instant::now() < deadline {
        for (index, (session_id, agent_id, _)) in turns.iter().enumerate() {
            let session = runtime
                .owned
                .session_store
                .get_session(session_id)
                .expect("session should restore");
            let began = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_some_and(|prompt| prompt.durable_recovery_operation_id().is_some());
            if began && continued[index].is_none() {
                continued[index] = Some(std::time::Instant::now());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let summary = recovery.await.expect("recovery should finish");
    assert_eq!(
        summary.provider_continuations_dispatched,
        turns.len(),
        "{summary:?}"
    );
    let continued = continued
        .into_iter()
        .map(|at| at.expect("every turn should continue"))
        .collect::<Vec<_>>();
    let first = continued.iter().min().expect("turns");
    let last = continued.iter().max().expect("turns");
    // One transcript scan waits at least two seconds between its attempts.
    assert!(
        *last - *first < std::time::Duration::from_secs(2),
        "the last turn continued {:?} after the first",
        *last - *first
    );
}

/// An agent whose turn the provider admitted but never received when the kernel stopped:
/// after the restart no provider process holds the turn.
fn admit_turn_lost_by_a_restart(
    app: &mut DaemonApp,
    worktree: &str,
    label: &str,
) -> (String, String) {
    let (session, _default_agent) = KernelSessionService::new(app)
        .create_session(CreateSessionRequest::new(
            format!("workspace-{label}"),
            worktree,
        ))
        .expect("session should create");
    let agent = KernelSessionService::new(app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(worktree))
        .expect("agent should create");
    let attachment = KernelSessionService::new(app)
        .attach(AttachRequest::new(
            session.id(),
            format!("attachment-{label}"),
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let prompt = PromptQueueItem::new(
        format!("prompt-{label}"),
        attachment.id(),
        agent.id(),
        "continue after restart",
        PromptStatus::Queued,
    )
    .with_durable_operation(format!("command-{label}"), format!("fingerprint-{label}"));
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should be accepted")
    else {
        panic!("prompt should start");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Accepted,
        None,
        None,
    )
    .expect("delivery phase should persist");
    app.attachments().remove_session_attachments(session.id());
    let mut restored = app
        .sessions()
        .get_session(session.id())
        .expect("session should load before simulated restart");
    restored.reconcile_after_kernel_restart();
    app.sessions_mut().restore_session(restored);
    (session.id().to_string(), agent.id().to_string())
}

/// Runs restart recovery while `stalled_agent_id`'s new provider process does not answer its
/// handshake, and says whether `agent_id`'s turn reached its provider during that hold.
async fn recover_with_a_held_handshake(
    runtime: &KernelRuntimeState,
    stalled_agent_id: &str,
    session_id: &str,
    agent_id: &str,
) -> (bool, DurableRestartRecoverySummary) {
    let hold = crate::provider::ProviderInitializationHold::install(
        stalled_agent_id,
        std::time::Duration::from_secs(10),
    );
    let recovery = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
    };
    let delivered = || {
        let session = runtime
            .owned
            .session_store
            .get_session(session_id)
            .expect("session should restore");
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|prompt| {
                prompt.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            })
    };
    let mut delivered_while_held = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if hold.entered() && delivered() {
            delivered_while_held = hold.holding();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    hold.release();
    let summary = recovery.await.expect("recovery should finish");
    (delivered_while_held, summary)
}

/// Row 361: after a restart one agent's new provider process does not answer its handshake
/// (a Codex app-server that hangs). Another agent's turn still reaches its provider while
/// that launch is held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_provider_launch_does_not_hold_back_another_agents_recovery() {
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let worktree = worktree.to_string_lossy().into_owned();
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let mut turns = (0..2)
        .map(|index| {
            admit_turn_lost_by_a_restart(&mut app, &worktree, &format!("stalled-launch-{index}"))
        })
        .collect::<Vec<_>>();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    // Recovery takes the turns in session order: the first one's launch stalls.
    let first_session = runtime
        .owned
        .session_store
        .list_all_sessions()
        .into_iter()
        .find(|session| {
            turns
                .iter()
                .any(|(session_id, _)| session.id() == session_id)
        })
        .expect("the sessions should restore");
    turns.sort_by_key(|(session_id, _)| session_id != first_session.id());
    let (_, stalled_agent_id) = &turns[0];
    let (session_id, agent_id) = &turns[1];

    let (delivered_while_held, summary) =
        recover_with_a_held_handshake(&runtime, stalled_agent_id, session_id, agent_id).await;

    assert!(
        delivered_while_held,
        "the other agent's turn should reach its provider while the stalled launch is held"
    );
    assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
    assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
}

/// Agents of one Room, each with an accepted workflow node turn lost by a restart.
fn runtime_with_workflow_prompts(count: usize) -> (KernelRuntimeState, String, Vec<String>) {
    runtime_with_accepted_prompts(count, true)
}

/// `count` agents of one Room, each with an accepted turn (a workflow node's or, without
/// `workflow`, an ordinary one) and no run, as after a restart.
fn runtime_with_accepted_prompts(
    count: usize,
    workflow: bool,
) -> (KernelRuntimeState, String, Vec<String>) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let workspace = std::env::current_dir().expect("test workspace should resolve");
    let (session, first) = KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    provider: "dev-stub".into(),
                    ..Default::default()
                }),
        )
        .expect("session should create");
    let mut agents = vec![first];
    for _ in 1..count {
        agents.push(
            KernelSessionService::new(&mut app)
                .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub"))
                .expect("agent should spawn"),
        );
    }
    let mut session_with_agents = app.sessions().get_session(session.id()).unwrap();
    session_with_agents.set_agents(agents.clone());
    app.sessions_mut().restore_session(session_with_agents);
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-restart-prompt-queue",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    for (index, agent) in agents.iter().enumerate() {
        let prompt = if workflow {
            let (workflow_run_id, node_run_id) =
                start_restart_workflow_node(&mut app, session.id(), agent, false);
            PromptQueueItem::new(
                format!("pending-restart-workflow-{index}"),
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(&workflow_run_id),
                agent.id(),
                "resume queued work",
                PromptStatus::Queued,
            )
            .with_workflow_context(&workflow_run_id, &node_run_id)
        } else {
            PromptQueueItem::new(
                format!("pending-restart-turn-{index}"),
                attachment.id(),
                agent.id(),
                "resume queued work",
                PromptStatus::Queued,
            )
        }
        .with_durable_operation(
            format!("workflow-restart-{index}"),
            format!("workflow-restart-{index}"),
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("workflow prompt should be admitted")
        else {
            panic!("workflow prompt should start");
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )
        .expect("accepted delivery should persist");
    }
    let session_id = session.id().to_string();
    let agent_ids = agents.iter().map(|agent| agent.id().to_string()).collect();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    (router.runtime_state(), session_id, agent_ids)
}

/// Review P1 on #1854: two workflow agents of one Room need new workflow-capable processes
/// after a restart, and the first one's handshake does not answer. The second one's launch
/// leaves the first one's starting process alone: both turns reach their providers, each on
/// the process launched for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_workflow_launch_in_the_room_keeps_the_first_ones_starting_process() {
    let (runtime, session_id, agents) = runtime_with_workflow_prompts(2);

    let (delivered_while_held, summary) =
        recover_with_a_held_handshake(&runtime, &agents[0], &session_id, &agents[1]).await;

    assert!(
        delivered_while_held,
        "the second agent's turn should reach its provider while the first launch is held"
    );
    assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
    assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
    let ended: Vec<_> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .filter(|run| run.state() == crate::provider::ProviderRunState::Ended)
        .map(|run| {
            (
                run.agent_instance_id().map(str::to_owned),
                run.id().to_owned(),
            )
        })
        .collect();
    assert!(
        ended.is_empty(),
        "no launch ends another agent's starting process: {ended:?}"
    );
}

/// Review P2 on #1854: two workflow agents of one Room relaunch after a restart, and the older
/// launch's handshake answers only after the newer launch has gone live. The older turn still
/// reaches its provider, and the Room keeps the newer launch's run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_workflow_launch_answering_last_leaves_the_room_to_the_newer_one() {
    let (runtime, session_id, agents) = runtime_with_workflow_prompts(2);
    let holds: Vec<_> = agents
        .iter()
        .map(|agent| {
            crate::provider::ProviderInitializationHold::install(
                agent,
                std::time::Duration::from_secs(10),
            )
        })
        .collect();
    let recovery = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !holds.iter().all(|hold| hold.holding()) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        holds.iter().all(|hold| hold.holding()),
        "both launches should wait in their handshakes"
    );
    // Recovery picks the launch order; the newer launch is released first.
    let mut launches: Vec<(usize, crate::provider::RuntimeProviderRun)> = agents
        .iter()
        .enumerate()
        .map(|(index, agent)| {
            let run = runtime
                .owned
                .provider_store
                .get_latest_run_for_agent(&session_id, agent)
                .expect("each agent has a launched run");
            (index, run)
        })
        .collect();
    launches.sort_by(|(_, left), (_, right)| left.start_order().cmp(&right.start_order()));
    let ((older, older_run), (newer, newer_run)) = (&launches[0], &launches[1]);
    let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
    holds[*newer].release();
    while state_of(newer_run.id()) != crate::provider::ProviderRunState::Running
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        state_of(newer_run.id()),
        crate::provider::ProviderRunState::Running,
        "the newer launch goes live"
    );
    holds[*older].release();
    let summary = recovery.await.expect("recovery should finish");

    assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
    assert_ne!(
        state_of(older_run.id()),
        crate::provider::ProviderRunState::Ended,
        "the older launch still completes: {summary:?}"
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id(),
        Some(newer_run.id()),
        "a request naming no run reaches the newer launch"
    );
}

/// Two ordinary turns of one Room with no active run relaunch after a restart while both
/// handshakes are held; with `focus_older`, the person then focuses the agent whose launch
/// started first. The handshakes answer, the newer one first with `newer_first`, and both
/// turns reach their providers. Returns the Room's active run then, and the older and newer
/// launches' runs.
async fn relaunch_two_held_ordinary_turns(
    newer_first: bool,
    focus_older: bool,
) -> (Option<String>, String, String) {
    let (runtime, session_id, agents) = runtime_with_accepted_prompts(2, false);
    let holds: Vec<_> = agents
        .iter()
        .map(|agent| {
            crate::provider::ProviderInitializationHold::install(
                agent,
                std::time::Duration::from_secs(10),
            )
        })
        .collect();
    let recovery = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !holds.iter().all(|hold| hold.holding()) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        holds.iter().all(|hold| hold.holding()),
        "both launches should wait in their handshakes"
    );
    let mut launches: Vec<(usize, crate::provider::RuntimeProviderRun)> = agents
        .iter()
        .enumerate()
        .map(|(index, agent)| {
            let run = runtime
                .owned
                .provider_store
                .get_latest_run_for_agent(&session_id, agent)
                .expect("each agent has a launched run");
            (index, run)
        })
        .collect();
    launches.sort_by(|(_, left), (_, right)| left.start_order().cmp(&right.start_order()));
    let ((older, older_run), (newer, newer_run)) = (&launches[0], &launches[1]);
    let active_run = || {
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id()
            .map(str::to_owned)
    };
    if focus_older {
        runtime
            .focus_agent(
                &session_id,
                &agents[*older],
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .await
            .expect("the person focuses the older launch's agent");
        assert_eq!(
            active_run().as_deref(),
            Some(older_run.id()),
            "the focus names the older launch's run"
        );
    }
    let (first, first_run, last) = if newer_first {
        (*newer, newer_run, *older)
    } else {
        (*older, older_run, *newer)
    };
    let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
    holds[first].release();
    while state_of(first_run.id()) != crate::provider::ProviderRunState::Running
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        state_of(first_run.id()),
        crate::provider::ProviderRunState::Running,
        "newer first {newer_first}: the first released launch goes live"
    );
    holds[last].release();
    let summary = recovery.await.expect("recovery should finish");
    assert_eq!(
        summary.accepted_local_redispatched, 2,
        "newer first {newer_first}: {summary:?}"
    );
    (
        active_run(),
        older_run.id().to_owned(),
        newer_run.id().to_owned(),
    )
}

/// Review P2 on #1854: of two ordinary launches recovering in a Room with no active run,
/// whichever handshake answers first, the Room ends on the newer launch's run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_newer_of_two_ordinary_launches_keeps_the_room_whichever_answers_first() {
    for newer_first in [false, true] {
        let (active, _, newer) = relaunch_two_held_ordinary_turns(newer_first, false).await;
        assert_eq!(
            active,
            Some(newer),
            "newer first {newer_first}: a request naming no run reaches the newer launch"
        );
    }
}

/// Review P2 on #1854: the person focuses the agent whose launch started first while both
/// handshakes are pending. Whichever answers first, the newer launch leaves the Room to the
/// person's choice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_focus_during_two_pending_launches_keeps_the_room_whichever_answers_first() {
    for newer_first in [false, true] {
        let (active, older, _) = relaunch_two_held_ordinary_turns(newer_first, true).await;
        assert_eq!(
            active,
            Some(older),
            "newer first {newer_first}: a request naming no run reaches the focused agent"
        );
    }
}

/// Review P1 on #1854: three workflow agents of one Room relaunch after a restart while their
/// handshakes are held, and the middle launch fails. Its cleanup leaves the Room to the later
/// launch that took it over: the other two turns reach their providers, on their own processes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_middle_workflow_launch_leaves_the_other_recoveries_in_the_room() {
    let (runtime, session_id, agents) = runtime_with_workflow_prompts(3);
    let holds: Vec<_> = agents
        .iter()
        .map(|agent| {
            crate::provider::ProviderInitializationHold::install(
                agent,
                std::time::Duration::from_secs(10),
            )
        })
        .collect();
    let recovery = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !holds.iter().all(|hold| hold.holding()) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        holds.iter().all(|hold| hold.holding()),
        "all three launches should wait in their handshakes"
    );
    // Each agent's newest run is the launch held for it; recovery picks the launch order.
    let mut launches: Vec<(usize, crate::provider::RuntimeProviderRun)> = agents
        .iter()
        .enumerate()
        .map(|(index, agent)| {
            let run = runtime
                .owned
                .provider_store
                .get_latest_run_for_agent(&session_id, agent)
                .expect("each agent has a launched run");
            (index, run)
        })
        .collect();
    launches.sort_by(|(_, left), (_, right)| left.start_order().cmp(&right.start_order()));
    let order: Vec<usize> = launches.iter().map(|(index, _)| *index).collect();
    let held: Vec<String> = launches
        .iter()
        .map(|(_, run)| run.id().to_owned())
        .collect();
    let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id(),
        Some(held[2].as_str()),
        "the last launch holds the Room"
    );
    // The middle launch's handshake fails once released.
    let _failure = crate::provider::ProviderLifecycleFailureInjection::install(
        &held[1],
        crate::provider::ProviderLifecycleFailureStage::Bind,
    );
    holds[order[1]].release();
    while state_of(&held[1]) != crate::provider::ProviderRunState::Ended
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        state_of(&held[1]),
        crate::provider::ProviderRunState::Ended,
        "the middle launch fails"
    );
    holds[order[0]].release();
    holds[order[2]].release();
    let summary = recovery.await.expect("recovery should finish");

    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    for (agent, run) in [(&agents[order[0]], &held[0]), (&agents[order[2]], &held[2])] {
        assert_ne!(
            state_of(run),
            crate::provider::ProviderRunState::Ended,
            "the failed launch does not end {agent}'s process: {summary:?}"
        );
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent)
                .and_then(|prompt| prompt.durable_delivery_phase()),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered),
            "{agent}'s turn reaches its provider: {summary:?}"
        );
    }
}

/// Row 361: a workflow node's turn needs a new workflow-capable process after a restart, and
/// its handshake does not answer. Another agent's turn still reaches its provider meanwhile,
/// and the node's process keeps its workflow tools and node binding once released.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_workflow_provider_launch_does_not_hold_back_another_agents_recovery() {
    let worktree = std::env::current_dir().expect("test workspace should resolve");
    let worktree = worktree.to_string_lossy().into_owned();
    let (runtime, workflow_session_id, workflow_agent_id) =
        runtime_with_workflow_prompt(false, true);
    let (session_id, agent_id) = runtime
        .with_app_side_effect(|app| {
            admit_turn_lost_by_a_restart(app, &worktree, "stalled-workflow-launch")
        })
        .await;
    let workflow_session = runtime
        .owned
        .session_store
        .get_session(&workflow_session_id)
        .unwrap();
    let workflow_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&workflow_session, &workflow_agent_id)
        .unwrap();

    let (delivered_while_held, summary) =
        recover_with_a_held_handshake(&runtime, &workflow_agent_id, &session_id, &agent_id).await;

    assert!(
        delivered_while_held,
        "the other agent's turn should reach its provider while the workflow launch is held"
    );
    assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
    assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&workflow_session_id, &workflow_agent_id)
        .expect("the workflow node's provider should launch");
    assert!(
        run.workflow_tools_enabled(),
        "the recovered node needs its workflow tools"
    );
    let workflow_session = runtime
        .owned
        .session_store
        .get_session(&workflow_session_id)
        .unwrap();
    let recovered = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&workflow_session, &workflow_agent_id)
        .unwrap();
    assert_eq!(recovered.id(), workflow_prompt.id());
    assert_eq!(
        recovered.workflow_run_id(),
        workflow_prompt.workflow_run_id()
    );
    assert_eq!(
        recovered.workflow_node_run_id(),
        workflow_prompt.workflow_node_run_id()
    );
}

#[tokio::test]
async fn a_resumed_claude_turn_is_resumed_again_on_every_restart_while_dispatching() {
    a_resumed_turn_is_resumed_again_on_every_restart(
        "claude",
        crate::provider::ProviderResumeState::from_claude_session_id("claude-session-1"),
        "claude-session-1",
        false,
    )
    .await;
}

#[tokio::test]
async fn a_resumed_claude_turn_is_resumed_again_on_every_restart_while_delivered() {
    a_resumed_turn_is_resumed_again_on_every_restart(
        "claude",
        crate::provider::ProviderResumeState::from_claude_session_id("claude-session-1"),
        "claude-session-1",
        true,
    )
    .await;
}

#[tokio::test]
async fn a_resumed_codex_turn_is_resumed_again_on_every_restart_while_dispatching() {
    a_resumed_turn_is_resumed_again_on_every_restart(
        "codex",
        crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-1"),
        "codex-thread-1",
        false,
    )
    .await;
}

#[tokio::test]
async fn a_resumed_codex_turn_is_resumed_again_on_every_restart_while_delivered() {
    a_resumed_turn_is_resumed_again_on_every_restart(
        "codex",
        crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-1"),
        "codex-thread-1",
        true,
    )
    .await;
}

#[test]
fn recovery_operation_reuses_accepted_generation_and_advances_after_delivery() {
    let mut prompt = PromptQueueItem::new(
        "prompt-1",
        "attachment-1",
        "agent-1",
        "recover",
        PromptStatus::Running,
    );

    let first = prompt.begin_durable_recovery_operation();
    assert_eq!(prompt.begin_durable_recovery_operation(), first);
    assert!(prompt.mark_durable_recovery_phase(
        &first,
        crate::session::DurablePromptDeliveryPhase::Delivered,
    ));
    let second = prompt.begin_durable_recovery_operation();

    assert_eq!(first, "chariox-recovery:prompt-1:1");
    assert_eq!(second, "chariox-recovery:prompt-1:2");
    assert_eq!(
        prompt.durable_recovery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Accepted)
    );
}

#[tokio::test]
async fn internal_recovery_prompt_is_not_recorded_as_user_terminal_input() {
    let (runtime, session_id, agent_id, prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);
    let provider_run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("provider run should exist")
        .id()
        .to_string();
    let operation_id = "chariox-recovery:prompt-hidden:1";
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session_id.clone(),
        provider_run_id: provider_run_id.clone(),
        agent_id: agent_id.clone(),
        prompt_id,
        target_active_prompt_id: None,
        source_attachment_id: format!("{KERNEL_RECOVERY_ATTACHMENT_PREFIX}{operation_id}"),
        prompt: provider_restart_continuation_prompt(operation_id),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };

    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("internal continuation should dispatch");

    assert!(runtime
        .owned
        .terminal_stream
        .input_records()
        .iter()
        .all(|record| !String::from_utf8_lossy(&record.bytes).contains(operation_id)));
}

#[tokio::test]
async fn internal_recovery_prompt_is_not_echoed_to_other_attachments() {
    // The dispatch fanout is the boundary where a recovery envelope would
    // become user-visible terminal output on subscribed attachments. The
    // local dispatch runtime guards its call site, but remote-lease
    // dispatchers also invoke this helper and any future caller could
    // regress the invariant. Assert the fanout helper itself refuses to
    // surface a `kernel-recovery:*` envelope regardless of caller.
    let (runtime, session_id, agent_id, _prompt_id) =
        runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);
    let provider_run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("provider run should exist")
        .id()
        .to_string();
    let observer_attachment_id = runtime
        .with_app_side_effect(|app| {
            crate::app::KernelSessionService::new(app)
                .attach(AttachRequest::new(
                    &session_id,
                    "attachment-restart-recovery-observer",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("observer attachment should attach")
                .id()
                .to_string()
        })
        .await;
    let operation_id = "chariox-recovery:prompt-hidden:1";
    let recovery_source_attachment = format!("{KERNEL_RECOVERY_ATTACHMENT_PREFIX}{operation_id}");
    let recovery_prompt = provider_restart_continuation_prompt(operation_id);

    runtime.owned.echo_prompt_to_other_attachments(
        &session_id,
        &provider_run_id,
        "prompt-hidden",
        &recovery_source_attachment,
        &recovery_prompt,
        &[],
    );

    let leaked_records: Vec<_> = runtime
        .owned
        .terminal_stream
        .output_records()
        .into_iter()
        .filter(|record| {
            record
                .recipient_attachment_ids
                .iter()
                .any(|id| id == &observer_attachment_id)
                && String::from_utf8_lossy(&record.bytes).contains(operation_id)
        })
        .collect();
    assert!(
            leaked_records.is_empty(),
            "kernel-recovery envelope must never be echoed to other attachments; leaked records = {leaked_records:#?}",
        );
}

/// Row 865: an open task blocked on the owner keeps holding its agent's queue across a
/// kernel restart (so the queued successor does not start and supersede it), while an idle
/// agent without an open blocked task still resumes its queue. Cancelling the blocked task
/// as owner releases the held successor.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_task_holds_queued_successor_across_restart_until_owner_cancels() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    use crate::local::UsageLimitStopAction;

    let worktree = crate::test_support::TestWorktree::new("row865-blocked-queue-restart");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let worktree_str = worktree.path().to_string_lossy().into_owned();

    let (
        session_id,
        blocked_agent_id,
        control_agent_id,
        blocked_prompt_id,
        successor_id,
        control_id,
    ) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-r865", &worktree_str))
            .expect("session should create");
        let blocked_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
            )
            .expect("blocked agent should create");
        let control_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
            )
            .expect("control agent should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-r865",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let blocked_prompt_id = "prompt-blocked-before-restart".to_string();
        let now = crate::session::unix_epoch_ms();
        app.durable_state_store()
            .agent_lifecycle(Operation::Begin {
                owner: session.owner_user_id().to_string(),
                room: session.id().to_string(),
                agent: blocked_agent.id().to_string(),
                prompt: blocked_prompt_id.clone(),
                run: None,
                now,
            })
            .expect("blocked task should begin");
        app.durable_state_store()
            .agent_lifecycle(Operation::BlockInterrupted {
                task: blocked_prompt_id.clone(),
                prompt: blocked_prompt_id.clone(),
                reason: "Interrupted before restart; waiting for owner".into(),
            })
            .expect("blocked task should enter Blocked");

        let successor = PromptQueueItem::new(
            "pending-r865-successor",
            attachment.id(),
            blocked_agent.id(),
            "queued successor behind blocked task",
            PromptStatus::Queued,
        )
        .with_durable_operation("op-r865-successor", "fp-r865-successor");
        let crate::session::PromptSubmissionOutcome::Queued { prompt: successor } = app
            .prompt_owner_submit_prepared_prompt(session.id(), successor, true)
            .expect("successor prompt should queue")
        else {
            panic!("successor prompt must stay queued");
        };

        let control = PromptQueueItem::new(
            "pending-r865-control",
            attachment.id(),
            control_agent.id(),
            "queued prompt on idle agent without blocked task",
            PromptStatus::Queued,
        )
        .with_durable_operation("op-r865-control", "fp-r865-control");
        let crate::session::PromptSubmissionOutcome::Queued { prompt: control } = app
            .prompt_owner_submit_prepared_prompt(session.id(), control, true)
            .expect("control prompt should queue")
        else {
            panic!("control prompt must stay queued");
        };

        let session_id = session.id().to_string();
        let blocked_agent_id = blocked_agent.id().to_string();
        let control_agent_id = control_agent.id().to_string();
        drop(app);
        (
            session_id,
            blocked_agent_id,
            control_agent_id,
            blocked_prompt_id,
            successor.id().to_string(),
            control.id().to_string(),
        )
    };

    let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match DaemonApp::bootstrap(config.clone()) {
                Ok(app) => return app,
                Err(DaemonError::LocalTransport {
                    operation: "durable_state.acquire_owner",
                    ..
                }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                Err(error) => panic!("kernel should restart cleanly: {error}"),
            }
        }
    })
    .await
    .expect("previous kernel owner lock should release");
    let app = Arc::new(Mutex::new(restarted));
    let runtime =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 1)
            .runtime_state();

    let mut recovery = runtime.spawn_durable_restart_recovery();
    recovery.wait().await;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should restore");
        let (_, control_queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &control_agent_id);
        if control_queued
            .iter()
            .all(|prompt| prompt.id() != control_id)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "control agent idle queue never resumed after restart: {control_queued:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    // Let any erroneously spawned local promotion on blocked_agent run before asserting.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&blocked_prompt_id)
        .expect("task should load")
        .expect("blocked task should persist");
    assert_eq!(
        task.state,
        ExecutionState::Blocked,
        "restart idle-queue resume must not supersede an open blocked task: {task:?}"
    );
    assert_eq!(task.blocked_revision, 2, "blocked once: {task:?}");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &blocked_agent_id)
            .is_none(),
        "blocked agent must not start a turn while blocked"
    );
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &blocked_agent_id);
    assert_eq!(
        queued.iter().map(|prompt| prompt.id()).collect::<Vec<_>>(),
        vec![successor_id.as_str()],
        "queued successor must stay held behind the blocked task across restart"
    );

    let blocked_agent = runtime
        .owned
        .agent_store
        .get_agent(&blocked_agent_id)
        .expect("blocked agent should load");
    runtime
        .resolve_blocked_task_command(&blocked_agent, None, UsageLimitStopAction::Cancel)
        .await
        .expect("owner cancel should settle the blocked task");

    let cancelled = runtime
        .owned
        .durable_state_store
        .agent_task(&blocked_prompt_id)
        .expect("task should load")
        .expect("cancelled task should persist");
    assert_eq!(cancelled.state, ExecutionState::Cancelled);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &blocked_agent_id);
        if queued.iter().all(|prompt| prompt.id() != successor_id) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "cancelling the blocked task must release its held queued successor: {queued:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Row 1766: a failed turn holds the queue until the person answers. Stop answers it like
/// Cancel on its card: the waiting message stays and goes on. Base: Stop threw it away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_of_a_failed_turn_lets_the_waiting_message_go() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let worktree = crate::test_support::TestWorktree::new("row1766-stop-failed-turn");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let worktree_str = worktree.path().to_string_lossy().into_owned();
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-r1766", &worktree_str))
        .expect("session should create");
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str))
        .expect("agent should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-r1766",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let store = app.durable_state_store();
    let begin = |prompt: &str| {
        store
            .agent_lifecycle(Operation::Begin {
                owner: session.owner_user_id().to_string(),
                room: session.id().to_string(),
                agent: agent.id().to_string(),
                prompt: prompt.to_string(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .expect("task should begin");
    };
    let failed = "prompt-r1766-failed";
    begin(failed);
    store
        .agent_lifecycle(Operation::BlockInterrupted {
            task: failed.into(),
            prompt: failed.into(),
            reason: "could not start; waiting for the person".into(),
        })
        .expect("task should block");
    let waiting = PromptQueueItem::new(
        "pending-r1766",
        attachment.id(),
        agent.id(),
        "message behind the failed turn",
        PromptStatus::Queued,
    )
    .with_durable_operation("op-r1766", "fp-r1766");
    let crate::session::PromptSubmissionOutcome::Queued { prompt: waiting } = app
        .prompt_owner_submit_prepared_prompt(session.id(), waiting, true)
        .expect("message should queue")
    else {
        panic!("message must wait");
    };
    begin(waiting.id());
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    )
    .runtime_state();

    let answer = runtime
        .cancel_parked_agent_task(
            &crate::local::CancelActivePromptRequest {
                session_id: session.id().to_string(),
                attachment_id: attachment.id().to_string(),
                target_agent_id: Some(agent.id().to_string()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            },
            agent.id(),
        )
        .await
        .expect("Stop should end the failed turn");
    assert!(answer.is_some(), "Stop ended nothing");
    let task = |prompt: &str| store.agent_task(prompt).unwrap().expect("task");
    assert_eq!(task(failed).state, ExecutionState::Cancelled);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let session = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should load");
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, agent.id());
        if queued.iter().all(|prompt| prompt.id() != waiting.id()) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the waiting message never went on: {queued:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_ne!(
        task(waiting.id()).state,
        ExecutionState::Cancelled,
        "Stop threw the waiting message away"
    );
}

/// Row 865: when the owner resumes a blocked task that is holding a queued successor after
/// restart, the resumed task's continuation starts first while the successor stays queued
/// behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_task_owner_resume_runs_before_held_queued_successor_after_restart() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    use crate::local::UsageLimitStopAction;

    let worktree = crate::test_support::TestWorktree::new("row865-blocked-queue-resume");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let worktree_str = worktree.path().to_string_lossy().into_owned();

    let (session_id, agent_id, blocked_prompt_id, successor_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "workspace-r865-resume",
                &worktree_str,
            ))
            .expect("session should create");
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
            )
            .expect("agent should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-r865-resume",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let blocked_prompt_id = "prompt-owner-blocked".to_string();
        let now = crate::session::unix_epoch_ms();
        app.durable_state_store()
            .agent_lifecycle(Operation::Begin {
                owner: session.owner_user_id().to_string(),
                room: session.id().to_string(),
                agent: agent.id().to_string(),
                prompt: blocked_prompt_id.clone(),
                run: None,
                now,
            })
            .expect("task should begin");
        app.durable_state_store()
            .agent_lifecycle(Operation::Block {
                task: blocked_prompt_id.clone(),
                prompt: blocked_prompt_id.clone(),
                reason: "Waiting for owner before continuing".into(),
            })
            .expect("task should block");

        let successor = PromptQueueItem::new(
            "pending-r865-resume-successor",
            attachment.id(),
            agent.id(),
            "queued successor waiting behind resumed task",
            PromptStatus::Queued,
        )
        .with_durable_operation("op-r865-resume-successor", "fp-r865-resume-successor");
        let crate::session::PromptSubmissionOutcome::Queued { prompt: successor } = app
            .prompt_owner_submit_prepared_prompt(session.id(), successor, true)
            .expect("successor prompt should queue")
        else {
            panic!("successor prompt must stay queued");
        };

        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        drop(app);
        (
            session_id,
            agent_id,
            blocked_prompt_id,
            successor.id().to_string(),
        )
    };

    let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match DaemonApp::bootstrap(config.clone()) {
                Ok(app) => return app,
                Err(DaemonError::LocalTransport {
                    operation: "durable_state.acquire_owner",
                    ..
                }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                Err(error) => panic!("kernel should restart cleanly: {error}"),
            }
        }
    })
    .await
    .expect("previous kernel owner lock should release");
    let app = Arc::new(Mutex::new(restarted));
    let runtime =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 1)
            .runtime_state();

    let mut recovery = runtime.spawn_durable_restart_recovery();
    recovery.wait().await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    let (active_after, queued_after) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        active_after.is_none(),
        "blocked task must keep holding the queue across restart"
    );
    assert_eq!(
        queued_after
            .iter()
            .map(|prompt| prompt.id())
            .collect::<Vec<_>>(),
        vec![successor_id.as_str()]
    );

    let agent = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent should load");
    runtime
        .resolve_blocked_task_command(&agent, None, UsageLimitStopAction::ResumeWhenBack)
        .await
        .expect("owner resume should start the blocked task continuation");

    let resumed = runtime
        .owned
        .durable_state_store
        .agent_task(&blocked_prompt_id)
        .expect("task should load")
        .expect("task should exist");
    assert_eq!(resumed.state, ExecutionState::Working);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("resumed continuation must start immediately as the active prompt");
    assert!(
        crate::durable_state::agent_lifecycle::goals::is_owner_resume_prompt_id(active.id()),
        "resumed task continuation must start before the held successor; active was {}",
        active.id()
    );
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert_eq!(
        queued.iter().map(|prompt| prompt.id()).collect::<Vec<_>>(),
        vec![successor_id.as_str()],
        "held successor must remain queued behind the resumed task"
    );
}
