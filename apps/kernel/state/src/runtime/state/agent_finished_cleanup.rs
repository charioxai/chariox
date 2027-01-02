//! Atomic fenced cleanup of finished sub-agent subtrees (row 568).
//!
//! Planning and fencing happen under one canonical lock sequence
//! (`pending_interactions.mutation` -> `session_store.read` -> `prompt_state_owner`),
//! so every concurrent prompt admission, durable inbox send, turn adoption,
//! reparenting, or child spawn across any Room is strictly serialized with the
//! finishedness decision:
//! - work admitted before the fence keeps that descendant and its ancestor chain;
//! - work arriving after the fence is refused cleanly rather than silently destroyed.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::agent::{AgentInstance, AgentState};
use crate::local::{FinishedCleanupAgent, KeptCleanupAgent};

#[cfg(any(test, feature = "test-support"))]
type BeforeTeardownHook =
    Box<dyn FnOnce(&[FinishedCleanupAgent], &[KeptCleanupAgent]) + Send + 'static>;

#[cfg(any(test, feature = "test-support"))]
static BEFORE_TEARDOWN_HOOK: std::sync::Mutex<Option<BeforeTeardownHook>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub fn install_before_teardown_hook(
    hook: impl FnOnce(&[FinishedCleanupAgent], &[KeptCleanupAgent]) + Send + 'static,
) {
    *BEFORE_TEARDOWN_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
}

#[cfg(any(test, feature = "test-support"))]
fn take_before_teardown_hook() -> Option<BeforeTeardownHook> {
    BEFORE_TEARDOWN_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

#[cfg(any(test, feature = "test-support"))]
static BEFORE_OWNER_CHECK_HOOK: std::sync::Mutex<Option<Box<dyn FnOnce() + Send + 'static>>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub fn install_before_owner_check_hook(hook: impl FnOnce() + Send + 'static) {
    *BEFORE_OWNER_CHECK_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
}

#[cfg(any(test, feature = "test-support"))]
fn run_before_owner_check_hook() {
    if let Some(hook) = BEFORE_OWNER_CHECK_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        hook();
    }
}

struct DeletionFenceGuard {
    prompts: crate::runtime::prompt_state::PromptStateOwner,
    armed: BTreeSet<String>,
}

impl DeletionFenceGuard {
    fn new(prompts: crate::runtime::prompt_state::PromptStateOwner, ids: Vec<String>) -> Self {
        Self {
            prompts,
            armed: ids.into_iter().collect(),
        }
    }

    fn disarm(&mut self, ids: &[String]) {
        for id in ids {
            self.armed.remove(id);
        }
    }
}

impl Drop for DeletionFenceGuard {
    fn drop(&mut self) {
        if !self.armed.is_empty() {
            self.prompts
                .unfence_for_deletion(self.armed.iter().map(String::as_str));
        }
    }
}

