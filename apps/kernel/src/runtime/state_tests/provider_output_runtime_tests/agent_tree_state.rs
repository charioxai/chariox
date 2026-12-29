//! A4: the tree a client reads follows the sub-agents' turns: state, outcome and a
//! revision that moves exactly when the read differs, announced once to followers.
use super::child_finished::{family, team, team_with, Team};
use crate::durable_state::agent_lifecycle::outside::Mutation;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};
use crate::local::{
    AgentTree, AgentTreeState, ListDescendantsRequest, LocalDaemonResponse, OutsideEventValue,
};
use crate::provider::TurnOutcomeKind;

const USER: &str = crate::session::DEFAULT_LOCAL_USER_ID;

#[tokio::test]
async fn a_restarted_tree_counts_the_same_live_turns_as_agent_activity() {
    use crate::agent::{AgentState, CreateAgentRequest};
    use crate::app::{DaemonApp, KernelSessionService};
    use crate::test_support::{admit_room_test_turn, TestWorktree};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    let worktree = TestWorktree::new("tree-restart-activity");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (room, parent, working, processing, live) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, parent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let mut spawn = |alias| {
            let child = KernelSessionService::new(&mut app)
                .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias(alias))
                .unwrap();
            app.agents()
                .set_parent_agent(child.id(), Some(crate::agent::AgentRef::local(parent.id())))
                .unwrap();
            child.id().to_owned()
        };
        let working = spawn("was-working");
        let processing = spawn("was-processing");
        let live = spawn("new-turn");
        app.agents()
            .set_agent_state(&working, AgentState::Working)
            .unwrap();
        app.agents()
            .set_agent_processing(&processing, true)
            .unwrap();
        app.save_durable_state_snapshot().unwrap();
        (
            session.id().to_owned(),
            parent.id().to_owned(),
            working,
            processing,
            live,
        )
    };

    let mut app = DaemonApp::bootstrap(config).unwrap();
    admit_room_test_turn(&mut app, &room, &live);
    let app = Arc::new(Mutex::new(app));
    let runtime = super::owned_runtime_state(&app).await;
    let session = runtime.owned.session_store.get_session(&room).unwrap();
    let activity = runtime.agent_activity_for_session(&session);
    let LocalDaemonResponse::AgentTree { tree } = runtime
        .list_descendants(
            USER,
            ListDescendantsRequest {
                session_id: room,
                agent_id: parent,
            },
        )
        .unwrap()
    else {
        panic!("expected the restarted agent tree");
    };

    let results = [&working, &processing, &live].map(|id| {
        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == id)
            .unwrap();
        let row = tree.nodes.iter().find(|row| &row.agent_id == id).unwrap();
        let listed = crate::runtime::room_list_activity::room_list_agent_activity_summary(
            &session, agent, USER,
        );
        (row.state, listed.working, activity[id].busy)
    });
    assert_eq!(
        results,
        [
            (AgentTreeState::Idle, false, false),
            (AgentTreeState::Idle, false, false),
            (AgentTreeState::Running, true, true),
        ]
    );
    assert_eq!(tree.totals.running, 1);
}

fn read(team: &Team) -> AgentTree {
    let request = ListDescendantsRequest {
        session_id: team.room.clone(),
        agent_id: team.parent.clone(),
    };
    match team.runtime.list_descendants(USER, request).unwrap() {
        LocalDaemonResponse::AgentTree { tree } => tree,
        other => panic!("agent tree expected, got {other:?}"),
    }
}

fn follow(team: &Team) {
    let store = &team.runtime.owned.durable_state_store;
    store
        .outside_mutate(Mutation::Subscribe {
            id: "tree-follow".into(),
            home: true,
            targets: vec![crate::local::EventTarget {
                kernel: "tree-test".into(),
                session_id: team.room.clone(),
                agent_id: None,
            }],
            baseline: vec![],
            open_decisions: vec![],
        })
        .unwrap();
    store
        .outside_mutate(Mutation::Identity {
            kernel: "tree-test".into(),
            machine: "tree-test".into(),
        })
        .unwrap();
}

fn tree_events(team: &Team) -> Vec<(String, u64)> {
    team.runtime
        .owned
        .durable_state_store
        .outside_list("tree-follow", None, 100)
        .unwrap()
        .unwrap()
        .events
        .into_iter()
        .filter_map(|event| match event.value {
            OutsideEventValue::AgentTree { root, rev } => Some((root, rev)),
            _ => None,
        })
        .collect()
}

