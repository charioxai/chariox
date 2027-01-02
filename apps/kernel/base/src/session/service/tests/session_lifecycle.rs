use super::*;
use crate::session::PromptIdAllocator;
use crate::session::{
    CanonicalViewport, EnvironmentError, RuntimeProject, RuntimeProjectKind, RuntimeSession,
    SessionProjectSelection, WorkflowDefinition, WorkflowEndpointDefinition,
    WorkflowNodeDefinition, WorkflowNodeRun, WorkflowNodeRunStatus, WorkflowRun, WorkflowRunStatus,
};
use std::collections::BTreeSet;

#[test]
fn creates_gets_and_lists_sessions() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");

    assert_eq!(created.id().len(), 16);
    assert!(created.id().chars().all(|char| char.is_ascii_hexdigit()));
    assert_eq!(created.alias(), Some("workspace-1-1"));
    assert_eq!(created.workspace_id(), "workspace-1");
    assert_eq!(created.worktree_id(), "worktree-1");
    assert_eq!(created.host_machine_id(), "machine-test");
    assert_eq!(created.host_daemon_id(), "daemon-test");
    assert_eq!(created.status(), SessionStatus::Created);
    assert!(created.active_provider_run_id().is_none());
    assert!(created.attachment_ids().is_empty());
    assert!(created.active_prompt().is_none());
    assert!(created.queued_prompts().is_empty());
    assert_eq!(created.scheduler_state(), SchedulerState::Idle);
    assert_eq!(created.config_state().version(), 0);
    assert_eq!(created.worktree_assignments().len(), 1);
    assert_eq!(
        created.worktree_assignments()[0].isolation_mode(),
        WorktreeIsolationMode::SharedSession
    );
    assert_eq!(service.active_session_count(), 1);

    let fetched = service
        .get_session(created.id())
        .expect("lookup should succeed");
    assert_eq!(fetched, created);
    assert_eq!(service.list_sessions(), vec![created]);
}

#[test]
fn create_session_rejects_deprecated_metaagent_request() {
    let mut service = SessionService::new(&test_config());

    let error = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1").with_metaagent(true))
        .expect_err("deprecated metaagent session creation should fail");

    assert!(
        error
            .to_string()
            .contains("send `/meta <task>` to enter meta mode"),
        "unexpected error: {error}"
    );
    assert_eq!(service.active_session_count(), 0);
}

#[test]
fn prompt_id_allocator_advances_past_observed_prompt_ids() {
    let allocator = PromptIdAllocator::default();

    allocator.observe_prompt_id("prompt-41");
    assert_eq!(allocator.next_prompt_id(), "prompt-42");

    allocator.observe_prompt_id("prompt-7");
    assert_eq!(allocator.next_prompt_id(), "prompt-43");
}

#[test]
fn prompt_id_allocator_reserves_durable_blocks_without_history_scans() {
    let path = std::env::temp_dir().join(format!(
        "chariox-prompt-counter-{}-{}.json",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let first = PromptIdAllocator::persistent(path.clone());
    let first_number = first
        .next_prompt_id()
        .strip_prefix("prompt-")
        .expect("prompt prefix")
        .parse::<u64>()
        .expect("numeric prompt id");

    let concurrent = PromptIdAllocator::persistent(path.clone());
    let concurrent_number = concurrent
        .next_prompt_id()
        .strip_prefix("prompt-")
        .expect("prompt prefix")
        .parse::<u64>()
        .expect("numeric prompt id");
    let first_followup = first
        .next_prompt_id()
        .strip_prefix("prompt-")
        .expect("prompt prefix")
        .parse::<u64>()
        .expect("numeric prompt id");
    assert!(concurrent_number > first_number);
    assert_ne!(first_followup, concurrent_number);
    drop(first);
    drop(concurrent);

    let restarted = PromptIdAllocator::persistent(path.clone());
    let restarted_number = restarted
        .next_prompt_id()
        .strip_prefix("prompt-")
        .expect("prompt prefix")
        .parse::<u64>()
        .expect("numeric prompt id");
    assert!(restarted_number > first_number);

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("lock"));
}

#[cfg(unix)]
#[test]
fn row2841_persistent_prompt_id_allocator_serves_first_prompt_without_disk_io_after_boot() {
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    let dir = crate::test_temp_dir::TestTempDir::new("row2841-prompt-id-boot");
    let path = dir.path().join("prompt-ids.json");
    let allocator = PromptIdAllocator::persistent(path.clone());

    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))
        .expect("open prompt id lock file");
    let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
    assert_eq!(rc, 0, "acquire exclusive flock on prompt id lock file");

    let started = Instant::now();
    let first = allocator.next_prompt_id();
    let elapsed = started.elapsed();
    assert!(
        first.starts_with("prompt-"),
        "expected prompt id prefix, got {first}"
    );
    assert!(
        elapsed < Duration::from_millis(200),
        "first prompt after restart should use startup-reserved block without blocking on disk, took {elapsed:?}"
    );

    drop(lock_file);
}

