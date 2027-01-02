//! A4: the descendants of one agent as a client reads them (`ListDescendants`).
//!
//! A pending interaction of a sub-agent, or a turn blocked on its owner, leaves
//! that node `waiting`, and an interaction of the root itself is its panel's own
//! card and no node's. A node needs the user (`needs_user`) only while the user
//! is the current holder of one of its pending decisions (slice A3): a decision
//! an ancestor agent holds keeps the node waiting and shows no card. A turn
//! blocked without an interaction is `waiting` only.
//! Running and starting come from an active provider turn or an admitted
//! prompt. A parked task is waiting. `outcome` records how the latest task ended.
//! `totals.live` counts the nodes that are starting, running, waiting or unreachable: an idle node (finished,
//! or not started) is done to a client, which closes its Sub-agents view when none is live.
use crate::agent::AgentInstance;
use crate::local::{AgentTree, AgentTreeNode, AgentTreeState, AgentTreeTotals};
use crate::provider::TurnOutcome;
use crate::session::{
    effective_agent_execution_config_with_parents, CollaborationLevel, PromptStatus, RuntimeSession,
};

/// Live provider activity and the state of the latest durable task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeTurn {
    pub active: bool,
    pub parked: bool,
    pub blocked: bool,
    pub unreachable: bool,
    pub outcome: Option<TurnOutcome>,
}

fn node_state(
    room: &RuntimeSession,
    agent: &AgentInstance,
    pending: bool,
    turn: &NodeTurn,
    deadline_reached: bool,
) -> AgentTreeState {
    if agent.archived() {
        return AgentTreeState::Ended;
    }
    if deadline_reached {
        return AgentTreeState::TimeLimitEnded;
    }
    if agent.state() == crate::agent::AgentState::Error {
        return AgentTreeState::Error;
    }
    if turn.unreachable {
        return AgentTreeState::Unreachable;
    }
    if pending || turn.blocked || turn.parked {
        return AgentTreeState::Waiting;
    }
    if turn.active {
        return AgentTreeState::Running;
    }
    match room
        .active_prompt_for_agent(agent.id())
        .map(|prompt| prompt.status())
    {
        Some(PromptStatus::Dispatching) => AgentTreeState::Starting,
        Some(PromptStatus::Running | PromptStatus::Cancelling) => AgentTreeState::Running,
        _ => match room.agent_live_status(agent.id()) {
            crate::session::AgentLiveStatus::Working => AgentTreeState::Starting,
            crate::session::AgentLiveStatus::Waiting => AgentTreeState::Waiting,
            crate::session::AgentLiveStatus::Inactive => AgentTreeState::Idle,
        },
    }
}

fn totals_of(nodes: &[AgentTreeNode]) -> AgentTreeTotals {
    AgentTreeTotals {
        live: nodes
            .iter()
            .filter(|node| {
                !matches!(
                    node.state,
                    AgentTreeState::Idle
                        | AgentTreeState::Ended
                        | AgentTreeState::Error
                        | AgentTreeState::TimeLimitEnded
                )
            })
            .count() as u32,
        running: nodes
            .iter()
            .filter(|node| {
                matches!(
                    node.state,
                    AgentTreeState::Starting | AgentTreeState::Running
                )
            })
            .count() as u32,
        needs_user: nodes.iter().filter(|node| node.needs_user).count() as u32,
    }
}

fn redact_parameters(node: &mut AgentTreeNode) {
    node.provider = "redacted".to_owned();
    node.model = None;
    node.execution_mode = None;
    node.permission_level = None;
    node.effort = None;
    node.account_profile = None;
    node.workspace_id = None;
    node.worktree_id = None;
    node.worker_kernel_id = None;
    node.usage_limit_stop = None;
    node.reason = None;
}

/// Whether the viewer of a tree in `session` sees an agent of `owner` that lives in `room_id`: its
/// own in any Room, another user's only in `session` and once the viewer may view agent traces.
/// `member` and `is_viewers` are as for [`tree_for_viewer`].
pub fn sees_tree_agent(
    session: &RuntimeSession,
    member: &str,
    is_viewers: &dyn Fn(&str) -> bool,
    owner: &str,
    room_id: &str,
) -> bool {
    is_viewers(owner)
        || (room_id == session.id() && session.can_view_tree_agent_owned_by(member, owner))
}

/// What the viewer reads of `tree`, by the rule the session projection applies to agents: an agent
/// of the viewer is whole; another user's agent shows only to a collaborator who may view traces
/// and then without provider and model unless the collaborator may view parameters. A node's
/// waits name no running child the viewer may not see.
/// `member` is the identity the room stores for the viewer and `is_viewers` says whether an agent
/// owner is the viewer, so the enrolled owner of a pre-enrollment room reads as its `local` owner.
pub fn tree_for_viewer(
    mut tree: AgentTree,
    session: &RuntimeSession,
    agents: &[AgentInstance],
    member: &str,
    is_viewers: &dyn Fn(&str) -> bool,
) -> AgentTree {
    let level = session
        .collaboration_level_for_user(member)
        .unwrap_or(CollaborationLevel::Private);
    let viewers_agent = |agent_id: &str| {
        agents
            .iter()
            .find(|agent| agent.id() == agent_id)
            .is_some_and(|agent| is_viewers(agent.owner_user_id()))
    };
    let sees =
        |owner: &str, room_id: &str| sees_tree_agent(session, member, is_viewers, owner, room_id);
    tree.nodes.retain(|node| {
        agents
            .iter()
            .find(|agent| agent.id() == node.agent_id)
            .is_some_and(|agent| sees(agent.owner_user_id(), agent.session_id()))
    });
    for node in &mut tree.nodes {
        node.liveness = node.liveness.take().and_then(|mut liveness| {
            liveness.hide_children(|child| sees(&child.owner_user_id, &child.room_id));
            (!liveness.is_quiet()).then_some(liveness)
        });
    }
    if !level.can_view_agent_parameters() {
        for node in &mut tree.nodes {
            if !viewers_agent(&node.agent_id) {
                redact_parameters(node);
            }
        }
    }
    tree.totals = totals_of(&tree.nodes);
    tree
}

