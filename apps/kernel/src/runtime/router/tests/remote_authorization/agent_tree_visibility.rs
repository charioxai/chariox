// MP-08 / MP-09 / MP-10 / MP-11: ListDescendants follows the room's collaboration levels, like the
// session projection: a Private collaborator sees nothing of another user's sub-agents, a
// Transparent one sees them without provider and model, a Full one and the owner see everything.
use super::historical_workflows::terminal_command;
use super::*;
use crate::local::{AgentTree, ListDescendantsRequest};

struct Room {
    router: CommandRouter,
    app: Arc<Mutex<DaemonApp>>,
    session_id: String,
    root: String,
    child: String,
    grandchild: String,
}

fn invite(
    app: &mut DaemonApp,
    session_id: &str,
    user: &str,
    level: crate::session::CollaborationLevel,
) {
    let (_, invite) = app
        .sessions_mut()
        .create_session_invite(
            session_id,
            format!("invite-{user}"),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
            Some(1),
            level,
        )
        .expect("invite should be created");
    app.sessions_mut()
        .join_session_invite(session_id, invite.invite_id(), user.to_string(), 1)
        .expect("user should join session");
}

fn room(label: &str) -> (Room, crate::test_support::TestWorktree) {
    room_on(label, DaemonConfig::for_tests())
}

fn room_on(label: &str, config: DaemonConfig) -> (Room, crate::test_support::TestWorktree) {
    use crate::session::CollaborationLevel::{Full, Private, Transparent};
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let session = app
        .sessions_mut()
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    invite(&mut app, &session_id, "private-user", Private);
    invite(&mut app, &session_id, "transparent-user", Transparent);
    invite(&mut app, &session_id, "full-user", Full);
    let mut spawn = |alias: &str, parent: Option<&str>| {
        let mut request = CreateAgentRequest::new(&session_id, "dev-stub")
            .with_alias(alias)
            .with_model("secret-model");
        if let Some(parent) = parent {
            request = request.with_parent_agent_id(parent);
        }
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(request)
            .expect("agent should spawn")
            .id()
            .to_string()
    };
    let root = spawn("tree-root", None);
    let child = spawn("tree-child", Some(&root));
    let grandchild = spawn("tree-grandchild", Some(&child));
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    (
        Room {
            router,
            app,
            session_id,
            root,
            child,
            grandchild,
        },
        worktree,
    )
}

