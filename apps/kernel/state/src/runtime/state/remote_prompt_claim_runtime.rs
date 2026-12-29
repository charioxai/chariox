// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Per-agent remote-prompt recovery claims and durable replay policy.

use super::remote_prompt_receipt_reconciliation_runtime::remote_prompt_receipt_is_rejected;
use super::remote_prompt_worker_submission_runtime::{
    persist_remote_prompt_reconciliation_pending, remote_prompt_error_is_reconciliation_pending,
    remote_prompt_reconciliation_pending, submit_remote_prompt_to_worker_with_binding_refresh,
};
use super::*;

// Duplicate starts advance the generation so release and restart are one atomic decision.
#[derive(Default)]
pub struct RemotePromptRecoveryClaimEntry {
    generation: u64,
    active_prompt_id: Option<String>,
    pending_dispatches: std::collections::VecDeque<crate::app::KernelRemotePromptDispatch>,
    /// Rung when the home ends the claimed turn itself, so the claim's owner stops waiting for it.
    ended: Arc<tokio::sync::Notify>,
}

pub type RemotePromptRecoveryClaimStore =
    Arc<std::sync::Mutex<BTreeMap<(String, String), RemotePromptRecoveryClaimEntry>>>;

pub fn remote_prompt_ended_signal(
    claims: &RemotePromptRecoveryClaimStore,
    session_id: &str,
    agent_id: &str,
) -> Option<Arc<tokio::sync::Notify>> {
    claims
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&(session_id.to_string(), agent_id.to_string()))
        .map(|entry| Arc::clone(&entry.ended))
}

pub fn note_remote_prompt_ended(
    claims: &RemotePromptRecoveryClaimStore,
    session_id: &str,
    agent_id: &str,
) {
    if let Some(ended) = remote_prompt_ended_signal(claims, session_id, agent_id) {
        ended.notify_one();
    }
}

// Projection drains retain their generation-only domain; recovery claims also own dispatch intent.
pub type RemotePromptProjectionDrainClaimStore =
    Arc<std::sync::Mutex<BTreeMap<(String, String), u64>>>;

// Worker projection replies must reach the transcript in the order the worker produced them.
// A drain claim only stops duplicate poll loops; the output pump and receipt reconciliation also
// drain, so each request-and-apply runs under its agent's serial lock.
type RemotePromptProjectionSerials = BTreeMap<(String, String), Arc<tokio::sync::Mutex<()>>>;

#[derive(Default)]
pub struct RemotePromptProjectionSerialStore(std::sync::Mutex<RemotePromptProjectionSerials>);

impl RemotePromptProjectionSerialStore {
    pub async fn lock(&self, session_id: &str, agent_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let serial = Arc::clone(
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry((session_id.to_string(), agent_id.to_string()))
                .or_default(),
        );
        serial.lock_owned().await
    }
}

pub struct RemotePromptProjectionDrainClaim {
    key: (String, String),
    claims: RemotePromptProjectionDrainClaimStore,
    seen_generation: u64,
    released: bool,
}

impl RemotePromptProjectionDrainClaim {
    pub fn try_acquire(
        claims: RemotePromptProjectionDrainClaimStore,
        session_id: &str,
        agent_id: &str,
    ) -> Option<Self> {
        let key = (session_id.to_string(), agent_id.to_string());
        let mut claims_guard = claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(generation) = claims_guard.get_mut(&key) {
            *generation = generation.saturating_add(1);
            return None;
        }
        claims_guard.insert(key.clone(), 0);
        drop(claims_guard);
        Some(Self {
            key,
            claims,
            seen_generation: 0,
            released: false,
        })
    }

    pub fn release_or_restart(&mut self) -> bool {
        let mut claims = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(generation) = claims.get(&self.key).copied() else {
            self.released = true;
            return false;
        };
        if generation != self.seen_generation {
            self.seen_generation = generation;
            return true;
        }
        claims.remove(&self.key);
        self.released = true;
        false
    }
}

impl Drop for RemotePromptProjectionDrainClaim {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

pub struct RemotePromptAgentClaim {
    key: (String, String),
    claims: RemotePromptRecoveryClaimStore,
    seen_generation: u64,
    cancellation_sends: BTreeSet<(String, String)>,
    released: bool,
}

pub type RemotePromptDispatchFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>>;

impl RemotePromptAgentClaim {
    pub fn try_acquire(
        claims: RemotePromptRecoveryClaimStore,
        session_id: &str,
        agent_id: &str,
    ) -> Option<Self> {
        let key = (session_id.to_string(), agent_id.to_string());
        let mut claims_guard = claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = claims_guard.get_mut(&key) {
            entry.generation = entry.generation.saturating_add(1);
            return None;
        }
        claims_guard.insert(key.clone(), RemotePromptRecoveryClaimEntry::default());
        drop(claims_guard);
        Some(Self {
            key,
            claims,
            seen_generation: 0,
            cancellation_sends: BTreeSet::new(),
            released: false,
        })
    }

    // A successor admitted during recovery is durable active prompt state. Keep its exact intent
    // with the claim owner while restart reconstruction checks the current prompt phase.
    pub fn try_acquire_or_defer_dispatch(
        claims: RemotePromptRecoveryClaimStore,
        dispatch: &crate::app::KernelRemotePromptDispatch,
    ) -> Option<Self> {
        let key = (dispatch.session_id.clone(), dispatch.agent_id.clone());
        let mut claims_guard = claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = claims_guard.get_mut(&key) {
            entry.generation = entry.generation.saturating_add(1);
            if entry.active_prompt_id.as_deref() != Some(dispatch.prompt_id.as_str())
                && !entry
                    .pending_dispatches
                    .iter()
                    .any(|pending| pending.prompt_id == dispatch.prompt_id)
            {
                entry.pending_dispatches.push_back(dispatch.clone());
            }
            return None;
        }
        let entry = RemotePromptRecoveryClaimEntry {
            active_prompt_id: Some(dispatch.prompt_id.clone()),
            ..Default::default()
        };
        claims_guard.insert(key.clone(), entry);
        drop(claims_guard);
        Some(Self {
            key,
            claims,
            seen_generation: 0,
            cancellation_sends: BTreeSet::new(),
            released: false,
        })
    }

