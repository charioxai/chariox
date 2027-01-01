use super::*;

async fn runtime_state_for_rollback_test() -> KernelRuntimeState {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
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
        let app = app.lock().await;
        (
            app.config_projection_store(),
            app.session_state_store(),
            app.agents().clone(),
            app.attachments().clone(),
            app.providers().clone(),
            app.provider_process_tracking_store(),
            app.slices(),
            app.session_state_projection_store(),
            app.provider_run_projection_store(),
            app.operational_history_store(),
            app.durable_state_store(),
            app.prompt_state_owner(),
            app.active_turn_store(),
            app.prompt_activity_store(),
            app.prompt_workspace_claim_store(),
            app.structured_output_record_store(),
            app.terminal_stream_store(),
            app.workflow_design_event_store(),
            app.metaagent_event_store(),
            app.workspace_coordinator(),
        )
    };
    KernelRuntimeState::new_with_owned_state(
        app,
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

fn create_activity_test_session(
    runtime: &KernelRuntimeState,
    label: &str,
) -> crate::session::RuntimeSession {
    SessionStateOwner::new(runtime.owned.session_store.clone())
        .create_session(crate::session::CreateSessionRequest::new(
            format!("workspace-{label}"),
            format!("worktree-{label}"),
        ))
        .expect("activity test session should create")
}

fn install_durable_event_failure(
    runtime: &KernelRuntimeState,
    trigger_name: &str,
    event_kind: &str,
) -> rusqlite::Connection {
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER {trigger_name}
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = '{event_kind}'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected durable mutation failure');
                 END;"
        ))
        .expect("durable mutation failure trigger should install");
    connection
}

#[tokio::test]
async fn workflow_persistence_failure_does_not_publish_projection_or_activity() {
    let runtime = runtime_state_for_rollback_test().await;
    runtime
        .ensure_managed_activity_tracking("kernel-workflow-order")
        .expect("managed activity tracking should activate before work");
    let mut session = create_activity_test_session(&runtime, "workflow-order");
    let session_id = session.id().to_string();
    let mut workflow_run = crate::session::WorkflowRun::new(
        "run-order",
        "workflow-order",
        "endpoint-order",
        "node-order",
        None,
        None,
        Vec::new(),
        Vec::new(),
    );
    workflow_run.set_status(crate::session::WorkflowRunStatus::Running);
    session.create_workflow_run(workflow_run);
    runtime.owned.session_store.restore_session(session);
    runtime.record_managed_activity_transition_for_test();
    let projected = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("busy workflow projection should publish");
    assert_eq!(
        projected
            .workflow_run("run-order")
            .expect("workflow run should project")
            .status(),
        crate::session::WorkflowRunStatus::Running
    );
    let runtime_sequence = runtime.managed_activity_change_sequence();
    let projection_sequence = runtime.owned.session_projection.change_sequence();

    let mut completed = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("workflow session should exist");
    completed
        .workflow_run_mut("run-order")
        .expect("workflow run should exist")
        .set_status(crate::session::WorkflowRunStatus::Completed);
    runtime.owned.session_store.restore_session(completed);
    let connection = install_durable_event_failure(
        &runtime,
        "fail_workflow_runtime_update_order",
        "workflow.runtime.updated",
    );

    let error = runtime
        .owned
        .persist_workflow_runtime_session(&session_id, "workflow_order_test")
        .expect_err("workflow durable transition should fail");

    connection
        .execute_batch("DROP TRIGGER fail_workflow_runtime_update_order;")
        .expect("workflow failure trigger should be removed");
    assert!(error
        .to_string()
        .contains("injected durable mutation failure"));
    assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );
    assert_eq!(
        runtime
            .owned
            .session_projection
            .get(&session_id)
            .expect("last durable projection should remain")
            .workflow_run("run-order")
            .expect("projected workflow should remain")
            .status(),
        crate::session::WorkflowRunStatus::Running
    );
    assert!(runtime.managed_activity_report_snapshot().is_err());
}

