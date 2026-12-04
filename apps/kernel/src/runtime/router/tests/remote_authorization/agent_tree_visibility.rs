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