// MP-08/MP-09/MP-10/MP-11 A4: a working turn is running with no outcome; a finished one is idle with how it ended.
#[tokio::test]
async fn a_node_runs_without_an_outcome_and_finishes_with_one() {
    let working = team_with("tree-working", None, true).await;
    let node = &read(&working).nodes[0];
    assert_eq!(node.state, AgentTreeState::Running);
    assert!(node.outcome.is_none(), "{:?}", node.outcome);

    let done = team("tree-done", false, true).await;
    let node = &read(&done).nodes[0];
    assert_eq!(node.state, AgentTreeState::Idle);
    assert_eq!(node.outcome, Some(TurnOutcomeKind::Completed));

    let cancelled = team("tree-cancelled", true, true).await;
    let node = &read(&cancelled).nodes[0];
    assert_eq!(node.state, AgentTreeState::Idle);
    assert_eq!(node.outcome, Some(TurnOutcomeKind::Cancelled));
}

// A turn blocked on its owner is waiting; the user holds nothing of it on the node.
#[tokio::test]
async fn a_blocked_turn_is_waiting() {
    let team = team_with("tree-blocked", None, true).await;
    let store = &team.runtime.owned.durable_state_store;
    let Outcome::Task(blocked) = store
        .agent_lifecycle(Operation::Block {
            task: team.task.task_id.clone(),
            prompt: team.child_prompt.id().into(),
            reason: "needs the owner".into(),
        })
        .unwrap()
    else {
        panic!("blocked")
    };
    assert_eq!(
        blocked.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked
    );
    assert_eq!(read(&team).nodes[0].state, AgentTreeState::Waiting);
}

// The revision stays while the read is the same and grows when a turn finishes.
#[tokio::test]
async fn the_revision_moves_only_when_the_tree_differs() {
    let team = team_with("tree-rev", None, true).await;
    let first = read(&team);
    assert_eq!(read(&team).rev, first.rev, "nothing changed between reads");
    let Outcome::Settled { .. } = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    let after = read(&team);
    assert!(after.rev > first.rev, "{} !> {}", after.rev, first.rev);
    assert_eq!(after.nodes[0].outcome, Some(TurnOutcomeKind::Completed));
    assert_eq!(read(&team).rev, after.rev);
}

// Followers hear once per change, with the revision the next read returns.
#[tokio::test]
async fn followers_hear_one_event_per_change() {
    let team = team_with("tree-event", None, true).await;
    follow(&team);
    team.runtime.publish_changed_agent_trees();
    let first = tree_events(&team);
    assert_eq!(first.len(), 1, "the new tree: {first:?}");
    team.runtime.publish_changed_agent_trees();
    assert_eq!(tree_events(&team).len(), 1, "no change, no event");
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap();
    team.runtime.publish_changed_agent_trees();
    let events = tree_events(&team);
    assert_eq!(
        events.len(),
        1,
        "newer tree notice supersedes unread older one: {events:?}"
    );
    assert_eq!(events[0].0, team.parent);
    assert_eq!(events[0].1, read(&team).rev);
    assert!(events[0].1 > first[0].1);
}

// An older sub-agent the user places under a newer one stays in the tree, one level deeper, and
// never joins the room's own agents.
#[tokio::test]
async fn an_older_agent_placed_under_a_newer_sibling_is_listed_once_below_it() {
    let family = family("tree-reparent", 2, None, true).await;
    let (older, newer) = (&family.kids[0].child, &family.kids[1].child);
    let agents = family
        .runtime
        .owned
        .agent_store
        .get_session_agents(&family.room);
    let created = |id: &str| {
        agents
            .iter()
            .find(|a| a.id() == id)
            .unwrap()
            .created_at_ms()
    };
    // The reviewer scenario needs the moved agent to be the older one.
    let (older, newer) = if (created(older), older) <= (created(newer), newer) {
        (older, newer)
    } else {
        (newer, older)
    };
    family
        .runtime
        .set_agent_parent(
            USER,
            None,
            crate::local::SetAgentParentRequest {
                session_id: family.room.clone(),
                agent_id: older.clone(),
                parent_agent_id: Some(newer.clone()),
            },
        )
        .await
        .unwrap();
    let LocalDaemonResponse::AgentTree { tree } = family
        .runtime
        .list_descendants(
            USER,
            ListDescendantsRequest {
                session_id: family.room.clone(),
                agent_id: family.parent.clone(),
            },
        )
        .unwrap()
    else {
        panic!("agent tree expected")
    };
    let shape = tree
        .nodes
        .iter()
        .map(|node| (node.agent_id.clone(), node.depth))
        .collect::<Vec<_>>();
    assert!(shape.contains(&(newer.clone(), 1)), "{shape:?}");
    assert!(shape.contains(&(older.clone(), 2)), "{shape:?}");
    assert_eq!(shape.len(), 2, "each listed once: {shape:?}");
    let room_agents = family
        .runtime
        .owned
        .agent_store
        .get_session_agents(&family.room)
        .iter()
        .filter(|agent| !agent.is_sub_agent())
        .count();
    assert_eq!(room_agents, 1, "only the parent is a room agent");
}