    pub fn mark_active_prompt(&self, prompt_id: &str) {
        if let Some(entry) = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&self.key)
        {
            entry.active_prompt_id = Some(prompt_id.to_string());
        }
    }

    pub fn take_pending_dispatch(&self) -> Option<crate::app::KernelRemotePromptDispatch> {
        let mut claims = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = claims.get_mut(&self.key)?;
        let dispatch = entry.pending_dispatches.pop_front()?;
        entry.active_prompt_id = Some(dispatch.prompt_id.clone());
        Some(dispatch)
    }

    pub fn cancellation_was_sent(&self, prompt_id: &str, provider_run_id: &str) -> bool {
        self.cancellation_sends
            .contains(&(prompt_id.to_string(), provider_run_id.to_string()))
    }

    pub fn mark_cancellation_sent(&mut self, prompt_id: &str, provider_run_id: &str) {
        self.cancellation_sends
            .insert((prompt_id.to_string(), provider_run_id.to_string()));
    }

    pub fn release_or_restart(&mut self) -> bool {
        let mut claims = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = claims.get_mut(&self.key) else {
            self.released = true;
            return false;
        };
        if entry.generation != self.seen_generation || !entry.pending_dispatches.is_empty() {
            self.seen_generation = entry.generation;
            return true;
        }
        claims.remove(&self.key);
        self.released = true;
        false
    }
}