#[cfg(unix)]
#[test]
fn row2841_reserve_prompt_id_bounds_stalled_block_refill_and_does_not_hold_session_state_lock() {
    use crate::session::SessionStateStore;
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    let dir = crate::test_temp_dir::TestTempDir::new("row2841-prompt-id-refill");
    let path = dir.path().join("prompt-ids.json");
    let allocator =
        PromptIdAllocator::persistent_with_timeout(path.clone(), Duration::from_millis(250));
    let initial_counter: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read initial counter"))
            .expect("parse initial counter");
    let initial_high_water = initial_counter["high_water_prompt_id"]
        .as_u64()
        .expect("initial high_water_prompt_id");
    allocator.exhaust_reserved_block_for_test();

    let mut service = SessionService::new(&test_config());
    service.prompt_id_allocator = allocator;
    let store = SessionStateStore::new(service);

    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))
        .expect("open prompt id lock file");
    let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
    assert_eq!(rc, 0, "acquire exclusive flock on prompt id lock file");

    let store_for_worker = store.clone();
    let started = Instant::now();
    let worker = std::thread::spawn(move || store_for_worker.reserve_prompt_id());

    // Give the worker time to enter reserve_prompt_id_block_bounded, then verify
    // that session_state is NOT held while waiting on disk.
    std::thread::sleep(Duration::from_millis(60));
    let write_lock_started = Instant::now();
    let guard = store.write();
    assert!(
        write_lock_started.elapsed() < Duration::from_millis(100),
        "session_state write lock should not block on prompt id reservation"
    );
    drop(guard);

    let reserved = worker.join().expect("worker thread should not panic");
    let elapsed = started.elapsed();
    assert!(
        reserved.starts_with("prompt-"),
        "expected fallback prompt id, got {reserved}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "stalled prompt id block refill must time out boundedly, took {elapsed:?}"
    );

    // Release the lock and wait for the background reservation worker to finish
    // before TestTempDir cleans up the directory.
    drop(lock_file);
    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < wait_deadline {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["high_water_prompt_id"]
                    .as_u64()
                    .is_some_and(|v| v > initial_high_water)
                {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn create_session_generates_default_aliases_from_workspace_name() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(CreateSessionRequest::new(
            "/Users/miguel/chariox-cloud",
            "worktree-1",
        ))
        .expect("first session should be created");
    let second = service
        .create_session(CreateSessionRequest::new(
            "/Users/miguel/chariox-cloud",
            "worktree-2",
        ))
        .expect("second session should be created");

    assert_eq!(first.alias(), Some("chariox-cloud-1"));
    assert_eq!(second.alias(), Some("chariox-cloud-2"));
}

#[test]
fn create_session_derives_a_clean_default_alias() {
    eprintln!("case create_session_sanitizes_default_alias_base");
    {
        let mut service = SessionService::new(&test_config());
        let created = service
            .create_session(CreateSessionRequest::new(
                "/tmp/Chariox Cloud!!",
                "worktree-1",
            ))
            .expect("session should be created");

        assert_eq!(created.alias(), Some("chariox-cloud-1"));
    }
    eprintln!("case create_session_generates_default_alias_for_blank_alias");
    {
        let mut service = SessionService::new(&test_config());
        let created = service
            .create_session(CreateSessionRequest::new("/repo", "worktree-1").with_alias("  "))
            .expect("session should be created");

        assert_eq!(created.alias(), Some("repo-1"));
    }
}

#[test]
fn hidden_sessions_do_not_get_default_aliases() {
    let mut service = SessionService::new(&test_config());
    let hidden = service
        .create_session(CreateSessionRequest::new("/repo", "worktree-1").with_hidden(true))
        .expect("hidden session should be created");
    assert!(hidden.project().is_hidden_scope());
    assert!(service
        .list_projects(DEFAULT_LOCAL_USER_ID, true)
        .is_empty());

    let visible = service
        .create_session(CreateSessionRequest::new("/repo", "worktree-2"))
        .expect("visible session should be created");

    assert_eq!(hidden.alias(), None);
    assert_eq!(visible.alias(), Some("repo-1"));
    assert_eq!(service.list_projects(DEFAULT_LOCAL_USER_ID, true).len(), 1);
}

#[test]
fn restoring_hidden_session_keeps_its_project_without_making_it_visible() {
    let mut source = SessionService::new(&test_config());
    let visible = source
        .create_session(CreateSessionRequest::new("/repo", "worktree-visible"))
        .expect("visible session should be created");
    let project = source
        .get_project(visible.project_id())
        .expect("visible project should exist");

    let mut hidden = RuntimeSession::new(
        "hidden-runtime",
        crate::session::ProjectId::new(project.id()).unwrap(),
        None,
        "/repo",
        "worktree-hidden",
        "machine-test",
        "daemon-test",
    );
    hidden.set_hidden(true);

    let mut restored = SessionService::new(&test_config());
    restored.restore_projects(vec![project.clone()]);
    let hidden = restored.restore_session(hidden);
    assert_eq!(hidden.project_id(), project.id());
    assert!(restored
        .list_visible_projects(DEFAULT_LOCAL_USER_ID, true, |session| {
            session.has_member(DEFAULT_LOCAL_USER_ID)
        })
        .is_empty());

    assert_eq!(
        restored.remove_projects_without_visible_sessions().unwrap(),
        vec![project]
    );
    assert!(restored
        .list_projects(DEFAULT_LOCAL_USER_ID, true)
        .is_empty());
}

#[test]
fn default_alias_counts_existing_unaliased_sessions_and_skips_conflicts() {
    let mut service = SessionService::new(&test_config());
    service
        .create_session(CreateSessionRequest::new("/repo", "worktree-1").with_hidden(true))
        .expect("hidden session should not count");
    service.restore_session(RuntimeSession::new(
        "legacy-session",
        crate::session::ProjectId::test(),
        None,
        "/repo".to_string(),
        "worktree-legacy".to_string(),
        "machine-test".to_string(),
        "daemon-test".to_string(),
    ));
    service
        .create_session(CreateSessionRequest::new("/repo", "worktree-2").with_alias("repo-3"))
        .expect("explicit alias should be created");

    let created = service
        .create_session(CreateSessionRequest::new("/repo", "worktree-3"))
        .expect("session should be created");

    assert_eq!(created.alias(), Some("repo-4"));
}

#[test]
fn create_session_stores_agent_defaults() {
    let mut service = SessionService::new(&test_config());
    let defaults = SessionAgentDefaults::new("opencode")
        .with_model("moonshotai/kimi-k2")
        .with_effort("high")
        .with_account_profile("default")
        .with_execution_mode(AgentExecutionMode::Plan)
        .with_permission_level(AgentPermissionLevel::Required);

    let created = service
        .create_session(
            CreateSessionRequest::new("workspace-1", "worktree-1")
                .with_agent_defaults(defaults.clone()),
        )
        .expect("session should be created");

    assert_eq!(created.agent_defaults(), &defaults);
    assert_eq!(
        service
            .get_session(created.id())
            .expect("session should be persisted")
            .agent_defaults(),
        &defaults
    );
}

#[test]
fn create_session_stores_workspace_live_sync_mode_override() {
    let mut service = SessionService::new(&test_config());

    let created = service
        .create_session(
            CreateSessionRequest::new("workspace-1", "worktree-1")
                .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked),
        )
        .expect("session should be created");

    assert_eq!(
        created.workspace_live_sync_mode(),
        Some(crate::config::WorkspaceLiveSyncMode::Tracked)
    );
}

#[test]
fn manages_session_membership_invites() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");

    assert_eq!(session.owner_user_id(), DEFAULT_LOCAL_USER_ID);
    assert_eq!(session.members().len(), 1);
    assert!(session.has_member(DEFAULT_LOCAL_USER_ID));
    assert_eq!(
        session.members()[0].collaboration_level(),
        crate::session::CollaborationLevel::Private
    );

    let (session, invite) = service
        .create_session_invite(
            session.id(),
            "invite-1".to_string(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
            Some(1),
            crate::session::CollaborationLevel::Private,
        )
        .expect("member should create invite");
    assert_eq!(session.invites().len(), 1);
    assert_eq!(invite.used_count(), 0);

    let (session, member) = service
        .join_session_invite(
            session.id(),
            invite.invite_id(),
            "user-2".to_string(),
            unix_epoch_ms(),
        )
        .expect("invite should be joinable");
    assert_eq!(member.user_id(), "user-2");
    assert_eq!(member.invited_by_user_id(), Some(DEFAULT_LOCAL_USER_ID));
    assert_eq!(
        member.collaboration_level(),
        crate::session::CollaborationLevel::Private
    );
    assert!(session.has_member("user-2"));
    assert_eq!(session.invites()[0].used_count(), 1);

    let exhausted = service
        .join_session_invite(
            session.id(),
            invite.invite_id(),
            "user-3".to_string(),
            unix_epoch_ms(),
        )
        .expect_err("single-use invite should be exhausted");
    assert!(exhausted.to_string().contains("no uses remaining"));

    let (session, revoked) = service
        .revoke_session_invite(session.id(), invite.invite_id())
        .expect("invite should revoke");
    assert!(revoked.is_revoked());
    assert!(session
        .invite(invite.invite_id())
        .is_some_and(|invite| invite.is_revoked()));
}

#[test]
fn normalizes_aliases_and_resolves_ids_and_aliases() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(
            CreateSessionRequest::new("workspace-1", "worktree-1").with_alias(" Feature_Main "),
        )
        .expect("session should be created");

    assert_eq!(created.alias(), Some("feature_main"));
    assert_eq!(
        service
            .resolve_session_ref(created.id(), Some("workspace-1"))
            .expect("full id should resolve")
            .id(),
        created.id()
    );
    assert_eq!(
        service
            .resolve_session_ref(&created.id()[..8], Some("workspace-1"))
            .expect("id prefix should resolve")
            .id(),
        created.id()
    );
    assert_eq!(
        service
            .resolve_session_ref("feature_main", Some("workspace-1"))
            .expect("alias should resolve")
            .id(),
        created.id()
    );
    assert_eq!(
        service
            .resolve_session_ref("feature", Some("workspace-1"))
            .expect("alias prefix should resolve")
            .id(),
        created.id()
    );
}

#[test]
fn rejects_duplicate_alias_on_create_and_on_assignment() {
    eprintln!("case rejects_duplicate_alias_in_same_workspace");
    {
        let mut service = SessionService::new(&test_config());
        let first = service
            .create_session(
                CreateSessionRequest::new("workspace-1", "worktree-1").with_alias("main"),
            )
            .expect("first session should be created");

        let error = service
            .create_session(
                CreateSessionRequest::new("workspace-1", "worktree-2").with_alias("MAIN"),
            )
            .expect_err("duplicate alias should be rejected");

        match error {
            DaemonError::SessionAliasConflict {
                workspace_id,
                alias,
                session_id,
            } => {
                assert_eq!(workspace_id, "workspace-1");
                assert_eq!(alias, "main");
                assert_eq!(session_id, first.id());
            }
            other => panic!("unexpected error: {other}"),
        }
    }
    eprintln!("case rejects_duplicate_session_alias_on_assignment");
    {
        let mut service = SessionService::new(&test_config());
        service
            .create_session(
                CreateSessionRequest::new("workspace-1", "worktree-1").with_alias("main"),
            )
            .expect("first session should be created");
        let second = service
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-2"))
            .expect("second session should be created");

        let error = service
            .assign_session_alias(second.id(), "MAIN".to_string())
            .expect_err("duplicate alias should be rejected");

        match error {
            DaemonError::SessionAliasConflict {
                workspace_id,
                alias,
                session_id,
            } => {
                assert_eq!(workspace_id, "workspace-1");
                assert_eq!(alias, "main");
                assert!(!session_id.is_empty());
            }
            other => panic!("unexpected error: {other}"),
        }
    }
}