// A client that reads the tree after a change must not use up the change for the followers:
// they hear of every change, whoever read it first.
#[tokio::test]
async fn a_client_read_does_not_swallow_the_event_followers_are_owed() {
    let team = team_with("tree-event-read", None, true).await;
    follow(&team);
    team.runtime.publish_changed_agent_trees();
    assert_eq!(tree_events(&team).len(), 1);
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap();
    // Another client refreshes its view before the scheduler's pass.
    let read_rev = read(&team).rev;
    team.runtime.publish_changed_agent_trees();
    let events = tree_events(&team);
    assert_eq!(events.len(), 2, "the follower was never told: {events:?}");
    assert_eq!(events[1].1, read_rev);
}

fn tree_changed_events(
    snapshot: &crate::runtime::projection::SessionSnapshotProjection,
    previous: &crate::runtime::projection::SessionSnapshotProjection,
) -> Vec<crate::transport::kernel_protocol::KernelEvent> {
    crate::transport::kernel_protocol::session_projection_changed_events(snapshot, Some(previous))
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                crate::transport::kernel_protocol::KernelEvent::AgentTreeChanged { .. }
            )
        })
        .collect()
}

// The room's own clients (not only external followers) hear of a tree change, once.
#[tokio::test]
async fn the_rooms_clients_hear_a_tree_change_through_their_projection() {
    use crate::transport::kernel_protocol::KernelEvent;
    let team = team_with("tree-room-event", None, true).await;
    let quiet = team
        .runtime
        .session_snapshot_projection(&team.room, 0)
        .unwrap();
    assert!(
        quiet.agent_tree_revs.is_empty(),
        "{:?}",
        quiet.agent_tree_revs
    );
    let sequence = team
        .runtime
        .session_projection_session_change_sequence(&team.room);
    team.runtime.publish_changed_agent_trees();
    assert_ne!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        sequence,
        "the room's subscriptions are woken"
    );
    let told = team
        .runtime
        .session_snapshot_projection(&team.room, 0)
        .unwrap();
    let rev = read(&team).rev;
    assert_eq!(told.agent_tree_revs.get(&team.parent), Some(&rev));
    let events = tree_changed_events(&told, &quiet);
    assert!(
        matches!(events.as_slice(), [KernelEvent::AgentTreeChanged { session_id, root, rev: sent }]
            if *session_id == team.room && *root == team.parent && *sent == rev),
        "{events:?}"
    );
    // The same tree again says nothing, to followers or to the room.
    let sequence = team
        .runtime
        .session_projection_session_change_sequence(&team.room);
    team.runtime.publish_changed_agent_trees();
    assert_eq!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        sequence
    );
    // A change moves the rev the event carries to the one external followers get.
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap();
    team.runtime.publish_changed_agent_trees();
    let after = team
        .runtime
        .session_snapshot_projection(&team.room, 0)
        .unwrap();
    let events = tree_changed_events(&after, &told);
    assert!(
        matches!(events.as_slice(), [KernelEvent::AgentTreeChanged { rev: sent, .. }]
            if *sent == read(&team).rev && *sent != rev),
        "{events:?}"
    );
}

// `agent_tree_changed` and `ListDescendants` follow one rule: a member hears of a change to a tree
// exactly when the listing shows them its agents. A full collaborator reads every node of the owner's
// tree and hears of its change; a private member reads none of them and hears nothing.
#[tokio::test]
async fn a_tree_change_reaches_exactly_the_members_whose_listing_shows_the_tree() {
    use crate::session::CollaborationLevel;
    let team = team_with("tree-private", None, true).await;
    {
        let mut sessions = team.runtime.owned.session_store.write();
        for (invite_id, user_id, level) in [
            ("invite-full", "user-full", CollaborationLevel::Full),
            (
                "invite-private",
                "user-private",
                CollaborationLevel::Private,
            ),
        ] {
            let (_, invite) = sessions
                .create_session_invite(
                    &team.room,
                    invite_id.into(),
                    USER.into(),
                    None,
                    Some(1),
                    level,
                )
                .unwrap();
            sessions
                .join_session_invite(&team.room, invite.invite_id(), user_id.into(), 1)
                .unwrap();
        }
    }
    let history = &team.runtime.owned.durable_state_store;
    let seen_by = |user: &str| {
        team.runtime
            .session_snapshot_projection(&team.room, 0)
            .unwrap()
            .redacted_for_user(user, history)
            .unwrap()
    };
    let before = [
        ("user-full", seen_by("user-full")),
        ("user-private", seen_by("user-private")),
    ];
    team.runtime.publish_changed_agent_trees();
    let whole = read(&team);
    assert!(!whole.nodes.is_empty());
    for (user, quiet) in before {
        let listed = match team
            .runtime
            .list_descendants(
                user,
                ListDescendantsRequest {
                    session_id: team.room.clone(),
                    agent_id: team.parent.clone(),
                },
            )
            .unwrap()
        {
            LocalDaemonResponse::AgentTree { tree } => tree,
            other => panic!("agent tree expected, got {other:?}"),
        };
        let heard: Vec<String> = tree_changed_events(&seen_by(user), &quiet)
            .into_iter()
            .filter_map(|event| match event {
                crate::transport::kernel_protocol::KernelEvent::AgentTreeChanged {
                    root, ..
                } => Some(root),
                _ => None,
            })
            .collect();
        let shown = !listed.nodes.is_empty();
        assert_eq!(
            heard == vec![team.parent.clone()],
            shown,
            "{user}: heard {heard:?}, listed {:?}",
            listed.nodes
        );
        assert_eq!(heard.is_empty(), !shown, "{user}: heard {heard:?}");
        match user {
            "user-full" => assert_eq!(listed.nodes.len(), whole.nodes.len()),
            _ => assert!(heard.is_empty() && listed.nodes.is_empty(), "{user}"),
        }
    }
}

