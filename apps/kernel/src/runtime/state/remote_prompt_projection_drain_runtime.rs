// SPDX-License-Identifier: AGPL-3.0-only

//! Remote worker projection drains and run-binding recovery.

use super::relay_peer_runtime_state::DrainedProjection;
use super::remote_prompt_claim_runtime::RemotePromptProjectionDrainClaim;
use super::remote_prompt_worker_submission_runtime::{
    remote_prompt_error_should_refresh_binding, remote_prompt_error_should_retry_transport,
    remote_prompt_transport_retry_delay,
};
use super::*;
use crate::transport::relay_peer::RelayPeerEvent;

pub(super) const REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(5);
/// How long a drain waits before it asks the worker for more of a running turn.
const PROJECTION_DRAIN_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);
const STOPPED_PROJECTION_DRAIN_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);
/// How long a drain waits after a failure before it asks for the run a held task waits on again.
const HELD_RUN_DRAIN_RETRY: std::time::Duration = std::time::Duration::from_secs(2);
/// Bounds how much retained output a completed receipt may put ahead of its completion.
pub(super) const COMPLETED_RECEIPT_PROJECTION_DRAIN_LIMIT: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RemotePromptRunBindingRecovery {
    Recovered,
    Rejected,
}

impl KernelRuntimeState {
    /// Fetches the ending a completed receipt stands for and returns the run it ended on. The
    /// receipt keeps the run that took the prompt; a relaunch may have finished it on a later one.
    pub(super) async fn drain_completed_remote_prompt_receipt_projection(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        worker_provider_run_id: &str,
    ) -> Result<String, String> {
        let _serial = self
            .owned
            .remote_prompt_projection_serial
            .lock(&dispatch.session_id, &dispatch.agent_id)
            .await;
        let mut worker_provider_run_id = worker_provider_run_id.to_string();
        let mut binding = self.remote_prompt_receipt_binding(dispatch)?;
        if binding.active_worker_provider_run_id.as_deref() != Some(worker_provider_run_id.as_str())
        {
            return Err(
                "worker provider-run association changed before projection drain".to_string(),
            );
        }
        let relay_binding = binding.clone();
        let relay_config = self
            .with_app_side_effect(move |app| app.relay_config_for_remote_execution(&relay_binding))
            .await;
        let target = ClientTarget {
            daemon_id: Some(dispatch.worker_kernel_id.clone()),
            daemon_alias: None,
        };
        // A drain reply lost before the worker settled leaves that output retained
        // ahead of the completion, so apply and acknowledge it on the way there.
        for _ in 0..COMPLETED_RECEIPT_PROJECTION_DRAIN_LIMIT {
            let acknowledged = self
                .remote_projection_acknowledgement(&binding)
                .map_err(|error| error.to_string())?;
            let request = RelayPeerRequest::DrainLeasedRuntimeProjection {
                leased_agent_id: dispatch.leased_agent_id.clone(),
                provider_run_id: worker_provider_run_id.clone(),
                pump_output: true,
                acknowledged_projection_sequence: acknowledged,
            };
            // Relay I/O runs after relay configuration was copied and the app lock was released.
            let relay_state = self.transport_for_peer(&relay_config, &target).await;
            let response = match relay_state {
                Some(relay_state) => {
                    crate::transport::relay_client::send_peer_request_via_connected_relay_authenticated(
                        &relay_config,
                        &relay_state,
                        target.clone(),
                        request,
                        REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT,
                    )
                    .await
                }
                None => {
                    crate::transport::relay_client::send_peer_request_via_temporary_connection_authenticated(
                        &relay_config,
                        target.clone(),
                        request,
                        REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT,
                    )
                    .await
                }
            }
            .map_err(|error| format!("completed receipt projection drain failed: {error}"))?;
            let (response, peer) = response;
            let (event, projection_sequence) = match response {
                RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    event: Some(event),
                    projection_sequence,
                } => (event, projection_sequence),
                RelayPeerResponse::LeasedRuntimeProjectionDrained { event: None, .. } => {
                    return Err(
                        "worker returned no replayable projection for its completed receipt"
                            .to_string(),
                    );
                }
                other => {
                    return Err(format!(
                        "unexpected completed receipt drain response: {other:?}"
                    ));
                }
            };
            let RelayPeerEvent::LeasedRuntimeProjection {
                provider_run_id: answered_run_id,
                ..
            } = &event;
            let answered_run_id = answered_run_id.clone();
            let completes =
                completed_receipt_projection_matches(dispatch, &answered_run_id, &event);
            if !completes
                && !intermediate_receipt_projection_matches(dispatch, &answered_run_id, &event)
            {
                return Err(
                    "worker projection did not prove completion of the exact home prompt and provider run"
                        .to_string(),
                );
            }
            if !self
                .remote_prompt_receipt_prompt_is_current(dispatch)
                .map_err(|error| error.to_string())?
            {
                return Err(
                    "home prompt changed before the completed worker projection was applied"
                        .to_string(),
                );
            }
            if answered_run_id != worker_provider_run_id {
                let followed = self
                    .with_app_side_effect(|_| {
                        peer.authorize_worker(&dispatch.worker_kernel_id)?;
                        self.follow_receipt_to_successor_run(
                            dispatch,
                            &binding,
                            &worker_provider_run_id,
                            &event,
                        )
                    })
                    .await
                    .map_err(|error| {
                        format!("the later run of the prompt could not be followed: {error}")
                    })?;
                if followed.as_deref() != Some(answered_run_id.as_str()) {
                    return Err(
                        "worker projection names another provider run than its completed receipt"
                            .to_string(),
                    );
                }
                binding.active_worker_provider_run_id = followed;
                worker_provider_run_id = answered_run_id;
            }
            let authority = crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
                peer,
                expected_binding: Some(binding.clone()),
                expected_prompt_id: Some(dispatch.prompt_id.clone()),
                held_provider_run_id: None,
            };
            match self
                .project_drained_remote_runtime_projection(authority, event)
                .await
                .map_err(|error| {
                    format!("completed worker projection could not be applied: {error}")
                })? {
                DrainedProjection::Applied => {}
                // Not acknowledged: the worker sends it again to whoever settles the ended turn.
                DrainedProjection::Refused => {
                    return Err(
                        "home prompt changed while the completed worker projection was applied"
                            .to_string(),
                    );
                }
                DrainedProjection::KernelStopping => {
                    return Err(
                        "the kernel is stopping; the worker keeps the projection for its next program"
                            .to_string(),
                    );
                }
            }
            if let Some(sequence) = projection_sequence {
                self.acknowledge_remote_projection(&binding, sequence)
                    .map_err(|error| error.to_string())?;
            }
            if completes {
                return Ok(worker_provider_run_id);
            }
        }
        Err(format!(
            "worker returned {COMPLETED_RECEIPT_PROJECTION_DRAIN_LIMIT} output projections without the completion of its settled run"
        ))
    }

    pub(super) fn spawn_remote_prompt_projection_drain_if_needed(
        &self,
        submission: &crate::app::KernelPromptSubmission,
    ) {
        let prompt = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt }
            | crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt,
        };
        let session_id = submission.session.id().to_string();
        let agent_id = prompt.target_agent_id().to_string();
        self.spawn_remote_prompt_projection_drain(session_id, agent_id);
    }

    pub(super) fn spawn_remote_prompt_projection_drain(
        &self,
        session_id: String,
        agent_id: String,
    ) {
        let Some(mut claim) = RemotePromptProjectionDrainClaim::try_acquire(
            Arc::clone(&self.owned.remote_prompt_projection_drains),
            &session_id,
            &agent_id,
        ) else {
            return;
        };
        let state = self.clone();
        tokio::spawn(async move {
            let mut transport_retry_attempt = 0_u32;
            loop {
                match state
                    .drain_remote_prompt_projection_once(&session_id, &agent_id)
                    .await
                {
                    Ok(true) => {
                        transport_retry_attempt = 0;
                    }
                    Ok(false) => {
                        if claim.release_or_restart() {
                            continue;
                        }
                        return;
                    }
                    Err(error) if remote_prompt_error_should_retry_transport(&error) => {
                        transport_retry_attempt = transport_retry_attempt.saturating_add(1);
                        if transport_retry_attempt == 1 || transport_retry_attempt % 12 == 0 {
                            crate::logging::warn_with_fields(
                                "daemon.remote_prompt_dispatch",
                                "remote projection transport unavailable; retrying active prompt",
                                serde_json::json!({
                                    "session_id": session_id,
                                    "agent_id": agent_id,
                                    "attempt": transport_retry_attempt,
                                    "error": error.to_string(),
                                }),
                            );
                        }
                        if !state
                            .remote_projection_work_remains(&session_id, &agent_id)
                            .await
                        {
                            if claim.release_or_restart() {
                                continue;
                            }
                            return;
                        }
                        // A rate-limited Cloud names when to ask again; asking sooner
                        // only extends the limit.
                        let retry_hint =
                            crate::transport::relay_client::cloud_retry_hint(&error.to_string())
                                .unwrap_or_default();
                        tokio::time::sleep(
                            remote_prompt_transport_retry_delay(transport_retry_attempt)
                                .max(retry_hint),
                        )
                        .await;
                        continue;
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "remote projection drain failed",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": agent_id,
                                "error": error.to_string(),
                            }),
                        );
                        state
                            .end_held_tasks_after_drain_error(&session_id, &agent_id, &error)
                            .await;
                        if state.awaits_held_run(&session_id, &agent_id)
                            || state
                                .pending_remote_accounting_remains(&session_id, &agent_id)
                                .await
                        {
                            tokio::time::sleep(HELD_RUN_DRAIN_RETRY).await;
                            continue;
                        }
                        if claim.release_or_restart() {
                            continue;
                        }
                        return;
                    }
                }
                if !state
                    .remote_projection_work_remains(&session_id, &agent_id)
                    .await
                {
                    if claim.release_or_restart() {
                        continue;
                    }
                    return;
                }
                state
                    .pause_before_next_projection(&session_id, &agent_id)
                    .await;
            }
        });
    }

    /// A stopped turn's ending is fetched as soon as its worker has it, so an ordinary Stop keeps
    /// what the worker says last.
    async fn pause_before_next_projection(&self, session_id: &str, agent_id: &str) {
        let stopped = self.owned.remote_prompt_stopped.notified();
        tokio::pin!(stopped);
        stopped.as_mut().enable();
        let stopping = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            })
            .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling);
        let pause = if stopping {
            STOPPED_PROJECTION_DRAIN_PAUSE
        } else {
            PROJECTION_DRAIN_PAUSE
        };
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = stopped => {}
        }
    }

    async fn pending_remote_accounting_targets(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<
        Vec<(
            crate::agent::RemoteAgentBinding,
            crate::history::leased_projection::PendingLeasedAccounting,
        )>,
        DaemonError,
    > {
        let session = session_id.to_string();
        let agent = agent_id.to_string();
        self.with_app_side_effect_blocking(move |app| {
            crate::app::RemoteLeaseRuntime::new(app)
                .pending_leased_accounting_targets(&session, &agent)
        })
        .await
    }

    async fn pending_remote_accounting_remains(&self, session_id: &str, agent_id: &str) -> bool {
        match self
            .pending_remote_accounting_targets(session_id, agent_id)
            .await
        {
            Ok(targets) => !targets.is_empty(),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "could not read durable accounting retry; retaining its drain",
                    serde_json::json!({"session_id":session_id,"agent_id":agent_id,"error":error.to_string()}),
                );
                true
            }
        }
    }

    async fn remote_projection_work_remains(&self, session_id: &str, agent_id: &str) -> bool {
        self.remote_prompt_projection_drain_target(session_id, agent_id)
            .is_some()
            || self
                .pending_remote_accounting_remains(session_id, agent_id)
                .await
    }

    async fn drain_settled_remote_accounting_once(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let targets = self
            .pending_remote_accounting_targets(session_id, agent_id)
            .await?;
        let mut last_error = None;
        for (binding, pending) in targets {
            // A new active/held turn keeps priority over this finite accounting snapshot.
            if self
                .remote_prompt_projection_drain_target(session_id, agent_id)
                .is_some()
            {
                return Ok(true);
            }
            match self
                .drain_settled_remote_accounting_target(binding, &pending)
                .await
            {
                Ok(()) => return Ok(true),
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "settled turn accounting unavailable; trying the next exact pending identity",
                        serde_json::json!({"session_id":pending.session_id,"agent_id":pending.agent_id,"prompt_id":pending.home_prompt_id,"provider_run_id":pending.provider_run_id,"error":error.to_string()}),
                    );
                    last_error = Some(error);
                }
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Ok(false),
        }
    }

    async fn drain_settled_remote_accounting_target(
        &self,
        binding: crate::agent::RemoteAgentBinding,
        pending: &crate::history::leased_projection::PendingLeasedAccounting,
    ) -> Result<(), DaemonError> {
        let pending = pending.clone();
        let relay_binding = binding.clone();
        let relay_config = self
            .with_app_side_effect(move |app| app.relay_config_for_remote_execution(&relay_binding))
            .await;
        let delivery_key = remote_projection_delivery_key(&binding);
        let acknowledged = self
            .with_app_side_effect_blocking(move |app| {
                app.operational_history_store()
                    .load_remote_projection_acknowledgement(&delivery_key)
            })
            .await?;
        let request = RelayPeerRequest::GetLeasedTurnAccounting {
            leased_agent_id: binding.leased_agent_id.clone(),
            home_prompt_id: pending.home_prompt_id.clone(),
            provider_run_id: pending.provider_run_id.clone(),
            acknowledged_projection_sequence: acknowledged,
        };
        let target = ClientTarget {
            daemon_id: Some(binding.worker_kernel_id.clone()),
            daemon_alias: None,
        };
        let (response,peer) = match self.transport_for_peer(&relay_config, &target).await {
            Some(relay) => crate::transport::relay_client::send_peer_request_via_connected_relay_authenticated(&relay_config,&relay,target,request,REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT).await,
            None => crate::transport::relay_client::send_peer_request_via_temporary_connection_authenticated(&relay_config,target,request,REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT).await,
        }?;
        let RelayPeerResponse::LeasedTurnAccountingRead { accounting } = response else {
            return Err(DaemonError::LocalTransport {
                operation: "backfill leased turn accounting",
                message: "worker returned an unrelated accounting response".into(),
            });
        };
        let authority = crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer,
            expected_binding: Some(binding),
            expected_prompt_id: None,
            held_provider_run_id: None,
        };
        let applied = self
            .with_app_side_effect_blocking(move |app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .apply_settled_leased_accounting(authority, &pending, accounting)
            })
            .await?;
        if !applied {
            return Err(DaemonError::LocalTransport {
                operation: "backfill leased turn accounting",
                message:
                    "accounting response no longer matches the admitted settled prompt and lease"
                        .into(),
            });
        }
        Ok(())
    }

    pub(super) fn remote_prompt_projection_drain_target(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<(crate::agent::RemoteAgentBinding, String)> {
        let owned = &self.owned;
        if owned.agent_store.get_agent(agent_id).ok()?.archived() {
            return None;
        }
        let session = owned.session_store.get_session(session_id).ok()?;
        let Some(active_prompt) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return self.held_projection_drain_target(session_id, agent_id);
        };
        if matches!(
            active_prompt.durable_delivery_phase(),
            Some(
                crate::session::DurablePromptDeliveryPhase::Accepted
                    | crate::session::DurablePromptDeliveryPhase::Dispatching
            )
        ) {
            return None;
        }
        let remote_execution = owned
            .agent_store
            .get_agent(agent_id)
            .ok()?
            .remote_execution()
            .cloned()?;
        let provider_run_id = remote_execution
            .active_worker_provider_run_id
            .clone()
            .or_else(|| {
                (active_prompt.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Delivered))
                .then(|| {
                    active_prompt
                        .durable_delivery_provider_run_id()
                        .filter(|provider_run_id| !provider_run_id.trim().is_empty())
                        .map(str::to_string)
                })
                .flatten()
            })?;
        Some((remote_execution, provider_run_id))
    }

    pub(super) fn recover_remote_prompt_run_binding_from_projection(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_binding: &crate::agent::RemoteAgentBinding,
        provider_run_id: &str,
        event: &crate::transport::relay_peer::RelayPeerEvent,
    ) -> Result<RemotePromptRunBindingRecovery, DaemonError> {
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id,
            home_agent_id,
            provider_run_id: projected_provider_run_id,
            completions,
            ..
        } = event;
        if home_session_id != session_id
            || home_agent_id != agent_id
            || projected_provider_run_id != provider_run_id
        {
            return Ok(RemotePromptRunBindingRecovery::Rejected);
        }
        // Exclusive session ownership excludes settlement/release lanes while agent
        // and prompt ownership are held together through run-binding recovery.
        let sessions = self.owned.session_store.write();
        let session = sessions.get_session(session_id)?;
        let mut agents = self.owned.agent_store.write();
        let agent = agents.get_agent(agent_id)?;
        if agent.archived() || agent.session_id() != session_id {
            return Ok(RemotePromptRunBindingRecovery::Rejected);
        }
        let Some(current_binding) = agent.remote_execution() else {
            return Ok(RemotePromptRunBindingRecovery::Rejected);
        };
        if !same_remote_prompt_worker_binding(current_binding, expected_binding) {
            return Ok(RemotePromptRunBindingRecovery::Rejected);
        }
        let outcome = self.owned.prompt_state_owner.with_active_prompt(
            &session,
            agent_id,
            |active_prompt| {
                let Some(active_prompt) = active_prompt else {
                    return Ok(RemotePromptRunBindingRecovery::Rejected);
                };
                let has_prompt_completion = completions
                    .iter()
                    .any(|completion| !completion.is_notification_end());
                if active_prompt.durable_delivery_phase()
                    != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                    || active_prompt.durable_delivery_provider_run_id() != Some(provider_run_id)
                    || (has_prompt_completion
                        && !completions.iter().any(|completion| {
                            !completion.is_notification_end()
                                && completion.home_prompt_id.as_deref() == Some(active_prompt.id())
                        }))
                {
                    return Ok(RemotePromptRunBindingRecovery::Rejected);
                }
                match current_binding.active_worker_provider_run_id.as_deref() {
                    Some(current) if current == provider_run_id => {
                        return Ok(RemotePromptRunBindingRecovery::Recovered)
                    }
                    Some(_) => return Ok(RemotePromptRunBindingRecovery::Rejected),
                    None => {}
                }
                agents.set_remote_execution_active_worker_provider_run_id(
                    agent_id,
                    Some(provider_run_id.to_string()),
                )?;
                Ok(RemotePromptRunBindingRecovery::Recovered)
            },
        )?;
        drop(agents);
        drop(sessions);
        if outcome == RemotePromptRunBindingRecovery::Recovered {
            let _ = self.owned.session_snapshot(session_id)?;
        }
        Ok(outcome)
    }

    /// After a provider sign-in the worker relaunches the provider and answers the retained
    /// prompt on a successor run. Follow it only for a reply to our own drain while the active
    /// prompt is delivered on the run we asked about.
    pub(super) fn rebind_remote_prompt_to_successor_run(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_binding: &crate::agent::RemoteAgentBinding,
        previous_run_id: &str,
        event: &RelayPeerEvent,
    ) -> Result<Option<String>, DaemonError> {
        self.follow_successor_run(
            session_id,
            agent_id,
            expected_binding,
            previous_run_id,
            event,
            |prompt| delivered_on_run(prompt, previous_run_id),
        )
    }

    /// The same for a prompt whose submission was never answered: the worker's receipt names the
    /// run that took it, and the reply to our drain of that run names the one it ended on.
    fn follow_receipt_to_successor_run(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        expected_binding: &crate::agent::RemoteAgentBinding,
        receipt_run_id: &str,
        event: &RelayPeerEvent,
    ) -> Result<Option<String>, DaemonError> {
        self.follow_successor_run(
            &dispatch.session_id,
            &dispatch.agent_id,
            expected_binding,
            receipt_run_id,
            event,
            |prompt| {
                prompt.id() == dispatch.prompt_id
                    && (prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
                        || delivered_on_run(prompt, receipt_run_id))
            },
        )
    }

    fn follow_successor_run(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_binding: &crate::agent::RemoteAgentBinding,
        previous_run_id: &str,
        event: &RelayPeerEvent,
        belongs_to_previous_run: impl Fn(&crate::session::PromptQueueItem) -> bool,
    ) -> Result<Option<String>, DaemonError> {
        let RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id,
            home_agent_id,
            provider_run_id: successor,
            provider_run,
            completions,
            ..
        } = event;
        // A successor that already ended may only be followed with the completion it ended with.
        if home_session_id != session_id
            || home_agent_id != agent_id
            || successor == previous_run_id
            || provider_run.as_ref().is_none_or(|run| {
                run.id() != successor
                    || (run.state() == crate::provider::ProviderRunState::Ended
                        && !completions
                            .iter()
                            .any(|completion| !completion.is_notification_end()))
            })
        {
            return Ok(None);
        }
        let sessions = self.owned.session_store.write();
        let session = sessions.get_session(session_id)?;
        let mut agents = self.owned.agent_store.write();
        let agent = agents.get_agent(agent_id)?;
        let Some(current) = agent.remote_execution() else {
            return Ok(None);
        };
        if agent.archived()
            || agent.session_id() != session_id
            || !same_remote_prompt_worker_binding(current, expected_binding)
            || current.active_worker_provider_run_id.as_deref() != Some(previous_run_id)
        {
            return Ok(None);
        }
        let followed =
            self.owned
                .prompt_state_owner
                .with_active_prompt(&session, agent_id, |active| {
                    Ok(active
                        .filter(|prompt| belongs_to_previous_run(prompt))
                        .map(|prompt| {
                            (
                                prompt.id().to_string(),
                                delivered_on_run(prompt, previous_run_id),
                            )
                        }))
                })?;
        let Some((prompt_id, delivered)) = followed else {
            return Ok(None);
        };
        agents.set_remote_execution_active_worker_provider_run_id(
            agent_id,
            Some(successor.clone()),
        )?;
        drop(agents);
        drop(sessions);
        // An unanswered submission stays uncertain until its receipt is settled.
        if delivered {
            self.owned.mark_active_prompt_delivery(
                session_id,
                agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(successor.clone()),
                None,
            )?;
        } else {
            let _ = self.owned.session_snapshot(session_id)?;
        }
        Ok(Some(successor.clone()))
    }

    pub(super) async fn drain_active_remote_prompt_projections_for_session(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> Result<(), DaemonError> {
        for agent_id in self
            .owned
            .prompt_state_owner
            .active_prompt_agent_ids(session)
        {
            let _ = self
                .drain_remote_prompt_projection_once(session.id(), &agent_id)
                .await?;
        }
        Ok(())
    }

    pub(in crate::runtime::state) async fn drain_remote_prompt_projection_once(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let _serial = self
            .owned
            .remote_prompt_projection_serial
            .lock(session_id, agent_id)
            .await;
        let Some((remote_execution, provider_run_id)) =
            self.remote_prompt_projection_drain_target(session_id, agent_id)
        else {
            return match self
                .drain_settled_remote_accounting_once(session_id, agent_id)
                .await
            {
                Ok(work_remains) => Ok(work_remains),
                Err(error) => {
                    // Accounting repair has no authority to end a newly held task
                    // or another turn's cancellation through the ordinary error arm.
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "settled accounting remains unavailable; retaining the exact retry",
                        serde_json::json!({"session_id":session_id,"agent_id":agent_id,"error":error.to_string()}),
                    );
                    tokio::time::sleep(HELD_RUN_DRAIN_RETRY).await;
                    Ok(true)
                }
            };
        };
        let expected_prompt_id = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&self.owned.session_store.get_session(session_id)?, agent_id)
            .map(|prompt| prompt.id().to_string());
        // A held task has no prompt to bind a run to: its worker run is the one it was held on.
        let held_run = expected_prompt_id
            .is_none()
            .then(|| provider_run_id.clone());
        let recover_missing_run_binding =
            held_run.is_none() && remote_execution.active_worker_provider_run_id.is_none();
        let relay_config = self
            .with_app_side_effect(|app| app.relay_config_for_remote_execution(&remote_execution))
            .await;
        let target = ClientTarget {
            daemon_id: Some(remote_execution.worker_kernel_id.clone()),
            daemon_alias: None,
        };
        let acknowledged = self.remote_projection_acknowledgement(&remote_execution)?;
        let request = RelayPeerRequest::DrainLeasedRuntimeProjection {
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            provider_run_id: provider_run_id.clone(),
            pump_output: true,
            acknowledged_projection_sequence: acknowledged,
        };
        let response = match self.transport_for_peer(&relay_config, &target).await {
            Some(relay_state) => {
                crate::transport::relay_client::send_peer_request_via_connected_relay_authenticated(
                    &relay_config,
                    &relay_state,
                    target,
                    request,
                    REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT,
                )
                .await
            }
            None => {
                crate::transport::relay_client::send_peer_request_via_temporary_connection_authenticated(
                    &relay_config,
                    target,
                    request,
                    REMOTE_PROMPT_PROJECTION_RESPONSE_TIMEOUT,
                )
                .await
            }
        };
        let response = match response {
            Ok(response) => response,
            Err(error)
                if held_run.is_none()
                    && remote_prompt_projection_error_should_refresh_binding(
                        recover_missing_run_binding,
                        &error,
                    ) =>
            {
                self.spawn_stale_remote_prompt_recovery(
                    session_id.to_string(),
                    agent_id.to_string(),
                    remote_execution,
                    provider_run_id,
                    error.to_string(),
                );
                return Ok(true);
            }
            Err(error) => return Err(error),
        };
        let (response, peer) = response;
        let mut authority = crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer,
            expected_binding: Some(remote_execution.clone()),
            expected_prompt_id,
            held_provider_run_id: held_run,
        };
        match response {
            RelayPeerResponse::LeasedRuntimeProjectionDrained {
                event,
                projection_sequence,
            } => {
                if let Some(event) = event {
                    let mut provider_run_id = provider_run_id;
                    if let Some(successor) = self
                        .with_app_side_effect(|_| {
                            authority
                                .peer
                                .authorize_worker(&remote_execution.worker_kernel_id)?;
                            self.rebind_remote_prompt_to_successor_run(
                                session_id,
                                agent_id,
                                &remote_execution,
                                &provider_run_id,
                                &event,
                            )
                        })
                        .await?
                    {
                        if let Some(binding) = authority.expected_binding.as_mut() {
                            binding.active_worker_provider_run_id = Some(successor.clone());
                        }
                        provider_run_id = successor;
                    }
                    if !projection_reply_matches(session_id, agent_id, &provider_run_id, &event) {
                        return Err(DaemonError::LocalTransport {
                            operation: "drain remote prompt projection",
                            message: "worker projection returned unrelated resource identities"
                                .into(),
                        });
                    }
                    if recover_missing_run_binding {
                        match self
                            .with_app_side_effect(|_| {
                                authority
                                    .peer
                                    .authorize_worker(&remote_execution.worker_kernel_id)?;
                                self.recover_remote_prompt_run_binding_from_projection(
                                    session_id,
                                    agent_id,
                                    &remote_execution,
                                    &provider_run_id,
                                    &event,
                                )
                            })
                            .await?
                        {
                            RemotePromptRunBindingRecovery::Recovered => {
                                if let Some(binding) = authority.expected_binding.as_mut() {
                                    binding.active_worker_provider_run_id =
                                        Some(provider_run_id.clone());
                                }
                            }
                            RemotePromptRunBindingRecovery::Rejected => return Ok(false),
                        }
                    }
                    let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = &event;
                    let completed: Vec<_> = completions
                        .iter()
                        .filter_map(|completion| completion.home_prompt_id.clone())
                        .collect();
                    // Only a numbered projection is kept by the worker until it is acknowledged.
                    let asked_for = authority
                        .expected_prompt_id
                        .clone()
                        .filter(|_| projection_sequence.is_some());
                    match self
                        .project_drained_remote_runtime_projection(authority, event)
                        .await?
                    {
                        DrainedProjection::Applied => {}
                        // Stop ended this turn at home while the answer was on its way. Not
                        // acknowledged: the worker sends it again to the one who settles that
                        // stop and keeps it in the ended turn.
                        DrainedProjection::Refused
                            if asked_for.as_deref().is_some_and(|prompt| {
                                self.owes_worker_a_stop(session_id, agent_id, prompt)
                            }) =>
                        {
                            return Ok(true);
                        }
                        DrainedProjection::Refused => {}
                        DrainedProjection::KernelStopping => return Ok(false),
                    }
                    self.note_completions_of_stopped_runs(session_id, agent_id, &completed)?;
                    if let Some(sequence) = projection_sequence {
                        self.acknowledge_remote_projection(&remote_execution, sequence)?;
                    }
                }
                Ok(true)
            }
            other => Err(DaemonError::LocalTransport {
                operation: "drain remote prompt projection",
                message: format!("unexpected remote projection drain response: {other:?}"),
            }),
        }
    }

    /// The worker retains a drained projection until a drain names its sequence here,
    /// so a reply lost on the way is answered again instead of losing its output.
    pub(super) fn remote_projection_acknowledgement(
        &self,
        binding: &crate::agent::RemoteAgentBinding,
    ) -> Result<u64, DaemonError> {
        self.owned
            .operational_history_store
            .load_remote_projection_acknowledgement(&remote_projection_delivery_key(binding))
    }

    pub(super) fn acknowledge_remote_projection(
        &self,
        binding: &crate::agent::RemoteAgentBinding,
        sequence: u64,
    ) -> Result<(), DaemonError> {
        self.owned
            .operational_history_store
            .save_remote_projection_acknowledgement(
                &remote_projection_delivery_key(binding),
                sequence,
            )
    }

    #[cfg(test)]
    pub(super) async fn project_remote_runtime_projection_event(
        &self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
    ) -> Result<(), DaemonError> {
        self.project_relay_remote_runtime_projection(authority, event)
            .await
    }
}