#[tokio::test]
async fn metaagent_persistence_failure_does_not_publish_projection_or_activity() {
    let runtime = runtime_state_for_rollback_test().await;
    runtime
        .ensure_managed_activity_tracking("kernel-metaagent-order")
        .expect("managed activity tracking should activate before work");
    let session = create_activity_test_session(&runtime, "metaagent-order");
    let session_id = session.id().to_string();
    runtime
        .owned
        .session_snapshot(&session_id)
        .expect("idle session projection should publish");
    let runtime_sequence = runtime.managed_activity_change_sequence();
    let projection_sequence = runtime.owned.session_projection.change_sequence();
    runtime
        .owned
        .session_store
        .write()
        .enqueue_metaagent_task(
            &session_id,
            "metaagent-order",
            "attachment-order",
            "perform ordered work",
            Vec::new(),
        )
        .expect("metaagent task should enqueue");
    let connection = install_durable_event_failure(
        &runtime,
        "fail_metaagent_session_update_order",
        "session.updated",
    );

    let error = runtime
        .persist_metaagent_task_session_update(&session_id, "metaagent_order_test")
        .expect_err("metaagent durable transition should fail");

    connection
        .execute_batch("DROP TRIGGER fail_metaagent_session_update_order;")
        .expect("metaagent failure trigger should be removed");
    assert!(error
        .to_string()
        .contains("injected durable mutation failure"));
    assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );
    assert!(runtime
        .owned
        .session_projection
        .get(&session_id)
        .expect("last durable projection should remain")
        .queued_metaagent_tasks()
        .is_empty());
    assert!(runtime.managed_activity_report_snapshot().is_err());
}

#[tokio::test]
async fn ending_session_with_active_turn_survives_restart() {
    let runtime = runtime_state_for_rollback_test().await;
    let config = runtime.app.lock().await.config().clone();
    let worktree = crate::test_support::TestWorktree::new("active-turn-restart");
    let LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = runtime
        .create_session_response(worktree.session_request())
        .await
        .unwrap()
    else {
        panic!("expected session")
    };
    let session_id = session.id().to_owned();
    let agent_id = agent.id().to_owned();
    let run = runtime
        .with_app_side_effect(|app| {
            app.launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    &session_id,
                    "dev-stub",
                    "default",
                    "default",
                    "model",
                )
                .with_agent_id(&agent_id),
            )
        })
        .await
        .unwrap();
    runtime
        .owned
        .active_turns
        .start(crate::app::ActiveTurnState::new(
            session_id.clone(),
            agent_id,
            "active-prompt".into(),
            run.id().into(),
        ));
    runtime.end_session(&session_id).await.unwrap();
    let ended_sequence = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.ended")
        .unwrap()[0]
        .sequence;
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.activity.updated")
        .unwrap()
        .iter()
        .all(|event| event.sequence < ended_sequence));
    // Replays from older executables may already contain a late completion.
    runtime
        .owned
        .durable_state_store
        .append_event(
            "session.activity.updated",
            Some(session_id.clone()),
            serde_json::json!({"last_activity_at_ms": crate::session::unix_epoch_ms() + 100}),
        )
        .unwrap();
    drop(runtime);
    let restored = DaemonApp::bootstrap(config).unwrap();
    assert_eq!(
        restored
            .sessions()
            .get_session(&session_id)
            .unwrap()
            .status(),
        crate::session::SessionStatus::Ended
    );
}

#[tokio::test]
async fn ending_session_without_peer_followers_starts_no_peer_outcome_delivery() {
    let runtime = runtime_state_for_rollback_test().await;
    let config = runtime.app.lock().await.config().clone();
    let session = create_activity_test_session(&runtime, "end-no-followers");
    let session_id = session.id().to_string();
    let mut hold = runtime
        .peer_outcome_deliveries
        .try_claim_idle()
        .expect("peer outcome delivery should start idle");

    runtime.end_session(&session_id).await.unwrap();

    assert!(
        !hold.asked_again(),
        "ending a Room with no peer followers must not ask for a peer outcome delivery pass"
    );
    drop(hold);
    drop(runtime);
    let restored = DaemonApp::bootstrap(config).unwrap();
    assert_eq!(
        restored
            .sessions()
            .get_session(&session_id)
            .unwrap()
            .status(),
        crate::session::SessionStatus::Ended
    );
}

#[tokio::test]
async fn ending_last_active_session_persists_final_idle_transition() {
    let runtime = runtime_state_for_rollback_test().await;
    runtime
        .ensure_managed_activity_tracking("kernel-end-session-order")
        .expect("managed activity tracking should activate before work");
    let session = create_activity_test_session(&runtime, "end-session-order");
    let session_id = session.id().to_string();
    runtime
        .owned
        .session_store
        .write()
        .enqueue_metaagent_task(
            &session_id,
            "metaagent-end",
            "attachment-end",
            "finish before shutdown",
            Vec::new(),
        )
        .expect("session work should enqueue");
    runtime.record_managed_activity_transition_for_test();
    let (_, busy) = runtime
        .managed_activity_report_snapshot()
        .expect("busy activity should be durable");
    assert_eq!(busy.working_agent_count, 1);
    runtime
        .owned
        .session_snapshot(&session_id)
        .expect("busy session projection should publish");
    let projection_sequence = runtime.owned.session_projection.change_sequence();

    let ended = runtime
        .end_session(&session_id)
        .await
        .expect("last active session should end durably");

    assert_eq!(ended.status(), crate::session::SessionStatus::Ended);
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.ended")
            .expect("session end events should read")
            .len(),
        1
    );
    let (_, idle) = runtime
        .managed_activity_report_snapshot()
        .expect("final idle activity should be durable");
    assert_eq!(idle.working_agent_count, 0);
    assert!(idle.changed_at_ms >= busy.changed_at_ms);
    assert!(runtime.owned.session_projection.change_sequence() > projection_sequence);
    // An ended session is retired from the live projection; its end is durable above.
    assert!(
        runtime.owned.session_projection.get(&session_id).is_none(),
        "an ended session leaves the live projection"
    );
}