struct PlannedFinishedCleanup {
    deleted: Vec<FinishedCleanupAgent>,
    kept: Vec<KeptCleanupAgent>,
    /// Roots to tear down, each paired with every selected agent ID in its subtree.
    selected_roots: Vec<(AgentInstance, Vec<String>)>,
    fenced_ids: Vec<String>,
}

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn prompt_state_owner_for_test(&self) -> crate::runtime::prompt_state::PromptStateOwner {
        self.owned.prompt_state_owner.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn spawn_agent_for_test(
        &self,
        request: crate::agent::CreateAgentRequest,
    ) -> Result<AgentInstance, DaemonError> {
        self.owned.spawn_agent(request)
    }

    pub async fn destroy_agent(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let (root, selected) = {
            // Use the same lock order as finished cleanup. No move, new child or
            // prompt may slip between reading the tree and fencing its members.
            let _interactions = self
                .owned
                .pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "destroy agent",
                    message: "Interaction store is unavailable".into(),
                })?;
            let sessions = self.owned.session_store.read();
            #[cfg(any(test, feature = "test-support"))]
            run_before_owner_check_hook();
            let root = self.owned.ensure_agent_owner_with_sessions(
                &sessions,
                agent_id,
                caller_user_id,
                "destroy agent",
            )?;
            let children = self.descendants_depth_first(agent_id);
            let mut ids = Vec::with_capacity(children.len() + 1);
            for agent in std::iter::once(&root).chain(&children) {
                if agent.agent_move().is_some()
                    || self
                        .owned
                        .agent_moves
                        .dispatch_fenced(agent.session_id(), agent.id())
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "destroy agent",
                        message: "An agent is moving. Try again when the move finishes.".into(),
                    });
                }
                ids.push(agent.id().to_owned());
            }
            self.owned
                .prompt_state_owner
                .plan_and_fence_deletion(|view| {
                    if ids.iter().any(|id| view.is_fenced(id)) {
                        return Err(DaemonError::LocalTransport {
                            operation: "destroy agent",
                            message: "An agent is already being deleted".into(),
                        });
                    }
                    Ok(((root, ids.clone()), ids))
                })?
        };
        let mut guard =
            DeletionFenceGuard::new(self.owned.prompt_state_owner.clone(), selected.clone());
        self.delete_fenced_subtree(&root, &selected, caller_user_id, &mut guard)
            .await
    }

    async fn delete_fenced_subtree(
        &self,
        root: &AgentInstance,
        ids: &[String],
        caller: &str,
        guard: &mut DeletionFenceGuard,
    ) -> Result<AgentInstance, DaemonError> {
        if ids.len() == 1 {
            return self.destroy_one_agent(root.id(), caller, false).await;
        }
        // Keep the entire tree at home until every worker has answered. A refusal
        // drops the fences without leaving a deletion for the scheduler to finish.
        let mut ended = BTreeMap::new();
        for id in ids {
            let agent = self.owned.agent_store.get_agent(id)?;
            if let Some(binding) = agent.remote_execution() {
                self.end_deleting_agent_lease(id, binding, false).await?;
                ended.insert(id.clone(), binding.execution_lease_id.clone());
            }
        }
        self.mark_selected_subtree_deleting(root, ids, caller)?;
        // After the durable mark, interrupted work belongs to the recovery pass.
        guard.disarm(ids);
        self.destroy_confirmed_subtree(root.id(), caller, &ended)
            .await
    }

    pub async fn delete_finished_agents_in_session(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        caller_agent_id: Option<&str>,
        dry_run: bool,
    ) -> Result<(Vec<FinishedCleanupAgent>, Vec<KeptCleanupAgent>), DaemonError> {
        self.authorize_current_external_command()?;
        let planned = self.plan_and_fence_finished_cleanup(
            session_id,
            agent_id,
            caller_user_id,
            caller_agent_id,
            dry_run,
        )?;
        if dry_run || planned.selected_roots.is_empty() {
            return Ok((planned.deleted, planned.kept));
        }

        let mut fence_guard =
            DeletionFenceGuard::new(self.owned.prompt_state_owner.clone(), planned.fenced_ids);

        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = take_before_teardown_hook() {
            hook(&planned.deleted, &planned.kept);
        }

        for (root, subtree_ids) in &planned.selected_roots {
            self.delete_fenced_subtree(root, subtree_ids, caller_user_id, &mut fence_guard)
                .await?;
        }

        Ok((planned.deleted, planned.kept))
    }

    fn plan_and_fence_finished_cleanup(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        caller_agent_id: Option<&str>,
        dry_run: bool,
    ) -> Result<PlannedFinishedCleanup, DaemonError> {
        // Canonical lock order: pending_interactions.mutation -> session_store -> prompt_state_owner.
        let _interactions_guard =
            self.owned
                .pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "delete finished agents",
                    message: "Interaction store is unavailable".into(),
                })?;
        let sessions = self.owned.session_store.read();
        #[cfg(any(test, feature = "test-support"))]
        run_before_owner_check_hook();
        let all_agents = self.owned.agent_store.list_agents();
        let by_id: BTreeMap<&str, &AgentInstance> =
            all_agents.iter().map(|agent| (agent.id(), agent)).collect();
        let target = by_id
            .get(agent_id)
            .copied()
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if target.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        self.owned.ensure_agent_owner_with_sessions(
            &sessions,
            target.id(),
            caller_user_id,
            "delete finished agents",
        )?;

        let mut children_by_parent: BTreeMap<&str, Vec<&AgentInstance>> = BTreeMap::new();
        for agent in &all_agents {
            if let Some(parent_id) = agent.parent_agent_id() {
                children_by_parent.entry(parent_id).or_default().push(agent);
            }
        }
        for children in children_by_parent.values_mut() {
            children.sort_by(|left, right| {
                (left.created_at_ms(), left.id()).cmp(&(right.created_at_ms(), right.id()))
            });
        }

        // Pre-order traversal for stable output and post-order evaluation.
        let mut preorder: Vec<&AgentInstance> = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut stack = vec![target];
        while let Some(node) = stack.pop() {
            if !seen.insert(node.id()) {
                continue;
            }
            preorder.push(node);
            if let Some(children) = children_by_parent.get(node.id()) {
                for child in children.iter().rev() {
                    stack.push(child);
                }
            }
        }

        // Compute caller ancestor set so an agent never deletes itself or an agent above it.
        let mut protected_caller_chain: BTreeSet<&str> = BTreeSet::new();
        if let Some(mut cursor) = caller_agent_id {
            while protected_caller_chain.insert(cursor) {
                match by_id.get(cursor).and_then(|agent| agent.parent_agent_id()) {
                    Some(parent) => cursor = parent,
                    None => break,
                }
            }
        }

        let pending_agent_ids: BTreeSet<String> = self
            .owned
            .pending_interactions
            .write()
            .values()
            .filter_map(|pending| {
                pending
                    .agent_lifetime
                    .as_ref()
                    .map(|life| life.agent_id.clone())
            })
            .collect();

        self.owned
            .prompt_state_owner
            .plan_and_fence_deletion(|fence| {
                let mut keep_reasons: BTreeMap<String, String> = BTreeMap::new();

                // Evaluate bottom-up (reverse preorder guarantees children precede parents).
                for node in preorder.iter().rev() {
                    let mut reason = if protected_caller_chain.contains(node.id()) {
                        Some("caller or ancestor of caller".to_string())
                    } else if fence.is_fenced(node.id()) {
                        Some("deletion already in progress".to_string())
                    } else if !self.same_owner(caller_user_id, node.owner_user_id()) {
                        Some("owned by another user".to_string())
                    } else if node.state() == AgentState::Working {
                        Some("running".to_string())
                    } else if node.agent_move().is_some()
                        || self
                            .owned
                            .agent_moves
                            .dispatch_fenced(node.session_id(), node.id())
                    {
                        Some("agent move in progress".to_string())
                    } else if pending_agent_ids.contains(node.id()) {
                        Some("pending decision".to_string())
                    } else {
                        None
                    };

                    if reason.is_none() {
                        if let Ok(session) = sessions.get_session(node.session_id()) {
                            if fence.has_active_or_transitioning_prompt(&session, node.id()) {
                                reason = Some("running".to_string());
                            } else if fence.has_queued_prompts(&session, node.id()) {
                                reason = Some("queued prompt".to_string());
                            } else if session.active_interaction_for_agent(node.id()).is_some() {
                                reason = Some("pending decision".to_string());
                            } else if session.workflow_runs().iter().any(|run| {
                                !run.status().is_terminal()
                                    && (run.created_by_agent_id() == Some(node.id())
                                        || run
                                            .runtime_agent_ids_by_node()
                                            .values()
                                            .any(|id| id == node.id())
                                        || run
                                            .node_runs()
                                            .iter()
                                            .any(|nr| nr.agent_id() == node.id()))
                            }) {
                                reason = Some("unsettled workflow run".to_string());
                            }
                        }
                    }

                    if reason.is_none() {
                        let unfinished = self
                            .owned
                            .durable_state_store
                            .agent_unfinished_tasks(node.session_id(), Some(node.id()))?;
                        if !unfinished.is_empty() {
                            reason = Some("unfinished task".to_string());
                        }
                    }

                    if reason.is_none()
                        && self
                            .owned
                            .durable_state_store
                            .agent_has_live_wakes(node.session_id(), node.id())?
                    {
                        reason = Some("scheduled wake".to_string());
                    }

                    if reason.is_none()
                        && self
                            .owned
                            .durable_state_store
                            .agent_has_unread_work(node.session_id(), node.id())?
                    {
                        reason = Some("pending inbox message".to_string());
                    }

                    if reason.is_none() {
                        if let Some(children) = children_by_parent.get(node.id()) {
                            if let Some(kept_child) = children
                                .iter()
                                .find(|child| keep_reasons.contains_key(child.id()))
                            {
                                let label = kept_child.alias().unwrap_or_else(|| kept_child.id());
                                reason = Some(format!("has active descendant `{label}`"));
                            }
                        }
                    }

                    if let Some(reason) = reason {
                        keep_reasons.insert(node.id().to_string(), reason);
                    }
                }

                let mut deleted = Vec::new();
                let mut kept = Vec::new();
                let mut selected_ids = Vec::new();
                for node in &preorder {
                    if let Some(reason) = keep_reasons.get(node.id()) {
                        kept.push(KeptCleanupAgent {
                            agent_id: node.id().to_string(),
                            alias: node.alias().map(str::to_string),
                            session_id: node.session_id().to_string(),
                            reason: reason.clone(),
                        });
                    } else {
                        deleted.push(FinishedCleanupAgent {
                            agent_id: node.id().to_string(),
                            alias: node.alias().map(str::to_string),
                            session_id: node.session_id().to_string(),
                        });
                        selected_ids.push(node.id().to_string());
                    }
                }

                let selected_set: BTreeSet<&str> =
                    selected_ids.iter().map(String::as_str).collect();
                let mut selected_roots = Vec::new();
                for node in &preorder {
                    if !selected_set.contains(node.id()) {
                        continue;
                    }
                    let parent_selected = node
                        .parent_agent_id()
                        .is_some_and(|parent_id| selected_set.contains(parent_id));
                    if parent_selected {
                        continue;
                    }
                    // Collect this root and all its selected descendants in DFS order.
                    let mut subtree_ids = Vec::new();
                    let mut walk = vec![*node];
                    while let Some(current) = walk.pop() {
                        subtree_ids.push(current.id().to_string());
                        if let Some(children) = children_by_parent.get(current.id()) {
                            for child in children.iter().rev() {
                                if selected_set.contains(child.id()) {
                                    walk.push(child);
                                }
                            }
                        }
                    }
                    selected_roots.push(((*node).clone(), subtree_ids));
                }

                let to_fence = if dry_run {
                    Vec::new()
                } else {
                    selected_ids.clone()
                };
                Ok((
                    PlannedFinishedCleanup {
                        deleted,
                        kept,
                        selected_roots,
                        fenced_ids: to_fence.clone(),
                    },
                    to_fence,
                ))
            })
    }
}