#[test]
fn assigns_and_normalizes_aliases_of_existing_sessions() {
    eprintln!("case can_assign_alias_to_existing_session");
    {
        let mut service = SessionService::new(&test_config());
        let session = service
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should be created");

        let updated = service
            .assign_session_alias(session.id(), "dev_env".to_string())
            .expect("alias should be assigned");

        assert_eq!(updated.alias(), Some("dev_env"));
        assert_eq!(
            service
                .resolve_session_ref("dev_env", Some("workspace-1"))
                .expect("alias should resolve")
                .id(),
            session.id()
        );
    }
    eprintln!("case normalizes_aliases_when_assigned");
    {
        let mut service = SessionService::new(&test_config());
        let session = service
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should be created");

        let updated = service
            .assign_session_alias(session.id(), " Feature Main ".to_string())
            .expect("alias should be assigned");

        assert_eq!(updated.alias(), Some("feature_main"));
    }
}

#[test]
fn delete_session_removes_it_from_registry() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let project_id = created.project_id().to_string();

    let deleted = service
        .delete_session(created.id())
        .expect("session should delete");

    assert_eq!(deleted.id(), created.id());
    assert!(matches!(
        service.get_session(created.id()),
        Err(DaemonError::SessionNotFound { .. })
    ));
    assert!(service.list_sessions().is_empty());
    assert!(service.get_project(&project_id).is_err());
    assert!(service
        .list_projects(DEFAULT_LOCAL_USER_ID, true)
        .is_empty());
}

#[test]
fn room_environment_lifetime_is_owned_by_session() {
    let mut service = SessionService::new(&test_config());
    let room = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("Room should be created");
    let environment = service
        .create_room_environment(
            room.id(),
            "environment-1",
            CanonicalViewport::new(1280, 800, 1, 1280, 800).unwrap(),
        )
        .expect("Room should acquire its Environment");
    assert_eq!(environment.session_id, room.id());

    service
        .delete_session(room.id())
        .expect("Room should be deleted");
    assert_eq!(
        service
            .room_environment_snapshot(room.id())
            .expect_err("deleting the Room must retire its Environment"),
        EnvironmentError::EnvironmentNotFound {
            session_id: room.id().to_string(),
        }
    );
}

#[test]
fn delete_session_keeps_project_until_last_visible_session_is_deleted() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("first session should be created");
    let second = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-2"))
        .expect("second session should be created");
    assert_eq!(first.project_id(), second.project_id());
    let project_id = first.project_id().to_string();

    service
        .delete_session(first.id())
        .expect("first session should delete");
    assert!(service.get_project(&project_id).is_ok());

    service
        .delete_session(second.id())
        .expect("second session should delete");
    assert!(service.get_project(&project_id).is_err());
}

#[test]
fn kernel_restart_reconciliation_clears_restored_attachments() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    session.add_attachment("attachment-1");
    session.add_attachment("attachment-2");
    session.activate_prompt(crate::session::PromptQueueItem::new(
        "prompt-restart",
        "attachment-1",
        "agent-1",
        "recover me",
        crate::session::PromptStatus::Running,
    ));

    let reconciliation = session.reconcile_after_kernel_restart();
    service.restore_session(session.clone());

    assert_eq!(reconciliation.cleared_attachment_count, 2);
    assert_eq!(reconciliation.recoverable_prompt_count, 1);
    assert_eq!(reconciliation.interrupted_prompt_count, 0);
    assert!(reconciliation.changed());
    let restored = service
        .get_session(session.id())
        .expect("session should still exist");
    assert!(restored.attachment_ids().is_empty());
    assert_eq!(
        restored
            .active_prompt_for_agent("agent-1")
            .map(|prompt| prompt.id()),
        Some("prompt-restart")
    );

    let mut shutdown = restored;
    let shutdown_reconciliation = shutdown.interrupt_runtime_for_shutdown();
    assert_eq!(shutdown_reconciliation.interrupted_prompt_count, 1);
    assert!(shutdown.active_prompt_for_agent("agent-1").is_none());
}

#[test]
fn kernel_restart_reconciliation_stops_created_workflow_without_durable_prompt() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow = WorkflowDefinition::new("workflow-stale", Some("stale".to_string()));
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    session.create_workflow_run(WorkflowRun::new(
        "run-stale",
        "workflow-stale",
        endpoint.id(),
        node.id(),
        Some("stale prompt".to_string()),
        None,
        vec![WorkflowNodeRun::new(
            "node-run-stale",
            node.id(),
            "agent-1",
            1,
            WorkflowNodeRunStatus::Ready,
        )],
        Vec::new(),
    ));

    let reconciliation = session.reconcile_after_kernel_restart();

    assert_eq!(reconciliation.stopped_workflow_run_count, 1);
    let run = session
        .workflow_run("run-stale")
        .expect("stale workflow run should remain inspectable");
    assert_eq!(run.status(), WorkflowRunStatus::Stopped);
    assert_eq!(run.node_runs()[0].status(), WorkflowNodeRunStatus::Stopped);
}

#[test]
fn kernel_restart_reconciliation_stops_non_terminal_workflows_without_durable_prompt() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow = WorkflowDefinition::new(
        "workflow-running-orphan",
        Some("running orphan".to_string()),
    );
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let fanout_node = workflow.add_node(WorkflowNodeDefinition::new("node-2", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    let mut workflow_run = WorkflowRun::new(
        "run-running-orphan",
        "workflow-running-orphan",
        endpoint.id(),
        node.id(),
        Some("orphaned prompt".to_string()),
        None,
        vec![
            WorkflowNodeRun::new(
                "node-run-running-orphan",
                node.id(),
                "agent-1",
                1,
                WorkflowNodeRunStatus::Running,
            ),
            WorkflowNodeRun::new(
                "node-run-running-orphan-fanout",
                fanout_node.id(),
                "agent-1",
                1,
                WorkflowNodeRunStatus::Ready,
            ),
        ],
        Vec::new(),
    );
    let node_run = workflow_run
        .node_run_mut("node-run-running-orphan")
        .expect("node run should exist");
    node_run.set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
        "workflow-ack:node-run-running-orphan",
        "orphaned prompt".to_string(),
        None,
        None,
    )));
    node_run
        .turn_envelope_mut()
        .expect("turn envelope should exist")
        .mark_dispatched();
    node_run
        .turn_envelope_mut()
        .expect("turn envelope should exist")
        .mark_acknowledged();
    let fanout_node_run = workflow_run
        .node_run_mut("node-run-running-orphan-fanout")
        .expect("fan-out node run should exist");
    fanout_node_run.set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
        "workflow-ack:node-run-running-orphan-fanout",
        "fan-out orphaned prompt".to_string(),
        None,
        None,
    )));
    workflow_run.set_status(WorkflowRunStatus::Running);
    session.create_workflow_run(workflow_run);
    let mut waiting_workflow_run = WorkflowRun::new(
        "run-waiting-orphan",
        "workflow-running-orphan",
        endpoint.id(),
        node.id(),
        Some("prepared handoff".to_string()),
        None,
        vec![WorkflowNodeRun::new(
            "node-run-waiting-orphan",
            node.id(),
            "agent-1",
            1,
            WorkflowNodeRunStatus::Ready,
        )],
        Vec::new(),
    );
    waiting_workflow_run
        .node_run_mut("node-run-waiting-orphan")
        .expect("waiting node run should exist")
        .set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
            "workflow-ack:node-run-waiting-orphan",
            "prepared handoff".to_string(),
            None,
            None,
        )));
    waiting_workflow_run.clear_active_node_run();
    waiting_workflow_run.set_status(WorkflowRunStatus::Waiting);
    session.create_workflow_run(waiting_workflow_run);
    session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
        crate::session::WorkflowQueuedPromptInput {
            id: "queued-after-orphan".to_string(),
            queue_id: "default".to_string(),
            workflow_id: "workflow-running-orphan".to_string(),
            endpoint_id: endpoint.id().to_string(),
            prompt: Some("queued after orphan".to_string()),
            publication_invocation: None,
            source: crate::session::WorkflowQueuedPromptSource::Event,
            schedule_id: None,
        },
    ));

    let reconciliation = session.reconcile_after_kernel_restart();

    assert_eq!(reconciliation.stopped_workflow_run_count, 2);
    let run = session
        .workflow_run("run-running-orphan")
        .expect("orphaned workflow run should remain inspectable");
    assert_eq!(run.status(), WorkflowRunStatus::Stopped);
    assert!(run.active_node_run_id().is_none());
    assert_eq!(run.node_runs()[0].status(), WorkflowNodeRunStatus::Stopped);
    assert_eq!(
        run.node_runs()[0]
            .turn_envelope()
            .expect("turn envelope should exist")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Cancelled
    );
    assert_eq!(run.node_runs()[1].status(), WorkflowNodeRunStatus::Stopped);
    assert_eq!(
        run.node_runs()[1]
            .turn_envelope()
            .expect("fan-out turn envelope should exist")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Cancelled
    );
    assert!(!session.has_active_session_task());
    assert_eq!(
        session
            .pop_next_workflow_queued_prompt()
            .expect("queue should be released after orphan cleanup")
            .id(),
        "queued-after-orphan"
    );
    let waiting_run = session
        .workflow_run("run-waiting-orphan")
        .expect("waiting orphan should remain inspectable");
    assert_eq!(waiting_run.status(), WorkflowRunStatus::Stopped);
    assert_eq!(
        waiting_run.node_runs()[0].status(),
        WorkflowNodeRunStatus::Stopped
    );
}