#[tokio::test]
async fn session_end_persistence_failure_preserves_snapshot_activity_and_retry() {
    let runtime = runtime_state_for_rollback_test().await;
    runtime
        .ensure_managed_activity_tracking("kernel-end-session-failure")
        .expect("managed activity tracking should activate before work");
    let session = create_activity_test_session(&runtime, "end-session-failure");
    let session_id = session.id().to_string();
    runtime
        .owned
        .session_store
        .write()
        .enqueue_metaagent_task(
            &session_id,
            "metaagent-end-failure",
            "attachment-end-failure",
            "remain busy until durable end",
            Vec::new(),
        )
        .expect("session work should enqueue");
    runtime.record_managed_activity_transition_for_test();
    let (_, busy) = runtime
        .managed_activity_report_snapshot()
        .expect("busy activity should be durable");
    assert_eq!(busy.working_agent_count, 1);
    runtime
        .owned
        .session_snapshot(&session_id)
        .expect("busy session projection should publish");
    let runtime_sequence = runtime.managed_activity_change_sequence();
    let projection_sequence = runtime.owned.session_projection.change_sequence();
    let projected_status = runtime
        .owned
        .session_projection
        .get(&session_id)
        .expect("busy session should project")
        .status();
    let connection =
        install_durable_event_failure(&runtime, "fail_session_end_order", "session.ended");

    let error = runtime
        .end_session(&session_id)
        .await
        .expect_err("session end durable transition should fail");

    connection
        .execute_batch("DROP TRIGGER fail_session_end_order;")
        .expect("session end failure trigger should be removed");
    assert!(error
        .to_string()
        .contains("injected durable mutation failure"));
    assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );
    assert_eq!(
        runtime
            .owned
            .session_projection
            .get(&session_id)
            .expect("last durable projection should remain")
            .status(),
        projected_status
    );
    let fresh = runtime
        .session_snapshot(&session_id)
        .await
        .expect("failed durable end must leave the session readable");
    assert_eq!(fresh.status(), projected_status);
    assert!(fresh.has_pending_session_task());
    runtime.record_managed_activity_transition_for_test();
    let (_, still_busy) = runtime
        .managed_activity_report_snapshot()
        .expect("an unrelated activity hook must retain the durable busy state");
    assert_eq!(still_busy.working_agent_count, 1);
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.ended")
        .expect("session end events should read")
        .is_empty());

    let ended = runtime
        .end_session(&session_id)
        .await
        .expect("session end should remain retryable");
    assert_eq!(ended.status(), crate::session::SessionStatus::Ended);
    let (_, idle) = runtime
        .managed_activity_report_snapshot()
        .expect("successful retry should persist idle activity");
    assert_eq!(idle.working_agent_count, 0);
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.ended")
            .expect("session end events should read")
            .len(),
        1
    );
}

