//! A queued prompt that needs the locked Vault waits on the Room's unlock card for as long as the
//! person needs; a cancelled unlock ends it, so the agent never sits idle behind a prompt that
//! nobody can start.
use super::*;

/// An agent whose launch needs a locked Vault: its Project holds a secret and the Vault is
/// encrypted behind a passphrase nobody gives.
async fn agent_behind_a_locked_vault(
    label: &str,
) -> (
    crate::test_support::TestWorktree,
    Arc<Mutex<DaemonApp>>,
    KernelRuntimeState,
    String,
    String,
) {
    agent_behind_a_locked_vault_with_room_tools(label, false).await
}

async fn agent_behind_a_locked_vault_with_room_tools(
    label: &str,
    room_agent_tools: bool,
) -> (
    crate::test_support::TestWorktree,
    Arc<Mutex<DaemonApp>>,
    KernelRuntimeState,
    String,
    String,
) {
    let root = crate::test_support::TestWorktree::new(label);
    let vault = root.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, "queue passphrase").unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = room_agent_tools;
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::Ttl;
    config.user_config.credential_vault.path = vault.display().to_string();
    let (app, runtime, session_id, agent_id) = agent_config_runtime_with_config(config).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    crate::project_environment::ProjectEnvironmentStore::new(
        &runtime
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root(),
    )
    .save(
        session.project_id(),
        0,
        crate::project_environment::ProjectEnvironmentRecord {
            schema: crate::project_environment::PROJECT_ENVIRONMENT_SCHEMA,
            secrets: vec!["SYNTHETIC_TOKEN".into()],
            ..Default::default()
        },
    )
    .unwrap();
    (root, app, runtime, session_id, agent_id)
}

fn queue_prompts(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompts: Vec<crate::session::PromptQueueItem>,
) {
    let session = runtime.owned.session_store.get_session(session_id).unwrap();
    for prompt in prompts {
        runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, true)
            .unwrap();
    }
    runtime
        .owned
        .mirror_prompt_owner_agent_state(session_id, agent_id)
        .unwrap();
}