/// A tool call the tree names: one running longer than this. Shorter ones read as plain "running",
/// so an agent working through many quick tool calls does not change its tree on each.
const TREE_TOOL_AFTER_MS: u64 = 60_000;

/// What a node says of its wait: the reasons, and the last provider output only when the turn is
/// stalled. A plain provider wait is "running" and carries nothing, so a streaming node does not
/// change its tree every few seconds.
fn node_liveness(
    mut liveness: crate::runtime::projection::AgentLiveness,
) -> Option<crate::runtime::projection::AgentLiveness> {
    use crate::runtime::projection::AgentWaitKind;
    let now_ms = crate::session::unix_epoch_ms();
    if liveness.waiting_on.as_ref().is_some_and(|on| {
        on.kind == AgentWaitKind::Provider
            || (on.kind == AgentWaitKind::Tool
                && now_ms.saturating_sub(on.since_ms) < TREE_TOOL_AFTER_MS)
    }) {
        liveness.waiting_on = None;
    }
    let quiet_long_tool = liveness.waiting_on.as_ref().is_some_and(|on| {
        on.kind == AgentWaitKind::Tool
            && liveness
                .last_activity_at_ms
                .is_some_and(|at| now_ms.saturating_sub(at) >= TREE_TOOL_AFTER_MS)
    });
    if !liveness.stalled && !quiet_long_tool {
        liveness.last_activity_at_ms = None;
    }
    (!liveness.is_quiet()).then_some(liveness)
}

/// `None` when `root` is not an agent of the session. Nodes are the descendants
/// of `root` (not `root` itself) in creation order. The revision is the caller's.
/// `held_by_agent` says whether an ancestor agent, not the user, holds an interaction.
#[allow(clippy::too_many_arguments)]
pub fn project_agent_tree(
    session: &RuntimeSession,
    agents: &[AgentInstance],
    root: &str,
    held_by_agent: &dyn Fn(&RuntimeSession, &str) -> bool,
    deadline_of: &dyn Fn(&AgentInstance) -> Option<(u64, crate::local::AgentDeadlineState)>,
    turn_of: &dyn Fn(&AgentInstance) -> Option<NodeTurn>,
    liveness_of: &dyn Fn(&AgentInstance) -> Option<crate::runtime::projection::AgentLiveness>,
    find_room: &dyn Fn(&str) -> Option<RuntimeSession>,
) -> Option<AgentTree> {
    agents
        .iter()
        .find(|agent| agent.id() == root && agent.session_id() == session.id())?;
    // Membership and depth come from the parent edges, whatever the creation order: the user can
    // place an older agent under a newer descendant. Only the display order is by creation.
    let mut children = std::collections::HashMap::<&str, Vec<&AgentInstance>>::new();
    for agent in agents {
        if let Some(parent) = agent.parent_agent_id() {
            children.entry(parent).or_default().push(agent);
        }
    }
    let mut members = Vec::new();
    let mut seen = std::collections::HashSet::from([root]);
    let mut level = vec![(root, 0u32)];
    while !level.is_empty() {
        let mut next = Vec::new();
        for (parent, depth) in level {
            for child in children.get(parent).into_iter().flatten() {
                if seen.insert(child.id()) {
                    members.push((*child, depth + 1));
                    next.push((child.id(), depth + 1));
                }
            }
        }
        level = next;
    }
    members.sort_by(|(left, _), (right, _)| {
        (left.created_at_ms(), left.id()).cmp(&(right.created_at_ms(), right.id()))
    });
    let mut nodes = Vec::new();
    for (agent, depth) in members {
        let other_room = (agent.session_id() != session.id())
            .then(|| find_room(agent.session_id()))
            .flatten();
        let room = other_room.as_ref().unwrap_or(session);
        let pending = room
            .active_interactions()
            .iter()
            .filter(|interaction| interaction.agent_id() == Some(agent.id()))
            .collect::<Vec<_>>();
        let user_holds = pending
            .iter()
            .any(|interaction| !held_by_agent(room, interaction.id()));
        let turn = turn_of(agent).unwrap_or_default();
        let liveness = liveness_of(agent).and_then(node_liveness);
        let deadline = deadline_of(agent);
        let deadline_reached =
            deadline.is_some_and(|(_, state)| state == crate::local::AgentDeadlineState::Reached);
        let mut state = node_state(room, agent, !pending.is_empty(), &turn, deadline_reached);
        // A live process, job or timer outlives its turn (the task settled, the agent is idle): the node is waiting
        // on it, and a client that counts live nodes keeps the node.
        if state == AgentTreeState::Idle
            && liveness.as_ref().is_some_and(|l| l.waiting_on.is_some())
        {
            state = AgentTreeState::Waiting;
        }
        let find_agent = |id: &str| agents.iter().find(|candidate| candidate.id() == id);
        let effective = effective_agent_execution_config_with_parents(
            room,
            agent,
            |id| find_agent(id).cloned(),
            find_room,
        );
        let started_by = other_room.as_ref().and_then(|_| {
            agent
                .parent_agent_id()
                .and_then(find_agent)
                .map(|parent| parent.alias().unwrap_or(parent.agent_ref()).to_owned())
        });
        let outcome = turn.outcome;
        let reason = (state == AgentTreeState::Error)
            .then(|| {
                outcome
                    .as_ref()
                    .filter(|outcome| outcome.is_error() && !outcome.reason.is_empty())
                    .map(|outcome| outcome.reason.clone())
            })
            .flatten();
        nodes.push(AgentTreeNode {
            agent_id: agent.id().to_owned(),
            parent_agent_id: agent.parent_agent_id().map(str::to_owned),
            room_id: other_room.as_ref().map(|room| room.id().to_owned()),
            room_alias: other_room
                .as_ref()
                .and_then(|room| room.alias().map(str::to_owned)),
            started_by,
            kernel_id: None,
            alias: agent.alias().map(str::to_owned),
            provider: agent.provider().to_owned(),
            model: agent.model().map(str::to_owned),
            execution_mode: Some(effective.mode),
            permission_level: Some(effective.permission_level),
            effort: agent.effort().map(str::to_owned),
            service_tier: agent.service_tier().map(str::to_owned),
            account_profile: agent.account_profile().map(str::to_owned),
            // An agent with no place of its own works where its Room does.
            workspace_id: Some(
                agent
                    .workspace_id()
                    .unwrap_or_else(|| room.workspace_id())
                    .to_owned(),
            ),
            worktree_id: Some(
                agent
                    .worktree_id()
                    .unwrap_or_else(|| room.worktree_id())
                    .to_owned(),
            ),
            worker_kernel_id: agent
                .remote_execution()
                .map(|remote| remote.worker_kernel_id.clone()),
            depth,
            state,
            outcome: outcome.as_ref().map(|outcome| outcome.kind),
            reason,
            needs_user: user_holds
                && !matches!(
                    state,
                    AgentTreeState::Ended | AgentTreeState::Error | AgentTreeState::TimeLimitEnded
                ),
            deadline_ms: deadline.map(|(ms, _)| ms),
            created_at_ms: agent.created_at_ms(),
            active_prompt_id: room
                .active_prompt_for_agent(agent.id())
                .map(|prompt| prompt.id().to_owned()),
            usage_limit_stop: agent.usage_limit_wait().cloned(),
            liveness,
            hidden: agent.hidden(),
        });
    }
    let totals = totals_of(&nodes);
    Some(AgentTree {
        root: root.to_owned(),
        rev: 0,
        totals,
        nodes,
    })
}