// A client reads the settings a child really runs with through `ListDescendants`, and a change
// of the child's settings moves the revision followers are told about.
#[tokio::test]
async fn a_node_reports_the_settings_it_runs_with_and_a_change_moves_the_revision() {
    let team = team_with("tree-settings", None, true).await;
    let before = read(&team);
    assert_eq!(
        (
            before.nodes[0].execution_mode,
            before.nodes[0].permission_level
        ),
        (
            Some(crate::provider::AgentExecutionMode::Build),
            Some(crate::provider::AgentPermissionLevel::Yolo)
        )
    );
    team.runtime
        .owned
        .agent_store
        .update_agent_config(
            &team.child,
            Some(Some(crate::provider::AgentExecutionMode::Plan)),
            Some(Some(crate::provider::AgentPermissionLevel::Required)),
            None,
            None,
        )
        .unwrap();
    let after = read(&team);
    assert_eq!(
        (
            after.nodes[0].execution_mode,
            after.nodes[0].permission_level
        ),
        (
            Some(crate::provider::AgentExecutionMode::Plan),
            Some(crate::provider::AgentPermissionLevel::Required)
        )
    );
    assert!(after.rev > before.rev, "{} > {}", after.rev, before.rev);
}

// A sub-agent is in no list of the Room's agents, so the stop of a usage limit reaches a client
// with the child's node, and a change of the stop moves the revision followers are told about.
#[tokio::test]
async fn a_node_carries_the_usage_limit_stop_its_room_projection_does_not_list() {
    let team = team_with("tree-usage-limit", None, true).await;
    let before = read(&team);
    let child = &before.nodes[0];
    assert!(child.usage_limit_stop.is_none());
    let stop = crate::agent::UsageLimitStop {
        prompt_id: "p".into(),
        provider: child.provider.clone(),
        account_profile: child.account_profile.as_deref().unwrap_or("default").into(),
        account_label: "Fixture profile".into(),
        stopped_at_ms: 3,
        resumes_at_ms: Some(9),
        refused: 0,
        state: crate::agent::UsageLimitStopState::Asking,
    };
    team.runtime
        .owned
        .agent_store
        .change_usage_limit_stop(&team.child, |_| Some(Some(stop.clone())))
        .unwrap();
    let after = read(&team);
    assert_eq!(after.nodes[0].usage_limit_stop, Some(stop));
    assert!(after.rev > before.rev, "{} > {}", after.rev, before.rev);
    let listed = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap()
        .redacted_for_user(USER);
    assert!(
        listed.agents().iter().all(|agent| agent.id() != team.child),
        "the Room's projection keeps the child out, so the tree is where its stop is read"
    );
}