#[tokio::test]
async fn held_provider_queues_resume_independently_of_a_vault_unlock() {
    use crate::session::{PromptQueueItem, PromptStatus, SessionAgentDefaults};

    let (_root, app, runtime, blocked_session, blocked_agent) =
        agent_behind_a_locked_vault("held-queue-vault-independence").await;
    let worktree = crate::test_support::TestWorktree::new("held-queue-without-vault");
    let (ready_session, ready_agent) =
        crate::app::KernelSessionService::new(&mut *app.lock().await)
            .create_session(
                worktree
                    .session_request()
                    .with_agent_defaults(SessionAgentDefaults::new("dev-stub")),
            )
            .unwrap();
    for (session, agent, source) in [
        (
            blocked_session.as_str(),
            blocked_agent.as_str(),
            "terminal:owner",
        ),
        (ready_session.id(), ready_agent.id(), "agent:fixture"),
    ] {
        let mut prompt = PromptQueueItem::new(
            "held",
            "attachment-1",
            agent,
            "queued turn",
            PromptStatus::Queued,
        )
        .with_source_attribution(source, crate::session::DEFAULT_LOCAL_USER_ID);
        prompt.set_launch_wait(Some("Waiting for memory on builder".into()));
        queue_prompts(&runtime, session, agent, vec![prompt]);
    }
    let state = runtime.clone();
    let scheduler = tokio::spawn(async move { state.run_provider_turn_admission().await });
    let result = tokio::time::timeout(std::time::Duration::from_secs(6), async {
        loop {
            let locked = runtime
                .owned
                .session_store
                .get_session(&blocked_session)
                .unwrap();
            let ready = runtime
                .owned
                .session_store
                .get_session(ready_session.id())
                .unwrap();
            if locked
                .active_interactions()
                .iter()
                .any(|card| card.id().starts_with("vault-unlock-"))
                && runtime
                    .owned
                    .provider_store
                    .get_run_for_agent(ready.id(), ready_agent.id())
                    .is_some()
                && runtime
                    .owned
                    .prompt_state_owner
                    .peek_next_queued_prompt(&ready, ready_agent.id())
                    .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await;
    scheduler.abort();
    result.expect(
        "the independent queue must start while the first Room is still waiting on its Vault card",
    );
}

/// An agent with two queued prompts whose launch needs a locked Vault.
async fn two_queued_prompts_behind_a_locked_vault(
    label: &str,
) -> (
    crate::test_support::TestWorktree,
    Arc<Mutex<DaemonApp>>,
    KernelRuntimeState,
    String,
    String,
) {
    let (root, app, runtime, session_id, agent_id) = agent_behind_a_locked_vault(label).await;
    let prompts = [("head-a", "first request"), ("head-b", "second request")]
        .map(|(id, text)| {
            crate::session::PromptQueueItem::new(
                id,
                "attachment-1",
                &agent_id,
                text,
                crate::session::PromptStatus::Queued,
            )
        })
        .to_vec();
    queue_prompts(&runtime, &session_id, &agent_id, prompts);
    (root, app, runtime, session_id, agent_id)
}

fn assert_queue_ended_idle(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    started: Option<crate::session::PromptQueueItem>,
) {
    let session = runtime.owned.session_store.get_session(session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, agent_id);
    assert!(started.is_none() && active.is_none());
    assert!(
        queued.is_empty(),
        "a refused Vault unlock left {} prompts queued behind an idle agent",
        queued.len()
    );
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_vault_unlock_keeps_the_queued_prompts_waiting_on_its_card() {
    let (_root, app, runtime, session_id, agent_id) =
        two_queued_prompts_behind_a_locked_vault("queue-vault-unlock-waits").await;
    let promotion = runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id);
    tokio::pin!(promotion);
    tokio::select! {
        started = &mut promotion => panic!("the queue must wait for the person: {started:?}"),
        () = tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)) => {}
    }
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let cards = session
        .active_interactions()
        .iter()
        .filter(|card| card.id().starts_with("vault-unlock-"))
        .collect::<Vec<_>>();
    assert_eq!(cards.len(), 1, "one unlock card waits in the Room");
    assert_eq!(cards[0].timeout_sec(), None);
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(active.is_none());
    assert_eq!(
        queued
            .iter()
            .map(|prompt| prompt.prompt())
            .collect::<Vec<_>>(),
        vec!["first request", "second request"]
    );
    drop(app);
}

/// The owner cancels each unlock card as it appears, `count` times.
async fn cancel_unlock_cards(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    count: usize,
) {
    let owner = runtime
        .owned
        .session_store
        .get_session(session_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    let mut cancelled = 0;
    while cancelled < count {
        let card = runtime
            .owned
            .session_store
            .get_session(session_id)
            .unwrap()
            .active_interaction_for_agent(agent_id)
            .map(|card| card.id().to_string());
        match card {
            Some(card) => {
                runtime
                    .resolve_terminal_runtime_interaction(
                        session_id,
                        &card,
                        "cancel",
                        None,
                        Some(&owner),
                    )
                    .await
                    .unwrap();
                cancelled += 1;
            }
            None => tokio::time::sleep(std::time::Duration::from_millis(1)).await,
        }
    }
}

#[tokio::test]
async fn a_cancelled_vault_unlock_ends_the_queued_prompt_and_the_queue_moves_on() {
    let (_root, app, runtime, session_id, agent_id) =
        two_queued_prompts_behind_a_locked_vault("queue-vault-unlock-cancel").await;
    // The owner cancels each unlock card as it appears.
    let cancel_cards = cancel_unlock_cards(&runtime, &session_id, &agent_id, 2);
    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
            cancel_cards
        )
    })
    .await
    .expect("a cancelled unlock must end the queue, not wait");
    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    drop(app);
}

