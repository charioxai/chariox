use super::*;

pub(super) fn blocked_entry() -> (
    KernelRuntimeState,
    String,
    String,
    crate::runtime::workspace_coordinator::WorkspaceClaimGuard,
    TestRoot,
) {
    let (runtime, session, workflow, endpoint, root) = runtime_with_idle_workflow();
    let snapshot = runtime.owned.session_store.get_session(&session).unwrap();
    let blocker = runtime
        .owned
        .workspace_coordinator
        .acquire_worktree_write_claim(
            snapshot.workspace_id(),
            snapshot.worktree_id(),
            &session,
            None,
            "fixture_contention",
        )
        .unwrap();
    let (outcome, _) = runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session,
            &workflow,
            &endpoint,
            Some("blocked entry".into()),
            None,
            None,
        )
        .unwrap();
    let crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { workflow_run, .. } = outcome
    else {
        panic!("ready run")
    };
    assert_eq!(
        workflow_run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim
    );
    let run = workflow_run.id().to_owned();
    (runtime, session, run, blocker, root)
}

fn prompt_count(runtime: &KernelRuntimeState, session: &str) -> usize {
    let snapshot = runtime.owned.session_store.get_session(session).unwrap();
    runtime
        .owned
        .agent_store
        .get_session_agents(session)
        .iter()
        .map(|agent| {
            let (active, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&snapshot, agent.id());
            usize::from(active.is_some()) + queued.len()
        })
        .sum()
}

#[test]
fn workspace_release_submits_pending_entry_once_and_blocked_poll_does_not_rewrite() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    let db = rusqlite::Connection::open(
        runtime
            .owned
            .config_projection
            .snapshot()
            .durable_state_path(),
    )
    .unwrap();
    let before: i64 = db
        .query_row("SELECT max(sequence) FROM durable_state_events", [], |r| {
            r.get(0)
        })
        .unwrap();
    runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    assert_eq!(
        db.query_row("SELECT max(sequence) FROM durable_state_events", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        before
    );
    assert_eq!(prompt_count(&runtime, &session), 0);
    drop(blocker);
    let _dispatches = runtime.owned.workflow_retry_blocked_claims();
    assert!(
        runtime
            .owned
            .workflow_entry_intent(&session, &run)
            .unwrap()
            .unwrap()
            .submitted
    );
    assert_eq!(prompt_count(&runtime, &session), 1);
    runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    assert_eq!(prompt_count(&runtime, &session), 1);
}

#[tokio::test]
async fn released_blocker_starts_the_blocked_entry_without_another_trigger() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    let retries = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.run_contended_claim_retries().await }
    });
    drop(blocker);
    let started = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !runtime
            .owned
            .workflow_entry_intent(&session, &run)
            .unwrap()
            .unwrap()
            .submitted
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    retries.abort();
    assert!(
        started.is_ok(),
        "WFCLAIM-01: the blocked entry must start once the claim it waited for is released"
    );
    assert_eq!(prompt_count(&runtime, &session), 1);
}

#[test]
fn user_resume_of_unsubmitted_entry_keeps_one_original_operation() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    let original = runtime
        .owned
        .workflow_entry_intent(&session, &run)
        .unwrap()
        .unwrap();
    // User pause keeps a resumable run. Cancel is terminal and persistence
    // correctly archives it before this resume path can operate on it.
    runtime
        .owned
        .session_store
        .write()
        .pause_workflow_run(&session, &run)
        .unwrap();
    runtime
        .owned
        .persist_workflow_runtime_session(&session, "fixture_paused")
        .unwrap();
    drop(blocker);
    runtime.owned.workflow_resume_run(&session, &run).unwrap();
    let submitted = runtime
        .owned
        .workflow_entry_intent(&session, &run)
        .unwrap()
        .unwrap();
    assert!(submitted.submitted);
    assert_eq!(submitted.operation_id, original.operation_id);
    assert_eq!(prompt_count(&runtime, &session), 1);
    runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    assert_eq!(prompt_count(&runtime, &session), 1);
}