// Landing 9 sub-panes: a list row shows what the prompt footer shows, so a node also reports the
// account, workspace, worktree and the machine its agent runs on; a change moves the revision.
#[tokio::test]
async fn a_node_reports_its_account_workspace_worktree_and_machine() {
    let team = team_with("tree-footer", None, true).await;
    let before = read(&team);
    let node = &before.nodes[0];
    // A child with no place of its own works where its Room does.
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert_eq!(
        (
            &node.account_profile,
            node.workspace_id.as_deref(),
            node.worktree_id.as_deref(),
            &node.worker_kernel_id
        ),
        (
            &None,
            Some(room.workspace_id()),
            Some(room.worktree_id()),
            &None
        )
    );
    let agents = &team.runtime.owned.agent_store;
    let child = agents.get_agent(&team.child).unwrap();
    agents
        .set_agent_runtime_profile_with_account_profile(
            &team.child,
            child.provider(),
            child.model().map(str::to_owned),
            child.effort().map(str::to_owned),
            Some("work".into()),
            child.provider_resume_state().clone(),
        )
        .unwrap();
    agents
        .update_agent_config(
            &team.child,
            None,
            None,
            Some(Some("workspace-a".into())),
            Some(Some("tree-a".into())),
        )
        .unwrap();
    agents
        .bind_remote_execution(
            &team.child,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel".into(),
                worker_machine_id: "worker-machine".into(),
                execution_lease_id: "lease".into(),
                leased_agent_id: "leased".into(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: None,
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let after = read(&team);
    let node = &after.nodes[0];
    assert_eq!(node.account_profile.as_deref(), Some("work"));
    assert_eq!(node.workspace_id.as_deref(), Some("workspace-a"));
    assert_eq!(node.worktree_id.as_deref(), Some("tree-a"));
    assert_eq!(node.worker_kernel_id.as_deref(), Some("worker-kernel"));
    assert!(after.rev > before.rev);
}

// Row 524 W1/W8, through the runtime: a live process wake of a node whose turn settled done (no yield) is what
// the node waits on in the tree the client reads, and the wake going away takes the reason with it.
#[tokio::test]
async fn a_live_wake_of_a_settled_child_is_its_node_wait_reason() {
    // The child finished its turn: idle, nothing armed.
    let team = team("tree-live-wake", false, true).await;
    assert!(
        read(&team).nodes[0].liveness.is_none(),
        "nothing armed: no reason"
    );
    assert_eq!(read(&team).nodes[0].state, AgentTreeState::Idle);
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    // Its next turn arms a build and ends without yielding.
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: "wake-prompt".into(),
            run: Some("wake-run".into()),
            now,
        })
        .unwrap()
    else {
        panic!("begin returns the task")
    };
    let wake: crate::durable_state::agent_lifecycle::AgentWake = serde_json::from_value(serde_json::json!({
        "id": "wake-build", "task_id": task.task_id, "room_id": team.room, "agent_id": team.child,
        "registration_id": "completion-wake-build", "kind": "process", "label": "build",
        "state": "starting", "created_at_ms": now - 90_000,
        "verified_at_ms": null, "next_due_ms": null, "interval_ms": null,
        "command": ["cargo", "test"], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::ProcessStarted {
            id: "wake-build".into(),
            pid: 42,
            now,
        })
        .unwrap();
    // The turn ends without a yield: its task settles done and the wake stays armed.
    store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: "wake-prompt".into(),
            run: "wake-run".into(),
            has_answer: true,
            cancelled: false,
            now: now + 1,
        })
        .unwrap();
    let tree = read(&team);
    let liveness = tree.nodes[0].liveness.as_ref().unwrap_or_else(|| {
        panic!(
            "the live wake is named: wakes {:?}",
            store
                .agent_wakes(Some(&team.room), Some(&team.child))
                .unwrap()
                .iter()
                .map(|w| (w.id.clone(), w.state.clone(), w.task_id.clone()))
                .collect::<Vec<_>>()
        )
    });
    let on = liveness.waiting_on.as_ref().unwrap();
    assert_eq!(
        on.kind,
        crate::runtime::projection::AgentWaitKind::BackgroundCommand
    );
    assert_eq!(on.detail, "cargo test");
    assert_eq!(liveness.waiting_events[0].label, "command build");
    assert_eq!(tree.nodes[0].state, AgentTreeState::Waiting);
    assert_eq!(
        tree.totals.live, 1,
        "a node waiting on its wake is live: its pane stays open"
    );
}