fn delivered_on_run(prompt: &crate::session::PromptQueueItem, provider_run_id: &str) -> bool {
    prompt.durable_delivery_phase() == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        && prompt.durable_delivery_provider_run_id() == Some(provider_run_id)
}

fn remote_projection_delivery_key(binding: &crate::agent::RemoteAgentBinding) -> String {
    format!("{}:{}", binding.worker_kernel_id, binding.leased_agent_id)
}

pub(super) fn same_remote_prompt_worker_binding(
    current: &crate::agent::RemoteAgentBinding,
    expected: &crate::agent::RemoteAgentBinding,
) -> bool {
    current.worker_kernel_id == expected.worker_kernel_id
        && current.worker_machine_id == expected.worker_machine_id
        && current.execution_lease_id == expected.execution_lease_id
        && current.leased_agent_id == expected.leased_agent_id
        && current.relay_url == expected.relay_url
        && current.relay_token == expected.relay_token
        && current.relay_peer_protocol_version == expected.relay_peer_protocol_version
}

pub(super) fn completed_receipt_projection_matches(
    dispatch: &crate::app::KernelRemotePromptDispatch,
    worker_provider_run_id: &str,
    event: &RelayPeerEvent,
) -> bool {
    let RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id,
        home_agent_id,
        provider_run_id,
        provider_run,
        completions,
        ..
    } = event;
    home_session_id == &dispatch.session_id
        && home_agent_id == &dispatch.agent_id
        && provider_run_id == worker_provider_run_id
        && provider_run
            .as_ref()
            .is_none_or(|run| run.id() == worker_provider_run_id)
        && completions.iter().any(|completion| {
            completion.home_prompt_id.as_deref() == Some(dispatch.prompt_id.as_str())
        })
}