#[test]
fn actual_legacy_queue_and_retry_fallback_defer_owned_entries_without_failure() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    let before = runtime
        .owned
        .workflow_entry_intent(&session, &run)
        .unwrap()
        .unwrap();
    {
        let mut app = runtime.app.blocking_lock();
        assert!(app
            .start_next_queued_workflow_prompt(&session)
            .unwrap()
            .is_none());
        let workflow = app
            .sessions()
            .resolve_workflow_run_ref(&session, &run)
            .unwrap();
        let result = app
            .enqueue_workflow_prompt_and_maybe_start(
                &session,
                workflow.workflow_id(),
                workflow.endpoint_id(),
                Some("legacy enqueue still accepted".into()),
                None,
                None,
            )
            .unwrap();
        assert!(matches!(
            result,
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. }
        ));
        crate::scheduler::runtime::retry_blocked_workflow_claims(&mut app);
        crate::scheduler::runtime::schedule_workflow_run_entry_node(&mut app, &session, &workflow)
            .unwrap();
        assert_eq!(
            app.sessions()
                .resolve_workflow_run_ref(&session, &run)
                .unwrap()
                .node_runs()[0]
                .status(),
            crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim
        );
    }
    assert_eq!(prompt_count(&runtime, &session), 0);
    assert!(
        !runtime
            .owned
            .workflow_entry_intent(&session, &run)
            .unwrap()
            .unwrap()
            .submitted
    );
    drop(blocker);
    let _dispatches = runtime.owned.workflow_retry_blocked_claims();
    assert_eq!(prompt_count(&runtime, &session), 1);
    assert_eq!(
        runtime
            .owned
            .workflow_entry_intent(&session, &run)
            .unwrap()
            .unwrap()
            .operation_id,
        before.operation_id
    );
}

#[test]
fn legacy_dequeue_cannot_claim_notifications_before_owned_ready_intent_exists() {
    for transport in ["app_event", "workflow_notification"] {
        legacy_notification_queue_defers(transport);
    }
}
fn legacy_notification_queue_defers(transport: &str) {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let mut app = runtime.app.blocking_lock();
    let invocation = crate::session::WorkflowPublicationInvocationEnvelope {
        http_method: None,
        publication_id: "fixture-publication".into(),
        hook_id: None,
        invocation_id: "fixture-receipt".into(),
        transport: transport.into(),
        endpoint_id: endpoint.clone(),
        queue_ref: None,
        input: serde_json::json!({"prompt":"defer App event","deadline_ms":crate::session::unix_epoch_ms()+60000}),
        artifacts: vec![],
        mode: None,
        caller: serde_json::json!({"type":"app"}),
    };
    let queued = app
        .sessions_mut()
        .enqueue_workflow_prompt_with_publication_invocation(
            &session,
            &workflow,
            &endpoint,
            Some("defer App event".into()),
            None,
            crate::session::WorkflowQueuedPromptSource::Event,
            None,
            Some(invocation),
        )
        .unwrap();
    assert!(app
        .start_next_queued_workflow_prompt(&session)
        .unwrap()
        .is_none());
    let snapshot = app.sessions().get_session(&session).unwrap();
    assert!(snapshot.workflow_runs().is_empty());
    assert_eq!(
        snapshot.workflow_queued_prompts().front().unwrap().id(),
        queued.id()
    );
}