#[test]
fn live_reconciliation_stops_orphaned_running_workflow_before_queue_advancement() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow =
        WorkflowDefinition::new("workflow-live-orphan", Some("live orphan".to_string()));
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    let mut workflow_run = WorkflowRun::new(
        "run-live-orphan",
        "workflow-live-orphan",
        endpoint.id(),
        node.id(),
        Some("orphaned live prompt".to_string()),
        None,
        vec![WorkflowNodeRun::new(
            "node-run-live-orphan",
            node.id(),
            "agent-1",
            1,
            WorkflowNodeRunStatus::Running,
        )],
        Vec::new(),
    );
    workflow_run
        .node_run_mut("node-run-live-orphan")
        .expect("node run should exist")
        .set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
            "workflow-live-ack",
            "orphaned live prompt".to_string(),
            None,
            None,
        )));
    workflow_run.set_status(WorkflowRunStatus::Running);
    session.create_workflow_run(workflow_run);
    session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
        crate::session::WorkflowQueuedPromptInput {
            id: "queued-behind-live-orphan".to_string(),
            queue_id: "default".to_string(),
            workflow_id: "workflow-live-orphan".to_string(),
            endpoint_id: endpoint.id().to_string(),
            prompt: Some("queued prompt".to_string()),
            publication_invocation: None,
            source: crate::session::WorkflowQueuedPromptSource::Event,
            schedule_id: None,
        },
    ));

    assert!(session.has_active_session_task());
    // Provider settlement removes the active prompt before its asynchronous
    // post-processing completes. Live reconciliation must leave that run
    // alone during the transition, otherwise it can release a real queue head.
    assert!(session.mark_workflow_run_settling("run-live-orphan"));
    assert!(session.mark_workflow_run_settling("run-live-orphan"));
    assert_eq!(
        session.reconcile_live_orphaned_workflow_runs(u64::MAX, 5_000),
        0
    );
    assert_eq!(
        session
            .workflow_run("run-live-orphan")
            .expect("settling run should remain inspectable")
            .status(),
        WorkflowRunStatus::Running
    );
    session.clear_workflow_run_settling("run-live-orphan");
    assert_eq!(
        session.reconcile_live_orphaned_workflow_runs(u64::MAX, 5_000),
        0
    );
    session.clear_workflow_run_settling("run-live-orphan");
    let reconciled = session.reconcile_live_orphaned_workflow_runs(u64::MAX, 5_000);

    assert_eq!(reconciled, 1);
    assert!(!session.has_active_session_task());
    let run = session
        .workflow_run("run-live-orphan")
        .expect("orphaned run should remain inspectable");
    assert_eq!(run.status(), WorkflowRunStatus::Stopped);
    assert_eq!(run.node_runs()[0].status(), WorkflowNodeRunStatus::Stopped);
    assert_eq!(
        run.node_runs()[0]
            .turn_envelope()
            .expect("turn envelope should exist")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Cancelled
    );
    assert_eq!(
        session
            .pop_next_workflow_queued_prompt()
            .expect("queue should advance after live orphan cleanup")
            .id(),
        "queued-behind-live-orphan"
    );
}

#[test]
fn removing_workflow_purges_only_its_queues_and_queued_prompts() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut removed_workflow =
        WorkflowDefinition::new("workflow-removed", Some("removed".to_string()));
    let removed_node = removed_workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let removed_endpoint = removed_workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        removed_node.id(),
    ));
    let mut retained_workflow =
        WorkflowDefinition::new("workflow-retained", Some("retained".to_string()));
    let retained_node =
        retained_workflow.add_node(WorkflowNodeDefinition::new("node-2", "agent-2"));
    let retained_endpoint = retained_workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-2",
        Some("entry".to_string()),
        retained_node.id(),
    ));
    session.create_workflow(removed_workflow);
    session.create_workflow(retained_workflow);
    session.add_workflow_prompt_queue(crate::session::WorkflowPromptQueueDefinition::new(
        "queue-removed",
        "workflow-removed",
        "notifications",
        0,
    ));
    session.add_workflow_prompt_queue(crate::session::WorkflowPromptQueueDefinition::new(
        "queue-retained",
        "workflow-retained",
        "notifications",
        0,
    ));
    session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
        crate::session::WorkflowQueuedPromptInput {
            id: "queued-removed".to_string(),
            queue_id: "queue-removed".to_string(),
            workflow_id: "workflow-removed".to_string(),
            endpoint_id: removed_endpoint.id().to_string(),
            prompt: Some("remove me".to_string()),
            publication_invocation: None,
            source: crate::session::WorkflowQueuedPromptSource::Event,
            schedule_id: None,
        },
    ));
    session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
        crate::session::WorkflowQueuedPromptInput {
            id: "queued-retained".to_string(),
            queue_id: "queue-retained".to_string(),
            workflow_id: "workflow-retained".to_string(),
            endpoint_id: retained_endpoint.id().to_string(),
            prompt: Some("keep me".to_string()),
            publication_invocation: None,
            source: crate::session::WorkflowQueuedPromptSource::Event,
            schedule_id: None,
        },
    ));

    session
        .remove_workflow("workflow-removed")
        .expect("removed workflow should exist");

    assert!(session.workflow("workflow-removed").is_none());
    assert!(session
        .workflow_prompt_queues()
        .iter()
        .all(|queue| queue.workflow_id() != "workflow-removed"));
    assert_eq!(
        session
            .workflow_queued_prompts()
            .iter()
            .map(|prompt| prompt.id())
            .collect::<Vec<_>>(),
        vec!["queued-retained"]
    );
    assert!(session
        .workflow_prompt_queues()
        .iter()
        .any(|queue| queue.workflow_id() == "workflow-retained"));
}

#[test]
fn replacing_publication_runtime_workflows_purges_old_queue_ownership_immediately() {
    let mut service = SessionService::new(&test_config());
    let runtime_session = service
        .create_session(
            CreateSessionRequest::new("publication-workspace", "publication-worktree")
                .with_hidden(true),
        )
        .expect("publication runtime session should be created");
    let mut old_workflow = WorkflowDefinition::new("workflow-old", Some("old".to_string()));
    let old_node = old_workflow.add_node(WorkflowNodeDefinition::new("old-node", "agent-old"));
    let old_endpoint = old_workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "old-endpoint",
        Some("entry".to_string()),
        old_node.id(),
    ));
    let old_queue = crate::session::WorkflowPromptQueueDefinition::new(
        "workflow-old:notifications",
        old_workflow.id(),
        "notifications",
        0,
    );
    {
        let session = service
            .get_session_mut_for_operation(runtime_session.id(), "test publication replacement")
            .expect("runtime session should be mutable");
        session.create_workflow(old_workflow.clone());
        session.add_workflow_prompt_queue(old_queue.clone());
        session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
            crate::session::WorkflowQueuedPromptInput {
                id: "queued-old-publication".to_string(),
                queue_id: old_queue.id().to_string(),
                workflow_id: old_workflow.id().to_string(),
                endpoint_id: old_endpoint.id().to_string(),
                prompt: Some("must not appear in replacement".to_string()),
                publication_invocation: None,
                source: crate::session::WorkflowQueuedPromptSource::Event,
                schedule_id: None,
            },
        ));
    }

    let mut new_workflow = WorkflowDefinition::new("workflow-new", Some("new".to_string()));
    let new_node = new_workflow.add_node(WorkflowNodeDefinition::new("new-node", "agent-new"));
    new_workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "new-endpoint",
        Some("entry".to_string()),
        new_node.id(),
    ));
    let replaced = service
        .replace_publication_runtime_workflows(
            runtime_session.id(),
            vec![new_workflow.clone()],
            vec![crate::session::WorkflowPromptQueueDefinition::default_queue(new_workflow.id())],
            Vec::new(),
        )
        .expect("publication runtime replacement should succeed");

    assert_eq!(
        replaced
            .workflow_queued_prompts()
            .iter()
            .map(|prompt| prompt.id())
            .collect::<Vec<_>>(),
        Vec::<&str>::new()
    );
    assert!(replaced.workflow("workflow-old").is_none());
    assert!(replaced
        .workflow_prompt_queues()
        .iter()
        .all(|queue| { queue.workflow_id() == "workflow-new" }));
}