#[tokio::test]
async fn a_cancelled_vault_unlock_fails_the_workflow_run_whose_step_was_queued() {
    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault("queue-vault-unlock-workflow").await;
    let (run_id, node_run_id) = {
        let mut sessions = runtime.owned.session_store.write();
        let workflow = sessions
            .create_workflow(&session_id, Some("vault-step".to_string()))
            .unwrap();
        let node = sessions
            .add_workflow_node(&session_id, workflow.id(), &agent_id)
            .unwrap();
        let endpoint = sessions
            .create_workflow_endpoint(&session_id, workflow.id(), node.id(), Some("entry".into()))
            .unwrap();
        let run = sessions
            .invoke_workflow_endpoint(
                &session_id,
                workflow.id(),
                endpoint.id(),
                Some("needs the vault".into()),
            )
            .unwrap();
        let node_run_id = run.node_runs()[0].id().to_string();
        sessions
            .prepare_workflow_turn(
                &session_id,
                run.id(),
                &node_run_id,
                format!("workflow-ack:{node_run_id}"),
                "needs the vault".into(),
                None,
                None,
            )
            .unwrap();
        (run.id().to_string(), node_run_id)
    };
    queue_prompts(
        &runtime,
        &session_id,
        &agent_id,
        vec![crate::session::PromptQueueItem::new(
            "step-prompt",
            "attachment-1",
            &agent_id,
            "needs the vault",
            crate::session::PromptStatus::Queued,
        )
        .with_workflow_context(&run_id, &node_run_id)],
    );

    // The owner cancels the unlock card: the step's prompt ends, and the run it served with it.
    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
            cancel_unlock_cards(&runtime, &session_id, &agent_id, 1)
        )
    })
    .await
    .expect("a cancelled unlock ends the step, not waits");

    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let run = session
        .workflow_runs()
        .iter()
        .find(|run| run.id() == run_id)
        .expect("the run is still recorded");
    assert_eq!(
        run.status(),
        crate::session::WorkflowRunStatus::Failed,
        "a workflow step whose unlock was cancelled fails its run, not hangs"
    );
    drop(app);
}

#[tokio::test]
async fn a_cancelled_vault_unlock_ends_a_queued_plain_task_with_the_vault_reason() {
    use crate::durable_state::agent_lifecycle::ExecutionState;

    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault_with_room_tools("queue-vault-unlock-plain-task", true).await;
    let prompt = crate::session::PromptQueueItem::new(
        "plain-task-prompt",
        "attachment-1",
        &agent_id,
        "needs the vault",
        crate::session::PromptStatus::Queued,
    )
    .with_durable_operation("op-plain-task-prompt", "fp-plain-task-prompt");
    runtime
        .owned
        .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: prompt.clone(),
            force_queue: true,
            refresh_projection: false,
        })
        .unwrap();
    queue_prompts(&runtime, &session_id, &agent_id, vec![prompt]);

    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
            cancel_unlock_cards(&runtime, &session_id, &agent_id, 1)
        )
    })
    .await
    .expect("a cancelled unlock ends the queued task prompt, not waits");

    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(&session_id, &agent_id, "plain-task-prompt")
        .unwrap()
        .expect("the admitted task stays recorded");
    assert_eq!(
        task.state,
        ExecutionState::Cancelled,
        "a plain queued task whose unlock was declined must not remain open"
    );
    assert!(
        task.reason.contains("Vault unlock"),
        "expected Vault refusal reason on ended task, got: {:?}",
        task.reason
    );
    drop(app);
}

