// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Reserve an idle agent while its execution profile is being reconciled.
//! Admission and reservation use the same prompt-owner lock; no lock is held across I/O.

use super::*;

pub struct AgentProfileTransitionClaim {
    state: Arc<StdMutex<PromptStateOwnerState>>,
    key: PromptStateKey,
    identity: Arc<()>,
}

impl std::fmt::Debug for AgentProfileTransitionClaim {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentProfileTransitionClaim")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl AgentProfileTransitionClaim {
    /// Release admission and reserve the oldest queued turn in one owner transaction.
    /// No newly arriving prompt can pass the queue between these two operations.
    pub fn finish_and_activate_next(
        self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.key != PromptStateKey::new(session.id(), agent_id)
            || !owner
                .profile_transitions
                .get(&self.key)
                .is_some_and(|identity| Arc::ptr_eq(identity, &self.identity))
        {
            return Err(DaemonError::LocalTransport {
                operation: "finish agent profile transition",
                message: "profile reservation does not belong to the target agent".to_string(),
            });
        }
        let result = PromptStateOwner::activate_owned_queued_prompt(
            owner.ensure_agent_state(session, agent_id),
            agent_id,
            None,
        );
        owner.profile_transitions.remove(&self.key);
        result
    }
}

impl Drop for AgentProfileTransitionClaim {
    fn drop(&mut self) {
        let mut state =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .profile_transitions
            .get(&self.key)
            .is_some_and(|identity| Arc::ptr_eq(identity, &self.identity))
        {
            state.profile_transitions.remove(&self.key);
        }
    }
}