#[cfg(test)]
mod tests {
    fn project_agent_tree(
        session: &RuntimeSession,
        agents: &[AgentInstance],
        root: &str,
        held_by_agent: &dyn Fn(&str) -> bool,
        deadline_ms: &dyn Fn(&str) -> Option<u64>,
        turn_of: &dyn Fn(&str) -> Option<NodeTurn>,
    ) -> Option<AgentTree> {
        super::project_agent_tree(
            session,
            agents,
            root,
            &|_, interaction| held_by_agent(interaction),
            &|agent| {
                deadline_ms(agent.id()).map(|ms| (ms, crate::local::AgentDeadlineState::Armed))
            },
            &|agent| turn_of(agent.id()),
            &|_| None,
            &|_| None,
        )
    }

    use super::*;
    use crate::agent::{AgentRef, GridPosition};
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel, TurnOutcomeKind};

    fn agent(id: &str, parent: Option<&str>, at: u64) -> AgentInstance {
        let mut agent = AgentInstance::new(
            id,
            id,
            "room",
            Some(id.to_owned()),
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_parent_agent(parent.map(AgentRef::local));
        agent.set_created_at_ms_for_test(at);
        agent
    }

    fn session(agents: Vec<AgentInstance>) -> RuntimeSession {
        let mut session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        );
        session.set_agents(agents);
        session
    }

    #[test]
    fn an_idle_sub_agent_with_an_armed_timer_is_waiting_in_the_tree() {
        let mut session = session(vec![
            agent("root", None, 1),
            agent("child", Some("root"), 2),
        ]);
        session.set_agent_wakes(vec![serde_json::from_value(serde_json::json!({
            "id": "wake", "task_id": "task", "room_id": "room", "agent_id": "child",
            "registration_id": "reg", "kind": "timer", "label": "tick", "state": "scheduled",
            "created_at_ms": 1, "verified_at_ms": 1, "next_due_ms": 9, "interval_ms": null,
            "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
            "last_delivery": null, "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
            "alerted_sequence": null,
        })).unwrap()]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        assert_eq!(tree.nodes[0].state, AgentTreeState::Waiting);
        assert_eq!(tree.totals.live, 1);
        assert_eq!(tree.totals.running, 0);
    }

    // MP-08/MP-09/MP-10/MP-11 A4: creation order, depth from the edge, no holder or card.
    #[test]
    fn nodes_follow_creation_order_with_their_depth() {
        let session = session(vec![
            agent("g", Some("c1"), 4),
            agent("root", None, 1),
            agent("c2", Some("root"), 3),
            agent("c1", Some("root"), 2),
            agent("other", None, 5),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        let shape = tree
            .nodes
            .iter()
            .map(|node| (node.agent_id.as_str(), node.depth))
            .collect::<Vec<_>>();
        assert_eq!(shape, vec![("c1", 1), ("c2", 1), ("g", 2)]);
        assert_eq!(tree.totals.live, 0, "idle nodes are not live");
        assert!(project_agent_tree(
            &session,
            session.agents(),
            "missing",
            &|_| false,
            &|_| None,
            &|_| None
        )
        .is_none());
    }

    fn shape(tree: &AgentTree) -> Vec<(&str, u32)> {
        tree.nodes
            .iter()
            .map(|node| (node.agent_id.as_str(), node.depth))
            .collect()
    }

    // Reviewer scenario: R and X are room agents, Y is spawned under R, then X is placed under Y.
    #[test]
    fn an_older_agent_moved_under_a_newer_descendant_stays_in_the_tree() {
        let session = session(vec![
            agent("r", None, 1),
            agent("x", Some("y"), 2),
            agent("y", Some("r"), 3),
            agent("z", Some("x"), 4),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "r",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        assert_eq!(shape(&tree), vec![("x", 2), ("y", 1), ("z", 3)]);
        let x_nodes = tree
            .nodes
            .iter()
            .filter(|node| node.agent_id == "x")
            .count();
        assert_eq!(x_nodes, 1, "listed once, as a descendant");
        assert!(session
            .agents()
            .iter()
            .find(|a| a.id() == "x")
            .unwrap()
            .is_sub_agent());
    }

    #[test]
    fn a_deep_chain_in_reverse_creation_order_keeps_every_depth() {
        let session = session(vec![
            agent("r", None, 1),
            agent("d4", Some("d3"), 2),
            agent("d3", Some("d2"), 3),
            agent("d2", Some("d1"), 4),
            agent("d1", Some("r"), 5),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "r",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        assert_eq!(
            shape(&tree),
            vec![("d4", 4), ("d3", 3), ("d2", 2), ("d1", 1)]
        );
    }

    #[test]
    fn a_parent_cycle_outside_the_root_never_loops_or_enters_the_tree() {
        let session = session(vec![
            agent("r", None, 1),
            agent("a", Some("b"), 2),
            agent("b", Some("a"), 3),
            agent("c", Some("r"), 4),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "r",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        assert_eq!(shape(&tree), vec![("c", 1)]);
    }

    fn ask(agent_id: &str) -> crate::session::RuntimeInteraction {
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel,
        };
        RuntimeInteraction::new(
            format!("ask-{agent_id}"),
            "room",
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            None,
            "Allow?",
            vec![RuntimeInteractionChoice::new("ok", "OK", "ok", None)],
            None,
            None,
            None,
        )
        .with_agent_id(agent_id)
    }

    fn liveness_json(value: serde_json::Value) -> crate::runtime::projection::AgentLiveness {
        serde_json::from_value(value).unwrap()
    }

    // W3/W6/W7: a node says what it waits on, says "stalled" with the last output, and says nothing
    // when it is idle or plainly running (a streaming node would republish its tree every few seconds).
    #[test]
    fn a_node_carries_its_wait_and_its_stall_and_nothing_when_plainly_running() {
        let session = session(vec![
            agent("root", None, 1),
            agent("waits", Some("root"), 2),
            agent("stalled", Some("root"), 3),
            agent("running", Some("root"), 4),
            agent("idle", Some("root"), 5),
        ]);
        let liveness = |id: &str| match id {
            "waits" => Some(liveness_json(serde_json::json!({
                "waiting_on": {"kind": "timer", "detail": "check review", "since_ms": 5, "due_at_ms": 99},
                "waiting_events": [{"id": "w", "kind": "timer", "label": "timer check review", "since_ms": 5,
                    "due_at_ms": 99, "work_id": "t", "wait_started_at_ms": 5}]
            }))),
            "stalled" => Some(liveness_json(serde_json::json!({
                "last_activity_at_ms": 1000, "stalled": true,
                "waiting_on": {"kind": "provider", "since_ms": 1000}
            }))),
            "running" => Some(liveness_json(serde_json::json!({
                "last_activity_at_ms": 2000,
                "waiting_on": {"kind": "provider", "since_ms": 2000}
            }))),
            _ => Some(liveness_json(serde_json::json!({}))),
        };
        let tree = super::project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_, _| false,
            &|_| None,
            &|_| None,
            &|agent| liveness(agent.id()),
            &|_| None,
        )
        .unwrap();
        let node = |id: &str| tree.nodes.iter().find(|node| node.agent_id == id).unwrap();
        let waits = node("waits").liveness.clone().unwrap();
        assert_eq!(waits.waiting_on.unwrap().due_at_ms, Some(99));
        assert_eq!(waits.waiting_events[0].label, "timer check review");
        let stalled = node("stalled").liveness.clone().unwrap();
        assert!(stalled.stalled);
        assert_eq!(stalled.last_activity_at_ms, Some(1000));
        assert!(stalled.waiting_on.is_none());
        assert_eq!(node("running").liveness, None);
        assert_eq!(node("idle").liveness, None);
    }

    // Row 36 (g): a long tool call is named in the tree with its start; a quick one reads as running.
    #[test]
    fn a_node_names_a_tool_running_over_a_minute_and_not_a_quick_one() {
        use crate::runtime::projection::{AgentLiveness, AgentWaitKind, AgentWaitingOn};
        let now = crate::session::unix_epoch_ms();
        let tool = |since_ms: u64| AgentLiveness {
            waiting_on: Some(AgentWaitingOn {
                kind: AgentWaitKind::Tool,
                detail: "Bash".into(),
                resource: None,
                since_ms,
                due_at_ms: None,
            }),
            ..Default::default()
        };
        let long = node_liveness(tool(now - 20 * 60_000)).unwrap();
        let on = long.waiting_on.unwrap();
        assert_eq!(
            (on.kind, on.detail.as_str(), on.since_ms),
            (AgentWaitKind::Tool, "Bash", now - 20 * 60_000)
        );
        assert_eq!(node_liveness(tool(now - 5_000)), None);

        // Row 2820: a quiet long-running command keeps `last_activity_at_ms` so the agent list and
        // Room still show how long it has been quiet (including after "Keep waiting" silences the
        // repeated notice), while an actively streaming command strips it to avoid tree churn.
        let mut quiet = tool(now - 20 * 60_000);
        quiet.last_activity_at_ms = Some(now - 16 * 60_000);
        assert_eq!(
            node_liveness(quiet).unwrap().last_activity_at_ms,
            Some(now - 16 * 60_000)
        );
        let mut streaming = tool(now - 20 * 60_000);
        streaming.last_activity_at_ms = Some(now - 5_000);
        assert_eq!(node_liveness(streaming).unwrap().last_activity_at_ms, None);
    }

    // W4: a card names its title, never its fields; one an agent holds is named as that agent's.
    #[test]
    fn a_pending_card_is_a_wait_named_by_its_title() {
        use crate::runtime::projection::{annotate_cards, AgentWaitKind};
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel,
        };
        let mut session = session(vec![agent("root", None, 1), agent("c1", Some("root"), 2)]);
        let card = |id: &str, agent_id: &str, title: &str| {
            RuntimeInteraction::new(
                id,
                "room",
                RuntimeInteractionKind::Permission,
                RuntimeInteractionLevel::Warning,
                Some(title.to_owned()),
                "the secret field content",
                vec![RuntimeInteractionChoice::new("ok", "OK", "ok", None)],
                None,
                None,
                None,
            )
            .with_agent_id(agent_id)
        };
        session.add_interaction_fixture(card("i-user", "c1", "Value for the Vault"));
        session.add_interaction_fixture(card("i-agent", "root", "Run the build?"));
        let quiet: crate::runtime::projection::AgentRuntimeActivity = serde_json::from_value(
            serde_json::json!({"status":"idle","prompt_status":"none","busy":false,
                "active_prompt_count":0,"queued_prompt_count":0}),
        )
        .unwrap();
        let mut activity = std::collections::BTreeMap::from([
            ("c1".to_owned(), quiet.clone()),
            ("root".to_owned(), quiet),
        ]);
        annotate_cards(
            &mut activity,
            &session,
            &std::collections::HashSet::from(["i-agent".to_owned()]),
        );
        let c1 = &activity["c1"].liveness;
        assert_eq!(c1.waiting_on.as_ref().unwrap().kind, AgentWaitKind::Card);
        assert_eq!(
            c1.waiting_events[0].label,
            "your answer on 'Value for the Vault'"
        );
        assert!(!format!("{c1:?}").contains("secret field content"));
        let root = &activity["root"].liveness;
        assert_eq!(
            root.waiting_events[0].label,
            "the answer of the agent that holds 'Run the build?'"
        );
    }

    /// Reviewer P2 (row 790): an agent waits on an older child the viewer may not see and on a newer
    /// card it may. The viewer reads the card as the wait, in `waiting_on` and its one-line wait.
    #[test]
    fn a_visible_card_names_the_wait_once_an_older_hidden_child_is_dropped() {
        use crate::runtime::projection::{
            annotate_cards, annotate_waits, AgentWaitKind, ChildAgent, SourceLabels, YieldedSources,
        };
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel,
        };
        let mut session = session(vec![agent("root", None, 1)]);
        session.add_interaction_fixture(
            RuntimeInteraction::new(
                "i-user",
                "room",
                RuntimeInteractionKind::Permission,
                RuntimeInteractionLevel::Warning,
                Some("Run the build?".to_owned()),
                "body",
                vec![RuntimeInteractionChoice::new("ok", "OK", "ok", None)],
                None,
                None,
                None,
            )
            .with_agent_id("root"),
        );
        let quiet: crate::runtime::projection::AgentRuntimeActivity = serde_json::from_value(
            serde_json::json!({"status":"idle","prompt_status":"none","busy":false,
                "active_prompt_count":0,"queued_prompt_count":0}),
        )
        .unwrap();
        let mut activity = std::collections::BTreeMap::from([("root".to_owned(), quiet)]);
        let sources = YieldedSources {
            children: vec![ChildAgent {
                parent_id: "root".into(),
                agent_id: "w1".into(),
                task_id: Some("task-w1".into()),
                room_id: "private".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent w1".into(),
                since_ms: 1_000,
            }],
            ..YieldedSources::default()
        };
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        annotate_cards(&mut activity, &session, &std::collections::HashSet::new());
        let mut liveness = activity["root"].liveness.clone();
        assert_eq!(
            liveness.waiting_on.as_ref().unwrap().kind,
            AgentWaitKind::SubAgent
        );

        liveness.hide_children(|child| child.room_id != "private");
        assert_eq!(
            liveness.waiting_on.as_ref().map(|on| on.kind),
            Some(AgentWaitKind::Card),
            "{liveness:?}"
        );
        assert!(
            liveness
                .wait_line()
                .is_some_and(|line| line.starts_with("your answer on")),
            "{liveness:?}"
        );
    }

    // A node the user holds a decision of says so; the root's own decision is no node's.
    #[test]
    fn needs_user_marks_the_nodes_whose_decision_waits_for_the_user() {
        let mut session = session(vec![
            agent("root", None, 1),
            agent("c1", Some("root"), 2),
            agent("c2", Some("root"), 3),
        ]);
        session.add_interaction_fixture(ask("c1"));
        session.add_interaction_fixture(ask("root"));
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        let held = tree
            .nodes
            .iter()
            .map(|node| (node.agent_id.as_str(), node.needs_user, node.state))
            .collect::<Vec<_>>();
        assert_eq!(
            held,
            vec![
                ("c1", true, AgentTreeState::Waiting),
                ("c2", false, AgentTreeState::Idle)
            ]
        );
        assert_eq!(
            tree.totals.needs_user, 1,
            "the count of nodes with needs_user"
        );
    }

    // A decision an ancestor agent holds keeps the node waiting without asking the user.
    #[test]
    fn a_decision_held_by_an_agent_keeps_the_node_waiting_without_the_user() {
        let mut session = session(vec![
            agent("root", None, 1),
            agent("c1", Some("root"), 2),
            agent("c2", Some("root"), 3),
        ]);
        session.add_interaction_fixture(ask("c1"));
        session.add_interaction_fixture(ask("c2"));
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|id| id == "ask-c1",
            &|_| None,
            &|_| None,
        )
        .unwrap();
        let held = tree
            .nodes
            .iter()
            .map(|node| (node.agent_id.as_str(), node.needs_user, node.state))
            .collect::<Vec<_>>();
        assert_eq!(
            held,
            vec![
                ("c1", false, AgentTreeState::Waiting),
                ("c2", true, AgentTreeState::Waiting)
            ]
        );
        assert_eq!(tree.totals.needs_user, 1);
    }

    #[test]
    fn archived_is_ended_and_leaves_the_live_total() {
        let mut ended = agent("c1", Some("root"), 2);
        ended.set_archived(true);
        let session = session(vec![
            agent("root", None, 1),
            ended,
            agent("c2", Some("root"), 3),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|id| (id == "c2").then_some(99),
            &|_| None,
        )
        .unwrap();
        assert_eq!(tree.nodes[0].state, AgentTreeState::Ended);
        assert_eq!(tree.nodes[1].state, AgentTreeState::Idle);
        assert_eq!(tree.nodes[1].deadline_ms, Some(99));
        assert_eq!(
            tree.totals.live, 0,
            "an ended and an idle node are not live"
        );
    }

    // The client's live states are starting, running, waiting and unreachable: a child whose latest
    // turn finished is idle with its outcome and no longer counts, or the view stays open on done rows.
    #[test]
    fn a_child_whose_turn_finished_is_idle_and_not_live() {
        let session = session(vec![
            agent("root", None, 1),
            agent("done", Some("root"), 2),
            agent("cancelled", Some("root"), 3),
            agent("busy", Some("root"), 4),
            agent("parked", Some("root"), 5),
        ]);
        let finished = |outcome| NodeTurn {
            outcome: Some(TurnOutcome::new(outcome, false, "")),
            ..NodeTurn::default()
        };
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|id| match id {
                "done" => Some(finished(TurnOutcomeKind::Completed)),
                "cancelled" => Some(finished(TurnOutcomeKind::Cancelled)),
                "parked" => Some(NodeTurn {
                    active: true,
                    parked: true,
                    ..NodeTurn::default()
                }),
                _ => Some(NodeTurn {
                    active: true,
                    ..NodeTurn::default()
                }),
            },
        )
        .unwrap();
        let states = tree.nodes.iter().map(|node| node.state).collect::<Vec<_>>();
        assert_eq!(
            states,
            vec![
                AgentTreeState::Idle,
                AgentTreeState::Idle,
                AgentTreeState::Running,
                AgentTreeState::Waiting,
            ]
        );
        assert_eq!(tree.totals.live, 2);
        assert_eq!(tree.totals.running, 1);
    }

    /// Row 816 (review 1868 P1 #2): a node names the prompt it runs now, which a Stop of that turn names; a node with no
    /// prompt names none.
    #[test]
    fn a_node_names_the_prompt_it_runs_now() {
        let mut session = session(vec![
            agent("root", None, 1),
            agent("busy", Some("root"), 2),
            agent("idle", Some("root"), 3),
        ]);
        session.mirror_agent_prompt_state(
            "busy",
            Some(crate::session::PromptQueueItem::new(
                "turn-busy",
                "attachment-a",
                "busy",
                "work",
                crate::session::PromptStatus::Running,
            )),
            std::collections::VecDeque::new(),
        );
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap();
        let prompts = tree
            .nodes
            .iter()
            .map(|node| (node.agent_id.as_str(), node.active_prompt_id.as_deref()))
            .collect::<Vec<_>>();
        assert_eq!(prompts, [("busy", Some("turn-busy")), ("idle", None)]);
        let wire = serde_json::to_value(&tree.nodes[1]).unwrap();
        assert!(
            wire.get("active_prompt_id").is_none(),
            "absent while the node runs nothing"
        );
    }

    fn settings_child(
        id: &str,
        parent: &str,
        at: u64,
        mode: Option<AgentExecutionMode>,
        level: Option<AgentPermissionLevel>,
        effort: Option<&str>,
    ) -> AgentInstance {
        let mut child = AgentInstance::new(
            id,
            id,
            "room",
            Some(id.to_owned()),
            "codex",
            None,
            effort.map(str::to_owned),
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        child.set_parent_agent(Some(AgentRef::local(parent)));
        child.set_created_at_ms_for_test(at);
        child.set_execution_mode_override(mode);
        child.set_permission_level_override(level);
        child
    }

    fn settings_of(
        tree: &AgentTree,
    ) -> Vec<(&str, AgentExecutionMode, AgentPermissionLevel, Option<&str>)> {
        tree.nodes
            .iter()
            .map(|node| {
                (
                    node.agent_id.as_str(),
                    node.execution_mode.expect("the kernel reports the mode"),
                    node.permission_level
                        .expect("the kernel reports the permission level"),
                    node.effort.as_deref(),
                )
            })
            .collect()
    }

    fn read_tree(session: &RuntimeSession) -> AgentTree {
        project_agent_tree(
            session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| None,
        )
        .unwrap()
    }

    // A child shows the mode, permission level and variant it really runs with, not a default.
    #[test]
    fn a_node_reports_its_mode_permission_level_and_effort() {
        let session = session(vec![
            agent("root", None, 1),
            settings_child(
                "plan",
                "root",
                2,
                Some(AgentExecutionMode::Plan),
                Some(AgentPermissionLevel::Required),
                Some("high"),
            ),
            settings_child("plain", "root", 3, None, None, None),
        ]);
        let tree = read_tree(&session);
        assert_eq!(
            settings_of(&tree),
            vec![
                (
                    "plan",
                    AgentExecutionMode::Plan,
                    AgentPermissionLevel::Required,
                    Some("high")
                ),
                (
                    "plain",
                    AgentExecutionMode::Build,
                    AgentPermissionLevel::Yolo,
                    None
                ),
            ]
        );
        let wire = serde_json::to_value(&tree.nodes[1]).unwrap();
        assert!(
            wire.get("effort").is_none(),
            "no effort is no field: {wire}"
        );
        assert_eq!(wire["execution_mode"], "build");
        assert_eq!(wire["permission_level"], "yolo");
        let wire = serde_json::to_value(&tree.nodes[0]).unwrap();
        assert_eq!(
            (
                &wire["execution_mode"],
                &wire["permission_level"],
                &wire["effort"]
            ),
            (&"plan".into(), &"required".into(), &"high".into())
        );
    }

    // The value is the one approval gating uses: a child above its parent chain shows the cap.
    #[test]
    fn a_node_shows_the_level_its_parent_chain_caps_it_to() {
        let mut capped_root = agent("root", None, 1);
        capped_root.set_execution_mode_override(Some(AgentExecutionMode::Plan));
        capped_root.set_permission_level_override(Some(AgentPermissionLevel::Required));
        let session = session(vec![
            capped_root,
            settings_child(
                "raised",
                "root",
                2,
                Some(AgentExecutionMode::Build),
                Some(AgentPermissionLevel::Yolo),
                None,
            ),
            settings_child("unset", "root", 3, None, None, None),
            settings_child(
                "grand",
                "raised",
                4,
                Some(AgentExecutionMode::Build),
                Some(AgentPermissionLevel::Yolo),
                None,
            ),
        ]);
        let tree = read_tree(&session);
        for node in &tree.nodes {
            let agent = session
                .agents()
                .iter()
                .find(|agent| agent.id() == node.agent_id)
                .unwrap();
            let gated = crate::session::effective_agent_execution_config_in_tree(
                &session,
                agent,
                session.agents(),
            );
            assert_eq!(
                (node.execution_mode, node.permission_level),
                (Some(gated.mode), Some(gated.permission_level)),
                "{}",
                node.agent_id
            );
            assert_eq!(node.execution_mode, Some(AgentExecutionMode::Plan));
            assert_eq!(node.permission_level, Some(AgentPermissionLevel::Required));
        }
    }

    // A collaborator who may not view parameters reads no settings either.
    #[test]
    fn settings_follow_the_parameters_redaction() {
        let mut node_tree = read_tree(&session(vec![
            agent("root", None, 1),
            settings_child("c", "root", 2, None, None, None),
        ]));
        let node = &mut node_tree.nodes[0];
        node.execution_mode = Some(AgentExecutionMode::Plan);
        node.permission_level = Some(AgentPermissionLevel::Required);
        node.effort = Some("high".to_owned());
        redact_parameters(node);
        assert_eq!(
            (
                node.execution_mode,
                node.permission_level,
                node.effort.as_deref()
            ),
            (None, None, None)
        );
    }

    // A sub-agent is in no Room agent list, so its usage limit stop reaches a client with its node.
    #[test]
    fn a_child_usage_limit_stop_travels_with_its_node_until_the_parameters_are_redacted() {
        let mut child = settings_child("c", "root", 2, None, None, None);
        child.set_usage_limit_stop(Some(crate::agent::UsageLimitStop {
            prompt_id: "p".into(),
            provider: "codex".into(),
            account_profile: "work".into(),
            account_label: "work".into(),
            stopped_at_ms: 3,
            resumes_at_ms: None,
            refused: 0,
            state: crate::agent::UsageLimitStopState::Asking,
        }));
        let mut tree = read_tree(&session(vec![agent("root", None, 1), child]));
        let node = &mut tree.nodes[0];
        assert_eq!(
            node.usage_limit_stop.as_ref().map(|stop| &stop.state),
            Some(&crate::agent::UsageLimitStopState::Asking)
        );
        redact_parameters(node);
        assert!(node.usage_limit_stop.is_none());
    }

    #[test]
    fn redact_parameters_clears_error_reason_while_keeping_state_and_outcome() {
        let mut failed = agent("failed", Some("root"), 2);
        failed.set_state(crate::agent::AgentState::Error);
        let session = session(vec![agent("root", None, 1), failed]);
        let outcome = TurnOutcome::new(
            TurnOutcomeKind::UsageLimit,
            false,
            "codex account `Owner Secret Name`: usage allowance is exhausted",
        );
        let mut tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| {
                Some(NodeTurn {
                    outcome: Some(outcome.clone()),
                    ..NodeTurn::default()
                })
            },
        )
        .unwrap();
        let node = &mut tree.nodes[0];
        assert!(node.reason.is_some());
        redact_parameters(node);
        assert_eq!(node.state, AgentTreeState::Error);
        assert_eq!(node.outcome, Some(TurnOutcomeKind::UsageLimit));
        assert!(
            node.reason.is_none(),
            "redacted node must not expose owner account/provider details in reason"
        );
    }

    #[test]
    fn error_nodes_preserve_the_failed_turn_reason_and_kind() {
        let mut failed = agent("failed", Some("root"), 2);
        failed.set_state(crate::agent::AgentState::Error);
        let session = session(vec![agent("root", None, 1), failed]);
        for kind in [
            TurnOutcomeKind::ModelRefused,
            TurnOutcomeKind::Network,
            TurnOutcomeKind::Other,
        ] {
            let outcome = TurnOutcome::new(kind, false, "The provider declined this request.");
            let tree = project_agent_tree(
                &session,
                session.agents(),
                "root",
                &|_| false,
                &|_| None,
                &|_| {
                    Some(NodeTurn {
                        outcome: Some(outcome.clone()),
                        ..NodeTurn::default()
                    })
                },
            )
            .unwrap();
            assert_eq!(tree.nodes[0].state, AgentTreeState::Error);
            assert_eq!(tree.nodes[0].outcome, Some(kind));
            assert_eq!(
                tree.nodes[0].reason.as_deref(),
                Some(outcome.reason.as_str())
            );
            assert_eq!(
                serde_json::to_value(&tree).unwrap()["nodes"][0]["reason"],
                outcome.reason
            );
        }
    }

    #[test]
    fn only_error_nodes_with_a_failed_outcome_publish_a_reason() {
        let mut failed = agent("failed", Some("root"), 2);
        failed.set_state(crate::agent::AgentState::Error);
        let session = session(vec![
            agent("root", None, 1),
            failed,
            agent("idle", Some("root"), 3),
        ]);
        for outcome in [
            TurnOutcome::completed(),
            TurnOutcome::cancelled(),
            TurnOutcome::new(TurnOutcomeKind::ModelRefused, false, ""),
        ] {
            let tree = project_agent_tree(
                &session,
                session.agents(),
                "root",
                &|_| false,
                &|_| None,
                &|_| {
                    Some(NodeTurn {
                        outcome: Some(outcome.clone()),
                        ..NodeTurn::default()
                    })
                },
            )
            .unwrap();
            assert!(tree.nodes.iter().all(|node| node.reason.is_none()));
            assert!(serde_json::to_value(&tree).unwrap()["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|node| node.get("reason").is_none()));
        }
        let outcome = TurnOutcome::new(
            TurnOutcomeKind::ModelRefused,
            false,
            "The provider declined this request.",
        );
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "root",
            &|_| false,
            &|_| None,
            &|_| {
                Some(NodeTurn {
                    outcome: Some(outcome.clone()),
                    ..NodeTurn::default()
                })
            },
        )
        .unwrap();
        assert!(tree
            .nodes
            .iter()
            .find(|node| node.agent_id == "failed")
            .unwrap()
            .reason
            .is_some());
        assert!(tree
            .nodes
            .iter()
            .find(|node| node.agent_id == "idle")
            .unwrap()
            .reason
            .is_none());
    }

    // The client controller tests read this file as the kernel's answer once every child finished.
    #[test]
    fn the_tree_of_finished_children_is_the_shared_client_fixture() {
        let session = session(vec![
            agent("room", None, 1),
            agent("done", Some("room"), 2),
            agent("cancelled", Some("room"), 3),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "room",
            &|_| false,
            &|_| None,
            &|id| {
                Some(NodeTurn {
                    outcome: Some(if id == "done" {
                        TurnOutcome::completed()
                    } else {
                        TurnOutcome::cancelled()
                    }),
                    ..NodeTurn::default()
                })
            },
        )
        .unwrap();
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../fixtures/agent-tree-finished.json"
        ))
        .unwrap();
        assert_eq!(serde_json::to_value(&tree).unwrap(), fixture);
    }

    #[test]
    fn unreachable_leased_turn_projects_as_unreachable_and_counts_as_live() {
        let session = session(vec![
            agent("room", None, 1),
            agent("remote", Some("room"), 2),
        ]);
        let tree = project_agent_tree(
            &session,
            session.agents(),
            "room",
            &|_| false,
            &|_| None,
            &|id| {
                (id == "remote").then(|| NodeTurn {
                    active: true,
                    unreachable: true,
                    ..NodeTurn::default()
                })
            },
        )
        .unwrap();
        assert_eq!(tree.nodes[0].state, AgentTreeState::Unreachable);
        assert_eq!(tree.totals.live, 1);
        assert_eq!(tree.totals.running, 0);
    }
}