// Row 561 P2: contention on the process registry or an observation lock must skip tree publication
// rather than publishing a partial snapshot that drops a held/paused wait and churns tree.rev.
#[tokio::test]
async fn contended_process_registry_or_observation_skips_tree_publication_without_churning_rev() {
    let team = team("tree-contended-registry", false, true).await;
    follow(&team);
    let observation = crate::runtime::process_resources::register_paused_process_for_test(
        &team.child_run,
        None,
        424_242,
        "cargo build",
    );

    team.runtime.publish_changed_agent_trees();
    let initial = read(&team);
    assert_eq!(initial.nodes[0].state, AgentTreeState::Waiting);
    assert_eq!(
        initial.nodes[0]
            .liveness
            .as_ref()
            .and_then(|liveness| liveness.waiting_on.as_ref())
            .map(|wait| (wait.kind, wait.detail.as_str())),
        Some((
            crate::runtime::projection::AgentWaitKind::CommandPaused,
            "cargo build",
        ))
    );
    let initial_events = tree_events(&team);
    assert_eq!(initial_events.len(), 1, "{initial_events:?}");
    let initial_seq = team
        .runtime
        .session_projection_session_change_sequence(&team.room);

    // 1. Contended process registry lock skips publication cleanly.
    {
        let _registry = crate::runtime::process_resources::hold_registry_for_test();
        team.runtime.publish_changed_agent_trees();
    }
    assert_eq!(
        tree_events(&team),
        initial_events,
        "contended process registry must not emit a spurious AgentTreeChanged"
    );
    assert_eq!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        initial_seq,
        "contended process registry must not wake session projection"
    );
    let after_registry_contention = read(&team);
    assert_eq!(
        after_registry_contention.rev, initial.rev,
        "contended process registry must not bump tree.rev"
    );
    assert_eq!(
        after_registry_contention.nodes[0].state,
        AgentTreeState::Waiting
    );

    // 2. Contended per-observation state lock also skips publication cleanly.
    {
        let _obs_lock = observation.hold_state_for_test();
        team.runtime.publish_changed_agent_trees();
    }
    assert_eq!(
        tree_events(&team),
        initial_events,
        "contended observation lock must not emit a spurious AgentTreeChanged"
    );
    assert_eq!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        initial_seq,
        "contended observation lock must not wake session projection"
    );
    let after_obs_contention = read(&team);
    assert_eq!(
        after_obs_contention.rev, initial.rev,
        "contended observation lock must not bump tree.rev"
    );
    assert_eq!(after_obs_contention.nodes[0].state, AgentTreeState::Waiting);

    // 3. Once contention clears and the wait actually ends, publication resumes cleanly.
    observation.clear_wait_for_test();
    team.runtime.publish_changed_agent_trees();
    let cleared = read(&team);
    assert_eq!(cleared.nodes[0].state, AgentTreeState::Idle);
    assert!(
        cleared.rev > initial.rev,
        "{} !> {}",
        cleared.rev,
        initial.rev
    );
    let final_events = tree_events(&team);
    assert_eq!(
        final_events.len(),
        1,
        "cleared wait supersedes previous unread tree notice: {final_events:?}"
    );
    assert_eq!(final_events[0].1, cleared.rev);
}

// Row 561 P2: publish_changed_agent_trees must never block on ProviderProcessService (held during
// slow credential-bearing provider launches) and must skip publication without churning tree.rev.
#[tokio::test]
async fn contended_provider_store_does_not_block_or_churn_tree_publication() {
    use std::sync::mpsc;
    use std::time::Duration;

    let team = team("tree-contended-provider", false, true).await;
    follow(&team);
    let observation = crate::runtime::process_resources::register_paused_process_for_test(
        &team.child_run,
        None,
        424_243,
        "cargo test",
    );

    team.runtime.publish_changed_agent_trees();
    let initial = read(&team);
    assert_eq!(initial.nodes[0].state, AgentTreeState::Waiting);
    let initial_events = tree_events(&team);
    assert_eq!(initial_events.len(), 1, "{initial_events:?}");
    let initial_seq = team
        .runtime
        .session_projection_session_change_sequence(&team.room);

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let provider_store = team.runtime.owned.provider_store.clone();
    let holder = std::thread::spawn(move || {
        let _guard = provider_store.write();
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
    });
    locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("holder acquires provider_store lock");

    let (done_tx, done_rx) = mpsc::channel();
    let runtime = team.runtime.clone();
    let publisher = std::thread::spawn(move || {
        runtime.publish_changed_agent_trees();
        let _ = done_tx.send(());
    });

    let finished = done_rx.recv_timeout(Duration::from_millis(300));
    let _ = release_tx.send(());
    holder.join().expect("holder thread exits cleanly");
    publisher.join().expect("publisher thread exits cleanly");

    assert!(
        finished.is_ok(),
        "publish_changed_agent_trees blocked while ProviderProcessService lock was held"
    );
    assert_eq!(
        tree_events(&team),
        initial_events,
        "contended ProviderProcessService must not emit a spurious AgentTreeChanged"
    );
    assert_eq!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        initial_seq,
        "contended ProviderProcessService must not wake session projection"
    );
    let after_contention = read(&team);
    assert_eq!(
        after_contention.rev, initial.rev,
        "contended ProviderProcessService must not bump tree.rev"
    );
    assert_eq!(after_contention.nodes[0].state, AgentTreeState::Waiting);

    observation.clear_wait_for_test();
    team.runtime.publish_changed_agent_trees();
    let cleared = read(&team);
    assert_eq!(cleared.nodes[0].state, AgentTreeState::Idle);
    assert!(
        cleared.rev > initial.rev,
        "{} !> {}",
        cleared.rev,
        initial.rev
    );
    let final_events = tree_events(&team);
    assert_eq!(final_events.len(), 1, "{final_events:?}");
    assert_eq!(final_events[0].1, cleared.rev);
}