#[tokio::test]
async fn session_delete_persistence_failure_preserves_retry_and_final_idle_transition() {
    let runtime = runtime_state_for_rollback_test().await;
    runtime
        .ensure_managed_activity_tracking("kernel-delete-session-failure")
        .expect("managed activity tracking should activate before work");
    let session = create_activity_test_session(&runtime, "delete-session-failure");
    let session_id = session.id().to_string();
    runtime
        .owned
        .session_store
        .write()
        .enqueue_metaagent_task(
            &session_id,
            "metaagent-delete-failure",
            "attachment-delete-failure",
            "remain busy until durable delete",
            Vec::new(),
        )
        .expect("session work should enqueue");
    runtime.record_managed_activity_transition_for_test();
    let (_, busy) = runtime
        .managed_activity_report_snapshot()
        .expect("busy activity should be durable");
    assert_eq!(busy.working_agent_count, 1);
    runtime
        .owned
        .session_snapshot(&session_id)
        .expect("busy session projection should publish");
    let runtime_sequence = runtime.managed_activity_change_sequence();
    let projection_sequence = runtime.owned.session_projection.change_sequence();
    let connection =
        install_durable_event_failure(&runtime, "fail_session_delete_order", "session.deleted");

    let error = runtime
        .delete_session_ref(&session_id, None)
        .await
        .expect_err("session delete durable transition should fail");

    connection
        .execute_batch("DROP TRIGGER fail_session_delete_order;")
        .expect("session delete failure trigger should be removed");
    assert!(error
        .to_string()
        .contains("injected durable mutation failure"));
    assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence
    );
    let fresh = runtime
        .session_snapshot(&session_id)
        .await
        .expect("failed durable delete must leave the session readable");
    assert!(fresh.has_pending_session_task());
    runtime.record_managed_activity_transition_for_test();
    let (_, still_busy) = runtime
        .managed_activity_report_snapshot()
        .expect("an unrelated activity hook must retain the durable busy state");
    assert_eq!(still_busy.working_agent_count, 1);
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.deleted")
        .expect("session delete events should read")
        .is_empty());

    let deleted = runtime
        .delete_session_ref(&session_id, None)
        .await
        .expect("session delete should remain retryable");
    assert_eq!(deleted.id(), session_id);
    assert!(runtime
        .owned
        .session_store
        .get_session(&session_id)
        .is_err());
    assert!(runtime.owned.session_projection.get(&session_id).is_none());
    let (_, idle) = runtime
        .managed_activity_report_snapshot()
        .expect("deleting the final busy session should persist idle activity");
    assert_eq!(idle.working_agent_count, 0);
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.deleted")
            .expect("session delete events should read")
            .len(),
        1
    );
}

#[test]
fn local_session_worktree_placement_creates_git_worktree_before_storing_session() {
    let repo = temp_git_repo("session-placement");
    let target = repo.with_file_name(format!(
        "{}-feature",
        repo.file_name().and_then(|name| name.to_str()).unwrap()
    ));
    let request = crate::session::CreateSessionRequest::new(
        repo.display().to_string(),
        repo.display().to_string(),
    )
    .with_worktree_placement(crate::agent::GitWorktreePlacement {
        target_directory: Some(target.display().to_string()),
        branch: Some("feature/session-placement".to_string()),
        from_ref: Some("HEAD".to_string()),
    });

    let adjusted = prepare_local_session_worktree_placement(request)
        .expect("session placement should create git worktree");

    assert_eq!(adjusted.worktree_id, target.display().to_string());
    assert!(target.is_dir());
    assert_eq!(
        git_output(&target, &["branch", "--show-current"]),
        "feature/session-placement"
    );
    let _ = std::fs::remove_dir_all(&target);
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn linked_worktree_workspace_is_canonicalized_to_the_main_repository() {
    let repo = temp_git_repo("session-workspace-canonicalization");
    let worktree = repo.with_file_name(format!(
        "{}-linked",
        repo.file_name().and_then(|name| name.to_str()).unwrap()
    ));
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature/session-workspace-canonicalization",
            worktree.to_str().unwrap(),
        ],
    );
    let request = crate::session::CreateSessionRequest::new(
        worktree.display().to_string(),
        worktree.display().to_string(),
    );

    let adjusted = canonicalize_session_workspace(request);

    assert_eq!(
        adjusted.workspace_id,
        std::fs::canonicalize(&repo).unwrap().display().to_string()
    );
    assert_eq!(adjusted.worktree_id, worktree.display().to_string());
    let _ = std::fs::remove_dir_all(&worktree);
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn with_agent_defaults_cases() {
    {
        eprintln!("case: codex_linux_slice_sessions_keep_live_sync_off_by_default");
        let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex"))
            .with_slice_ref("linux-slice");

        let adjusted = codex_linux_slice_live_sync_request(request, &slice("linux"))
            .expect("codex linux slice should be adjusted");

        assert_eq!(adjusted.workspace_live_sync_mode, None);
    }
    {
        eprintln!("case: codex_linux_slice_sessions_reject_explicit_managed_live_sync");
        let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex"))
            .with_slice_ref("linux-slice")
            .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Managed);

        let error = codex_linux_slice_live_sync_request(request, &slice("linux"))
            .expect_err("managed codex linux slice should be rejected");

        assert!(error
            .to_string()
            .contains("do not support managed workspace live sync"));
    }
    {
        eprintln!("case: codex_linux_slice_sessions_keep_explicit_tracked_live_sync");
        let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex"))
            .with_slice_ref("linux-slice")
            .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked);

        let adjusted = codex_linux_slice_live_sync_request(request, &slice("linux"))
            .expect("codex linux slice should accept tracked mode");

        assert_eq!(
            adjusted.workspace_live_sync_mode,
            Some(crate::config::WorkspaceLiveSyncMode::Tracked)
        );
    }
    {
        eprintln!("case: non_codex_linux_slice_sessions_keep_requested_live_sync");
        let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("opencode"))
            .with_slice_ref("linux-slice");

        let adjusted = codex_linux_slice_live_sync_request(request, &slice("linux"))
            .expect("non-codex slice should not be adjusted");

        assert_eq!(adjusted.workspace_live_sync_mode, None);
    }
}