/// The node ids, sorted: siblings created in the same millisecond have no fixed order.
fn sorted_ids(tree: &AgentTree) -> Vec<&str> {
    let mut ids = tree
        .nodes
        .iter()
        .map(|node| node.agent_id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids
}

fn both(room: &Room) -> Vec<&str> {
    let mut ids = vec![room.child.as_str(), room.grandchild.as_str()];
    ids.sort_unstable();
    ids
}

async fn descendants(room: &Room, user: &str) -> AgentTree {
    read_descendants(room, user, remote_command_for_request).await
}

/// The enrolled owner reaches its pre-enrollment room through its terminal.
async fn terminal_descendants(room: &Room, user: &str) -> AgentTree {
    read_descendants(room, user, terminal_command).await
}

async fn read_descendants(
    room: &Room,
    user: &str,
    command_for: fn(&LocalDaemonRequest, Option<&str>) -> KernelCommand,
) -> AgentTree {
    let request = LocalDaemonRequest::ListDescendants(ListDescendantsRequest {
        session_id: room.session_id.clone(),
        agent_id: room.root.clone(),
    });
    match room
        .router
        .dispatch(command_for(&request, Some(user)), request)
        .await
        .expect("a room member reads the tree")
    {
        LocalDaemonResponse::AgentTree { tree } => tree,
        other => panic!("agent tree expected, got {other:?}"),
    }
}

#[test]
fn a_private_collaborator_reads_nothing_of_another_users_subtree() {
    run_remote_authorization_large_stack_test("tree-private", private_collaborator);
}

async fn private_collaborator() {
    let (room, _worktree) = room("tree-private");
    let tree = descendants(&room, "private-user").await;
    assert_eq!(tree.root, room.root);
    assert!(
        tree.nodes.is_empty(),
        "another user's sub-agents stay hidden: {:?}",
        tree.nodes
    );
    assert_eq!(tree.totals.live, 0);
    assert_eq!(tree.totals.running, 0);
    assert_eq!(tree.totals.needs_user, 0);
}

#[test]
fn a_transparent_collaborator_reads_the_tree_without_provider_and_model() {
    run_remote_authorization_large_stack_test("tree-transparent", transparent_collaborator);
}

async fn transparent_collaborator() {
    let (room, _worktree) = room("tree-transparent");
    let tree = descendants(&room, "transparent-user").await;
    assert_eq!(sorted_ids(&tree), both(&room));
    for node in &tree.nodes {
        assert_eq!(node.provider, "redacted");
        assert_eq!(node.model, None);
    }
}

#[test]
fn the_owner_and_a_full_collaborator_read_the_whole_tree() {
    run_remote_authorization_large_stack_test("tree-full", owner_and_full_collaborator);
}

async fn owner_and_full_collaborator() {
    let (room, _worktree) = room("tree-full");
    for user in [DEFAULT_LOCAL_USER_ID, "full-user"] {
        let tree = descendants(&room, user).await;
        assert_eq!(sorted_ids(&tree), both(&room), "{user}");
        for node in &tree.nodes {
            assert_eq!(node.provider, "dev-stub", "{user}");
            assert_eq!(node.model.as_deref(), Some("secret-model"), "{user}");
        }
        let grandchild = tree
            .nodes
            .iter()
            .find(|node| node.agent_id == room.grandchild);
        assert_eq!(
            grandchild.and_then(|node| node.parent_agent_id.as_deref()),
            Some(room.child.as_str()),
            "{user}"
        );
    }
}

#[test]
fn the_enrolled_owner_reads_the_whole_tree_of_a_room_made_before_enrollment() {
    run_remote_authorization_large_stack_test("tree-enrolled-owner", enrolled_owner);
}

/// The room, its owner and its agents keep `local`; the owner reaches it over the relay under
/// its Cloud identity and must read what `local` reads.
async fn enrolled_owner() {
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "kernel-owner".into(),
        realm_id: "test-realm".into(),
        ..Default::default()
    });
    let (room, _worktree) = room_on("tree-enrolled-owner", config);
    let as_local = terminal_descendants(&room, DEFAULT_LOCAL_USER_ID).await;
    let tree = terminal_descendants(&room, "kernel-owner").await;
    assert_eq!(sorted_ids(&tree), both(&room));
    assert_eq!(sorted_ids(&tree), sorted_ids(&as_local));
    assert_eq!(tree.totals, as_local.totals);
    for node in &tree.nodes {
        assert_eq!(node.provider, "dev-stub");
        assert_eq!(node.model.as_deref(), Some("secret-model"));
    }
}

#[test]
fn a_child_placed_in_a_room_the_collaborator_cannot_see_stays_out_of_its_waits() {
    run_remote_authorization_large_stack_test("tree-placed-child", placed_child_waits);
}

/// Places a running sub-agent of `parent` in `away` and returns its task.
fn place_running_child(app: &mut DaemonApp, away: &str, alias: &str, parent: &str) -> String {
    let child = crate::app::KernelSessionService::new(app)
        .spawn_agent(
            CreateAgentRequest::new(away, "dev-stub")
                .with_alias(alias)
                .with_parent_agent_id(parent),
        )
        .expect("the child is placed in the other room")
        .id()
        .to_string();
    let task = format!("{alias}-task");
    app.durable_state_store()
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: DEFAULT_LOCAL_USER_ID.into(),
            room: away.into(),
            agent: child,
            prompt: task.clone(),
            run: Some("run".into()),
            now: 1,
        })
        .unwrap();
    task
}

async fn session_state(
    room: &Room,
    user: &str,
) -> std::collections::BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity> {
    let request = LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
        session_id: room.session_id.clone(),
    });
    match room
        .router
        .dispatch(remote_command_for_request(&request, Some(user)), request)
        .await
        .expect("a room member reads the session state")
    {
        LocalDaemonResponse::SessionState { agent_activity, .. } => agent_activity,
        other => panic!("session state expected, got {other:?}"),
    }
}