#[tokio::test]
async fn a_cancelled_vault_unlock_ends_a_queued_catalog_continuation_with_the_vault_reason() {
    use crate::durable_state::agent_lifecycle::ExecutionState;

    let (_root, app, runtime, session_id, agent_id) = agent_behind_a_locked_vault_with_room_tools(
        "queue-vault-unlock-catalog-continuation",
        true,
    )
    .await;
    let source = crate::session::PromptQueueItem::new(
        "catalog-source",
        "attachment-1",
        &agent_id,
        "load tools",
        crate::session::PromptStatus::Completed,
    );
    runtime
        .owned
        .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: source,
            force_queue: false,
            refresh_projection: false,
        })
        .unwrap();
    let prepared = runtime
        .owned
        .prepare_catalog_continuation(&session_id, &agent_id, "catalog-source", "run-1")
        .unwrap();
    let continuation_id = prepared
        .pending_prompt_id
        .clone()
        .expect("catalog continuation binds pending_prompt_id");
    assert_eq!(continuation_id, "task-catalog:catalog-source");
    queue_prompts(
        &runtime,
        &session_id,
        &agent_id,
        vec![crate::session::PromptQueueItem::new(
            &continuation_id,
            "attachment-1",
            &agent_id,
            "continue after tools loaded",
            crate::session::PromptStatus::Queued,
        )
        .with_durable_operation(
            &continuation_id,
            format!("task:{}:{}", prepared.task_id, prepared.revision),
        )],
    );

    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
            cancel_unlock_cards(&runtime, &session_id, &agent_id, 1)
        )
    })
    .await
    .expect("a cancelled unlock ends the queued catalog continuation");

    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&prepared.task_id)
        .unwrap()
        .expect("the catalog continuation task stays recorded");
    assert_eq!(
        task.state,
        ExecutionState::Cancelled,
        "a catalog continuation whose unlock was declined must end instead of staying open for restart"
    );
    assert_eq!(
        task.pending_prompt_id, None,
        "ending the catalog continuation clears its pending_prompt_id"
    );
    assert!(
        task.reason.contains("Vault unlock"),
        "expected Vault refusal reason on ended catalog continuation, got: {:?}",
        task.reason
    );
    drop(app);
}

#[tokio::test]
async fn a_cancelled_vault_unlock_blocks_a_queued_task_with_ledger_work_with_the_vault_reason() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault_with_room_tools("queue-vault-unlock-blocked-task", true).await;
    let prompt = crate::session::PromptQueueItem::new(
        "obligated-task-prompt",
        "attachment-1",
        &agent_id,
        "needs the vault",
        crate::session::PromptStatus::Queued,
    )
    .with_durable_operation("op-obligated-task-prompt", "fp-obligated-task-prompt");
    let owner = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    runtime
        .owned
        .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: prompt.clone(),
            force_queue: true,
            refresh_projection: false,
        })
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::RegisterObligation {
            owner,
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: prompt.id().to_string(),
            run: None,
            id: "ob-vault-1".into(),
            kind: "delegate".into(),
            resource: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    queue_prompts(&runtime, &session_id, &agent_id, vec![prompt]);

    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
            cancel_unlock_cards(&runtime, &session_id, &agent_id, 1)
        )
    })
    .await
    .expect("a cancelled unlock blocks the queued task with ledger work");

    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    let task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(&session_id, &agent_id, "obligated-task-prompt")
        .unwrap()
        .expect("the task stays recorded");
    assert_eq!(
        task.state,
        ExecutionState::Blocked,
        "a queued task with open obligations whose unlock was declined must block for its owner"
    );
    assert!(
        task.blocked_revision > 0,
        "blocking the task must advance blocked_revision"
    );
    assert!(
        task.reason.contains("Vault unlock"),
        "expected Vault refusal reason on blocked task, got: {:?}",
        task.reason
    );
    assert!(
        runtime.owned.blocked_task_is_open(&task).unwrap(),
        "blocked task must be open for owner resume/cancel"
    );
    drop(app);
}