/// Output of the exact settled run that a lost drain reply left ahead of its completion.
fn intermediate_receipt_projection_matches(
    dispatch: &crate::app::KernelRemotePromptDispatch,
    worker_provider_run_id: &str,
    event: &RelayPeerEvent,
) -> bool {
    let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = event;
    completions
        .iter()
        .all(crate::transport::relay_peer::RelayProjectedCompletion::is_notification_end)
        && projection_reply_matches(
            &dispatch.session_id,
            &dispatch.agent_id,
            worker_provider_run_id,
            event,
        )
}

pub(super) fn remote_prompt_projection_error_should_refresh_binding(
    recovering_missing_run_binding: bool,
    error: &DaemonError,
) -> bool {
    !recovering_missing_run_binding && remote_prompt_error_should_refresh_binding(error)
}

fn projection_reply_matches(
    session_id: &str,
    agent_id: &str,
    expected_run_id: &str,
    event: &RelayPeerEvent,
) -> bool {
    let RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id,
        home_agent_id,
        provider_run_id,
        provider_run,
        ..
    } = event;
    home_session_id == session_id
        && home_agent_id == agent_id
        && provider_run_id == expected_run_id
        && provider_run
            .as_ref()
            .is_none_or(|run| run.id() == expected_run_id)
}