#[cfg(test)]
mod row2793_owner_lock_tests {
    use super::*;
    use crate::agent::CreateAgentRequest;
    use crate::app::DaemonApp;
    use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
    use crate::session::{ProjectId, RuntimeSession, DEFAULT_LOCAL_USER_ID};
    use std::sync::Arc;
    use std::time::Duration;

    fn enrolled_pre_enrollment_room_fixture() -> (KernelRuntimeState, String, String) {
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            account_id: "acct-row2793".into(),
            realm_id: "realm-row2793".into(),
            user_id: "enrolled-owner".into(),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-grant".into()),
            ..Default::default()
        });
        let app = DaemonApp::bootstrap(config).expect("daemon should bootstrap");
        let session = RuntimeSession::new(
            format!("row2793-lock-{:016x}", rand::random::<u64>()),
            ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        assert_eq!(session.owner_user_id(), DEFAULT_LOCAL_USER_ID);
        let session_id = session.id().to_owned();
        app.sessions_mut().restore_session(session);
        let config_projection = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        let state = KernelRuntimeState::new_with_owned_state(
            Arc::new(Mutex::new(app)),
            config_projection,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        );
        let agent = state
            .spawn_agent_for_test(
                CreateAgentRequest::new(&session_id, "managed-dev-stub")
                    .with_owner_user_id(DEFAULT_LOCAL_USER_ID),
            )
            .expect("spawn pre-enrollment local agent");
        assert_eq!(agent.owner_user_id(), DEFAULT_LOCAL_USER_ID);
        (state, session_id, agent.id().to_owned())
    }

    fn arm_queued_room_writer(state: &KernelRuntimeState) -> std::sync::mpsc::Receiver<()> {
        let session_store = state.owned.session_store.clone();
        let (writer_done_tx, writer_done_rx) = std::sync::mpsc::channel();
        install_before_owner_check_hook(move || {
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = started_tx.send(());
                let _write_guard = session_store.write();
                let _ = writer_done_tx.send(());
            });
            let _ = started_rx.recv();
            // Give the writer thread time to park on the RwLock write queue before the owner check.
            std::thread::sleep(Duration::from_millis(50));
        });
        writer_done_rx
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row2793_destroy_agent_does_not_deadlock_when_writer_waits_during_enrolled_owner_check()
    {
        let (state, _session_id, agent_id) = enrolled_pre_enrollment_room_fixture();
        let writer_done_rx = arm_queued_room_writer(&state);
        let deleted = tokio::time::timeout(
            Duration::from_secs(3),
            state.destroy_agent(&agent_id, "enrolled-owner"),
        )
        .await
        .expect("destroy_agent deadlocked on re-entrant session_store.read()")
        .expect("enrolled owner should delete pre-enrollment local agent");
        assert_eq!(deleted.id(), agent_id);
        writer_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("queued Room writer must complete once destroy_agent releases the read lock");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row2793_delete_finished_agents_does_not_deadlock_when_writer_waits_during_enrolled_owner_check(
    ) {
        let (state, session_id, agent_id) = enrolled_pre_enrollment_room_fixture();
        let writer_done_rx = arm_queued_room_writer(&state);
        let (deleted, kept) = tokio::time::timeout(
            Duration::from_secs(3),
            state.delete_finished_agents_in_session(
                &session_id,
                &agent_id,
                "enrolled-owner",
                None,
                false,
            ),
        )
        .await
        .expect("delete_finished_agents_in_session deadlocked on re-entrant session_store.read()")
        .expect("enrolled owner should clean up pre-enrollment local finished agent");
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].agent_id, agent_id);
        assert!(kept.is_empty());
        writer_done_rx.recv_timeout(Duration::from_secs(2)).expect(
            "queued Room writer must complete once finished cleanup releases the read lock",
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row2793_stranger_delete_refusal_does_not_deadlock_when_writer_waits_during_owner_check(
    ) {
        let (state, _session_id, agent_id) = enrolled_pre_enrollment_room_fixture();
        let writer_done_rx = arm_queued_room_writer(&state);
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            state.destroy_agent(&agent_id, "stranger-user"),
        )
        .await
        .expect("stranger destroy_agent deadlocked on re-entrant session_store.read()");
        assert!(result.is_err(), "stranger must be refused: {result:?}");
        writer_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("queued Room writer must complete after stranger refusal");
    }
}