// Row 2999: a working sub-agent running a long command whose sampled `/proc` start clock jiggles
// every tick (or switches subprocesses, or writes fresh output) must not churn `agent tree changed`
// notices or `record_session_change`, while `ListDescendants` still returns fresh details, a
// stalled sub-agent ("no sign for N minutes") still triggers an immediate notice, and a real
// visible transition (settlement) still triggers one at once.
#[tokio::test]
async fn row2999_working_sub_agent_command_jitter_and_activity_do_not_churn_tree_notices() {
    use crate::runtime::projection::{AgentWaitKind, STALLED_AFTER_MS};

    let team = team_with("tree-row2999-churn", None, true).await;
    follow(&team);

    let now = crate::session::unix_epoch_ms();
    // Backdate the child's active turn so a 2-minute child command belongs to this turn.
    let mut turn = team
        .runtime
        .owned
        .active_turns
        .snapshot()
        .get(&team.child_run)
        .expect("child active turn")
        .clone();
    turn.started_at_ms = now.saturating_sub(180_000);
    team.runtime.owned.active_turns.clear(&team.child_run);
    team.runtime.owned.active_turns.start(turn);

    // 1. Register a non-harness command already past TREE_TOOL_AFTER_MS (60 s) so node_liveness
    //    keeps `waiting_on = Tool`.
    let observation = crate::runtime::process_resources::register_running_command_for_test(
        &team.child_run,
        424_999,
        "bash",
        now,
        120_000,
    );
    team.runtime.publish_changed_agent_trees();
    let initial = read(&team);
    let initial_wait = initial.nodes[0]
        .liveness
        .as_ref()
        .and_then(|liveness| liveness.waiting_on.as_ref())
        .expect("long running child command must appear in ListDescendants");
    assert_eq!(initial_wait.kind, AgentWaitKind::Tool);
    assert_eq!(initial_wait.detail, "bash");
    let initial_events = tree_events(&team);
    assert_eq!(initial_events.len(), 1, "{initial_events:?}");
    let initial_seq = team
        .runtime
        .session_projection_session_change_sequence(&team.room);

    // 2. Simulate repeated /proc sample ticks where `sampled_at_ms - age_ms` jiggles by a few ms
    //    (1 ms wall clock vs 10 ms /proc/uptime ticks) and subprocess name changes, plus fresh
    //    provider output timestamps. None of these may publish a new notice or wake Room clients.
    for (idx, (cmd, jitter_ms)) in [
        ("bash", 4u64),
        ("cargo", 9u64),
        ("rustc", 2u64),
        ("rustc", 7u64),
    ]
    .into_iter()
    .enumerate()
    {
        let tick_now = now + ((idx as u64 + 1) * 250);
        observation.update_running_command_sample_for_test(
            cmd,
            tick_now + jitter_ms,
            120_000 + ((idx as u64 + 1) * 250),
        );
        let updated_run = team
            .runtime
            .owned
            .provider_store
            .get_run(&team.child_run)
            .unwrap()
            .with_last_output_at_ms_for_test(tick_now);
        team.runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(updated_run.clone());
        team.runtime
            .owned
            .provider_run_projection
            .update(updated_run);
        team.runtime.publish_changed_agent_trees();
    }
    assert_eq!(
        tree_events(&team),
        initial_events,
        "working sub-agent command jitter and output activity must not emit new tree notices"
    );
    assert_eq!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        initial_seq,
        "working sub-agent command jitter and output activity must not call record_session_change"
    );
    let fresh_read = read(&team);
    assert_eq!(
        fresh_read.rev, initial.rev,
        "working sub-agent command jitter must not bump tree.rev"
    );
    // Readers of ListDescendants still see the newest live subprocess and sampled start time.
    let fresh_wait = fresh_read.nodes[0]
        .liveness
        .as_ref()
        .and_then(|liveness| liveness.waiting_on.as_ref())
        .expect("ListDescendants still reports the active long command");
    assert_eq!(fresh_wait.kind, AgentWaitKind::Tool);
    assert_eq!(fresh_wait.detail, "rustc");

    // 2b. A real visible change (setting a deadline) while the >60 s command is STILL running
    //     must trigger one immediate notice and `record_session_change`, while further command
    //     jitter afterward stays quiet.
    let deadline_ms = now + 30 * 60_000;
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.child.clone(),
            deadline: Some(deadline_ms),
        })
        .unwrap();
    team.runtime.publish_changed_agent_trees();
    let with_deadline = read(&team);
    assert_eq!(with_deadline.nodes[0].deadline_ms, Some(deadline_ms));
    assert!(
        with_deadline.rev > initial.rev,
        "real deadline change during a long command must bump tree.rev: {} !> {}",
        with_deadline.rev,
        initial.rev
    );
    let after_deadline_seq = team
        .runtime
        .session_projection_session_change_sequence(&team.room);
    assert!(
        after_deadline_seq > initial_seq,
        "real deadline change during a long command must call record_session_change"
    );
    let deadline_events = tree_events(&team);
    assert_eq!(deadline_events.len(), 1, "{deadline_events:?}");
    assert_eq!(deadline_events[0].1, with_deadline.rev);

    observation.update_running_command_sample_for_test("ld", now + 1_503, 121_500);
    team.runtime.publish_changed_agent_trees();
    assert_eq!(
        tree_events(&team),
        deadline_events,
        "command jitter after a real change must stay quiet"
    );
    assert_eq!(
        team.runtime
            .session_projection_session_change_sequence(&team.room),
        after_deadline_seq
    );

    // 3. When the command ends and the sub-agent goes quiet past STALLED_AFTER_MS (row 2820 /
    //    hanging agent), the tree immediately notices the stall and preserves last_activity_at_ms.
    drop(observation);
    let quiet_at = now.saturating_sub(STALLED_AFTER_MS + 60_000);
    let mut stalled_turn = team
        .runtime
        .owned
        .active_turns
        .snapshot()
        .get(&team.child_run)
        .expect("child active turn")
        .clone();
    stalled_turn.started_at_ms = quiet_at;
    team.runtime.owned.active_turns.clear(&team.child_run);
    team.runtime.owned.active_turns.start(stalled_turn);
    let quiet_run = team
        .runtime
        .owned
        .provider_store
        .get_run(&team.child_run)
        .unwrap()
        .with_last_output_at_ms_for_test(quiet_at);
    team.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(quiet_run.clone());
    team.runtime.owned.provider_run_projection.update(quiet_run);

    team.runtime.publish_changed_agent_trees();
    let stalled_tree = read(&team);
    assert!(
        stalled_tree.rev > with_deadline.rev,
        "stalled transition must bump tree.rev: {} !> {}",
        stalled_tree.rev,
        with_deadline.rev
    );
    let stalled_liveness = stalled_tree.nodes[0]
        .liveness
        .as_ref()
        .expect("stalled node must carry liveness");
    assert!(stalled_liveness.stalled, "stalled flag must be set");
    assert!(
        stalled_liveness.last_activity_at_ms.is_some(),
        "stalled node must still carry last_activity_at_ms for 'no sign for N minutes'"
    );
    let after_stall_seq = team
        .runtime
        .session_projection_session_change_sequence(&team.room);
    assert!(
        after_stall_seq > after_deadline_seq,
        "stalled transition must call record_session_change"
    );
    let stalled_events = tree_events(&team);
    assert_eq!(
        stalled_events.len(),
        1,
        "watcher inbox keeps only the superseding latest tree notice: {stalled_events:?}"
    );
    assert_eq!(stalled_events[0].1, stalled_tree.rev);

    // 4. A real visible change (settling the turn) immediately emits another superseding notice.
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: now + 5_000,
        })
        .unwrap();
    team.runtime.publish_changed_agent_trees();
    let settled = read(&team);
    assert_eq!(settled.nodes[0].state, AgentTreeState::Idle);
    assert_eq!(settled.nodes[0].outcome, Some(TurnOutcomeKind::Completed));
    assert!(settled.rev > stalled_tree.rev);
    let settled_events = tree_events(&team);
    assert_eq!(settled_events.len(), 1, "{settled_events:?}");
    assert_eq!(settled_events[0].1, settled.rev);
    assert!(
        team.runtime
            .session_projection_session_change_sequence(&team.room)
            > after_stall_seq
    );
}

// Row 2999: publishing an `AgentTree` outside event must not wake `wake_scheduler_notify` and
// drive the wake scheduler into immediate self-triggered extra passes.
#[tokio::test]
async fn row2999_tree_publication_does_not_wake_agent_wake_scheduler() {
    use std::time::Duration;

    let team = team("tree-row2999-no-self-wake", false, false).await;
    follow(&team);

    let store = &team.runtime.owned.durable_state_store;
    // Drain any stored permit from test setup before measuring self-wakes.
    let _ = tokio::time::timeout(Duration::from_millis(5), store.wake_scheduler_notified()).await;

    let mut self_wakes = 0usize;
    let notified = store.wake_scheduler_notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    team.runtime.publish_changed_agent_trees();
    assert_eq!(tree_events(&team).len(), 1);
    if tokio::time::timeout(Duration::from_millis(50), &mut notified)
        .await
        .is_ok()
    {
        self_wakes += 1;
    }
    assert_eq!(
        self_wakes, 0,
        "publish_changed_agent_trees must not wake wake_scheduler_notify (self-wake loop)"
    );
}