#[test]
fn slice_worker_readiness_requires_worker_presence_and_requested_provider() {
    let mut ready = slice("linux");
    assert!(slice_worker_ready(&ready, Some("codex")));
    assert!(slice_worker_ready(&ready, None));

    ready.worker_kernel_id = None;
    assert!(!slice_worker_ready(&ready, Some("codex")));

    ready.worker_kernel_id = Some("kernel-worker".to_string());
    assert!(!slice_worker_ready(&ready, Some("opencode")));
}

#[test]
fn unpublished_remote_session_guard_rolls_back_later_initialization_errors() {
    let config = crate::config::DaemonConfig::for_tests();
    let store =
        crate::session::SessionStateStore::new(crate::session::SessionService::new(&config));
    let session = SessionStateOwner::new(store.clone())
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace",
            "worktree",
        ))
        .expect("session should create");
    let session_id = session.id().to_string();
    let project_id = session.project_id().to_string();

    let result = {
        let _guard = UnpublishedSessionGuard::new(&store, &session_id);
        Err::<(), DaemonError>(DaemonError::LocalTransport {
            operation: "session.create",
            message: "post-spawn initialization failed".to_string(),
        })
    };

    assert!(result.is_err());
    assert!(store.read().get_session(&session_id).is_err());
    assert!(store.read().get_project(&project_id).is_err());
}

#[test]
fn unpublished_remote_session_guard_disarms_only_after_publication() {
    let config = crate::config::DaemonConfig::for_tests();
    let store =
        crate::session::SessionStateStore::new(crate::session::SessionService::new(&config));
    let session = SessionStateOwner::new(store.clone())
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace",
            "worktree",
        ))
        .expect("session should create");
    let session_id = session.id().to_string();
    let project_id = session.project_id().to_string();

    let mut guard = UnpublishedSessionGuard::new(&store, &session_id);
    guard.publish();
    drop(guard);

    assert!(store.read().get_session(&session_id).is_ok());
    assert!(store.read().get_project(&project_id).is_ok());
}

#[tokio::test]
async fn unpublished_session_rollback_destroys_spawned_agent_without_delete_event() {
    let runtime = runtime_state_for_rollback_test().await;
    let session = SessionStateOwner::new(runtime.owned.session_store.clone())
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace",
            "worktree",
        ))
        .expect("session should create");
    let session_id = session.id().to_string();
    let project_id = session.project_id().to_string();
    let agent = runtime
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex")
                .with_owner_user_id(session.owner_user_id().to_string()),
        )
        .expect("agent should spawn");
    let agent_id = agent.id().to_string();
    let mut guard = UnpublishedSessionGuard::new(&runtime.owned.session_store, &session_id);
    guard.track_agent(&agent);

    runtime
        .rollback_unpublished_session(&mut guard, UnpublishedSessionPublicationProgress::default())
        .await;

    assert!(runtime.owned.agent_store.get_agent(&agent_id).is_err());
    assert!(runtime
        .owned
        .session_store
        .get_session(&session_id)
        .is_err());
    assert!(runtime
        .owned
        .session_store
        .get_project(&project_id)
        .is_err());
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .expect("durable events should read")
        .iter()
        .all(|event| event.kind != "session.deleted" && event.kind != "project.deleted"));
}