#[tokio::test]
async fn a_cancelled_vault_unlock_clears_pending_prompt_id_when_blocking_an_obligated_continuation()
{
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault_with_room_tools("queue-vault-unlock-obligated-cont", true)
            .await;
    let initial = crate::session::PromptQueueItem::new(
        "initial-obligated-turn",
        "attachment-1",
        &agent_id,
        "delegate work",
        crate::session::PromptStatus::Queued,
    )
    .with_durable_operation("op-initial-obligated-turn", "fp-initial-obligated-turn");
    let owner = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    assert!(runtime
        .owned
        .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: initial.clone(),
            force_queue: true,
            refresh_projection: false,
        })
        .unwrap());
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::RegisterObligation {
            owner,
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: initial.id().to_string(),
            run: None,
            id: "ob-cont-vault-1".into(),
            kind: "delegate".into(),
            resource: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let continuation_id = format!("task-catalog:{}", initial.id());
    let crate::durable_state::agent_lifecycle::Outcome::Task(prepared) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::PrepareCatalogContinuation {
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: initial.id().to_string(),
            run: "run-cont-vault-1".into(),
            next_prompt: continuation_id.clone(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("expected catalog continuation task outcome");
    };
    assert_eq!(
        prepared.pending_prompt_id.as_deref(),
        Some(continuation_id.as_str()),
        "catalog continuation sets pending_prompt_id"
    );
    queue_prompts(
        &runtime,
        &session_id,
        &agent_id,
        vec![crate::session::PromptQueueItem::new(
            &continuation_id,
            "attachment-1",
            &agent_id,
            "continue obligated turn",
            crate::session::PromptStatus::Queued,
        )
        .with_durable_operation(
            &continuation_id,
            format!("task:{}:{}", prepared.task_id, prepared.revision),
        )],
    );

    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
            cancel_unlock_cards(&runtime, &session_id, &agent_id, 1)
        )
    })
    .await
    .expect("a cancelled unlock blocks the obligated continuation");

    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(&prepared.task_id)
        .unwrap()
        .expect("the obligated continuation task stays recorded");
    assert_eq!(task.state, ExecutionState::Blocked);
    assert_eq!(
        task.pending_prompt_id, None,
        "declining the queued continuation must clear its dangling pending_prompt_id even when Blocked"
    );
    assert!(
        task.reason.contains("Vault unlock"),
        "expected Vault refusal reason, got: {:?}",
        task.reason
    );
    drop(app);
}

async fn attach_full_terminal(runtime: &KernelRuntimeState, session_id: &str) -> String {
    runtime
        .with_app_side_effect(|app| {
            crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    session_id,
                    "queue-vault-cancel-observer",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )
        })
        .await
        .unwrap()
        .id()
        .to_string()
}

async fn wait_for_vault_unlock_card(runtime: &KernelRuntimeState, session_id: &str) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = runtime.owned.session_store.get_session(session_id).unwrap();
            if let Some(card) = session
                .active_interactions()
                .iter()
                .find(|card| card.id().starts_with("vault-unlock-"))
            {
                return card.id().to_string();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("vault-unlock card should appear in the Room")
}

fn owner_caller(
    runtime: &KernelRuntimeState,
    session_id: &str,
) -> crate::runtime::command::KernelCaller {
    let owner = runtime
        .owned
        .session_store
        .get_session(session_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    crate::runtime::command::KernelCaller {
        user_id: Some(owner),
        ..crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalIpc,
        )
    }
}

fn inbox_vault_card_ids(runtime: &KernelRuntimeState, session_id: &str) -> Vec<String> {
    let caller = owner_caller(runtime, session_id);
    match crate::runtime::person_inbox::execute_person_inbox_request(runtime, &caller).unwrap() {
        crate::local::LocalDaemonResponse::PersonInbox { cards, .. } => cards
            .into_iter()
            .filter(|card| card.card_id.starts_with("vault-unlock-"))
            .map(|card| card.card_id)
            .collect(),
        other => panic!("unexpected PersonInbox response: {other:?}"),
    }
}

fn queue_prompts_returning_ids(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompts: Vec<crate::session::PromptQueueItem>,
) -> Vec<String> {
    let session = runtime.owned.session_store.get_session(session_id).unwrap();
    let mut ids = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        match runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, true)
            .unwrap()
        {
            crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                ids.push(prompt.id().to_string());
            }
            other => panic!("expected queued prompt, got {other:?}"),
        }
    }
    runtime
        .owned
        .mirror_prompt_owner_agent_state(session_id, agent_id)
        .unwrap();
    ids
}