#[test]
fn entry_preparation_failure_retries_the_same_durable_ready_run() {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let db = rusqlite::Connection::open(
        runtime
            .owned
            .config_projection
            .snapshot()
            .durable_state_path(),
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER reject_entry_prepare BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' AND json_extract(NEW.payload_json,'$.reason')='workflow_entry_prepared' BEGIN SELECT RAISE(ABORT,'prepare fault'); END;").unwrap();
    assert!(runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session,
            &workflow,
            &endpoint,
            Some("retry exact entry".into()),
            None,
            None
        )
        .is_err());
    let before = runtime
        .owned
        .workflow_pending_entry(&session)
        .unwrap()
        .unwrap();
    assert!(!before.submitted);
    assert!(runtime
        .owned
        .durable_state_store
        .require_writer_healthy()
        .is_ok());
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session)
            .unwrap()
            .workflow_runs()
            .len(),
        1
    );
    assert!(runtime
        .owned
        .session_store
        .get_session(&session)
        .unwrap()
        .workflow_queued_prompts()
        .is_empty());
    db.execute_batch("DROP TRIGGER reject_entry_prepare")
        .unwrap();
    let (outcome, _dispatches) = runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    let Some(crate::app::workflow_runtime::WorkflowLaunchOutcome::Started { workflow_run, .. }) =
        outcome
    else {
        panic!("same entry should start")
    };
    assert_eq!(workflow_run.id(), before.run_id);
    assert!(
        runtime
            .owned
            .workflow_entry_intent(&session, &before.run_id)
            .unwrap()
            .unwrap()
            .submitted
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session)
            .unwrap()
            .workflow_runs()
            .len(),
        1
    );
}