#[tokio::test]
async fn session_publication_failure_compensates_published_project_only() {
    let runtime = runtime_state_for_rollback_test().await;
    let mut session = SessionStateOwner::new(runtime.owned.session_store.clone())
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace",
            "worktree",
        ))
        .expect("session should create");
    let session_id = session.id().to_string();
    let project_id = session.project_id().to_string();
    let agent = runtime
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex")
                .with_owner_user_id(session.owner_user_id().to_string()),
        )
        .expect("agent should spawn");
    let agent_id = agent.id().to_string();
    runtime
        .owned
        .session_store
        .write()
        .set_focused_agent(&session_id, Some(agent_id.clone()))
        .expect("focused agent should update");
    session = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("session snapshot should refresh");
    let response = LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        event_subscription_error: None,
    };
    let mut guard = UnpublishedSessionGuard::new(&runtime.owned.session_store, &session_id);
    let LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = &response
    else {
        unreachable!("test response is session.created");
    };
    guard.track_agent(agent);
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    // Bind this regression to the real durable-event schema and writer path. A schema change
    // fails trigger installation, while a trigger that stops matching fails expect_err below.
    connection
        .execute_batch(
            "CREATE TRIGGER fail_unpublished_session_create
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.created'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected session.created failure');
                 END;",
        )
        .expect("session creation failure trigger should install");
    let mut unpublished_session = Some(guard);

    let error = runtime
        .publish_created_session_response(
            &response,
            None,
            &std::collections::BTreeSet::new(),
            unpublished_session.as_mut(),
        )
        .await
        .expect_err("durable session publication should fail");

    connection
        .execute_batch("DROP TRIGGER fail_unpublished_session_create;")
        .expect("session creation failure trigger should be removed");
    assert!(error
        .to_string()
        .contains("injected session.created failure"));
    assert!(runtime.owned.agent_store.get_agent(&agent_id).is_err());
    assert!(runtime
        .owned
        .session_store
        .get_session(&session_id)
        .is_err());
    assert!(runtime
        .owned
        .session_store
        .get_project(&project_id)
        .is_err());
    let project_creations = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("project.created")
        .expect("project creation events should read");
    assert_eq!(project_creations.len(), 1);
    assert_eq!(
        project_creations[0].subject_id.as_deref(),
        Some(&*project_id)
    );

    let project_deletions = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("project.deleted")
        .expect("project deletion events should read");
    assert_eq!(project_deletions.len(), 1);
    assert_eq!(
        project_deletions[0].subject_id.as_deref(),
        Some(&*project_id)
    );
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.created")
        .expect("session creation events should read")
        .is_empty());
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.deleted")
        .expect("session deletion events should read")
        .is_empty());
}

fn slice(os: &str) -> crate::slice::SliceRecord {
    crate::slice::SliceRecord {
        source_slice_ref: None,
        id: "slice-1".to_string(),
        name: "linux-slice".to_string(),
        owner_kernel_id: "kernel-home".to_string(),
        owner_machine_id: "machine-home".to_string(),
        environment_session_id: None,
        session_id: None,
        session_ids: Vec::new(),
        agent_ids: Vec::new(),
        delete_when_unused: false,
        backend: crate::slice::SliceBackendKind::LocalDocker,
        os: os.to_string(),
        display_mode: crate::slice::SliceDisplayMode::Headed,
        status: crate::slice::SliceStatus::Running,
        last_operation: None,
        last_operation_status: None,
        last_error: None,
        last_operation_at_ms: None,
        workspace_id: Some("workspace".to_string()),
        worktree_id: Some("worktree".to_string()),
        workspace_mount: None,
        development: None,
        development_storage_root: None,
        development_publication: None,
        worker_kernel_ref: "slice:linux-slice".to_string(),
        worker_kernel_id: Some("kernel-worker".to_string()),
        worker_machine_id: Some("machine-worker".to_string()),
        relay_endpoint: None,
        local_docker_ports: None,
        providers: vec!["codex".to_string()],
        provider_auth: Vec::new(),
        saved_state_ref: None,
        saved_state_status: None,
        saved_state_updated_at_ms: None,
        display_endpoint: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    }
}

fn temp_git_repo(label: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "chariox-{label}-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&root).expect("temp repo should be created");
    run_git(&root, &["init"]);
    run_git(&root, &["config", "user.email", "tests@example.invalid"]);
    run_git(&root, &["config", "user.name", "Chariox Tests"]);
    std::fs::write(root.join("README.md"), "worktree placement\n")
        .expect("fixture file should be written");
    run_git(&root, &["add", "README.md"]);
    run_git(&root, &["commit", "-m", "initial"]);
    root
}

fn git_output(cwd: &std::path::Path, args: &[&str]) -> String {
    let output = crate::process_spawn::command("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git command should run");
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn run_git(cwd: &std::path::Path, args: &[&str]) {
    let output = crate::process_spawn::command("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git command should run");
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}
#[tokio::test]
async fn session_activity_moves_for_prompt_transitions_but_not_presence_or_focus() {
    let runtime = runtime_state_for_rollback_test().await;
    let session = create_activity_test_session(&runtime, "semantic-activity");
    let id = session.id().to_owned();
    let before = session.last_activity_at_ms();
    let mut touched = session.clone();
    touched.touch();
    touched.set_focused_agent(Some("agent".into()));
    runtime.owned.session_store.restore_session(touched);
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&id)
            .unwrap()
            .last_activity_at_ms(),
        before
    );
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let prompt = crate::session::PromptQueueItem::new(
        "prompt",
        "attachment",
        "agent",
        "Work",
        crate::session::PromptStatus::Running,
    );
    // The Room's turn as each mirror stores it.
    let store = |active: Option<crate::session::PromptQueueItem>| {
        let writes = runtime.owned.prompt_state_owner.lock_prompt_state_writes();
        runtime
            .owned
            .commit_prompt_state_copy(&writes, &id, "agent", active, Default::default())
            .unwrap();
    };
    store(Some(prompt.clone()));
    let started = runtime
        .owned
        .session_store
        .get_session(&id)
        .unwrap()
        .last_activity_at_ms();
    assert!(started > before);
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    store(Some(prompt));
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&id)
            .unwrap()
            .last_activity_at_ms(),
        started
    );
    store(None);
    let ended = runtime
        .owned
        .session_store
        .get_session(&id)
        .unwrap()
        .last_activity_at_ms();
    assert!(ended > started);
    // A metadata snapshot captured before the turn cannot roll activity backwards.
    runtime.owned.session_store.restore_session(session);
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&id)
            .unwrap()
            .last_activity_at_ms(),
        ended
    );
}