/// Reviewer P1 (row 790): the room agent and its sub-agent each left a child running in a private
/// Room. A collaborator who reads them sees no node, alias or task of those children, in the tree,
/// the session state or the snapshot; their owner sees both waits.
async fn placed_child_waits() {
    let (room, worktree) = room("tree-placed-child");
    let (under_child, under_root) = {
        let mut app = room.app.lock().await;
        let away = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("the private room is created")
            .id()
            .to_string();
        (
            place_running_child(&mut app, &away, "away-under-child", &room.child),
            place_running_child(&mut app, &away, "away-under-root", &room.root),
        )
    };
    let names_a_placed_child = |text: &str| {
        text.contains("away-under") || text.contains(&under_child) || text.contains(&under_root)
    };

    let tree = descendants(&room, DEFAULT_LOCAL_USER_ID).await;
    let node = tree.nodes.iter().find(|node| node.agent_id == room.child);
    let waits = serde_json::to_string(&node.and_then(|node| node.liveness.as_ref())).unwrap();
    assert!(waits.contains("sub-agent away-under-child"), "{waits}");
    let activity = session_state(&room, DEFAULT_LOCAL_USER_ID).await;
    let waits = serde_json::to_string(&activity[&room.root].liveness).unwrap();
    assert!(waits.contains("sub-agent away-under-root"), "{waits}");

    for user in ["transparent-user", "full-user"] {
        let tree = descendants(&room, user).await;
        assert_eq!(sorted_ids(&tree), both(&room), "{user}");
        let text = serde_json::to_string(&tree).unwrap();
        assert!(!names_a_placed_child(&text), "{user}: {text}");
        let node = tree.nodes.iter().find(|node| node.agent_id == room.child);
        assert_eq!(node.and_then(|node| node.liveness.as_ref()), None, "{user}");

        let activity = session_state(&room, user).await;
        let text = serde_json::to_string(&activity).unwrap();
        assert!(!names_a_placed_child(&text), "{user}: {text}");
        // It still waits, on nothing this viewer may see.
        let root = &activity[&room.root];
        assert!(
            root.waiting && root.liveness.waiting_on.is_none(),
            "{user}: {root:?}"
        );

        let mut app = room.app.lock().await;
        let store = app.durable_state_store();
        let snapshot = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
            &mut app,
            &room.session_id,
            0,
        )
        .unwrap()
        .redacted_for_user(user, &store)
        .unwrap();
        let text = serde_json::to_string(&snapshot.agent_activity).unwrap();
        assert!(!names_a_placed_child(&text), "{user}: {text}");
    }
}

#[test]
fn a_sub_agents_command_held_for_memory_shows_in_tree_session_state_and_snapshot_by_visibility() {
    run_remote_authorization_large_stack_test(
        "tree-held-memory",
        sub_agent_command_held_visibility,
    );
}

