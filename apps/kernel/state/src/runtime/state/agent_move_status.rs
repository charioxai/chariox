//! Home publishes an unsettled Move on the agent: a deferred Move outlives the request that asked
//! for it, and a Move that cannot continue must stay visible so the person can cancel or retry it.
use super::*;
use crate::agent_move::{AgentMoveStage, AgentMoveStatus, AgentMoveStore, MoveWait};

const STATUS_SETTLEMENT_RETRY_BASE: std::time::Duration = std::time::Duration::from_millis(50);
const STATUS_SETTLEMENT_RETRY_MAX: std::time::Duration = std::time::Duration::from_millis(500);
const STATUS_SETTLEMENT_RETRY_LIMIT: usize = 60;

fn apply_agent_move_status(
    app: &mut crate::DaemonApp,
    agent_moves: &AgentMoveStore,
    agent_id: &str,
    status: Option<AgentMoveStatus>,
    expected_generation: Option<u64>,
    assign_generation: Option<u64>,
) -> Result<crate::agent::AgentInstance, DaemonError> {
    if let Some(expected) = expected_generation {
        if !agent_moves.status_generation_matches(agent_id, expected) {
            return app.agents().get_agent(agent_id);
        }
    }
    let mut agent = app.agents().get_agent(agent_id)?;
    if assign_generation.is_none() && agent.agent_move() == status.as_ref() {
        if status.is_none() {
            agent_moves.clear_status_generation_if_matches(agent_id, expected_generation);
        }
        return Ok(agent);
    }
    agent.set_agent_move(status.clone());
    // Commit the status event BEFORE mutating the live agent so a persistence failure can never
    // leave a phantom `WaitingForTurn` status on the live agent when the wait is dropped.
    app.durable_state_store().append_event(
        "agent.updated",
        Some(agent.id().into()),
        serde_json::json!({"agent": agent, "source": "agent_move_status"}),
    )?;
    app.agents().restore_agent(agent.clone());
    if status.is_some() {
        let generation =
            assign_generation.unwrap_or_else(|| agent_moves.allocate_status_generation());
        agent_moves.record_status_generation(agent_id, generation);
    } else {
        agent_moves.clear_status_generation_if_matches(agent_id, expected_generation);
    }
    Ok(agent)
}

impl KernelRuntimeState {
    pub async fn publish_agent_move_status(
        &self,
        agent_id: &str,
        status: Option<AgentMoveStatus>,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent_moves = self.owned.agent_moves.clone();
        let agent = self
            .with_app_side_effect(|app| {
                apply_agent_move_status(app, &agent_moves, agent_id, status, None, None)
            })
            .await?;
        let _ = self.owned.session_snapshot(agent.session_id());
        Ok(agent)
    }

    pub async fn publish_agent_move_status_with_generation(
        &self,
        agent_id: &str,
        status: AgentMoveStatus,
    ) -> Result<(crate::agent::AgentInstance, u64), DaemonError> {
        let generation = self.owned.agent_moves.allocate_status_generation();
        let agent_moves = self.owned.agent_moves.clone();
        let agent = self
            .with_app_side_effect(|app| {
                apply_agent_move_status(
                    app,
                    &agent_moves,
                    agent_id,
                    Some(status),
                    None,
                    Some(generation),
                )
            })
            .await?;
        let _ = self.owned.session_snapshot(agent.session_id());
        Ok((agent, generation))
    }

    pub async fn publish_agent_move_status_authorized_for_wait(
        &self,
        agent_id: &str,
        status: AgentMoveStatus,
        wait: &MoveWait,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let generation = wait.status_generation();
        let agent_moves = self.owned.agent_moves.clone();
        let agent = self
            .with_authorized_app_side_effect(|app| {
                if wait.cancelled() {
                    return Err(crate::agent_move::error(
                        "This Move was cancelled before it started",
                    ));
                }
                apply_agent_move_status(
                    app,
                    &agent_moves,
                    agent_id,
                    Some(status),
                    None,
                    Some(generation),
                )
            })
            .await?;
        // Best-effort snapshot refresh: status is already durably and live-committed, so a
        // projection failure must not abort handing the accepted wait to the kernel.
        let _ = self.owned.session_snapshot(agent.session_id());
        Ok(agent)
    }

    /// Transitions a deferred Move from `WaitingForTurn` to `Moving` under the same app lock used
    /// by publication, guarded by the wait's own status generation and cancellation state. Returns
    /// `Ok(None)` if the wait was cancelled or superseded before `Moving` could take effect.
    pub async fn publish_agent_move_status_for_wait_transition(
        &self,
        agent_id: &str,
        status: AgentMoveStatus,
        wait: &MoveWait,
    ) -> Result<Option<(crate::agent::AgentInstance, u64)>, DaemonError> {
        let generation = wait.status_generation();
        let agent_moves = self.owned.agent_moves.clone();
        let transitioned = self
            .with_app_side_effect(|app| {
                if wait.cancelled() || !agent_moves.status_generation_matches(agent_id, generation)
                {
                    return Ok(None);
                }
                apply_agent_move_status(
                    app,
                    &agent_moves,
                    agent_id,
                    Some(status),
                    Some(generation),
                    Some(generation),
                )
                .map(|agent| Some((agent, generation)))
            })
            .await?;
        if let Some((ref agent, _)) = transitioned {
            let _ = self.owned.session_snapshot(agent.session_id());
        }
        Ok(transitioned)
    }