#[test]
fn restart_reconciliation_drops_queued_prompt_with_missing_workflow_ownership() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow = WorkflowDefinition::new("workflow-owned", Some("owned".to_string()));
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
        crate::session::WorkflowQueuedPromptInput {
            id: "queued-missing-owner".to_string(),
            queue_id: "workflow-owned:removed-queue".to_string(),
            workflow_id: "workflow-owned".to_string(),
            endpoint_id: endpoint.id().to_string(),
            prompt: Some("stale queue record".to_string()),
            publication_invocation: None,
            source: crate::session::WorkflowQueuedPromptSource::Event,
            schedule_id: None,
        },
    ));

    let reconciliation = session.reconcile_after_kernel_restart();

    assert_eq!(reconciliation.removed_orphaned_workflow_prompt_count, 1);
    assert!(session.workflow_queued_prompts().is_empty());
}

#[test]
fn kernel_restart_reconciliation_repairs_dispatched_workflow_prompt_projection() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow =
        WorkflowDefinition::new("workflow-dispatch-repair", Some("repair".to_string()));
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    let mut workflow_run = WorkflowRun::new(
        "run-dispatch-repair",
        "workflow-dispatch-repair",
        endpoint.id(),
        node.id(),
        Some("repair prompt".to_string()),
        None,
        vec![WorkflowNodeRun::new(
            "node-run-dispatch-repair",
            node.id(),
            "agent-1",
            1,
            WorkflowNodeRunStatus::Ready,
        )],
        Vec::new(),
    );
    workflow_run
        .node_run_mut("node-run-dispatch-repair")
        .expect("node run should exist")
        .set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
            "workflow-ack:node-run-dispatch-repair",
            "repair prompt".to_string(),
            None,
            None,
        )));
    session.create_workflow_run(workflow_run);
    session.activate_prompt(
        crate::session::PromptQueueItem::new(
            "prompt-dispatch-repair",
            "attachment-1",
            "agent-1",
            "repair prompt",
            crate::session::PromptStatus::Dispatching,
        )
        .with_workflow_context("run-dispatch-repair", "node-run-dispatch-repair"),
    );

    let reconciliation = session.reconcile_after_kernel_restart();

    assert_eq!(reconciliation.repaired_workflow_prompt_count, 1);
    let run = session
        .workflow_run("run-dispatch-repair")
        .expect("workflow run should remain inspectable");
    assert_eq!(run.status(), WorkflowRunStatus::Running);
    assert_eq!(run.active_node_run_id(), Some("node-run-dispatch-repair"));
    let node_run = run.node_runs().first().expect("node run should exist");
    assert_eq!(node_run.status(), WorkflowNodeRunStatus::Running);
    assert_eq!(
        node_run
            .turn_envelope()
            .expect("turn envelope should exist")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Dispatched
    );
}

#[test]
fn kernel_restart_reconciliation_does_not_resurrect_failed_workflow_prompt() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow =
        WorkflowDefinition::new("workflow-failed-repair", Some("failed".to_string()));
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    let mut workflow_run = WorkflowRun::new(
        "run-failed-repair",
        "workflow-failed-repair",
        endpoint.id(),
        node.id(),
        Some("failed prompt".to_string()),
        None,
        vec![WorkflowNodeRun::new(
            "node-run-failed-repair",
            node.id(),
            "agent-1",
            1,
            WorkflowNodeRunStatus::Ready,
        )],
        Vec::new(),
    );
    let node_run = workflow_run
        .node_run_mut("node-run-failed-repair")
        .expect("node run should exist");
    node_run.set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
        "workflow-ack:node-run-failed-repair",
        "failed prompt".to_string(),
        None,
        None,
    )));
    node_run.set_status(WorkflowNodeRunStatus::Failed);
    node_run
        .turn_envelope_mut()
        .expect("turn envelope should exist")
        .mark_failed();
    workflow_run.set_status(WorkflowRunStatus::Failed);
    session.create_workflow_run(workflow_run);
    session.activate_prompt(
        crate::session::PromptQueueItem::new(
            "prompt-failed-repair",
            "attachment-1",
            "agent-1",
            "failed prompt",
            crate::session::PromptStatus::Running,
        )
        .with_workflow_context("run-failed-repair", "node-run-failed-repair"),
    );

    let reconciliation = session.reconcile_after_kernel_restart();

    assert_eq!(reconciliation.repaired_workflow_prompt_count, 0);
    let run = session
        .workflow_run("run-failed-repair")
        .expect("workflow run should remain inspectable");
    assert_eq!(run.status(), WorkflowRunStatus::Failed);
    assert_eq!(run.node_runs()[0].status(), WorkflowNodeRunStatus::Failed);
    assert_eq!(
        run.node_runs()[0]
            .turn_envelope()
            .expect("turn envelope should exist")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Failed
    );
}

#[test]
fn kernel_restart_reconciliation_clears_stopped_workflow_prompt() {
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let mut workflow =
        WorkflowDefinition::new("workflow-stopped-prompt", Some("stopped".to_string()));
    let node = workflow.add_node(WorkflowNodeDefinition::new("node-1", "agent-1"));
    let endpoint = workflow.add_endpoint(WorkflowEndpointDefinition::new(
        "endpoint-1",
        Some("entry".to_string()),
        node.id(),
    ));
    session.create_workflow(workflow);
    let mut workflow_run = WorkflowRun::new(
        "run-stopped-prompt",
        "workflow-stopped-prompt",
        endpoint.id(),
        node.id(),
        Some("stopped prompt".to_string()),
        None,
        vec![WorkflowNodeRun::new(
            "node-run-stopped-prompt",
            node.id(),
            "agent-1",
            1,
            WorkflowNodeRunStatus::Stopped,
        )],
        Vec::new(),
    );
    workflow_run.set_status(WorkflowRunStatus::Stopped);
    session.create_workflow_run(workflow_run);
    session.activate_prompt(
        crate::session::PromptQueueItem::new(
            "prompt-stopped-prompt",
            "attachment-1",
            "agent-1",
            "stopped prompt",
            crate::session::PromptStatus::Running,
        )
        .with_workflow_context("run-stopped-prompt", "node-run-stopped-prompt"),
    );

    let reconciliation = session.reconcile_after_kernel_restart();

    assert_eq!(reconciliation.removed_terminal_workflow_prompt_count, 1);
    assert!(session
        .prompt_states()
        .get("agent-1")
        .and_then(|state| state.active_prompt())
        .is_none());
    assert_eq!(
        session
            .workflow_run("run-stopped-prompt")
            .expect("workflow run should remain inspectable")
            .status(),
        WorkflowRunStatus::Stopped
    );
}

