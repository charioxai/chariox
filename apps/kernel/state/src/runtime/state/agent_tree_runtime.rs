//! `ListDescendants`: the sub-agents below one agent, read from the room, and
//! the tree change event followers get when what that read returns differs.
use super::*;
use crate::agent::tree_rev;
use crate::durable_state::agent_lifecycle::ExecutionState;
use crate::local::{
    AgentTree, EventRefs, ListDescendantsRequest, LocalDaemonResponse, OutsideEventValue,
};
use crate::runtime::agent_tree_projection::{project_agent_tree, tree_for_viewer, NodeTurn};
use std::hash::{Hash, Hasher};

enum TreeProcessMode<'a> {
    Blocking,
    Nonblocking {
        room_processes: &'a [crate::runtime::process_resources::SessionProcess],
    },
}

impl KernelRuntimeState {
    pub fn list_descendants(
        &self,
        caller_user_id: &str,
        request: ListDescendantsRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let session = self.owned.session_store.get_session(&request.session_id)?;
        if !self.is_room_member(&session, caller_user_id) {
            return Err(DaemonError::SessionAccessDenied {
                session_id: request.session_id,
                user_id: caller_user_id.to_string(),
            });
        }
        let tasks = self
            .owned
            .durable_state_store
            .agent_latest_tasks_for_room(&request.session_id)?;
        let agents = self.owned.agent_store.list_agents();
        let active_turns = self.active_turn_snapshot();
        let (tree, _) = self
            .read_agent_tree(
                &session,
                &request.agent_id,
                &tasks,
                &agents,
                &active_turns,
                TreeProcessMode::Blocking,
            )
            .ok_or_else(|| DaemonError::AgentNotInSession {
                session_id: request.session_id.clone(),
                agent_id: request.agent_id.clone(),
            })?;
        let member = self.room_member_user_id_in(session.owner_user_id(), caller_user_id);
        let tree = tree_for_viewer(tree, &session, &agents, &member, &|agent_owner| {
            self.owned
                .acts_for_owner_in(session.owner_user_id(), caller_user_id, agent_owner)
        });
        Ok(LocalDaemonResponse::AgentTree { tree })
    }