#[tokio::test]
async fn cancelling_the_only_queued_prompt_closes_its_vault_unlock_card_even_if_snoozed() {
    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault("queue-vault-cancel-only").await;
    let attachment_id = attach_full_terminal(&runtime, &session_id).await;
    let prompt_ids = queue_prompts_returning_ids(
        &runtime,
        &session_id,
        &agent_id,
        vec![crate::session::PromptQueueItem::new(
            "only-prompt",
            &attachment_id,
            &agent_id,
            "needs locked vault",
            crate::session::PromptStatus::Queued,
        )],
    );
    let only_prompt_id = &prompt_ids[0];

    let promotion_runtime = runtime.clone();
    let promotion_session = session_id.clone();
    let promotion_agent = agent_id.clone();
    let promotion = tokio::spawn(async move {
        promotion_runtime
            .advance_project_queued_prompt_after_settlement(&promotion_session, &promotion_agent)
            .await
    });

    let card_id = wait_for_vault_unlock_card(&runtime, &session_id).await;
    assert_eq!(
        inbox_vault_card_ids(&runtime, &session_id),
        vec![card_id.clone()]
    );

    // Snooze the card (exact repro from the phone drill), then cancel the queued prompt.
    let caller = owner_caller(&runtime, &session_id);
    let until_ms = crate::session::unix_epoch_ms().saturating_add(30 * 60 * 1000);
    crate::runtime::person_inbox::execute_set_inbox_card_state(
        &runtime,
        crate::local::SetInboxCardStateRequest {
            card_ids: vec![card_id.clone()],
            change: crate::local::InboxCardChange::Snooze {
                until_ms: Some(until_ms),
            },
        },
        &caller,
    )
    .unwrap();

    runtime
        .cancel_queued_prompt(&session_id, &agent_id, &attachment_id, only_prompt_id)
        .await
        .unwrap();

    let started = tokio::time::timeout(std::time::Duration::from_secs(5), promotion)
        .await
        .expect("cancelling the only queued prompt must end its Vault unlock wait")
        .unwrap();
    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            if session
                .active_interactions()
                .iter()
                .all(|card| card.id() != card_id)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelling the queued prompt must close its vault-unlock card");

    // Card is gone from PersonInbox and cannot return even if the snooze is cleared/expired.
    assert!(
        inbox_vault_card_ids(&runtime, &session_id).is_empty(),
        "vault-unlock card must not remain in PersonInbox after CancelQueuedPrompt"
    );
    let _ = crate::runtime::person_inbox::execute_set_inbox_card_state(
        &runtime,
        crate::local::SetInboxCardStateRequest {
            card_ids: vec![card_id],
            change: crate::local::InboxCardChange::Snooze { until_ms: None },
        },
        &caller,
    );
    assert!(
        inbox_vault_card_ids(&runtime, &session_id).is_empty(),
        "clearing the snooze must never bring back a cancelled prompt's vault-unlock card"
    );
    drop(app);
}

#[tokio::test]
async fn cancelling_one_of_two_queued_prompts_keeps_the_vault_unlock_card_open_until_the_last_is_cancelled(
) {
    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault("queue-vault-cancel-two").await;
    let attachment_id = attach_full_terminal(&runtime, &session_id).await;
    let prompt_ids = queue_prompts_returning_ids(
        &runtime,
        &session_id,
        &agent_id,
        [("head-a", "first"), ("head-b", "second")]
            .into_iter()
            .map(|(id, text)| {
                crate::session::PromptQueueItem::new(
                    id,
                    &attachment_id,
                    &agent_id,
                    text,
                    crate::session::PromptStatus::Queued,
                )
            })
            .collect(),
    );
    let head_a_id = &prompt_ids[0];
    let head_b_id = &prompt_ids[1];

    let promotion_runtime = runtime.clone();
    let promotion_session = session_id.clone();
    let promotion_agent = agent_id.clone();
    let promotion = tokio::spawn(async move {
        promotion_runtime
            .advance_project_queued_prompt_after_settlement(&promotion_session, &promotion_agent)
            .await
    });

    let card_id = wait_for_vault_unlock_card(&runtime, &session_id).await;

    // Cancel the first queued prompt: head-b still waits, so the same card stays open.
    runtime
        .cancel_queued_prompt(&session_id, &agent_id, &attachment_id, head_a_id)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(
        inbox_vault_card_ids(&runtime, &session_id),
        vec![card_id.clone()],
        "the same vault-unlock card must stay open while head-b is still queued"
    );

    // Cancel the last queued prompt: now the card closes and promotion finishes.
    runtime
        .cancel_queued_prompt(&session_id, &agent_id, &attachment_id, head_b_id)
        .await
        .unwrap();
    let started = tokio::time::timeout(std::time::Duration::from_secs(5), promotion)
        .await
        .expect("cancelling the last queued prompt must end promotion")
        .unwrap();
    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if inbox_vault_card_ids(&runtime, &session_id).is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("vault-unlock card must close once the last queued prompt is cancelled");
    drop(app);
}