impl Drop for RemotePromptAgentClaim {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl KernelRuntimeState {
    pub fn try_claim_remote_prompt_cancellation_send(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<RemotePromptAgentClaim> {
        RemotePromptAgentClaim::try_acquire(
            Arc::clone(&self.owned.remote_prompt_recoveries),
            session_id,
            agent_id,
        )
    }

    pub async fn recover_remote_prompt_after_kernel_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        delivery_phase: Option<crate::session::DurablePromptDeliveryPhase>,
        delivery_provider_run_id: Option<&str>,
    ) -> Result<bool, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let session = self.owned.session_store.get_session(session_id)?;
        let active_prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id);
        if agent.remote_execution().is_some()
            && active_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling)
        {
            let prompt = active_prompt.as_ref().expect("checked above");
            // The stop the person pressed before the restart ends the turn, whatever its worker
            // answers and whatever is stored about its delivery.
            self.end_stopped_remote_prompt_after_grace(session_id, agent_id, prompt.id());
            match prompt.durable_delivery_phase() {
                Some(crate::session::DurablePromptDeliveryPhase::Accepted)
                    if delivery_phase
                        != Some(crate::session::DurablePromptDeliveryPhase::Dispatching) =>
                {
                    // Accepted is persisted before transport starts. On restart no worker run can
                    // belong to this prompt, so finish its durable cancellation without replay.
                    self.finalize_remote_prompt_cancellation_at_home(
                        session_id,
                        agent_id,
                        prompt.source_attachment_id(),
                        Some(prompt.id()),
                    )?;
                    return Ok(true);
                }
                Some(crate::session::DurablePromptDeliveryPhase::Delivered) => {
                    let Some(dispatch) = self.remote_prompt_recovery_dispatch(&agent)? else {
                        return Ok(true);
                    };
                    if let Err(error) = self
                        .resume_delivered_remote_prompt_cancellation_after_restart(&dispatch)
                        .await
                    {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "restart could not reconcile a delivered remote cancellation from its worker receipt; retrying it",
                            serde_json::json!({
                                "session_id": dispatch.session_id,
                                "agent_id": dispatch.agent_id,
                                "worker_kernel_id": dispatch.worker_kernel_id,
                                "leased_agent_id": dispatch.leased_agent_id,
                                "prompt_id": dispatch.prompt_id,
                                "error": error.to_string(),
                            }),
                        );
                        self.spawn_delivered_remote_cancellation_resume(dispatch);
                    }
                    return Ok(true);
                }
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching) => {}
                Some(crate::session::DurablePromptDeliveryPhase::Accepted) => {
                    // Conflicting persisted phase evidence cannot prove the worker was untouched:
                    // never replay this prompt, and have the worker asked to stop it.
                    if let Some(binding) = agent.remote_execution() {
                        self.open_worker_stop_obligation(
                            session_id,
                            agent_id,
                            binding,
                            prompt.id(),
                            "",
                        )?;
                    }
                    return Ok(true);
                }
                None => {
                    // Older or incomplete state has no proof tying this cancellation to a worker
                    // run: never redispatch it. The worker is asked about exactly this prompt.
                    return Ok(true);
                }
            }
        }
        if agent.remote_execution().is_some()
            && active_prompt.as_ref().is_some_and(|prompt| {
                prompt.durable_delivery_reconciliation_pending()
                    || prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
                    || delivery_phase
                        == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            })
        {
            let Some(dispatch) = self.remote_prompt_recovery_dispatch(&agent)? else {
                return Ok(true);
            };
            match self.reconcile_remote_prompt_worker_receipt(&dispatch).await {
                Ok(provider_run_id) => {
                    if let Err(error) = self
                        .finish_remote_prompt_dispatch(dispatch.clone(), Ok(provider_run_id))
                        .await
                    {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "restart verified worker receipt but could not settle home prompt; retrying read-only reconciliation",
                            serde_json::json!({
                                "session_id": dispatch.session_id,
                                "agent_id": dispatch.agent_id,
                                "prompt_id": dispatch.prompt_id,
                                "error": error.to_string(),
                            }),
                        );
                        self.spawn_remote_prompt_receipt_reconciliation(dispatch);
                    }
                }
                Err(error) => {
                    if remote_prompt_receipt_is_rejected(&error)
                        || super::provider_turn_admission::provider_memory_wait_reason(&error)
                            .is_some()
                    {
                        if let Err(settle_error) = self
                            .settle_verified_remote_prompt_rejection(&dispatch, error)
                            .await
                        {
                            crate::logging::warn_with_fields(
                                "daemon.remote_prompt_dispatch",
                                "verified worker rejection could not be settled; retrying read-only reconciliation",
                                serde_json::json!({
                                    "session_id": dispatch.session_id,
                                    "agent_id": dispatch.agent_id,
                                    "prompt_id": dispatch.prompt_id,
                                    "error": settle_error.to_string(),
                                }),
                            );
                            self.spawn_remote_prompt_receipt_reconciliation(dispatch);
                        }
                        return Ok(true);
                    }
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "restart kept remote prompt held because its worker receipt was not reconciled",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "worker_kernel_id": dispatch.worker_kernel_id,
                            "leased_agent_id": dispatch.leased_agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "error": error.to_string(),
                        }),
                    );
                    self.spawn_remote_prompt_receipt_reconciliation(dispatch);
                }
            }
            return Ok(true);
        }
        let active_worker_run = agent
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.as_deref())
            .is_some();
        if delivery_phase != Some(crate::session::DurablePromptDeliveryPhase::Accepted)
            && !active_worker_run
        {
            if let Some(provider_run_id) = delivery_provider_run_id {
                self.owned
                    .agent_store
                    .set_remote_execution_active_worker_provider_run_id(
                        agent_id,
                        Some(provider_run_id.to_string()),
                    )?;
            }
        }
        let active_worker_run = self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.as_deref())
            .is_some();
        if active_worker_run
            && delivery_phase != Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        {
            self.spawn_remote_prompt_projection_drain(session_id.to_string(), agent_id.to_string());
            return Ok(true);
        }
        let Some(mut dispatch) =
            self.remote_prompt_recovery_dispatch_for_phase(&agent, delivery_phase)?
        else {
            return Ok(false);
        };
        self.populate_remote_prompt_recovery_workflow_context(&mut dispatch)
            .await?;
        self.spawn_remote_prompt_dispatch(dispatch);
        Ok(true)
    }

    pub fn spawn_stale_remote_prompt_recovery(
        &self,
        session_id: String,
        agent_id: String,
        stale_binding: crate::agent::RemoteAgentBinding,
        stale_provider_run_id: String,
        trigger_error: String,
    ) {
        let Some(claim) = RemotePromptAgentClaim::try_acquire(
            Arc::clone(&self.owned.remote_prompt_recoveries),
            &session_id,
            &agent_id,
        ) else {
            return;
        };
        if let Ok(session) = self.owned.session_store.get_session(&session_id) {
            if let Some(prompt) = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
            {
                claim.mark_active_prompt(prompt.id());
            }
        }
        let state = self.clone();
        tokio::spawn(async move {
            if let Err(error) = state
                .recover_stale_remote_prompt(
                    &session_id,
                    &agent_id,
                    &stale_binding,
                    &stale_provider_run_id,
                    &trigger_error,
                )
                .await
            {
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "stale remote prompt recovery stopped",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "worker_kernel_id": stale_binding.worker_kernel_id,
                        "leased_agent_id": stale_binding.leased_agent_id,
                        "error": error.to_string(),
                    }),
                );
                if remote_prompt_error_is_reconciliation_pending(&error) {
                    if let Ok(agent) = state.owned.agent_store.get_agent(&agent_id) {
                        if let Ok(Some(dispatch)) = state.remote_prompt_recovery_dispatch(&agent) {
                            if remote_prompt_reconciliation_pending(&state, &dispatch)
                                .unwrap_or(false)
                            {
                                state
                                    .retry_remote_prompt_receipt_with_claim(&dispatch)
                                    .await;
                            }
                        }
                    }
                }
            }
            state
                .run_remote_prompt_dispatch_with_claim(claim, None)
                .await;
        });
    }

    async fn recover_stale_remote_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        stale_binding: &crate::agent::RemoteAgentBinding,
        stale_provider_run_id: &str,
        trigger_error: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling)
        {
            // Cancellation owns the exact old worker run. A stale projection must not refresh
            // its binding and replay the prompt onto a replacement worker.
            return Ok(());
        }
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|prompt| {
                prompt.prompt_origin() != crate::session::PromptOrigin::CompletionCheck
            })
        {
            let lost = self.lost_remote_turn_summary(stale_binding).await;
            let session = self.owned.session_store.get_session(session_id)?;
            if self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling)
            {
                return Ok(());
            }
            return self
                .settle_lost_remote_prompt_run(
                    session_id,
                    agent_id,
                    stale_binding,
                    stale_provider_run_id,
                    &lost,
                    trigger_error,
                )
                .await;
        }
        let rebound = self
            .refresh_stale_remote_agent_binding(
                agent_id,
                &stale_binding.leased_agent_id,
                stale_provider_run_id,
            )
            .await?;
        let Some(rebound) = rebound else {
            return Ok(());
        };
        self.replay_active_prompt_on_refreshed_binding(
            session_id,
            agent_id,
            stale_binding,
            stale_provider_run_id,
            &rebound,
            trigger_error,
        )
        .await
    }

    /// A completion check only reads the agent's work, so the check that a lost
    /// worker run interrupted runs again on the refreshed lease.
    pub async fn replay_active_prompt_on_refreshed_binding(
        &self,
        session_id: &str,
        agent_id: &str,
        stale_binding: &crate::agent::RemoteAgentBinding,
        stale_provider_run_id: &str,
        rebound: &crate::agent::AgentInstance,
        trigger_error: &str,
    ) -> Result<(), DaemonError> {
        let Some(mut dispatch) = self.remote_prompt_recovery_dispatch_for_phase(rebound, None)?
        else {
            return Ok(());
        };
        self.populate_remote_prompt_recovery_workflow_context(&mut dispatch)
            .await?;
        crate::logging::warn_with_fields(
            "daemon.remote_prompt_dispatch",
            "replaying active prompt after stale worker binding",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "previous_worker_kernel_id": stale_binding.worker_kernel_id,
                "previous_leased_agent_id": stale_binding.leased_agent_id,
                "worker_kernel_id": dispatch.worker_kernel_id,
                "leased_agent_id": dispatch.leased_agent_id,
                "prompt_id": dispatch.prompt_id,
                "trigger_error": trigger_error,
            }),
        );

        let prompt_id = dispatch.prompt_id.clone();
        let mut attempt = 0_u32;
        loop {
            if !self.remote_prompt_recovery_is_current(
                session_id,
                agent_id,
                &prompt_id,
                &dispatch.leased_agent_id,
            )? {
                return Ok(());
            }
            let prompt = dispatch.prompt.clone();
            let attachments = dispatch.attachments.clone();
            let attachments = match tokio::task::spawn_blocking(move || {
                crate::app::serialize_remote_prompt_attachments(&attachments)
            })
            .await
            {
                Ok(Ok(attachments)) => attachments,
                Ok(Err(error)) => return Err(error),
                Err(error) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "serialize recovered remote prompt attachments",
                        message: error.to_string(),
                    });
                }
            };
            if !self.remote_prompt_recovery_is_current(
                session_id,
                agent_id,
                &prompt_id,
                &dispatch.leased_agent_id,
            )? {
                return Ok(());
            }
            let result = submit_remote_prompt_to_worker_with_binding_refresh(
                self,
                &mut dispatch,
                prompt,
                attachments,
            )
            .await;
            match result {
                // The send boundary withdrew the prompt and ended it; nothing reached the worker.
                Ok(None) => return Ok(()),
                Ok(Some(provider_run_id)) => {
                    self.finish_stale_remote_prompt_recovery(
                        session_id,
                        agent_id,
                        stale_binding,
                        stale_provider_run_id,
                        &dispatch,
                        &provider_run_id,
                    )?;
                    crate::logging::info_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "active remote prompt recovered on refreshed worker binding",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "worker_kernel_id": dispatch.worker_kernel_id,
                            "leased_agent_id": dispatch.leased_agent_id,
                            "provider_run_id": provider_run_id,
                            "prompt_id": dispatch.prompt_id,
                            "attempt": attempt + 1,
                        }),
                    );
                    let state = self.clone();
                    let session_id = session_id.to_string();
                    let agent_id = agent_id.to_string();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        state.spawn_remote_prompt_projection_drain(session_id, agent_id);
                    });
                    return Ok(());
                }
                Err(error) => {
                    if remote_prompt_error_is_reconciliation_pending(&error)
                        || remote_prompt_reconciliation_pending(self, &dispatch).unwrap_or(true)
                    {
                        return Err(error);
                    }
                    attempt = attempt.saturating_add(1);
                    self.log_remote_prompt_recovery_retry(
                        session_id, agent_id, &dispatch, attempt, &error,
                    );
                    tokio::time::sleep(remote_prompt_recovery_delay(attempt)).await;
                }
            }
        }
    }

    pub fn remote_prompt_recovery_dispatch(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Option<crate::app::KernelRemotePromptDispatch>, DaemonError> {
        let Some(remote_execution) = agent.remote_execution() else {
            return Ok(None);
        };
        let session = self.owned.session_store.get_session(agent.session_id())?;
        let Some(active_prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
        else {
            return Ok(None);
        };
        Ok(Some(crate::app::KernelRemotePromptDispatch {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            prompt_id: active_prompt.id().to_string(),
            worker_kernel_id: remote_execution.worker_kernel_id.clone(),
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            relay_url: remote_execution.relay_url.clone(),
            relay_token: remote_execution.relay_token.clone(),
            source_attachment_id: active_prompt.source_attachment_id().to_string(),
            prompt: active_prompt.prompt().to_string(),
            hidden_system_context: active_prompt.hidden_system_context().to_string(),
            attachments: active_prompt.attachments().to_vec(),
            workspace_live_sync_mode: Some(
                crate::provider::provider_workspace_live_sync_mode_for_session(
                    agent.provider(),
                    &self.owned.config_projection.snapshot(),
                    Some(&session),
                ),
            ),
            prompt_origin: active_prompt.prompt_origin(),
            external_provider: active_prompt.external_provider().map(str::to_string),
            external_provider_session_id: active_prompt
                .external_provider_session_id()
                .map(str::to_string),
            external_provider_turn_id: active_prompt
                .external_provider_turn_id()
                .map(str::to_string),
            workflow_context: None,
        }))
    }

    fn remote_prompt_recovery_dispatch_for_phase(
        &self,
        agent: &crate::agent::AgentInstance,
        observed_delivery_phase: Option<crate::session::DurablePromptDeliveryPhase>,
    ) -> Result<Option<crate::app::KernelRemotePromptDispatch>, DaemonError> {
        let Some(dispatch) = self.remote_prompt_recovery_dispatch(agent)? else {
            return Ok(None);
        };
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let Some(active_prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
        else {
            return Ok(None);
        };
        if active_prompt.id() != dispatch.prompt_id {
            return Ok(None);
        }
        let must_hold = active_prompt.durable_delivery_reconciliation_pending()
            || active_prompt.durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            || observed_delivery_phase
                == Some(crate::session::DurablePromptDeliveryPhase::Dispatching);
        if must_hold {
            let marker_was_durable = active_prompt.durable_delivery_reconciliation_pending()
                || persist_remote_prompt_reconciliation_pending(self, &dispatch, true).is_ok();
            let detail = if marker_was_durable {
                "restart found a remote prompt in Dispatching without a durable submission acknowledgement"
            } else {
                "restart found a remote prompt in Dispatching without a durable submission acknowledgement; the reconciliation marker could not be persisted, so automatic replay remains blocked by the durable Dispatching phase"
            };
            self.report_remote_prompt_reconciliation_pending(&dispatch, detail);
            return Ok(None);
        }
        Ok(Some(dispatch))
    }

    async fn populate_remote_prompt_recovery_workflow_context(
        &self,
        dispatch: &mut crate::app::KernelRemotePromptDispatch,
    ) -> Result<(), DaemonError> {
        if !crate::scheduler::runtime::is_workflow_prompt_attachment(&dispatch.source_attachment_id)
        {
            return Ok(());
        }
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: dispatch.session_id.clone(),
            })?;
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        dispatch.workflow_context = Some(
            self.with_app_side_effect(move |app| {
                crate::app::RemoteWorkflowTurnContextResolver::new(app)
                    .remote_workflow_turn_context_for_prompt(&session_id, &agent_id, &prompt)
            })
            .await?,
        );
        Ok(())
    }

    fn remote_prompt_recovery_is_current(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        leased_agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let active_prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id);
        if let Some(prompt) = active_prompt.as_ref().filter(|prompt| {
            prompt.id() == prompt_id
                && prompt.status() == crate::session::PromptStatus::Cancelling
                && prompt.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        }) {
            self.finalize_expected_remote_prompt_cancellation_and_advance(
                session_id,
                agent_id,
                prompt.source_attachment_id(),
                Some(prompt.id()),
            )?;
            return Ok(false);
        }
        let prompt_is_current = active_prompt.as_ref().is_some_and(|prompt| {
            prompt.id() == prompt_id && prompt.status() != crate::session::PromptStatus::Cancelling
        });
        let binding_is_current = self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .is_some_and(|binding| binding.leased_agent_id == leased_agent_id);
        Ok(prompt_is_current && binding_is_current)
    }

    fn finish_stale_remote_prompt_recovery(
        &self,
        session_id: &str,
        agent_id: &str,
        stale_binding: &crate::agent::RemoteAgentBinding,
        stale_provider_run_id: &str,
        recovered_dispatch: &crate::app::KernelRemotePromptDispatch,
        recovered_provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        if !self.remote_prompt_recovery_is_current(
            session_id,
            agent_id,
            &recovered_dispatch.prompt_id,
            &recovered_dispatch.leased_agent_id,
        )? {
            return Ok(());
        }
        self.end_lost_leased_provider_run(
            session_id,
            &crate::provider::projected_leased_provider_run_id(
                &stale_binding.leased_agent_id,
                stale_provider_run_id,
            ),
        )?;
        self.owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                agent_id,
                Some(recovered_provider_run_id.to_string()),
            )?;
        // The replacement worker's acceptance is this prompt's durable ACK; without
        // it the prompt stays Dispatching and nothing drains its completion.
        self.owned.mark_active_prompt_delivery(
            session_id,
            agent_id,
            &recovered_dispatch.prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(recovered_provider_run_id.to_string()),
            None,
        )?;
        self.bind_leased_agent_task(recovered_dispatch, recovered_provider_run_id);
        let _ = self.owned.session_snapshot(session_id)?;
        Ok(())
    }

    pub fn end_lost_leased_provider_run(
        &self,
        session_id: &str,
        projected_run_id: &str,
    ) -> Result<(), DaemonError> {
        if let Some(lost_run) = self.owned.provider_run_projection.get(projected_run_id) {
            self.owned
                .end_projected_provider_run(session_id, lost_run)?;
        }
        Ok(())
    }

    async fn lost_remote_turn_summary(&self, binding: &crate::agent::RemoteAgentBinding) -> String {
        let machine = self.resolve_remote_machine_display_name(binding).await;
        match machine.as_deref() {
            Some(name) => format!("{name} lost this turn"),
            None => "The other machine lost this turn".to_string(),
        }
    }

    async fn resolve_remote_machine_display_name(
        &self,
        binding: &crate::agent::RemoteAgentBinding,
    ) -> Option<String> {
        if let Some(name) = self.owned.remote_machine_display_name(binding) {
            return Some(name);
        }
        // A kernel with no client watching the machine list may not have cached the relay's
        // machine names yet; ask once with a short bound before falling back to plain wording.
        let refresh = self
            .owned
            .relay_peer_client
            .refresh_remote_inventory_projection(
                self.owned.config_projection.clone(),
                self.owned.notification_inventory_projection.clone(),
            );
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), refresh).await;
        self.owned.remote_machine_display_name(binding)
    }

    /// The worker accepted this turn and then lost it (`lost` says how), so the
    /// turn may have partly run. Replaying it would repeat a non-idempotent
    /// instruction: the turn ends failed with a typed provider-crash outcome, its
    /// task resolves, and whoever waits on it wakes with that failure.
    pub async fn settle_lost_remote_prompt_run(
        &self,
        session_id: &str,
        agent_id: &str,
        stale_binding: &crate::agent::RemoteAgentBinding,
        stale_provider_run_id: &str,
        lost: &str,
        trigger_error: &str,
    ) -> Result<(), DaemonError> {
        let diagnostic =
            format!("{lost}. The turn may have partly run; Chariox did not run it again");
        self.end_accepted_remote_prompt_run(
            session_id,
            agent_id,
            stale_binding,
            stale_provider_run_id,
            &diagnostic,
            trigger_error,
        )
        .await
    }

    /// Ends the accepted turn of a leased agent without replaying it: the
    /// turn fails with `diagnostic` as a typed host-lost outcome and its task
    /// resolves with it.
    pub async fn end_accepted_remote_prompt_run(
        &self,
        session_id: &str,
        agent_id: &str,
        stale_binding: &crate::agent::RemoteAgentBinding,
        stale_provider_run_id: &str,
        diagnostic: &str,
        trigger_error: &str,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let Some(binding) = agent.remote_execution().filter(|current| {
            current.leased_agent_id == stale_binding.leased_agent_id
                && current.active_worker_provider_run_id.as_deref() == Some(stale_provider_run_id)
        }) else {
            return Ok(());
        };
        let session = self.owned.session_store.get_session(session_id)?;
        let (Some(prompt), queued) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, agent_id)
        else {
            return Ok(());
        };
        crate::logging::warn_with_fields(
            "daemon.remote_prompt_dispatch",
            "ending an accepted remote prompt for the owner without replay",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "worker_kernel_id": binding.worker_kernel_id,
                "leased_agent_id": binding.leased_agent_id,
                "provider_run_id": stale_provider_run_id,
                "prompt_id": prompt.id(),
                "trigger_error": trigger_error,
                "prompt_replayed": false,
            }),
        );
        let projected_run_id = crate::provider::projected_leased_provider_run_id(
            &binding.leased_agent_id,
            stale_provider_run_id,
        );
        self.owned.end_open_provider_tools(
            session_id,
            &projected_run_id,
            agent_id,
            crate::app::ProviderToolEnding::Failed,
        )?;
        self.end_lost_leased_provider_run(session_id, &projected_run_id)?;
        self.settle_remote_prompt_receipt(
            session_id,
            agent_id,
            super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                prompt_id: prompt.id(),
                binding,
                provider_run_id: stale_provider_run_id,
                termination: Some(crate::provider::ProviderRunTermination::host_lost(
                    diagnostic,
                    crate::session::unix_epoch_ms(),
                )),
                diagnostic: None,
            },
            queued.front(),
        )
        .await?;
        self.schedule_agent_lifecycle_sweep();
        Ok(())
    }

    /// The worker lost this admission after binding its provider run, so the turn may have
    /// partly run and nothing will finish it. Like a lost accepted turn it ends failed with
    /// `outcome`, is never replayed, its task resolves, and the queued successor runs next.
    /// Home never recorded the worker's run, so the ending is keyed to the exact prompt. The
    /// successor starts like any promoted queued prompt (workflow startup included), and its
    /// ordinary dispatch owns its acknowledgement, reconciliation and output drain by its own id.
    pub async fn end_interrupted_remote_prompt_admission(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        outcome: crate::provider::TurnOutcome,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let (Some(prompt), _) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, &dispatch.agent_id)
        else {
            return Ok(());
        };
        if prompt.id() != dispatch.prompt_id {
            return Ok(());
        }
        let agent = self.owned.agent_store.get_agent(&dispatch.agent_id)?;
        let Some(binding) = agent.remote_execution().filter(|current| {
            current.leased_agent_id == dispatch.leased_agent_id
                && current.active_worker_provider_run_id.is_none()
        }) else {
            return Err(DaemonError::LocalTransport {
                operation: "end interrupted remote prompt admission",
                message: "the worker binding changed before the interrupted admission settled"
                    .into(),
            });
        };
        crate::logging::warn_with_fields(
            "daemon.remote_prompt_dispatch",
            "ending an interrupted remote prompt admission without replay",
            serde_json::json!({
                "session_id": dispatch.session_id,
                "agent_id": dispatch.agent_id,
                "worker_kernel_id": binding.worker_kernel_id,
                "leased_agent_id": binding.leased_agent_id,
                "prompt_id": dispatch.prompt_id,
                "prompt_replayed": false,
            }),
        );
        if let Err(error) = self
            .settle_interrupted_inbox_delivery_after_restart_with_reason(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                Some(&outcome.reason),
            )
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "interrupted leased prompt inbox delivery retained for sweep reconciliation",
                serde_json::json!({
                    "session_id": dispatch.session_id,
                    "agent_id": dispatch.agent_id,
                    "prompt_id": dispatch.prompt_id,
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            );
        }
        self.owned
            .update_metaagent_event_prompt_delivery_for_prompt(
                &dispatch.prompt_id,
                crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Failed,
                Some(outcome.reason.clone()),
            );
        let mut termination = crate::provider::ProviderRunTermination::host_lost(
            &outcome.reason,
            crate::session::unix_epoch_ms(),
        );
        termination.failure = Some(outcome);
        let settled = self
            .settle_remote_prompt_receipt(
                &dispatch.session_id,
                &dispatch.agent_id,
                super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                    prompt_id: &dispatch.prompt_id,
                    binding,
                    provider_run_id: &format!("remote-dispatch:{}", dispatch.prompt_id),
                    termination: Some(termination),
                    diagnostic: None,
                },
                None,
            )
            .await;
        // Only a committed ending lets the successor run; whatever of its settlement did not
        // finish stays recorded for the retry.
        if self.remote_prompt_receipt_prompt_is_current(dispatch)? {
            return settled.map(drop);
        }
        if let Some(submission) = self
            .owned
            .advance_next_queued_remote_prompt_dispatch(&dispatch.session_id, &dispatch.agent_id)?
        {
            // As when a local turn fails with work queued: the successor runs, so the failed turn
            // no longer holds the agent in Error.
            if matches!(
                submission.outcome,
                crate::session::PromptSubmissionOutcome::Started { .. }
            ) {
                self.owned
                    .agent_store
                    .clear_local_prompt_error(&dispatch.agent_id)?;
            }
            self.start_promoted_remote_prompt(submission).await?;
        }
        self.schedule_agent_lifecycle_sweep();
        settled.map(drop)
    }

    fn log_remote_prompt_recovery_retry(
        &self,
        session_id: &str,
        agent_id: &str,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        attempt: u32,
        error: &DaemonError,
    ) {
        if attempt == 1 || attempt % 12 == 0 {
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "active remote prompt recovery retrying",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "worker_kernel_id": dispatch.worker_kernel_id,
                    "leased_agent_id": dispatch.leased_agent_id,
                    "prompt_id": dispatch.prompt_id,
                    "attempt": attempt,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub async fn remote_prompt_dispatch_after_claim_restart(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<crate::app::KernelRemotePromptDispatch>, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Ok(None);
        }
        let Some(mut dispatch) = self.remote_prompt_recovery_dispatch_for_phase(&agent, None)?
        else {
            return Ok(None);
        };
        if dispatch.session_id != session_id {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(None);
        };
        if prompt.status() == crate::session::PromptStatus::Cancelling {
            if prompt.durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Accepted)
            {
                self.finalize_expected_remote_prompt_cancellation_and_advance(
                    session_id,
                    agent_id,
                    prompt.source_attachment_id(),
                    Some(prompt.id()),
                )?;
            }
            return Ok(None);
        }
        if prompt.id() != dispatch.prompt_id
            || prompt.durable_delivery_reconciliation_pending()
            || matches!(
                prompt.durable_delivery_phase(),
                Some(
                    crate::session::DurablePromptDeliveryPhase::Dispatching
                        | crate::session::DurablePromptDeliveryPhase::Delivered
                )
            )
        {
            return Ok(None);
        }
        self.populate_remote_prompt_recovery_workflow_context(&mut dispatch)
            .await?;

        // Context resolution can await app work. Recheck exact prompt ownership before handing
        // the rebuilt dispatch to the network path.
        if !self.remote_prompt_recovery_is_current(
            session_id,
            agent_id,
            &dispatch.prompt_id,
            &dispatch.leased_agent_id,
        )? {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(None);
        };
        if prompt.id() != dispatch.prompt_id
            || prompt.durable_delivery_reconciliation_pending()
            || matches!(
                prompt.durable_delivery_phase(),
                Some(
                    crate::session::DurablePromptDeliveryPhase::Dispatching
                        | crate::session::DurablePromptDeliveryPhase::Delivered
                )
            )
        {
            return Ok(None);
        }
        Ok(Some(dispatch))
    }

    pub fn run_remote_prompt_dispatch_with_claim(
        self,
        claim: RemotePromptAgentClaim,
        dispatch: Option<crate::app::KernelRemotePromptDispatch>,
    ) -> RemotePromptDispatchFuture {
        Box::pin(self.run_remote_prompt_dispatch_with_claim_inner(claim, dispatch))
    }

    async fn run_remote_prompt_dispatch_with_claim_inner(
        self,
        mut claim: RemotePromptAgentClaim,
        mut dispatch: Option<crate::app::KernelRemotePromptDispatch>,
    ) {
        let (session_id, agent_id) = claim.key.clone();
        if let Some(dispatch) = dispatch.as_ref() {
            claim.mark_active_prompt(&dispatch.prompt_id);
        }
        loop {
            let cancellation_pending = match self
                .resume_remote_prompt_cancellation_with_claim(&session_id, &agent_id, &mut claim)
                .await
            {
                Ok(pending) => pending,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "remote cancellation remains held under the recovery claim",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "error": error.to_string(),
                        }),
                    );
                    true
                }
            };
            if cancellation_pending {
                // A cancelling prompt must never fall through to submission/replay. The
                // durable phase or exact-run path above owns its next transition.
                let session = self.owned.session_store.get_session(&session_id).ok();
                let needs_receipt = session.as_ref().is_some_and(|session| {
                    self.owned
                        .prompt_state_owner
                        .active_prompt_for_agent(session, &agent_id)
                        .is_some_and(|prompt| {
                            prompt.status() == crate::session::PromptStatus::Cancelling
                                && prompt.durable_delivery_phase()
                                    == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
                        })
                });
                if needs_receipt {
                    let mut pending_dispatch = dispatch.take();
                    if pending_dispatch.is_none() {
                        if let Ok(agent) = self.owned.agent_store.get_agent(&agent_id) {
                            pending_dispatch =
                                self.remote_prompt_recovery_dispatch(&agent).ok().flatten();
                        }
                    }
                    if let Some(pending_dispatch) = pending_dispatch {
                        self.retry_remote_prompt_receipt_with_claim(&pending_dispatch)
                            .await;
                    }
                }
                dispatch = None;
            }
            if let Some(dispatch) = dispatch.take() {
                if let Some(pending) = self.dispatch_remote_prompt_once(dispatch).await {
                    self.retry_remote_prompt_receipt_with_claim(&pending).await;
                }
            }
            if !claim.release_or_restart() {
                return;
            }
            // A queued dispatch wakes the claim owner, but durable current state supplies the
            // dispatch. This keeps queued work behind the same currency and phase checks as a
            // restart-reconstructed prompt.
            let _ = claim.take_pending_dispatch();
            dispatch = match self
                .remote_prompt_dispatch_after_claim_restart(&session_id, &agent_id)
                .await
            {
                Ok(dispatch) => dispatch,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "remote prompt claim restart could not prepare the current prompt",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "error": error.to_string(),
                        }),
                    );
                    None
                }
            };
            if let Some(dispatch) = dispatch.as_ref() {
                claim.mark_active_prompt(&dispatch.prompt_id);
            }
        }
    }

    pub fn spawn_remote_prompt_receipt_reconciliation(
        &self,
        dispatch: crate::app::KernelRemotePromptDispatch,
    ) {
        let Some(claim) = RemotePromptAgentClaim::try_acquire(
            Arc::clone(&self.owned.remote_prompt_recoveries),
            &dispatch.session_id,
            &dispatch.agent_id,
        ) else {
            return;
        };
        claim.mark_active_prompt(&dispatch.prompt_id);
        let state = self.clone();
        tokio::spawn(async move {
            state
                .retry_remote_prompt_receipt_with_claim(&dispatch)
                .await;
            state
                .run_remote_prompt_dispatch_with_claim(claim, None)
                .await;
        });
    }

    async fn retry_remote_prompt_receipt_with_claim(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
    ) {
        let mut attempt = 0_u32;
        loop {
            attempt = attempt.saturating_add(1);
            let ask = async {
                tokio::time::sleep(remote_prompt_recovery_delay(attempt)).await;
                self.reconcile_remote_prompt_worker_receipt(dispatch).await
            };
            // Stop ends the turn at home; the next message must not wait for this answer.
            let receipt = tokio::select! {
                receipt = ask => receipt,
                () = self.remote_prompt_ended(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                ) => Err(DaemonError::NoActivePrompt {
                    session_id: dispatch.session_id.clone(),
                }),
            };
            if matches!(
                self.owned.session_store.get_session(&dispatch.session_id),
                Err(DaemonError::SessionNotFound { .. })
            ) {
                // Row 923: a deleted Room has no prompt left to settle.
                return;
            }
            match receipt {
                Ok(provider_run_id) => {
                    match self
                        .finish_remote_prompt_dispatch(dispatch.clone(), Ok(provider_run_id))
                        .await
                    {
                        Ok(()) => return,
                        Err(error) => crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "verified worker receipt could not be settled; retrying read-only reconciliation",
                            serde_json::json!({
                                "session_id": dispatch.session_id,
                                "agent_id": dispatch.agent_id,
                                "prompt_id": dispatch.prompt_id,
                                "error": error.to_string(),
                            }),
                        ),
                    }
                }
                // The exact prompt is no longer active: its committed ending may still need
                // finishing.
                Err(DaemonError::NoActivePrompt { .. }) => match self
                    .resume_remote_prompt_settlement(&dispatch.session_id, &dispatch.prompt_id)
                    .await
                {
                    Ok(()) => return,
                    Err(error) => crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "a committed ending could not finish yet; retrying",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "error": error.to_string(),
                        }),
                    ),
                },
                Err(error)
                    if remote_prompt_receipt_is_rejected(&error)
                        || super::provider_turn_admission::provider_memory_wait_reason(&error)
                            .is_some() =>
                {
                    match self
                        .settle_verified_remote_prompt_rejection(dispatch, error)
                        .await
                    {
                        Ok(()) => return,
                        Err(settle_error) => crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "verified worker rejection could not be settled; retrying read-only reconciliation",
                            serde_json::json!({
                                "session_id": dispatch.session_id,
                                "agent_id": dispatch.agent_id,
                                "prompt_id": dispatch.prompt_id,
                                "error": settle_error.to_string(),
                            }),
                        ),
                    }
                }
                Err(error) => {
                    if attempt == 1 || attempt % 12 == 0 {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "worker receipt remains uncertain; retrying read-only reconciliation",
                            serde_json::json!({
                                "session_id": dispatch.session_id,
                                "agent_id": dispatch.agent_id,
                                "prompt_id": dispatch.prompt_id,
                                "attempt": attempt,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            }
        }
    }
}