#[tokio::test]
async fn row1900_a_restart_keeps_a_rooms_members_and_its_revoked_invitations() {
    let config = crate::config::DaemonConfig::for_tests();
    let runtime_of = |app| {
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            16,
        )
        .runtime_state()
    };
    let runtime = runtime_of(crate::DaemonApp::bootstrap(config.clone()).unwrap());
    let worktree = crate::test_support::TestWorktree::new("row1900-members");
    let LocalDaemonResponse::SessionCreated { session, .. } = runtime
        .create_session_response(worktree.session_request())
        .await
        .unwrap()
    else {
        panic!("expected SessionCreated");
    };
    let (room, owner) = (session.id(), session.owner_user_id());
    let invite = |id: &str| {
        let level = crate::session::CollaborationLevel::Private;
        runtime.create_session_invite(room, id.into(), owner.into(), None, Some(2), level)
    };
    for id in ["used", "revoked"] {
        invite(id).unwrap();
    }
    runtime
        .join_session_invite(room, "used", "guest".into(), 1)
        .unwrap();
    runtime.revoke_session_invite(room, "revoked").unwrap();

    // What cannot be stored does not happen.
    let connection =
        install_durable_event_failure(&runtime, "fail_member_update", "session.updated");
    assert!(runtime
        .join_session_invite(room, "used", "late".into(), 1)
        .is_err());
    assert!(invite("unsaved").is_err());
    connection
        .execute_batch("DROP TRIGGER fail_member_update;")
        .unwrap();
    assert!(!runtime
        .session_snapshot(room)
        .await
        .unwrap()
        .has_member("late"));
    drop(runtime);

    let runtime = runtime_of(crate::DaemonApp::bootstrap(config).unwrap());
    let (members, invites) = runtime.list_session_members(room).unwrap();
    let members = members.iter().map(|m| m.user_id()).collect::<Vec<_>>();
    assert_eq!(members, [owner, "guest"]);
    let invites = invites
        .iter()
        .map(|i| (i.invite_id(), i.used_count(), i.is_revoked()))
        .collect::<Vec<_>>();
    assert_eq!(invites, [("used", 1, false), ("revoked", 0, true)]);
}

#[tokio::test]
async fn row1291_create_session_no_default_agent_spawns_zero_agents_replays_cleanly_and_focuses_spawned_agent(
) {
    let worktree = crate::test_support::TestWorktree::new("row1291-no-default-agent");
    let config = crate::config::DaemonConfig::for_tests();
    let app = crate::DaemonApp::bootstrap(config.clone()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        16,
    );
    let runtime = router.runtime_state();
    let response = runtime
        .create_session_response(
            worktree
                .session_request()
                .with_alias("dedicated")
                .with_no_default_agent(true),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::SessionCreated { session, agent, .. } = response else {
        panic!("expected SessionCreated");
    };
    assert!(agent.is_none(), "no default idle agent should be spawned");
    assert!(session.agents().is_empty());
    assert!(session.focused_agent_id().is_none());
    assert!(runtime.session_agents(session.id()).is_empty());

    let created_events = runtime
        .durable_state_store()
        .load_events_by_kind("session.created")
        .unwrap();
    let created_event = created_events
        .iter()
        .find(|event| event.subject_id.as_deref() == Some(session.id()))
        .expect("session.created event must exist");
    assert!(
        created_event.payload.get("default_agent").is_none(),
        "session.created durable event must omit default_agent when no_default_agent is set"
    );
    let session_id = session.id().to_string();
    let owner_user_id = session.owner_user_id().to_string();
    drop(runtime);
    drop(router);

    // Durable replay on restart must restore the empty Room cleanly without crashing.
    let replayed = crate::DaemonApp::bootstrap(config).unwrap();
    let restored = replayed.sessions().get_session(&session_id).unwrap();
    assert_eq!(restored.alias(), Some("dedicated"));
    assert!(replayed.agents().get_session_agents(&session_id).is_empty());

    // Spawning a specific agent (even after restart replay) leaves ONLY that agent, focused.
    let replayed_router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(replayed)),
        16,
    );
    let replayed_runtime = replayed_router.runtime_state();
    let spawned = replayed_runtime
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                .with_alias("specialist")
                .with_owner_user_id(owner_user_id),
        )
        .await
        .unwrap();
    let after = replayed_runtime.session_agents(&session_id);
    assert_eq!(
        after.len(),
        1,
        "only the spawned agent should exist: {after:?}"
    );
    assert_eq!(after[0].id(), spawned.id());
    assert_eq!(after[0].alias(), Some("specialist"));
    let snapshot = replayed_runtime
        .session_snapshot(&session_id)
        .await
        .unwrap();
    assert_eq!(snapshot.focused_agent_id(), Some(spawned.id()));
}