    /// The tree below `root` with its revision, and the fingerprint that revision stands for.
    fn read_agent_tree(
        &self,
        session: &crate::session::RuntimeSession,
        root: &str,
        tasks: &[crate::durable_state::agent_lifecycle::AgentTaskExecution],
        agents: &[crate::agent::AgentInstance],
        active_turns: &std::collections::BTreeMap<String, crate::app::ActiveTurnState>,
        process_mode: TreeProcessMode<'_>,
    ) -> Option<(AgentTree, u64)> {
        let store = &self.owned.durable_state_store;
        let held_by_agent = self.owned.cards_agents_hold([session]);
        let contended = std::cell::Cell::new(false);
        let room_activity = std::cell::RefCell::new(std::collections::HashMap::<
            String,
            Option<
                std::collections::BTreeMap<
                    String,
                    crate::runtime::projection::AgentRuntimeActivity,
                >,
            >,
        >::new());
        let mut tree = project_agent_tree(
            session,
            agents,
            root,
            &|room, interaction_id| {
                if room.id() == session.id() {
                    held_by_agent.contains(interaction_id)
                } else {
                    self.owned
                        .cards_agents_hold([room])
                        .contains(interaction_id)
                }
            },
            &|agent| {
                store
                    .agent_deadline(agent.session_id(), agent.id())
                    .ok()
                    .flatten()
                    .map(|deadline| (deadline.deadline_ms, deadline.state))
            },
            &|agent| {
                let active = active_turns.values().any(|turn| {
                    turn.session_id == agent.session_id() && turn.agent_id == agent.id()
                });
                let other_task;
                let task = if agent.session_id() == session.id() {
                    tasks.iter().rev().find(|task| task.agent_id == agent.id())
                } else {
                    other_task = store
                        .agent_latest_task(agent.session_id(), agent.id())
                        .ok()
                        .flatten();
                    other_task.as_ref()
                };
                let outcome = if agent.state() == crate::agent::AgentState::Error {
                    self.owned
                        .latest_recorded_turn_outcome(agent.session_id(), agent.id())
                        .filter(crate::provider::TurnOutcome::is_error)
                        .or_else(|| {
                            task.filter(|task| {
                                matches!(
                                    task.state,
                                    ExecutionState::Done | ExecutionState::Cancelled
                                )
                            })
                            .map(|task| self.owned.finished_task_outcome(task, None))
                        })
                } else if let Some(task) = task {
                    matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
                        .then(|| self.owned.finished_task_outcome(task, None))
                } else if !active {
                    let agent_room = (agent.session_id() != session.id())
                        .then(|| {
                            self.owned
                                .session_store
                                .get_session(agent.session_id())
                                .ok()
                        })
                        .flatten();
                    let has_active_prompt = agent_room
                        .as_ref()
                        .unwrap_or(session)
                        .active_prompt_for_agent(agent.id())
                        .is_some();
                    (!has_active_prompt)
                        .then(|| {
                            self.owned
                                .latest_recorded_turn_outcome(agent.session_id(), agent.id())
                        })
                        .flatten()
                } else {
                    None
                };
                let unreachable = agent.remote_execution().is_some_and(|binding| {
                    task.is_some_and(|task| {
                        matches!(
                            task.state,
                            ExecutionState::Working
                                | ExecutionState::Waiting
                                | ExecutionState::Blocked
                        ) && self.is_leased_task_unreachable(&task.task_id, binding)
                    })
                });
                Some(NodeTurn {
                    active,
                    parked: task.is_some_and(|task| task.state == ExecutionState::Waiting),
                    blocked: task.is_some_and(|task| task.state == ExecutionState::Blocked),
                    unreachable,
                    outcome,
                })
            },
            &|agent| {
                if contended.get() {
                    return None;
                }
                // One read of a Room's agent activity serves every node in it.
                let mut rooms = room_activity.borrow_mut();
                let activity = rooms
                    .entry(agent.session_id().to_owned())
                    .or_insert_with(|| {
                        // The stored Room has no agents of its own: sub-agents live in the agent store.
                        let Ok(room) = self.session_with_agents(agent.session_id()) else {
                            return Some(Default::default());
                        };
                        match process_mode {
                            TreeProcessMode::Blocking => self.agent_activity_for_tree(&room, false),
                            TreeProcessMode::Nonblocking { room_processes }
                                if agent.session_id() == session.id() =>
                            {
                                let activity = self.agent_activity_for_tree_with_processes(
                                    &room,
                                    room_processes,
                                    true,
                                );
                                if activity.is_none() {
                                    contended.set(true);
                                }
                                activity
                            }
                            TreeProcessMode::Nonblocking { .. } => {
                                let activity = self.agent_activity_for_tree(&room, true);
                                if activity.is_none() {
                                    contended.set(true);
                                }
                                activity
                            }
                        }
                    });
                activity
                    .as_ref()?
                    .get(agent.id())
                    .map(|activity| activity.liveness.clone())
            },
            &|room| self.owned.session_store.get_session(room).ok(),
        )?;
        if contended.get() {
            return None;
        }
        let fingerprint = tree_change_fingerprint(&tree);
        tree.rev = tree_rev::observe(session.id(), root, fingerprint);
        Some((tree, fingerprint))
    }

