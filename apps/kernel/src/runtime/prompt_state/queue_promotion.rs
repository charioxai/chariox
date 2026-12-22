//! Deduplicate asynchronous preparation of an idle agent's queued prompt.
use super::*;

pub(crate) struct PromptQueuePromotionClaim {
    state: Arc<StdMutex<PromptStateOwnerState>>,
    key: PromptStateKey,
}

impl Drop for PromptQueuePromotionClaim {
    fn drop(&mut self) {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queue_promotions
            .remove(&self.key);
    }
}

impl PromptStateOwner {
    /// A detached runtime promoter must assemble and dispatch the handoff;
    /// synchronous provider readiness must leave its queue head untouched.
    pub(crate) fn has_idle_queue_promotion(&self, session_id: &str, agent_id: &str) -> bool {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queue_promotions
            .contains(&PromptStateKey::new(session_id, agent_id))
    }

    /// Refused while the agent's last turn waits for its settlement, before a provider is started
    /// for the queue: that settlement promotes it once the turn's end is published. A removal
    /// still being written does not refuse: one that finds no turn promotes nothing afterwards.
    pub(crate) fn try_claim_idle_queue_promotion(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueuePromotionClaim> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = PromptStateKey::new(session.id(), agent_id);
        if owner.execution_transition_pending(&key)
            || owner.agent_profile_waiting_for_settlement(agent_id)
            || owner.queue_promotions.contains(&key)
            || self.held_ended_turn(session.id(), agent_id).is_some()
        {
            return None;
        }
        let state = owner.ensure_agent_state(session, agent_id);
        if state.active_prompt.is_some()
            || state
                .queued_prompts
                .front()
                .is_none_or(|prompt| prompt.remote_steer_reserved())
        {
            return None;
        }
        owner.queue_promotions.insert(key.clone());
        Some(PromptQueuePromotionClaim {
            state: self.state.clone(),
            key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // MP-08/MP-10/MP-11: a failed settlement retains a durable delivery
    // hold after its transient mailbox reservation has been released.
    #[test]
    fn local_steer_hold_excludes_idle_queue_promotion() {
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
        let mut prompt = PromptQueueItem::new(
            "held",
            "client",
            "agent",
            "already submitted",
            PromptStatus::Queued,
        );
        prompt.set_local_steer_submitted(true);
        owner
            .submit_prepared_prompt(&session, prompt, true)
            .unwrap();
        assert!(
            owner
                .try_claim_idle_queue_promotion(&session, "agent")
                .is_none(),
            "a durable steer hold must prevent automatic replay"
        );
    }

    #[test]
    fn room_setup_queues_prompts_until_it_lifts() {
        use crate::session::{RoomSetupRequest, RoomSetupStepId};
        let owner = PromptStateOwner::default();
        let setup = crate::session::RoomSetupStore::default();
        owner.set_room_setup(setup.clone());
        let session = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        setup
            .begin(
                "room",
                "agent",
                &RoomSetupRequest {
                    git_init: true,
                    new_worktree: true,
                    publish: false,
                },
            )
            .unwrap();
        let outcome = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new("first", "client", "agent", "go", PromptStatus::Queued),
                false,
            )
            .unwrap();
        assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        assert!(owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_none());

        setup
            .finish("room", RoomSetupStepId::GitInit, Ok(()))
            .unwrap();
        setup
            .finish("room", RoomSetupStepId::Worktree, Err("no commits".into()))
            .unwrap();
        assert!(
            owner
                .try_claim_idle_queue_promotion(&session, "agent")
                .is_none(),
            "a failed worktree holds prompts until it is dismissed"
        );
        assert!(setup.dismiss("room").unwrap());
        assert!(owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_some());
    }

    // Row 1525: after a restart the task sweep started the next turn's provider while the turn
    // before it was still waiting for its settlement.
    #[test]
    fn an_ended_turn_waiting_for_its_settlement_holds_the_queue() {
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
        for id in ["ended", "next"] {
            owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(id, "client", "agent", id, PromptStatus::Queued),
                    false,
                )
                .unwrap();
        }
        let ended = owner
            .begin_turn_removal(&session, "agent", None, TurnTake::Any, |taken| {
                crate::durable_prompt_state::EndedTurnSettlement {
                    prompt: taken.clone(),
                    provider_run_id: None,
                    workflow_step: None,
                    failure: None,
                    failed_thread: None,
                    provider_termination: None,
                }
            })
            .expect("the first prompt runs")
            .commit();
        assert!(
            owner
                .try_claim_idle_queue_promotion(&session, "agent")
                .is_none(),
            "nothing starts for the queue before the ended turn is settled"
        );
        owner
            .release_ended_turn(session.id(), "agent", ended.prompt.id())
            .expect("the ended turn was held");
        assert!(
            owner
                .try_claim_idle_queue_promotion(&session, "agent")
                .is_some(),
            "its settlement starts the queue"
        );
    }

    #[test]
    fn idle_promotion_claim_deduplicates_preparation_and_releases_for_retry() {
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
        assert!(owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_none());
        let transition = owner
            .claim_idle_agent_profile_transition(&session, "agent")
            .unwrap();
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "older",
                    "client",
                    "agent",
                    "older request",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
        assert!(owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_none());
        drop(transition);
        let preparing = owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .unwrap();
        assert!(owner
            .clone()
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_none());
        assert!(
            owner
                .claim_idle_agent_profile_transition(&session, "agent")
                .is_err(),
            "profile reservation must exclude an already-held preparation claim"
        );
        // Failure/cancellation releases only the ephemeral guard; the queue survives.
        drop(preparing);
        let transition = owner
            .claim_idle_agent_profile_transition(&session, "agent")
            .unwrap();
        assert!(owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_none());
        drop(transition);
        let retry = owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .unwrap();
        owner
            .activate_next_queued_prompt(&session, "agent", None)
            .unwrap();
        drop(retry);
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "newer",
                    "client",
                    "agent",
                    "newer request",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
        assert!(owner
            .try_claim_idle_queue_promotion(&session, "agent")
            .is_none());
    }
}