#[test]
fn failure_after_prompt_admission_fences_writes_and_retains_existing_prompt_recovery() {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let db = rusqlite::Connection::open(
        runtime
            .owned
            .config_projection
            .snapshot()
            .durable_state_path(),
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER reject_scheduled BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' AND json_extract(NEW.payload_json,'$.reason')='workflow_entry_scheduled' BEGIN SELECT RAISE(ABORT,'schedule fault'); END;").unwrap();
    assert!(runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session,
            &workflow,
            &endpoint,
            Some("accepted before acknowledgement".into()),
            None,
            None
        )
        .is_err());
    assert!(runtime
        .owned
        .durable_state_store
        .require_writer_healthy()
        .is_err());
    let (operation,run,prompt):(String,String,String)=db.query_row("SELECT operation_id,run_id,prompt_id FROM durable_workflow_dispatch_intents WHERE submitted=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    let payload:String=db.query_row("SELECT payload_json FROM durable_state_events WHERE kind='session.prompt_state.updated' ORDER BY sequence DESC LIMIT 1",[],|r|r.get(0)).unwrap();
    let mut event: crate::durable_prompt_state::DurablePromptStateEventPayload =
        serde_json::from_str(&payload).unwrap();
    event.restore_private_states();
    let durable = event
        .active_prompt
        .iter()
        .chain(event.queued_prompts.iter())
        .find(|p| p.id() == prompt)
        .unwrap();
    assert_eq!(durable.durable_operation_id(), Some(operation.as_str()));
    assert_eq!(durable.workflow_run_id(), Some(run.as_str()));
    // A new ordinary persistence of the half-scheduled live projection cannot
    // turn it into another durable transition after the fence completes.
    let before: i64 = db
        .query_row("SELECT max(sequence) FROM durable_state_events", [], |r| {
            r.get(0)
        })
        .unwrap();
    let snapshot = runtime.owned.session_store.get_session(&session).unwrap();
    assert!(runtime
        .owned
        .durable_state_store
        .persist_workflow_runtime_transition(&snapshot, "must_not_commit")
        .is_err());
    assert!(runtime.owned.session_snapshot(&session).is_err());
    assert_eq!(
        db.query_row("SELECT max(sequence) FROM durable_state_events", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        before
    );
}

#[test]
fn expired_notification_ready_entry_never_submits_after_workspace_release() {
    for restart in [false, true] {
        expire_ready_entry(restart);
    }
}
fn expire_ready_entry(restart: bool) {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let snapshot = runtime.owned.session_store.get_session(&session).unwrap();
    let blocker = runtime
        .owned
        .workspace_coordinator
        .acquire_worktree_write_claim(
            snapshot.workspace_id(),
            snapshot.worktree_id(),
            &session,
            None,
            "expiry_fixture",
        )
        .unwrap();
    runtime
        .owned
        .session_store
        .write()
        .enqueue_workflow_prompt_with_publication_invocation(
            &session,
            &workflow,
            &endpoint,
            Some("must expire".into()),
            None,
            crate::session::WorkflowQueuedPromptSource::Event,
            None,
            Some(crate::session::WorkflowPublicationInvocationEnvelope {
                http_method: None,
                publication_id: "fixture".into(),
                hook_id: None,
                invocation_id: "expiry-fixture".into(),
                transport: "workflow_notification".into(),
                endpoint_id: endpoint.clone(),
                queue_ref: None,
                input: serde_json::json!({"deadline_ms":crate::session::unix_epoch_ms()+500}),
                artifacts: vec![],
                mode: None,
                caller: serde_json::json!({"owner_id":"local","installation_id":"fixture"}),
            }),
        )
        .unwrap();
    runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    let intent = runtime
        .owned
        .workflow_pending_entry(&session)
        .unwrap()
        .unwrap();
    assert!(!intent.submitted);
    std::thread::sleep(std::time::Duration::from_millis(550));
    drop(blocker);
    let runtime = if restart {
        let config = runtime.owned.config_projection.snapshot();
        drop(runtime);
        runtime_state_from_app(DaemonApp::bootstrap(config).unwrap())
    } else {
        runtime
    };
    // Restart recovery and workspace release both check the original deadline.
    runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    runtime.owned.workflow_retry_blocked_claims();
    assert_eq!(
        prompt_count(&runtime, &session),
        0,
        "MP-08 / MP-10: expired Ready entry cannot reach prompt admission"
    );
    assert!(runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_run_ref(&session, &intent.run_id)
        .unwrap()
        .status()
        .is_terminal());
}

// MP-08 / MP-09 / MP-10 / MP-11: queue admission commits the run and its
// entry intent before provider preparation can persist the first prompt.
#[test]
fn restart_between_workflow_admission_and_prompt_preserves_the_admitted_entry() {
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let db = rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
    db.execute_batch("CREATE TRIGGER interrupt_entry_prepare BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' AND json_extract(NEW.payload_json,'$.reason')='workflow_entry_prepared' BEGIN SELECT RAISE(ABORT,'crash before first prompt'); END;").unwrap();
    assert!(runtime
        .owned
        .workflow_enqueue_prompt_and_maybe_start(
            &session,
            &workflow,
            &endpoint,
            Some("survive admission crash".into()),
            None,
            None,
        )
        .is_err());
    let intent = runtime
        .owned
        .workflow_pending_entry(&session)
        .unwrap()
        .unwrap();
    let run = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_run_ref(&session, &intent.run_id)
        .unwrap();
    db.execute_batch("DROP TRIGGER interrupt_entry_prepare")
        .unwrap();
    assert_eq!(intent.run_id, run.id());
    assert!(!intent.submitted);
    assert_eq!(prompt_count(&runtime, &session), 0);
    let config = runtime.owned.config_projection.snapshot();
    drop(runtime);
    let runtime = runtime_state_from_app(DaemonApp::bootstrap(config.clone()).unwrap());
    let recovered = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_run_ref(&session, run.id())
        .unwrap();
    assert!(
        !recovered.status().is_terminal(),
        "durable admitted entry must resume, not become an orphan: {recovered:?}"
    );
    let (_, dispatches) = runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    assert!(dispatches.admitted_workflow_prompt);
    let submitted = runtime
        .owned
        .workflow_entry_intent(&session, run.id())
        .unwrap()
        .unwrap();
    assert_eq!(submitted.operation_id, intent.operation_id);
    assert!(submitted.submitted);
    assert_eq!(prompt_count(&runtime, &session), 1);
    drop(runtime);
    let runtime = runtime_state_from_app(DaemonApp::bootstrap(config).unwrap());
    runtime
        .owned
        .workflow_start_next_queued_prompt_for_response(&session)
        .unwrap();
    assert_eq!(
        prompt_count(&runtime, &session),
        1,
        "second restart must not duplicate entry"
    );
}

#[tokio::test]
async fn restart_orphan_outcome_replaces_the_normalized_active_workflow_run() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let (runtime, session, workflow, endpoint, _root) = runtime_with_idle_workflow();
    let run = runtime
        .owned
        .session_store
        .write()
        .invoke_workflow_endpoint(
            &session,
            &workflow,
            &endpoint,
            Some("lost legacy prompt".into()),
        )
        .unwrap();
    runtime
        .owned
        .persist_workflow_runtime_session(&session, "legacy_admitted_without_prompt")
        .unwrap();
    let snapshot = runtime.owned.session_store.get_session(&session).unwrap();
    let Outcome::Task(node_task) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: snapshot.owner_user_id().into(),
            room: session.clone(),
            agent: run.node_runs()[0].agent_id().into(),
            prompt: "lost-legacy-turn".into(),
            run: Some("lost-provider".into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("node task")
    };
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::BindWorkflow {
            task: node_task.task_id,
            prompt: "lost-legacy-turn".into(),
            run: run.id().into(),
            node: run.node_runs()[0].id().into(),
        })
        .unwrap();
    let Outcome::Task(goal) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::AdoptGoal {
            owner: snapshot.owner_user_id().into(),
            room: session.clone(),
            agent: run.node_runs()[0].agent_id().into(),
            run: run.id().into(),
            nodes: run.node_runs().iter().map(|n| n.node_id().into()).collect(),
            objective: "Finish the original invocation".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("adoption goal")
    };
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    drop(runtime);
    for _ in 0..2 {
        let app = DaemonApp::bootstrap(config.clone()).unwrap();
        let projected = app
            .sessions()
            .resolve_workflow_run_ref(&session, run.id())
            .ok();
        let durable = app
            .durable_state_store()
            .resolve_workflow_run(&config.daemon_id, &session, run.id())
            .unwrap()
            .unwrap();
        assert!(
            durable.status().is_terminal(),
            "recovery outcome must reach normalized history"
        );
        if let Some(projected) = projected {
            assert_eq!(durable.status(), projected.status());
        }
        assert!(!durable.failure_events().is_empty());
        let runtime = runtime_state_from_app(app);
        let restored = runtime.owned.session_store.get_session(&session).unwrap();
        assert_eq!(
            runtime
                .owned
                .agent_workflow_source(&restored, run.id())
                .unwrap()
                .unwrap()
                .status(),
            durable.status()
        );
        runtime.sweep_agent_lifecycle().await.unwrap();
        runtime.task_work_settled().await;
        let events = runtime
            .owned
            .durable_state_store
            .agent_inbox(&session, &goal.agent_id, 0)
            .unwrap();
        assert!(
            events.iter().any(|e| e.source_id == run.id()
                && e.payload["public_answer"]["reason"]
                    == durable.failure_events().last().unwrap().message()
                && e.payload["public_answer"]["workflow_run_id"] == run.id()
                && e.payload["public_answer"]["recovery"].is_string()),
            "adopted goal needs a definitive failure with reason and recovery: {events:?}"
        );
    }
}