    /// Tells followers of every tree that changed since the last pass to read it again.
    /// Run by the wake scheduler: a change is noticed whatever caused it, and several
    /// changes within one pass make one event.
    pub fn publish_changed_agent_trees(&self) {
        let agents = self.owned.agent_store.list_agents();
        let parents = agents
            .iter()
            .filter_map(|agent| agent.parent_agent_id())
            .collect::<std::collections::HashSet<_>>();
        let mut candidate_sessions: BTreeSet<String> =
            tree_rev::seen_sessions().into_iter().collect();
        for agent in &agents {
            if parents.contains(agent.id()) {
                candidate_sessions.insert(agent.session_id().to_owned());
            }
        }
        if candidate_sessions.is_empty() {
            return;
        }
        let active_turns = self.active_turn_snapshot();
        for session_id in candidate_sessions {
            let Ok(session) = self.owned.session_store.get_session(&session_id) else {
                continue;
            };
            if session.status() == crate::session::SessionStatus::Ended {
                continue;
            }
            // A root that lost its last child still has a change to announce.
            let mut roots = tree_rev::seen_roots(&session_id);
            roots.extend(
                agents
                    .iter()
                    .filter(|agent| {
                        agent.session_id() == session.id() && parents.contains(agent.id())
                    })
                    .map(|agent| agent.id().to_owned()),
            );
            roots.sort();
            roots.dedup();
            if roots.is_empty() {
                continue;
            }
            // Skip this room on a contended tick rather than publishing an incomplete snapshot.
            let Some(room_processes) = self.session_processes_nonblocking(&session_id) else {
                continue;
            };
            let Ok(tasks) = self
                .owned
                .durable_state_store
                .agent_latest_tasks_for_room(&session_id)
            else {
                continue;
            };
            for root in roots {
                let Some((tree, fingerprint)) = self.read_agent_tree(
                    &session,
                    &root,
                    &tasks,
                    &agents,
                    &active_turns,
                    TreeProcessMode::Nonblocking {
                        room_processes: &room_processes,
                    },
                ) else {
                    continue;
                };
                if !tree_rev::claim_publication(&session_id, &root, fingerprint, tree.rev) {
                    continue;
                }
                if let Err(error) = self.owned.durable_state_store.outside_publish(
                    &session_id,
                    Some(&root),
                    OutsideEventValue::AgentTree {
                        root: root.clone(),
                        rev: tree.rev,
                    },
                    "agent tree changed",
                    EventRefs::default(),
                ) {
                    tracing::warn!(%error, %root, "A4: tree change event not published");
                }
                // The room's own clients hear of the change through their projection.
                self.owned
                    .session_projection
                    .record_session_change(&session_id);
            }
        }
        tree_rev::retain(|session, root| {
            self.owned
                .agent_store
                .get_session_agents(session)
                .iter()
                .any(|agent| agent.id() == root)
        });
    }
}

/// Fingerprint of what a watcher or Room view sees change in a tree: membership, hierarchy,
/// state, outcome, deadline, held waits/cards, and stall state. Volatile activity clocks
/// (`last_activity_at_ms`), per-sample `/proc` command jitter (`Tool` wait `since_ms`/`detail`),
/// and `stop_ends` progress ordering stay out of the fingerprint while readers of `ListDescendants`
/// still receive the freshest projection.
fn tree_change_fingerprint(tree: &AgentTree) -> u64 {
    let normalized_nodes: Vec<_> = tree
        .nodes
        .iter()
        .map(|node| {
            let mut node = node.clone();
            node.liveness = node.liveness.take().and_then(fingerprint_liveness);
            node
        })
        .collect();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&(&tree.totals, &normalized_nodes))
        .unwrap_or_default()
        .hash(&mut hasher);
    hasher.finish()
}

fn fingerprint_liveness(
    mut liveness: crate::runtime::projection::AgentLiveness,
) -> Option<crate::runtime::projection::AgentLiveness> {
    use crate::runtime::projection::AgentWaitKind;
    liveness.last_activity_at_ms = None;
    if let Some(on) = &mut liveness.waiting_on {
        if on.kind == AgentWaitKind::Tool {
            on.detail.clear();
            on.since_ms = 0;
            on.due_at_ms = None;
        }
    }
    liveness.stop_ends.sort();
    (!liveness.is_quiet()).then_some(liveness)
}