#[test]
fn prompt_queue_starts_then_queues_then_advances() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    service
        .add_attachment_to_session(created.id(), "attachment-1", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");
    service
        .add_attachment_to_session(created.id(), "attachment-2", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");

    let (_, first) = service
        .submit_prompt(
            created.id(),
            "attachment-1",
            "agent-1",
            "first prompt",
            Vec::new(),
        )
        .expect("first prompt should start");
    let (_, second) = service
        .submit_prompt(
            created.id(),
            "attachment-2",
            "agent-1",
            "second prompt",
            Vec::new(),
        )
        .expect("second prompt should queue");

    match first {
        PromptSubmissionOutcome::Started { prompt } => assert_eq!(prompt.id(), "prompt-1"),
        _ => panic!("expected running prompt"),
    }
    match second {
        PromptSubmissionOutcome::Queued { prompt } => assert_eq!(prompt.id(), "prompt-2"),
        _ => panic!("expected queued prompt"),
    }

    assert_eq!(
        service
            .get_session(created.id())
            .expect("session should exist")
            .scheduler_state(),
        SchedulerState::Waiting
    );
    let serialized = serde_json::to_value(
        service
            .get_session(created.id())
            .expect("session should exist"),
    )
    .expect("session should serialize");
    assert!(serialized.get("prompt_runtime").is_none());
    assert!(serialized.get("prompt_states").is_some());
    assert!(serialized.get("active_prompt").is_some());
    assert!(serialized.get("queued_prompts").is_some());
    assert!(serialized.get("scheduler_state").is_some());

    let (_session, completed) = service
        .complete_active_prompt(created.id(), "agent-1")
        .expect("active prompt should complete");
    assert_eq!(completed.id(), "prompt-1");
    let (session, started_next) = service
        .activate_next_queued_prompt(created.id(), "agent-1")
        .expect("next prompt should activate");
    assert_eq!(
        started_next.expect("next prompt should start").id(),
        "prompt-2"
    );
    assert_eq!(
        session.active_prompt().expect("active prompt exists").id(),
        "prompt-2"
    );
    assert_eq!(session.scheduler_state(), SchedulerState::Running);
}

#[test]
fn activating_expected_queued_prompt_validates_queue_front() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    service
        .add_attachment_to_session(created.id(), "attachment-1", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");
    service
        .add_attachment_to_session(created.id(), "attachment-2", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");
    service
        .submit_prompt(
            created.id(),
            "attachment-1",
            "agent-1",
            "first prompt",
            Vec::new(),
        )
        .expect("first prompt should start");
    service
        .submit_prompt(
            created.id(),
            "attachment-2",
            "agent-1",
            "second prompt",
            Vec::new(),
        )
        .expect("second prompt should queue");
    service
        .complete_active_prompt(created.id(), "agent-1")
        .expect("active prompt should complete");

    let error = service
        .activate_expected_next_queued_prompt(created.id(), "agent-1", "prompt-mismatch")
        .expect_err("mismatched expected prompt should fail");
    match error {
        DaemonError::LocalTransport { operation, message } => {
            assert_eq!(operation, "activate expected queued prompt");
            assert!(message.contains("prompt-mismatch"));
            assert!(message.contains("prompt-2"));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let (session, started_next) = service
        .activate_expected_next_queued_prompt(created.id(), "agent-1", "prompt-2")
        .expect("matching expected prompt should activate");
    assert_eq!(
        started_next.expect("next prompt should start").id(),
        "prompt-2"
    );
    assert_eq!(
        session.active_prompt().expect("active prompt exists").id(),
        "prompt-2"
    );
}

#[test]
fn config_updates_are_versioned() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    service
        .add_attachment_to_session(created.id(), "attachment-1", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");

    let mut changes = BTreeMap::new();
    changes.insert("theme".to_string(), "compact".to_string());
    let (_, config) = service
        .update_config(created.id(), "attachment-1", changes, false)
        .expect("config should update");

    assert_eq!(config.version(), 1);
    assert_eq!(
        config.values().get("theme").map(String::as_str),
        Some("compact")
    );
    assert_eq!(config.updated_by_attachment_id(), Some("attachment-1"));
}

#[test]
fn config_update_idle_admission_is_not_owned_by_session_service() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    service
        .add_attachment_to_session(created.id(), "attachment-1", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");
    service
        .submit_prompt(
            created.id(),
            "attachment-1",
            "agent-1",
            "first prompt",
            Vec::new(),
        )
        .expect("prompt should start");

    let (_session, config) = service
        .update_config(created.id(), "attachment-1", BTreeMap::new(), true)
        .expect("low-level session service should not own prompt-state admission");

    assert_eq!(config.version(), 1);
}

#[test]
fn detaching_an_attachment_keeps_its_active_prompt_running() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    service
        .add_attachment_to_session(created.id(), "attachment-1", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");

    let (_, outcome) = service
        .submit_prompt(
            created.id(),
            "attachment-1",
            "agent-1",
            "background prompt",
            Vec::new(),
        )
        .expect("prompt should start");
    let prompt_id = match outcome {
        PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
        other => panic!("expected running prompt, got {other:?}"),
    };

    let session = service
        .remove_attachment_from_session(created.id(), "attachment-1")
        .expect("detach should succeed");
    assert!(session.attachment_ids().is_empty());
    assert_eq!(
        session.active_prompt().map(|prompt| prompt.id()),
        Some(prompt_id.as_str())
    );
    assert_eq!(session.scheduler_state(), SchedulerState::Running);
}

#[test]
fn detaching_an_attachment_keeps_its_queued_prompts() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    service
        .add_attachment_to_session(created.id(), "attachment-1", DEFAULT_LOCAL_USER_ID)
        .expect("attachment should be added");

    let (_, active) = service
        .submit_prompt(
            created.id(),
            "attachment-1",
            "agent-1",
            "active prompt",
            Vec::new(),
        )
        .expect("active prompt should start");
    assert!(matches!(active, PromptSubmissionOutcome::Started { .. }));
    let (_, queued) = service
        .submit_prompt(
            created.id(),
            "attachment-1",
            "agent-1",
            "queued prompt",
            Vec::new(),
        )
        .expect("second prompt should queue");
    let queued_prompt_id = match queued {
        PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        other => panic!("expected queued prompt, got {other:?}"),
    };

    let session = service
        .remove_attachment_from_session(created.id(), "attachment-1")
        .expect("detach should succeed");
    assert_eq!(session.queued_prompts().len(), 1);
    assert_eq!(session.queued_prompts()[0].id(), queued_prompt_id);
    assert_eq!(session.queued_prompts()[0].prompt(), "queued prompt");
}

#[test]
fn project_names_are_unique_for_an_owner_across_workspaces() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(
            CreateSessionRequest::new("/workspace/main", "worktree-main")
                .with_default_project_name_hint(Some("mgutierrez09/chariox".to_string())),
        )
        .expect("first default project should be created");
    let second = service
        .create_session(
            CreateSessionRequest::new("/workspace/codex-worktree", "worktree-codex")
                .with_default_project_name_hint(Some("mgutierrez09/chariox".to_string())),
        )
        .expect("second default project should be created");

    assert_eq!(
        service
            .get_project(first.project_id())
            .expect("first project should exist")
            .name(),
        "mgutierrez09/chariox"
    );
    assert_eq!(
        service
            .get_project(second.project_id())
            .expect("second project should exist")
            .name(),
        "mgutierrez09/chariox (2)"
    );

    let first_named = service
        .create_session(
            CreateSessionRequest::new("/workspace/main", "worktree-named-1")
                .with_project_selection(SessionProjectSelection::New { name: None }),
        )
        .expect("first named project should be created");
    let second_named = service
        .create_session(
            CreateSessionRequest::new("/workspace/codex-worktree", "worktree-named-2")
                .with_project_selection(SessionProjectSelection::New { name: None }),
        )
        .expect("second named project should be created");

    assert_eq!(
        service
            .get_project(first_named.project_id())
            .expect("first named project should exist")
            .name(),
        "Project-1"
    );
    assert_eq!(
        service
            .get_project(second_named.project_id())
            .expect("second named project should exist")
            .name(),
        "Project-2"
    );
}

#[test]
fn legacy_project_workspace_is_normalized_when_restored() {
    let project = RuntimeProject::new(
        "legacy-project",
        DEFAULT_LOCAL_USER_ID,
        "/workspace/legacy",
        "Legacy",
        RuntimeProjectKind::Named,
    );
    let mut value = serde_json::to_value(project).expect("project should serialize");
    value
        .as_object_mut()
        .expect("project should serialize as an object")
        .remove("workspace_ids");
    let legacy: RuntimeProject =
        serde_json::from_value(value).expect("legacy project should deserialize");

    assert_eq!(legacy.workspace_ids(), &["/workspace/legacy"]);

    let mut service = SessionService::new(&test_config());
    service.restore_projects(vec![legacy]);
    let restored = service
        .get_project("legacy-project")
        .expect("restored project should exist");
    assert_eq!(
        serde_json::to_value(restored)
            .expect("restored project should serialize")
            .get("workspace_ids"),
        Some(&serde_json::json!(["/workspace/legacy"]))
    );
}

#[test]
fn project_supporting_workspace_can_be_selected_as_session_primary() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(
            CreateSessionRequest::new("/workspace/primary", "worktree-primary")
                .with_project_selection(SessionProjectSelection::New { name: None }),
        )
        .expect("named project session should be created");
    let project = service
        .update_project_workspaces(
            first.project_id(),
            vec![
                "/workspace/primary".to_string(),
                "/workspace/supporting".to_string(),
            ],
            DEFAULT_LOCAL_USER_ID,
        )
        .expect("supporting Workspace should be added");
    assert_eq!(
        project.workspace_ids(),
        &["/workspace/primary", "/workspace/supporting"]
    );

    let supporting = service
        .create_session(
            CreateSessionRequest::new("/workspace/supporting", "worktree-supporting")
                .with_project_selection(SessionProjectSelection::Existing {
                    project_id: first.project_id().to_string(),
                }),
        )
        .expect("supporting Workspace should be eligible as the session primary");

    assert_eq!(supporting.project_id(), first.project_id());
    assert_eq!(supporting.workspace_id(), "/workspace/supporting");
    assert_eq!(supporting.worktree_id(), "worktree-supporting");
}

#[test]
fn project_workspace_updates_validate_membership_and_preserve_order() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(
            CreateSessionRequest::new("/workspace/primary", "worktree-primary")
                .with_project_selection(SessionProjectSelection::New { name: None }),
        )
        .expect("named project session should be created");

    let updated = service
        .update_project_workspaces(
            session.project_id(),
            vec![
                "/workspace/supporting".to_string(),
                "/workspace/primary".to_string(),
            ],
            DEFAULT_LOCAL_USER_ID,
        )
        .expect("Workspace order should update");
    assert_eq!(
        updated.workspace_ids(),
        &["/workspace/supporting", "/workspace/primary"]
    );
    assert_eq!(updated.workspace_id(), "/workspace/supporting");

    let duplicate = service
        .update_project_workspaces(
            session.project_id(),
            vec![
                "/workspace/primary".to_string(),
                "/workspace/primary".to_string(),
            ],
            DEFAULT_LOCAL_USER_ID,
        )
        .expect_err("duplicate Workspaces should be rejected");
    assert!(duplicate.to_string().contains("is duplicated"));

    let empty = service
        .update_project_workspaces(session.project_id(), Vec::new(), DEFAULT_LOCAL_USER_ID)
        .expect("MP-08 / MP-10 / MP-11: a named Project may have no folders");
    assert!(empty.workspace_ids().is_empty());
    assert_eq!(empty.workspace_id(), "");

    let too_many = service
        .update_project_workspaces(
            session.project_id(),
            (0..33).map(|index| format!("/workspace/{index}")).collect(),
            DEFAULT_LOCAL_USER_ID,
        )
        .expect_err("oversized Projects should be rejected");
    assert!(too_many.to_string().contains("at most 32 Workspaces"));

    let reduced = service
        .update_project_workspaces(
            session.project_id(),
            vec!["/workspace/supporting".to_string()],
            DEFAULT_LOCAL_USER_ID,
        )
        .expect("Project defaults should be reducible independently of historical sessions");
    assert_eq!(reduced.workspace_ids(), &["/workspace/supporting"]);
    assert_eq!(
        service
            .get_session(session.id())
            .expect("existing session should remain")
            .workspace_id(),
        "/workspace/primary"
    );
}