#[cfg(test)]
mod mp11_drain_tests {
    use super::*;
    #[test]
    fn mp11_drain_reply_binds_requested_resource_identities() {
        let event = RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: "home".into(),
            home_agent_id: "agent".into(),
            provider_run_id: "run".into(),
            provider_run: None,
            prompts: vec![],
            output_chunks: vec![],
            notices: vec![],
            completions: vec![],
        };
        assert!(projection_reply_matches("home", "agent", "run", &event));
        assert!(!projection_reply_matches("foreign", "agent", "run", &event));
        assert!(!projection_reply_matches(
            "home",
            "other-agent",
            "run",
            &event
        ));
        assert!(!projection_reply_matches(
            "home",
            "agent",
            "other-run",
            &event
        ));
    }

    #[test]
    fn intermediate_receipt_projection_allows_notification_end_completions() {
        let dispatch = crate::app::KernelRemotePromptDispatch {
            session_id: "home".into(),
            agent_id: "agent".into(),
            prompt_id: "prompt-2".into(),
            worker_kernel_id: "worker".into(),
            leased_agent_id: "leased".into(),
            relay_url: None,
            relay_token: None,
            source_attachment_id: "att".into(),
            prompt: "next".into(),
            hidden_system_context: String::new(),
            attachments: vec![],
            workspace_live_sync_mode: None,
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            workflow_context: None,
        };
        let notif_only = RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: "home".into(),
            home_agent_id: "agent".into(),
            provider_run_id: "run".into(),
            provider_run: None,
            prompts: vec![],
            output_chunks: vec![],
            notices: vec![],
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                message_id: format!(
                    "{}run:1",
                    crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX
                ),
                completed_at_ms: 1,
                home_prompt_id: None,
                provider_termination: None,
                failure: None,
            }],
        };
        assert!(intermediate_receipt_projection_matches(
            &dispatch,
            "run",
            &notif_only
        ));
    }
}