async fn sub_agent_command_held_visibility() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    use crate::local::{AgentTreeState, StopSessionProcessesRequest};
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest};
    use crate::runtime::process_resources::{
        LaunchAdmission, ProcessControlTarget, SessionProcessOwner, SessionProcessState, WaitReason,
    };
    use crate::runtime::projection::AgentWaitKind;
    use crate::session::CollaborationLevel::{Full, Private, Transparent};
    use std::time::Duration;

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let worktree = crate::test_support::TestWorktree::new("tree-held-memory");
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let session_id = app
        .sessions_mut()
        .create_session(worktree.session_request())
        .expect("session should be created")
        .id()
        .to_string();
    invite(&mut app, &session_id, "private-user", Private);
    invite(&mut app, &session_id, "transparent-user", Transparent);
    invite(&mut app, &session_id, "full-user", Full);
    let root = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(&session_id, "dev-stub").with_alias("tree-root"))
        .expect("root should spawn")
        .id()
        .to_owned();
    let held_child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(&session_id, "dev-stub")
                .with_alias("worker-561")
                .with_execution_mode_override(AgentExecutionMode::Build)
                .with_permission_level_override(AgentPermissionLevel::Yolo),
        )
        .expect("held sub-agent should spawn")
        .id()
        .to_owned();
    app.agents()
        .set_parent_agent(&held_child, Some(crate::agent::AgentRef::local(&root)))
        .expect("parent edge");
    let launched = app
        .launch_provider(
            LaunchProviderRequest::new(
                &session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "room-model",
            )
            .with_agent_id(&held_child)
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo),
        )
        .expect("child provider run launches");
    app.update_provider_run_projection(launched);
    crate::test_support::admit_room_test_turn(&mut app, &session_id, &held_child);
    let run = app
        .providers()
        .get_run_for_agent(&session_id, &held_child)
        .expect("child provider run");
    let token = run
        .runtime_mcp_auth_token()
        .expect("child runtime mcp auth token")
        .to_owned();
    let run_id = run.id().to_owned();
    let session = app.sessions().get_session(&session_id).unwrap();
    let prompt_id = session
        .active_prompt_for_agent(&held_child)
        .expect("active child prompt")
        .id()
        .to_owned();
    let work_id = match app
        .durable_state_store()
        .agent_tasks(Some(&session_id), Some(&held_child))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == prompt_id)
    {
        Some(task) => task.task_id,
        None => {
            let Outcome::Task(task) = app
                .durable_state_store()
                .agent_lifecycle(Operation::Begin {
                    owner: DEFAULT_LOCAL_USER_ID.into(),
                    room: session_id.clone(),
                    agent: held_child.clone(),
                    prompt: prompt_id.clone(),
                    run: Some(run_id.clone()),
                    now: crate::session::unix_epoch_ms(),
                })
                .unwrap()
            else {
                panic!("child task required")
            };
            task.task_id
        }
    };
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let room = Room {
        router,
        app,
        session_id,
        root,
        child: held_child.clone(),
        grandchild: String::new(),
    };

    // Reserve more memory than any host has so the sub-agent's job is held for memory.
    let busy = LaunchAdmission::default()
        .reserve_with_memory(
            "row561-busy",
            &["cat".into()],
            worktree.path(),
            true,
            1u64 << 50,
        )
        .unwrap();
    let started = room
        .router
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.jobs.run",
            serde_json::json!({
                "work_id": work_id,
                "origin_prompt_id": prompt_id,
                "command": ["/bin/sleep", "120"],
                "needs": {"memory_gib": 1}
            }),
        )
        .await
        .expect("chariox.jobs.run answers");
    assert!(started.ok, "chariox.jobs.run failed: {}", started.payload);
    let job_id = started.payload["job_id"]
        .as_str()
        .expect("job_id")
        .to_owned();

    let state = room.router.runtime_state();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if state
                .session_jobs(&room.session_id)
                .iter()
                .any(|job| job.job_id == job_id && job.state == "queued")
                && state.session_processes(&room.session_id).iter().any(|row| {
                    row.owner == SessionProcessOwner::Agent(held_child.clone())
                        && matches!(row.state, SessionProcessState::Held(_))
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("sub-agent job must enter queued memory-held state");

    // Settle the child's turn so it sits waiting on the held job, matching the live scenario.
    {
        let mut app = room.app.lock().await;
        let _ = app.complete_active_prompt(&room.session_id, &held_child, Some(&run_id));
    }
    state
        .durable_state_store()
        .agent_lifecycle(Operation::Settle {
            room: room.session_id.clone(),
            agent: held_child.clone(),
            prompt: prompt_id.clone(),
            run: run_id,
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    // publish_changed_agent_trees must never block on the process registry, and stays rev-stable while held.
    {
        let _registry = crate::runtime::process_resources::hold_registry_for_test();
        state.publish_changed_agent_trees();
    }
    let first_rev = descendants(&room, DEFAULT_LOCAL_USER_ID).await.rev;
    state.publish_changed_agent_trees();
    let second_rev = descendants(&room, DEFAULT_LOCAL_USER_ID).await.rev;
    assert_eq!(first_rev, second_rev, "held tree rev must stay stable");

    let read_state = |user: &'static str| {
        let router = room.router.clone();
        let session_id = room.session_id.clone();
        async move {
            let request =
                LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
                    session_id,
                });
            match router
                .dispatch(remote_command_for_request(&request, Some(user)), request)
                .await
                .expect("a room member reads the session state")
            {
                LocalDaemonResponse::SessionState {
                    session,
                    processes,
                    jobs,
                    ..
                } => (session, processes, jobs),
                other => panic!("session state expected, got {other:?}"),
            }
        }
    };

    for user in [DEFAULT_LOCAL_USER_ID, "full-user", "transparent-user"] {
        let tree = descendants(&room, user).await;
        let node = tree
            .nodes
            .iter()
            .find(|node| node.agent_id == held_child)
            .unwrap_or_else(|| panic!("{user}: expected child node in {tree:?}"));
        assert_eq!(node.state, AgentTreeState::Waiting, "{user}: {node:?}");
        let waiting = node
            .liveness
            .as_ref()
            .and_then(|liveness| liveness.waiting_on.as_ref())
            .unwrap_or_else(|| panic!("{user}: expected waiting_on on child node: {node:?}"));
        assert_eq!(
            waiting.kind,
            AgentWaitKind::CommandHeld,
            "{user}: {waiting:?}"
        );
        assert_eq!(
            waiting.resource,
            Some(WaitReason::Memory),
            "{user}: {waiting:?}"
        );
        assert_eq!(waiting.detail, "/bin/sleep 120", "{user}: {waiting:?}");

        let (session, processes, jobs) = read_state(user).await;
        assert!(
            !session
                .agents()
                .iter()
                .any(|agent| agent.id() == held_child),
            "{user}: sub-agent must stay hidden from top-level session.agents()"
        );
        let held_proc = processes.iter().find(|row| {
            row.owner == SessionProcessOwner::Agent(held_child.clone())
                && matches!(
                    &row.state,
                    SessionProcessState::Held(wait)
                        if wait.reason == WaitReason::Memory
                            && wait.command_line == "/bin/sleep 120"
                )
        });
        assert!(
            held_proc.is_some(),
            "{user}: GetSessionState.processes missing held sub-agent command: {processes:?}"
        );
        assert!(
            jobs.iter()
                .any(|job| job.job_id == job_id && job.agent_id == held_child),
            "{user}: GetSessionState.jobs missing sub-agent job {job_id}: {jobs:?}"
        );

        let snapshot = state
            .session_snapshot_projection(&room.session_id, 0)
            .unwrap()
            .redacted_for_user(user, state.durable_state_store())
            .unwrap();
        assert!(
            snapshot.processes.iter().any(|row| {
                row.owner == SessionProcessOwner::Agent(held_child.clone())
                    && matches!(row.state, SessionProcessState::Held(_))
            }),
            "{user}: SessionSnapshotProjection.processes missing held sub-agent command: {:?}",
            snapshot.processes
        );
        assert!(
            snapshot
                .jobs
                .iter()
                .any(|job| job.job_id == job_id && job.agent_id == held_child),
            "{user}: SessionSnapshotProjection.jobs missing sub-agent job: {:?}",
            snapshot.jobs
        );
    }

    // A Private collaborator must not see another user's sub-agent or its held command/job anywhere.
    let private_tree = descendants(&room, "private-user").await;
    assert!(
        private_tree.nodes.is_empty(),
        "private-user must not see owner sub-agents: {:?}",
        private_tree.nodes
    );
    let (_, private_processes, private_jobs) = read_state("private-user").await;
    assert!(
        !private_processes
            .iter()
            .any(|row| row.owner == SessionProcessOwner::Agent(held_child.clone())),
        "private-user must not see owner sub-agent processes: {private_processes:?}"
    );
    assert!(
        !private_jobs
            .iter()
            .any(|job| job.job_id == job_id || job.agent_id == held_child),
        "private-user must not see owner sub-agent jobs: {private_jobs:?}"
    );
    let private_snapshot = state
        .session_snapshot_projection(&room.session_id, 0)
        .unwrap()
        .redacted_for_user("private-user", state.durable_state_store())
        .unwrap();
    assert!(
        !private_snapshot
            .processes
            .iter()
            .any(|row| row.owner == SessionProcessOwner::Agent(held_child.clone())),
        "private-user snapshot must not expose owner sub-agent processes: {:?}",
        private_snapshot.processes
    );
    assert!(
        !private_snapshot
            .jobs
            .iter()
            .any(|job| job.job_id == job_id || job.agent_id == held_child),
        "private-user snapshot must not expose owner sub-agent jobs: {:?}",
        private_snapshot.jobs
    );

    let stop = LocalDaemonRequest::StopSessionProcesses(StopSessionProcessesRequest {
        session_id: room.session_id.clone(),
        target: ProcessControlTarget::Process { process_id: job_id },
    });
    let _ = room
        .router
        .dispatch(
            remote_command_for_request(&stop, Some(DEFAULT_LOCAL_USER_ID)),
            stop,
        )
        .await;
    drop(busy);
}