pub fn remote_prompt_recovery_delay(attempt: u32) -> std::time::Duration {
    let multiplier = 1_u64 << attempt.saturating_sub(1).min(3);
    std::time::Duration::from_millis(500_u64.saturating_mul(multiplier))
}

#[cfg(test)]
mod tests {
    use super::{RemotePromptAgentClaim, RemotePromptRecoveryClaimStore};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn recovery_claim_store() -> RemotePromptRecoveryClaimStore {
        Arc::new(std::sync::Mutex::new(BTreeMap::new()))
    }

    fn dispatch(prompt_id: &str) -> crate::app::KernelRemotePromptDispatch {
        crate::app::KernelRemotePromptDispatch {
            session_id: "session-1".to_string(),
            agent_id: "agent-1".to_string(),
            prompt_id: prompt_id.to_string(),
            worker_kernel_id: "worker-1".to_string(),
            leased_agent_id: "lease-1".to_string(),
            relay_url: None,
            relay_token: None,
            source_attachment_id: "attachment-1".to_string(),
            prompt: prompt_id.to_string(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            workspace_live_sync_mode: None,
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            workflow_context: None,
        }
    }

    #[test]
    fn deferred_dispatches_deduplicate_and_handoff_fifo() {
        let claims = recovery_claim_store();
        let active = dispatch("active");
        let mut owner =
            RemotePromptAgentClaim::try_acquire_or_defer_dispatch(Arc::clone(&claims), &active)
                .expect("first dispatch should own the recovery claim");

        assert!(
            RemotePromptAgentClaim::try_acquire_or_defer_dispatch(Arc::clone(&claims), &active,)
                .is_none(),
            "duplicate active intent must not acquire the held claim"
        );
        let first_successor = dispatch("successor-1");
        assert!(RemotePromptAgentClaim::try_acquire_or_defer_dispatch(
            Arc::clone(&claims),
            &first_successor,
        )
        .is_none());
        assert!(
            RemotePromptAgentClaim::try_acquire_or_defer_dispatch(
                Arc::clone(&claims),
                &first_successor,
            )
            .is_none(),
            "duplicate queued intent must not create another queue entry"
        );
        let second_successor = dispatch("successor-2");
        assert!(RemotePromptAgentClaim::try_acquire_or_defer_dispatch(
            Arc::clone(&claims),
            &second_successor,
        )
        .is_none());

        assert!(
            owner.release_or_restart(),
            "deferred work must wake its owner"
        );
        assert_eq!(
            owner
                .take_pending_dispatch()
                .map(|dispatch| dispatch.prompt_id),
            Some("successor-1".to_string()),
            "successors must be handed off in FIFO order"
        );
        assert_eq!(
            owner
                .take_pending_dispatch()
                .map(|dispatch| dispatch.prompt_id),
            Some("successor-2".to_string())
        );
        assert!(owner.take_pending_dispatch().is_none());
        assert!(
            !owner.release_or_restart(),
            "the owner must release after the queue drains and generation is observed"
        );
        assert!(!claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&("session-1".to_string(), "agent-1".to_string())));
    }

    #[test]
    fn empty_recovery_claim_restarts_for_generation_then_releases() {
        let claims = recovery_claim_store();
        let mut owner =
            RemotePromptAgentClaim::try_acquire(Arc::clone(&claims), "session-1", "agent-1")
                .expect("first caller should acquire the recovery claim");

        assert!(
            RemotePromptAgentClaim::try_acquire(Arc::clone(&claims), "session-1", "agent-1",)
                .is_none()
        );
        assert!(
            owner.release_or_restart(),
            "new generation must wake the owner"
        );
        assert!(
            !owner.release_or_restart(),
            "an empty claim must release after its generation is observed"
        );
        assert!(!claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&("session-1".to_string(), "agent-1".to_string())));
    }
}