#[test]
fn failed_entry_preparation_releases_its_preclaimed_workspace() {
    let (runtime, session, run, blocker, _root) = blocked_entry();
    drop(blocker);
    let db = rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_entry_preparation BEFORE INSERT ON durable_state_events
         WHEN NEW.kind = 'workflow.runtime.updated'
         BEGIN SELECT RAISE(FAIL, 'injected entry preparation failure'); END;",
    )
    .unwrap();
    let snapshot = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_run_ref(&session, &run)
        .unwrap();
    let node = &snapshot.node_runs()[0];
    let claim = runtime
        .owned
        .workflow_dispatch_claim_id(&session, &run, node.id());
    let error = runtime
        .owned
        .workflow_schedule_entry_node(&session, &snapshot)
        .err()
        .expect("preparation must fail");
    assert!(error
        .to_string()
        .contains("injected entry preparation failure"));
    assert!(
        !runtime.owned.prompt_workspace_claims.contains(&claim),
        "WFDELAY-02: failed preparation must release the preclaimed workspace"
    );
    let session = runtime.owned.session_store.get_session(&session).unwrap();
    runtime
        .owned
        .workspace_coordinator
        .acquire_worktree_write_claim(
            session.workspace_id(),
            session.worktree_id(),
            session.id(),
            None,
            "next_node",
        )
        .expect("another node can use the worktree immediately");
}