#[test]
fn default_project_workspace_membership_is_immutable() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(CreateSessionRequest::new(
            "/workspace/default",
            "worktree-default",
        ))
        .expect("default project session should be created");

    let error = service
        .update_project_workspaces(
            session.project_id(),
            vec![
                "/workspace/default".to_string(),
                "/workspace/supporting".to_string(),
            ],
            DEFAULT_LOCAL_USER_ID,
        )
        .expect_err("automatic default Projects must retain their Workspace identity");

    assert!(error
        .to_string()
        .contains("has immutable Workspace membership"));
    assert_eq!(
        service
            .get_project(session.project_id())
            .expect("default project should remain")
            .workspace_ids(),
        &["/workspace/default"]
    );
}

#[test]
fn default_project_workspace_migration_merges_a_linked_worktree_project() {
    let mut service = SessionService::new(&test_config());
    let main = service
        .create_session(
            CreateSessionRequest::new("/workspace/main", "/workspace/main")
                .with_alias("main-session")
                .with_default_project_name_hint(Some("mgutierrez09/chariox".to_string())),
        )
        .expect("main session should be created");
    let linked = service
        .create_session(
            CreateSessionRequest::new("/workspace/linked", "/workspace/linked")
                .with_alias("event-first-wave-live")
                .with_default_project_name_hint(Some("mgutierrez09/chariox".to_string())),
        )
        .expect("linked-worktree session should be created");
    assert_ne!(linked.project_id(), main.project_id());
    let replaced_project_ids = BTreeSet::from([linked.project_id().to_string()]);

    let migrated = service
        .migrate_default_project_workspace(
            linked.id(),
            main.workspace_id(),
            Some("mgutierrez09/chariox"),
            &replaced_project_ids,
        )
        .expect("migration should succeed")
        .expect("linked-worktree session should migrate");

    assert_eq!(migrated.workspace_id(), main.workspace_id());
    assert_eq!(migrated.worktree_id(), linked.worktree_id());
    assert_eq!(migrated.project_id(), main.project_id());
    assert_eq!(migrated.alias(), Some("event-first-wave-live"));
    let removed = service.remove_projects_without_visible_sessions().unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].id(), linked.project_id());
    assert_eq!(service.durable_projects().len(), 1);
}

#[test]
fn project_rename_rejects_an_owner_name_collision_case_insensitively() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(
            CreateSessionRequest::new("/workspace/main", "worktree-main")
                .with_default_project_name_hint(Some("mgutierrez09/chariox".to_string())),
        )
        .expect("first project should be created");
    let second = service
        .create_session(
            CreateSessionRequest::new("/workspace/worktree", "worktree-second")
                .with_default_project_name_hint(Some("different".to_string())),
        )
        .expect("second project should be created");

    let error = service
        .rename_project(
            second.project_id(),
            " MGUTIERREZ09/CHARIOX ".to_string(),
            DEFAULT_LOCAL_USER_ID,
        )
        .expect_err("duplicate project name should be rejected");

    assert!(
        error
            .to_string()
            .contains("project name `MGUTIERREZ09/CHARIOX` already exists"),
        "unexpected error: {error}"
    );
    assert_eq!(
        service
            .get_project(first.project_id())
            .expect("first project should remain")
            .name(),
        "mgutierrez09/chariox"
    );
}

#[test]
fn legacy_duplicate_project_names_keep_the_most_populated_project_canonical() {
    let mut service = SessionService::new(&test_config());
    let main_project = RuntimeProject::new(
        "project-main",
        DEFAULT_LOCAL_USER_ID,
        "/workspace/main",
        "mgutierrez09/chariox",
        RuntimeProjectKind::Default,
    );
    let worktree_project = RuntimeProject::new(
        "project-worktree",
        DEFAULT_LOCAL_USER_ID,
        "/workspace/worktree",
        "mgutierrez09/chariox",
        RuntimeProjectKind::Default,
    );
    service.restore_projects(vec![main_project.clone(), worktree_project.clone()]);

    for (session_id, project) in [
        ("main-session-1", &main_project),
        ("main-session-2", &main_project),
        ("worktree-session", &worktree_project),
    ] {
        let session = RuntimeSession::new(
            session_id,
            crate::session::ProjectId::new(project.id()).unwrap(),
            Some(session_id.to_string()),
            project.workspace_id(),
            project.workspace_id(),
            "machine-test",
            "daemon-test",
        );
        service.restore_session(session);
    }

    let renamed = service.reconcile_duplicate_project_names();
    assert_eq!(renamed.len(), 1);
    assert_eq!(renamed[0].id(), worktree_project.id());
    assert_eq!(renamed[0].name(), "mgutierrez09/chariox (2)");
    assert_eq!(
        service
            .get_project(main_project.id())
            .expect("main project should remain canonical")
            .name(),
        "mgutierrez09/chariox"
    );
    assert!(service.reconcile_duplicate_project_names().is_empty());

    let mut restarted = SessionService::new(&test_config());
    restarted.restore_projects(service.durable_projects());
    assert!(restarted.reconcile_duplicate_project_names().is_empty());
    assert_eq!(
        restarted
            .get_project(worktree_project.id())
            .expect("disambiguated project should survive restart")
            .name(),
        "mgutierrez09/chariox (2)"
    );
}