impl PromptStateOwner {
    pub fn claim_idle_agent_profile_transition(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Result<AgentProfileTransitionClaim, DaemonError> {
        self.claim_idle_agent_execution_transition(session, agent_id, false)
    }

    pub fn claim_idle_agent_move_transition(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Result<AgentProfileTransitionClaim, DaemonError> {
        self.claim_idle_agent_execution_transition(session, agent_id, true)
    }

    /// Background maintenance yields to queued and provider-initiated work too.
    pub fn idle_for_maintenance(&self, session: &RuntimeSession, agent_id: &str) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut view = DeletionFenceView {
            owner: &mut owner,
            ended_turns: &self.ended_turns,
        };
        !view.is_fenced(agent_id)
            && !view
                .owner
                .queue_promotions
                .contains(&PromptStateKey::new(session.id(), agent_id))
            && !view.has_active_or_transitioning_prompt(session, agent_id)
            && !view.has_queued_prompts(session, agent_id)
    }

    /// A turn is running, or queued work is being prepared to start one.
    pub fn agent_turn_busy(&self, session: &RuntimeSession, agent_id: &str) -> bool {
        let mut state =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = PromptStateKey::new(session.id(), agent_id);
        state.queue_promotions.contains(&key)
            || state
                .ensure_agent_state(session, agent_id)
                .active_prompt
                .is_some()
    }

    fn claim_idle_agent_execution_transition(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        moving: bool,
    ) -> Result<AgentProfileTransitionClaim, DaemonError> {
        let mut state =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = PromptStateKey::new(session.id(), agent_id);
        if state.profile_transitions.contains_key(&key)
            || (!moving && state.execution_transition_pending(&key))
        {
            return Err(DaemonError::LocalTransport {
                operation: "update agent profile",
                message: "the agent already has a profile change in progress".to_string(),
            });
        }
        if state.queue_promotions.contains(&key) {
            return Err(DaemonError::LocalTransport {
                operation: "update agent profile",
                message: format!("agent `{agent_id}` is preparing queued work; retry the profile change after preparation finishes"),
            });
        }
        if state
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .is_some()
        {
            return Err(DaemonError::LocalTransport {
                operation: "update agent profile",
                message: format!(
                    "agent `{agent_id}` has an active turn; update the profile after it finishes"
                ),
            });
        }
        let identity = Arc::new(());
        state
            .profile_transitions
            .insert(key.clone(), identity.clone());
        Ok(AgentProfileTransitionClaim {
            state: self.state.clone(),
            key,
            identity,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_profile_release_with_gated_promotion_preserves_backlog_order() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let claim = owner
            .claim_idle_agent_profile_transition(&session, "agent-1")
            .unwrap();
        assert!(matches!(
            owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        "older",
                        "client",
                        "agent-1",
                        "older request",
                        PromptStatus::Queued
                    ),
                    false,
                )
                .unwrap(),
            PromptSubmissionOutcome::Queued { .. }
        ));

        // Local commit/rejection releases the claim before detached Project/Vault
        // preparation finishes. A ready run permits ordinary, non-forced admission.
        drop(claim);
        let (preparing, prepared) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let promoter_owner = owner.clone();
        let promoter_session = session.clone();
        let promotion = tokio::spawn(async move {
            let head = promoter_owner
                .peek_next_queued_prompt(&promoter_session, "agent-1")
                .unwrap();
            preparing.send(()).unwrap();
            gate.await.unwrap();
            promoter_owner.activate_next_queued_prompt(
                &promoter_session,
                "agent-1",
                Some(head.id()),
            )
        });
        prepared.await.unwrap();
        let newer = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "newer",
                    "client",
                    "agent-1",
                    "newer request",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
        let (active_while_preparing, backlog_while_preparing) =
            owner.state_parts(&session, "agent-1");
        // Always release/join the gate, including on the unchanged-code RED path.
        release.send(()).unwrap();
        let promoted = promotion.await.unwrap();
        assert!(
            matches!(newer, PromptSubmissionOutcome::Queued { .. }),
            "new ordinary prompt overtook the older queued request: {newer:?}"
        );
        assert!(active_while_preparing.is_none());
        assert_eq!(
            backlog_while_preparing
                .iter()
                .map(PromptQueueItem::prompt)
                .collect::<Vec<_>>(),
            vec!["older request", "newer request"]
        );
        assert_eq!(promoted.unwrap().unwrap().prompt(), "older request");
        assert_eq!(
            owner
                .complete_active_prompt_only(&session, "agent-1")
                .unwrap()
                .prompt(),
            "older request"
        );
        assert_eq!(
            owner
                .activate_next_queued_prompt(&session, "agent-1", None,)
                .unwrap()
                .unwrap()
                .prompt(),
            "newer request"
        );
    }

    #[test]
    fn profile_completion_reserves_oldest_prompt_before_new_admission() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let claim = owner
            .claim_idle_agent_profile_transition(&session, "agent-1")
            .unwrap();
        for text in ["first", "second"] {
            assert!(matches!(
                owner
                    .submit_prepared_prompt(
                        &session,
                        PromptQueueItem::new(text, "client", "agent-1", text, PromptStatus::Queued)
                            .with_workflow_context(format!("run-{text}"), format!("node-{text}"))
                            .with_source_attribution("caller-client", "caller-user")
                            .with_hidden_system_context("private-context")
                            .with_durable_operation(
                                format!("operation-{text}"),
                                format!("fingerprint-{text}")
                            ),
                        false,
                    )
                    .unwrap(),
                PromptSubmissionOutcome::Queued { .. }
            ));
        }
        let queued_id = owner
            .peek_next_queued_prompt(&session, "agent-1")
            .unwrap()
            .id()
            .to_string();
        let started = claim
            .finish_and_activate_next(&session, "agent-1")
            .unwrap()
            .unwrap();
        assert_eq!(started.prompt(), "first");
        assert_eq!(started.id(), queued_id);
        assert_eq!(started.workflow_run_id(), Some("run-first"));
        assert_eq!(started.workflow_node_run_id(), Some("node-first"));
        assert_eq!(started.source_client_id(), Some("caller-client"));
        assert_eq!(started.source_user_id(), Some("caller-user"));
        assert_eq!(started.hidden_system_context(), "private-context");
        assert_eq!(started.durable_operation_id(), Some("operation-first"));
        assert_eq!(
            started.durable_operation_fingerprint(),
            Some("fingerprint-first")
        );
        assert!(matches!(
            owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        "third",
                        "client",
                        "agent-1",
                        "third",
                        PromptStatus::Queued
                    )
                    .with_workflow_context("run-third", "node-third"),
                    false,
                )
                .unwrap(),
            PromptSubmissionOutcome::Queued { .. }
        ));
        let (active, queued) = owner.state_parts(&session, "agent-1");
        assert_eq!(active.unwrap().prompt(), "first");
        assert_eq!(
            queued
                .iter()
                .map(PromptQueueItem::prompt)
                .collect::<Vec<_>>(),
            vec!["second", "third"]
        );
        assert!(
            !crate::runtime::checked_lock::lock_watched("prompt_state_owner", &owner.state)
                .unwrap()
                .profile_transitions
                .contains_key(&PromptStateKey::new(session.id(), "agent-1"))
        );
    }

    #[test]
    fn empty_profile_completion_reopens_admission() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let claim = owner
            .claim_idle_agent_profile_transition(&session, "agent-1")
            .unwrap();
        assert!(claim
            .finish_and_activate_next(&session, "agent-1")
            .unwrap()
            .is_none());
        assert!(matches!(
            owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        "first",
                        "client",
                        "agent-1",
                        "first",
                        PromptStatus::Queued
                    ),
                    false,
                )
                .unwrap(),
            PromptSubmissionOutcome::Started { .. }
        ));
    }

    #[test]
    fn profile_completion_cannot_release_another_agents_reservation() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let first = owner
            .claim_idle_agent_profile_transition(&session, "agent-1")
            .unwrap();
        let second = owner
            .claim_idle_agent_profile_transition(&session, "agent-2")
            .unwrap();
        assert!(first.finish_and_activate_next(&session, "agent-2").is_err());
        assert!(owner
            .claim_idle_agent_profile_transition(&session, "agent-2")
            .is_err());
        assert!(second
            .finish_and_activate_next(&session, "agent-2")
            .unwrap()
            .is_none());
    }

    #[test]
    fn profile_reservation_blocks_only_its_agent_and_preserves_queued_work() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let claim = owner
            .claim_idle_agent_profile_transition(&session, "agent-1")
            .unwrap();
        assert!(owner
            .claim_idle_agent_profile_transition(&session, "agent-1")
            .is_err());
        let queued = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new("first", "client", "agent-1", "first", PromptStatus::Queued),
                false,
            )
            .unwrap();
        let PromptSubmissionOutcome::Queued { prompt } = queued else {
            panic!("reserved agent must queue");
        };
        assert!(owner
            .activate_next_queued_prompt_for_dispatch(&session, "agent-1", Some(prompt.id()))
            .unwrap()
            .is_none());
        assert!(matches!(
            owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        "other",
                        "client",
                        "agent-2",
                        "other",
                        PromptStatus::Queued
                    ),
                    false
                )
                .unwrap(),
            PromptSubmissionOutcome::Started { .. }
        ));
        assert!(owner
            .claim_idle_agent_profile_transition(&session, "agent-2")
            .is_err());
        drop(claim);
        let started = owner
            .activate_next_queued_prompt_for_dispatch(&session, "agent-1", Some(prompt.id()))
            .unwrap()
            .unwrap();
        assert_eq!(started.prompt(), "first");
        assert_eq!(started.target_agent_id(), "agent-1");
    }
}