#[tokio::test]
async fn cancelling_a_queued_prompt_keeps_the_vault_unlock_card_open_while_another_agent_waits() {
    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault("queue-vault-cancel-shared").await;
    let second_agent_id = runtime
        .with_app_side_effect(|app| {
            crate::app::KernelSessionService::new(app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    &session_id,
                    "dev-stub",
                ))
                .map(|agent| agent.id().to_string())
        })
        .await
        .unwrap();
    let attachment_id = attach_full_terminal(&runtime, &session_id).await;
    let prompt_ids = queue_prompts_returning_ids(
        &runtime,
        &session_id,
        &agent_id,
        vec![crate::session::PromptQueueItem::new(
            "agent1-prompt",
            &attachment_id,
            &agent_id,
            "needs locked vault",
            crate::session::PromptStatus::Queued,
        )],
    );
    let agent1_prompt_id = &prompt_ids[0];

    let promotion_runtime = runtime.clone();
    let promotion_session = session_id.clone();
    let promotion_agent = agent_id.clone();
    let promotion = tokio::spawn(async move {
        promotion_runtime
            .advance_project_queued_prompt_after_settlement(&promotion_session, &promotion_agent)
            .await
    });

    let card_id = wait_for_vault_unlock_card(&runtime, &session_id).await;

    // Second agent in the same Room joins the open unlock card for a Vault tool call.
    let tool_runtime = runtime.clone();
    let tool_session = session_id.clone();
    let tool_agent = second_agent_id.clone();
    let tool_wait = tokio::spawn(async move {
        tool_runtime
            .ensure_vault_unlocked_for_agent(&tool_session, &tool_agent, "vault_use_env")
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Cancelling agent 1's queued prompt ends agent 1's wait, while the Room's card stays open for agent 2.
    runtime
        .cancel_queued_prompt(&session_id, &agent_id, &attachment_id, agent1_prompt_id)
        .await
        .unwrap();
    let started = tokio::time::timeout(std::time::Duration::from_secs(5), promotion)
        .await
        .expect("agent 1's promotion must exit once its queued prompt is cancelled")
        .unwrap();
    assert_queue_ended_idle(&runtime, &session_id, &agent_id, started);
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(
        inbox_vault_card_ids(&runtime, &session_id),
        vec![card_id],
        "the Room's vault-unlock card must stay open while agent 2 still waits on it"
    );
    tool_wait.abort();
    drop(app);
}

#[tokio::test]
async fn submit_prompt_behind_locked_vault_then_cancel_queued_prompt_closes_card() {
    let (_root, app, runtime, session_id, agent_id) =
        agent_behind_a_locked_vault("submit-vault-cancel").await;
    let attachment_id = attach_full_terminal(&runtime, &session_id).await;

    let submitted = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "submitted-queued",
                &attachment_id,
                &agent_id,
                "prompt queued behind locked vault",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    let prompt_id = match submitted.outcome {
        crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        other => panic!("expected queued prompt behind locked vault, got {other:?}"),
    };

    let card_id = wait_for_vault_unlock_card(&runtime, &session_id).await;
    assert_eq!(inbox_vault_card_ids(&runtime, &session_id), vec![card_id]);

    runtime
        .cancel_queued_prompt(&session_id, &agent_id, &attachment_id, &prompt_id)
        .await
        .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if inbox_vault_card_ids(&runtime, &session_id).is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelling a prompt submitted behind a locked Vault must close its vault-unlock card");
    drop(app);
}