    /// Atomically checks under the app lock that no live replacement wait owns `agent_id`,
    /// inspects any stale Move status together with its generation, and clears it. If a transient
    /// durable event-write failure prevents clearing immediately, schedules generation-guarded
    /// recovery using the generation captured under the same lock.
    pub async fn clear_stale_agent_move_status_atomically(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        #[allow(clippy::large_enum_variant)]
        enum StaleClearResult {
            Cleared(crate::agent::AgentInstance),
            ReplacementWaitActive,
            NoMoveToAbort,
            WriteFailed {
                error: DaemonError,
                settled_generation: Option<u64>,
            },
        }
        let wait_key = crate::agent_move::wait_key(session_id, agent_id);
        let agent_moves = self.owned.agent_moves.clone();
        let outcome = self
            .with_app_side_effect(|app| {
                if agent_moves.waiting.has_active_claim(&wait_key) {
                    return Ok(StaleClearResult::ReplacementWaitActive);
                }
                let agent = app.agents().get_agent(agent_id)?;
                let has_stale_status = matches!(
                    agent.agent_move().map(|status| &status.stage),
                    Some(
                        AgentMoveStage::Failed { .. }
                            | AgentMoveStage::WaitingForTurn
                            | AgentMoveStage::Moving
                    )
                );
                if !has_stale_status {
                    return Ok(StaleClearResult::NoMoveToAbort);
                }
                let settled_generation = agent_moves.current_status_generation(agent_id);
                match apply_agent_move_status(
                    app,
                    &agent_moves,
                    agent_id,
                    None,
                    settled_generation,
                    settled_generation,
                ) {
                    Ok(cleared) => Ok(StaleClearResult::Cleared(cleared)),
                    Err(error) => Ok(StaleClearResult::WriteFailed {
                        error,
                        settled_generation,
                    }),
                }
            })
            .await?;
        match outcome {
            StaleClearResult::Cleared(agent) => {
                let _ = self.owned.session_snapshot(agent.session_id());
                Ok(agent)
            }
            StaleClearResult::ReplacementWaitActive => Err(crate::agent_move::error(
                "A newer Move started while clearing the previous status; cancel it explicitly if you want to abort it",
            )),
            StaleClearResult::NoMoveToAbort => {
                Err(crate::agent_move::error("This agent has no Move to abort"))
            }
            StaleClearResult::WriteFailed {
                error,
                settled_generation,
            } => {
                if let Some(expected_generation) = settled_generation {
                    self.spawn_agent_move_status_settlement_retry(
                        agent_id.to_owned(),
                        None,
                        expected_generation,
                    );
                }
                Err(error)
            }
        }
    }

    /// Settles a wait or Move's visible status guarded by its generation. If a transient durable
    /// event-write failure blocks clearing/settling the status, schedules bounded generation-guarded
    /// recovery in the running kernel so the status clears as soon as persistence recovers without
    /// ever overwriting a newer Move.
    pub async fn settle_agent_move_status(
        &self,
        agent_id: &str,
        status: Option<AgentMoveStatus>,
        settled_generation: Option<u64>,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent_moves = self.owned.agent_moves.clone();
        let result = self
            .with_app_side_effect(|app| {
                apply_agent_move_status(
                    app,
                    &agent_moves,
                    agent_id,
                    status.clone(),
                    settled_generation,
                    settled_generation,
                )
            })
            .await;
        match result {
            Ok(agent) => {
                let _ = self.owned.session_snapshot(agent.session_id());
                Ok(agent)
            }
            Err(error) => {
                if let Some(expected_generation) = settled_generation {
                    self.spawn_agent_move_status_settlement_retry(
                        agent_id.to_owned(),
                        status,
                        expected_generation,
                    );
                }
                Err(error)
            }
        }
    }

    fn spawn_agent_move_status_settlement_retry(
        &self,
        agent_id: String,
        status: Option<AgentMoveStatus>,
        expected_generation: u64,
    ) {
        let state = self.as_kernel();
        tokio::spawn(async move {
            let mut delay = STATUS_SETTLEMENT_RETRY_BASE;
            for _ in 0..STATUS_SETTLEMENT_RETRY_LIMIT {
                tokio::time::sleep(delay).await;
                if !state
                    .owned
                    .agent_moves
                    .status_generation_matches(&agent_id, expected_generation)
                {
                    return;
                }
                let agent_moves = state.owned.agent_moves.clone();
                let next_status = status.clone();
                match state
                    .with_app_side_effect(|app| {
                        apply_agent_move_status(
                            app,
                            &agent_moves,
                            &agent_id,
                            next_status,
                            Some(expected_generation),
                            Some(expected_generation),
                        )
                    })
                    .await
                {
                    Ok(agent) => {
                        let _ = state.owned.session_snapshot(agent.session_id());
                        return;
                    }
                    Err(_) => {
                        delay = (delay * 2).min(STATUS_SETTLEMENT_RETRY_MAX);
                    }
                }
            }
        });
    }

    /// A restart ends every wait for a turn, and a Move without a journalled operation cannot continue.
    pub async fn clear_stale_agent_move_statuses(&self) {
        for agent in self.owned.agent_store.list_agents() {
            if self.owned.agent_moves.agent_paused(agent.id()) {
                continue;
            }
            let stale = match agent.agent_move().map(|status| &status.stage) {
                Some(AgentMoveStage::WaitingForTurn) => true,
                Some(AgentMoveStage::Moving) => self
                    .owned
                    .agent_moves
                    .for_agent(agent.session_id(), agent.id())
                    .is_none_or(|operation| !operation.phase.is_pending()),
                _ => false,
            };
            if stale {
                if let Err(error) = self.publish_agent_move_status(agent.id(), None).await {
                    crate::logging::warn_with_fields(
                        "agent_move.status",
                        "A stale Move status could not be cleared; cancel the Move from the agent menu",
                        serde_json::json!({"agent_id": agent.id(), "error": error.to_string()}),
                    );
                }
            }
        }
    }
}