#[test]
fn a_bound_child_gone_with_its_room_stays_out_of_a_collaborators_waits_before_sweep() {
    run_remote_authorization_large_stack_test(
        "tree-placed-child-teardown",
        placed_child_waits_after_room_teardown,
    );
}

/// Reviewer P2 on #1857 (row 790): each parent yields on a bound cross-Room delegation to a child
/// placed in a private Room. After the children finish and record their outcomes, the private Room
/// ends through the real router before the sweep replays those results. Reading the parent through
/// the real authorization paths must still show the wait to the owner while hiding both the child
/// ID and the child work/task ID from Transparent and Full collaborators in tree, session state,
/// and snapshot activity.
async fn placed_child_waits_after_room_teardown() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome, Registration};

    let (room, worktree) = room("tree-placed-child-teardown");
    let (away, under_child_id, under_child_task, under_root_id, under_root_task) = {
        let mut app = room.app.lock().await;
        let away = app
            .sessions_mut()
            .create_session(worktree.session_request().with_alias("private-away"))
            .expect("the private room is created")
            .id()
            .to_string();
        let store = app.durable_state_store();
        let mut bind_placed_child = |parent: &str, alias: &str, suffix: &str| {
            let child_id = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&away, "dev-stub")
                        .with_alias(alias)
                        .with_parent_agent_id(parent),
                )
                .expect("the child is placed in the private room")
                .id()
                .to_string();
            let parent_task = format!("parent-task-{suffix}");
            let child_task = format!("child-task-{suffix}");
            let obligation_id = format!("delegate-{suffix}");
            let reg_id = format!("reg-{suffix}");
            store
                .agent_lifecycle(Operation::Begin {
                    owner: DEFAULT_LOCAL_USER_ID.into(),
                    room: room.session_id.clone(),
                    agent: parent.into(),
                    prompt: parent_task.clone(),
                    run: Some("parent-run".into()),
                    now: 1,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::RegisterObligation {
                    owner: DEFAULT_LOCAL_USER_ID.into(),
                    room: room.session_id.clone(),
                    agent: parent.into(),
                    prompt: parent_task.clone(),
                    run: Some("parent-run".into()),
                    id: obligation_id.clone(),
                    kind: "delegate".into(),
                    resource: Some(child_id.clone()),
                    now: 1,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::DispatchReceipt {
                    id: obligation_id.clone(),
                    accepted: true,
                    resource: Some(child_id.clone()),
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Subscribe {
                    task: parent_task.clone(),
                    prompt: parent_task.clone(),
                    registration: Registration {
                        id: reg_id.clone(),
                        task_id: parent_task.clone(),
                        source_id: child_id.clone(),
                        obligation_id: Some(obligation_id),
                        source_cursor: 0,
                        live: true,
                        peer: false,
                    },
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Begin {
                    owner: DEFAULT_LOCAL_USER_ID.into(),
                    room: away.clone(),
                    agent: child_id.clone(),
                    prompt: child_task.clone(),
                    run: Some("child-run".into()),
                    now: 1,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::BindCrossRoomDelegate {
                    parent_task: parent_task.clone(),
                    child_task: child_task.clone(),
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Yield {
                    task: parent_task.clone(),
                    prompt: parent_task.clone(),
                    registrations: vec![reg_id],
                    cursor: 0,
                    deadline: Some(60_000),
                    reason: "placed child result".into(),
                    now: 2,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Settle {
                    room: room.session_id.clone(),
                    agent: parent.into(),
                    prompt: parent_task,
                    run: "parent-run".into(),
                    has_answer: true,
                    cancelled: false,
                    now: 3,
                })
                .unwrap();
            let Outcome::Settled { task, .. } = store
                .agent_lifecycle(Operation::Settle {
                    room: away.clone(),
                    agent: child_id.clone(),
                    prompt: child_task.clone(),
                    run: "child-run".into(),
                    has_answer: true,
                    cancelled: false,
                    now: 4,
                })
                .unwrap()
            else {
                panic!("child task should settle");
            };
            assert_eq!(task.state, ExecutionState::Done);
            store
                .agent_lifecycle(Operation::SourceOutcome {
                    now: 5,
                    public_answer: Some(serde_json::json!({
                        "work_id": child_task,
                        "agent_id": child_id,
                        "excerpt": "private room result",
                    })),
                    room: away.clone(),
                    source: child_task.clone(),
                    occurrence: format!("task-terminal-{child_task}"),
                    success: true,
                })
                .unwrap();
            (child_id, child_task)
        };
        let (under_child_id, under_child_task) =
            bind_placed_child(&room.child, "away-under-child", "under-child");
        let (under_root_id, under_root_task) =
            bind_placed_child(&room.root, "away-under-root", "under-root");
        (
            away,
            under_child_id,
            under_child_task,
            under_root_id,
            under_root_task,
        )
    };

    // End the child's private Room through the real router before any lifecycle sweep runs.
    let end_request = LocalDaemonRequest::EndSession(crate::local::EndSessionRequest {
        session_id: away.clone(),
    });
    let ended = room
        .router
        .dispatch(
            remote_command_for_request(&end_request, Some(DEFAULT_LOCAL_USER_ID)),
            end_request,
        )
        .await
        .expect("owner can end the private child room");
    assert!(
        matches!(ended, LocalDaemonResponse::SessionEnded { .. }),
        "expected SessionEnded, got {ended:?}"
    );
    {
        let app = room.app.lock().await;
        assert!(
            app.agents().get_agent(&under_child_id).is_err(),
            "ending the private room removes the placed child under room.child"
        );
        assert!(
            app.agents().get_agent(&under_root_id).is_err(),
            "ending the private room removes the placed child under room.root"
        );
    }

    let leaks_hidden_child = |text: &str| {
        text.contains("away-under")
            || text.contains(&under_child_id)
            || text.contains(&under_root_id)
            || text.contains(&under_child_task)
            || text.contains(&under_root_task)
    };

    // The owner still sees both live bound waits before the sweep replays the outcomes.
    let owner_tree = descendants(&room, DEFAULT_LOCAL_USER_ID).await;
    let owner_child_node = owner_tree
        .nodes
        .iter()
        .find(|node| node.agent_id == room.child);
    let owner_child_wait =
        serde_json::to_string(&owner_child_node.and_then(|node| node.liveness.as_ref())).unwrap();
    assert!(
        owner_child_wait.contains(&under_child_task),
        "owner should still see the bound wait on room.child: {owner_child_wait}"
    );
    let owner_activity = session_state(&room, DEFAULT_LOCAL_USER_ID).await;
    let owner_root_wait = serde_json::to_string(&owner_activity[&room.root].liveness).unwrap();
    assert!(
        owner_root_wait.contains(&under_root_task),
        "owner should still see the bound wait on room.root: {owner_root_wait}"
    );

    // Transparent and Full collaborators see neither the child ID nor the work/task ID.
    for user in ["transparent-user", "full-user"] {
        let tree = descendants(&room, user).await;
        assert_eq!(sorted_ids(&tree), both(&room), "{user}");
        let tree_text = serde_json::to_string(&tree).unwrap();
        assert!(!leaks_hidden_child(&tree_text), "{user}: {tree_text}");
        let child_node = tree.nodes.iter().find(|node| node.agent_id == room.child);
        assert_eq!(
            child_node.and_then(|node| node.liveness.as_ref()),
            None,
            "{user}"
        );

        let activity = session_state(&room, user).await;
        let activity_text = serde_json::to_string(&activity).unwrap();
        assert!(
            !leaks_hidden_child(&activity_text),
            "{user}: {activity_text}"
        );
        // `room.root` may still show its visible same-Room sub-agent `tree-child`, never the
        // vanished private-Room child or its task. `room.child` is a sub-agent (checked via the
        // tree above) and is not exposed in freeform session state.
        assert_eq!(
            activity[&room.root]
                .liveness
                .waiting_on
                .as_ref()
                .map(|wait| wait.detail.as_str()),
            Some("sub-agent tree-child"),
            "{user}: {:?}",
            activity[&room.root]
        );
        assert!(
            !activity.contains_key(&room.child),
            "{user}: sub-agent activity is omitted from freeform session state: {activity:?}"
        );

        let mut app = room.app.lock().await;
        let store = app.durable_state_store();
        let snapshot = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
            &mut app,
            &room.session_id,
            0,
        )
        .unwrap()
        .redacted_for_user(user, &store)
        .unwrap();
        let snapshot_text = serde_json::to_string(&snapshot.agent_activity).unwrap();
        assert!(
            !leaks_hidden_child(&snapshot_text),
            "{user}: {snapshot_text}"
        );
    }
}