#[test]
fn borrowed_session_scans_preserve_durable_and_retry_scope() {
    let mut service = SessionService::new(&test_config());
    let ended = service
        .create_session(CreateSessionRequest::new("/repo", "worktree-1"))
        .unwrap();
    service.end_session(ended.id()).unwrap();
    let hidden = service
        .create_session(CreateSessionRequest::new("/repo", "worktree-1").with_hidden(true))
        .unwrap();
    let ephemeral = service
        .create_ephemeral_session(
            CreateSessionRequest::new("/repo", "worktree-1").with_hidden(true),
        )
        .unwrap();

    let durable_ids = service
        .durable_session_refs()
        .map(|session| session.id().to_string())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        durable_ids,
        BTreeSet::from([ended.id().to_string(), hidden.id().to_string()])
    );
    let retry_ids = service
        .non_ended_session_refs()
        .map(|session| session.id().to_string())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        retry_ids,
        BTreeSet::from([hidden.id().to_string(), ephemeral.id().to_string()])
    );
}

#[test]
fn card_rules_cold_restart_discards_saved_presentations() {
    use crate::session::{RuntimeInteraction, RuntimeInteractionChoice};
    let mut service = SessionService::new(&test_config());
    let mut session = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("create session");
    let decision = RuntimeInteraction::for_kernel_operation(
        "kernel-decision",
        "install-app",
        "Install App?",
        "Reviewed release",
        vec![RuntimeInteractionChoice::new(
            "deny", "Cancel", "deny", None,
        )],
    );
    let agent_approval = RuntimeInteraction::new(
        "agent-approval",
        "agent-1",
        crate::session::RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Command approval required".into()),
        "Read public source",
        vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
        None,
        None,
        None,
    );
    session.add_interaction_fixture(decision.clone());
    session.add_interaction_fixture(agent_approval);
    for (id, title) in [
        ("work-blocked-old-attempt-2", "Agent needs your action"),
        ("work-blocked-answered-question-3", "Question"),
    ] {
        session.add_interaction_fixture(RuntimeInteraction::for_kernel_operation(
            id,
            id,
            title,
            "Saved without a live responder",
            vec![RuntimeInteractionChoice::new(
                "cancel", "Dismiss", "cancel", None,
            )],
        ));
    }
    let persisted = serde_json::to_value(&session).expect("persist actual session shape");
    let mut restored: RuntimeSession = serde_json::from_value(persisted).expect("restore session");
    assert_eq!(restored.active_interactions().len(), 4);
    let reconciliation = restored.reconcile_after_kernel_restart();
    assert!(
        restored.active_interaction_for_agent("agent-1").is_none(),
        "a restored agent approval with no receiver still blocks Vault management"
    );
    assert!(restored.active_interactions().is_empty());
    assert!(
        reconciliation.changed(),
        "interaction cleanup must be saved even without a run or attachment"
    );
    assert!(
        !restored.reconcile_after_kernel_restart().changed(),
        "restart cleanup is idempotent"
    );
}

#[test]
fn mp08_owner15_project_pins_enforce_owner_and_survive_durable_restore() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(CreateSessionRequest::new("/workspace/pin", "main"))
        .unwrap();
    assert!(service
        .set_project_pinned(session.project_id(), true, "other-user")
        .is_err());
    let pinned = service
        .set_project_pinned(session.project_id(), true, DEFAULT_LOCAL_USER_ID)
        .unwrap();
    assert!(pinned.pinned());
    let serialized = serde_json::to_vec(&service.durable_projects()).unwrap();
    let mut restored = SessionService::new(&test_config());
    restored.restore_projects(serde_json::from_slice(&serialized).unwrap());
    assert!(restored.get_project(session.project_id()).unwrap().pinned());
    assert!(!restored
        .set_project_pinned(session.project_id(), false, DEFAULT_LOCAL_USER_ID)
        .unwrap()
        .pinned());
}

#[test]
fn mp08_owner19_named_project_creation_and_cross_workspace_assignment() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(
            CreateSessionRequest::new("/workspace/a", "a").with_project_selection(
                SessionProjectSelection::New {
                    name: Some(" Release ".into()),
                },
            ),
        )
        .unwrap();
    assert_eq!(
        service.get_project(first.project_id()).unwrap().name(),
        "Release"
    );
    let second = service
        .create_session(
            CreateSessionRequest::new("/workspace/b", "b").with_project_selection(
                SessionProjectSelection::Existing {
                    project_id: first.project_id().into(),
                },
            ),
        )
        .unwrap();
    assert_eq!(first.project_id(), second.project_id());
    assert!(service
        .get_project(first.project_id())
        .unwrap()
        .contains_workspace("/workspace/b"));
    assert!(service
        .create_session(
            CreateSessionRequest::new("/workspace/c", "c").with_project_selection(
                SessionProjectSelection::New {
                    name: Some("release".into())
                }
            )
        )
        .is_err());
}

#[test]
fn mp08_owner19_automatic_assignment_keeps_workspace_membership_bound() {
    let mut service = SessionService::new(&test_config());
    let first = service
        .create_session(
            CreateSessionRequest::new("/workspace/0", "0").with_project_selection(
                SessionProjectSelection::New {
                    name: Some("Bounded".into()),
                },
            ),
        )
        .unwrap();
    let existing = |index: usize| {
        CreateSessionRequest::new(format!("/workspace/{index}"), "w").with_project_selection(
            SessionProjectSelection::Existing {
                project_id: first.project_id().into(),
            },
        )
    };
    for index in 1..32 {
        service.create_session(existing(index)).unwrap();
    }
    assert_eq!(
        service
            .get_project(first.project_id())
            .unwrap()
            .workspace_ids()
            .len(),
        32
    );
    assert!(service.create_session(existing(32)).is_err());
    assert_eq!(
        service
            .get_project(first.project_id())
            .unwrap()
            .workspace_ids()
            .len(),
        32
    );
}

#[test]
fn every_session_created_through_create_session_has_a_project_id() {
    let mut service = SessionService::new(&test_config());
    let visible = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("visible Room should be created");
    let hidden = service
        .create_session(CreateSessionRequest::new("workspace-2", "worktree-2").with_hidden(true))
        .expect("hidden backing Room should be created");

    assert!(!visible.project_id().is_empty());
    assert!(
        !hidden.project_id().is_empty(),
        "a hidden backing Room is created with its own scope id, not an empty one"
    );
    assert_ne!(visible.project_id(), hidden.project_id());
}

#[test]
fn a_stored_session_needs_a_non_empty_project_id() {
    let mut service = SessionService::new(&test_config());
    let created = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let stored = serde_json::to_value(&created).expect("session should encode");

    let mut missing = stored.clone();
    missing.as_object_mut().unwrap().remove("project_id");
    let mut empty = stored;
    empty["project_id"] = serde_json::json!("");

    assert!(serde_json::from_value::<RuntimeSession>(missing).is_err());
    assert!(serde_json::from_value::<RuntimeSession>(empty).is_err());
}

#[test]
fn resolve_session_ref_for_delete_resolves_live_hidden_session_by_exact_id_only() {
    let mut service = SessionService::new(&test_config());
    let visible = service
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1").with_alias("main"))
        .expect("visible session should be created");
    let hidden = service
        .create_session(
            CreateSessionRequest::new("workspace-1", "worktree-2")
                .with_hidden(true)
                .with_alias("hidden-live"),
        )
        .expect("hidden session should be created");

    assert!(matches!(
        service.resolve_session_ref(hidden.id(), Some("workspace-1")),
        Err(DaemonError::SessionNotFound { .. })
    ));
    assert!(matches!(
        service.resolve_session_ref_for_delete("hidden-live", Some("workspace-1")),
        Err(DaemonError::SessionNotFound { .. })
    ));
    assert!(matches!(
        service.resolve_session_ref_for_delete(&hidden.id()[..14], Some("workspace-1")),
        Err(DaemonError::SessionNotFound { .. })
    ));

    let resolved = service
        .resolve_session_ref_for_delete(&format!("  {}  ", hidden.id().to_uppercase()), None)
        .expect("live hidden session should resolve for delete by exact id");
    assert_eq!(resolved.id(), hidden.id());
    assert!(resolved.is_hidden());
    assert_ne!(resolved.status(), SessionStatus::Ended);

    let visible_resolved = service
        .resolve_session_ref_for_delete("main", Some("workspace-1"))
        .expect("visible session should still resolve by alias");
    assert_eq!(visible_resolved.id(), visible.id());

    assert!(matches!(
        service.resolve_session_ref_for_delete("nonexistent-id", None),
        Err(DaemonError::SessionNotFound { .. })
    ));
    assert!(matches!(
        service.resolve_session_ref_for_delete("   ", None),
        Err(DaemonError::SessionNotFound { .. })
    ));
}