#[tokio::test]
async fn row1291_create_session_no_default_agent_rejects_setup_and_remote_placement() {
    let worktree = crate::test_support::TestWorktree::new("row1291-no-default-reject");
    let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        16,
    );
    let runtime = router.runtime_state();

    let with_setup = runtime
        .create_session_response(
            worktree
                .session_request()
                .with_no_default_agent(true)
                .with_setup(crate::session::RoomSetupRequest {
                    git_init: true,
                    new_worktree: false,
                    publish: false,
                }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        with_setup.contains("no_default_agent") && with_setup.contains("setup"),
        "{with_setup}"
    );

    let with_kernel = runtime
        .create_session_response(
            worktree
                .session_request()
                .with_no_default_agent(true)
                .with_kernel_ref("remote-kernel"),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        with_kernel.contains("no_default_agent") && with_kernel.contains("kernel_ref"),
        "{with_kernel}"
    );
}

#[tokio::test]
async fn row2190_a_restart_keeps_workspace_links_and_a_detached_folder_stays_detached() {
    let config = crate::config::DaemonConfig::for_tests();
    let runtime_of = |app| {
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            16,
        )
        .runtime_state()
    };
    let runtime = runtime_of(crate::DaemonApp::bootstrap(config.clone()).unwrap());
    let worktree = crate::test_support::TestWorktree::new("row2190-links");
    let LocalDaemonResponse::SessionCreated { session, .. } = runtime
        .create_session_response(worktree.session_request())
        .await
        .unwrap()
    else {
        panic!("expected SessionCreated");
    };
    let (room, owner) = (session.id(), session.owner_user_id());
    let folder = std::path::Path::new("/work/shared");
    let detach = |link: &str| runtime.detach_workspace_link(room, link, owner.into(), Some(folder));
    for link in ["attached", "detached"] {
        runtime
            .create_workspace_link(room, link.into(), owner.into())
            .unwrap();
        runtime
            .attach_workspace_link(
                room,
                link,
                owner.into(),
                "machine".into(),
                "kernel".into(),
                folder.display().to_string(),
                None,
                None,
            )
            .unwrap();
    }
    detach("detached").unwrap();
    let tracked = crate::config::WorkspaceLiveSyncMode::Tracked;
    runtime
        .set_workspace_live_sync_mode(room, tracked, owner, None)
        .unwrap();

    // What cannot be stored does not happen.
    let connection = install_durable_event_failure(&runtime, "fail_link_update", "session.updated");
    assert!(detach("attached").is_err());
    connection
        .execute_batch("DROP TRIGGER fail_link_update;")
        .unwrap();
    let links_of = |runtime: &KernelRuntimeState| {
        let links = runtime.list_workspace_links(room).unwrap();
        links
            .iter()
            .map(|link| (link.name().to_string(), link.attachments().len()))
            .collect::<Vec<_>>()
    };
    let expected = [("attached".to_string(), 1), ("detached".to_string(), 0)];
    assert_eq!(links_of(&runtime), expected);
    drop(runtime);

    let runtime = runtime_of(crate::DaemonApp::bootstrap(config).unwrap());
    assert_eq!(links_of(&runtime), expected);
    let session = runtime.session_snapshot(room).await.unwrap();
    assert_eq!(session.workspace_live_sync_mode(), Some(tracked));

    // A link made after the restart is a link of its own: its folder goes to no older one.
    let (_, later) = runtime
        .create_workspace_link(room, "later".into(), owner.into())
        .unwrap();
    let (_, changed, _) = runtime
        .attach_workspace_link(
            room,
            "later",
            owner.into(),
            "machine".into(),
            "kernel".into(),
            "/work/other".into(),
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        (changed.name(), changed.link_id()),
        ("later", later.link_id())
    );
    let [attached, detached] = expected;
    let expected = [attached, detached, ("later".to_string(), 1)];
    assert_eq!(links_of(&runtime), expected);
    let links = runtime.list_workspace_links(room).unwrap();
    assert_eq!(links[0].attachments()[0].repo_root(), "/work/shared");
}

#[path = "room_writes.rs"]
mod room_writes;
