// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::prompt_dispatch::TriggerSteerDelivery;
use super::*;
use crate::session::{
    AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerDispatch, AgentTriggerOutcome,
    AgentTriggerRepeat,
};

pub type TriggerResendKey = (String, String);
pub type TriggerResendClaims = Arc<std::sync::Mutex<BTreeSet<TriggerResendKey>>>;

pub struct TriggerResendClaim {
    pub key: TriggerResendKey,
    pub claims: TriggerResendClaims,
}

impl Drop for TriggerResendClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// Keep a queued replacement from racing promotion until its admission is
/// durable. Cancellation and failed writes discard only this uncommitted copy.
pub struct TriggerResendAdmissionHold {
    pub owned: KernelRuntimeOwnedState,
    pub session_id: String,
    pub agent_id: String,
    pub original_prompt_id: String,
    pub prompt: crate::session::PromptQueueItem,
    pub reservation: u64,
}

impl Drop for TriggerResendAdmissionHold {
    fn drop(&mut self) {
        let rollback = match self
            .owned
            .durable_state_store
            .trigger_resend_admitted(&self.session_id, &self.original_prompt_id)
        {
            Ok(true) => self
                .owned
                .session_store
                .write()
                .move_trigger_delivery(
                    &self.session_id,
                    &self.original_prompt_id,
                    crate::session::TriggerDeliveryState::NotConfirmed,
                    crate::session::TriggerDeliveryState::Resent,
                )
                .map(|_| ()),
            Ok(false) => (|| {
                self.owned.discard_unadmitted_trigger_resend(
                    &self.session_id,
                    &self.agent_id,
                    &self.original_prompt_id,
                )?;
                let tasks = self
                    .owned
                    .durable_state_store
                    .agent_tasks(Some(&self.session_id), Some(&self.agent_id))?;
                if tasks.iter().any(|task| {
                    task.task_id == self.prompt.id() && task.prompt_id == self.prompt.id()
                }) {
                    self.owned.withdraw_agent_task(self.prompt.id())?;
                }
                Ok(())
            })(),
            Err(error) => Err(error),
        };
        if let Err(error) = rollback {
            crate::logging::error_with_fields(
                "daemon.agent_trigger",
                "failed to discard an unadmitted resend",
                serde_json::json!({"session_id": self.session_id, "error": error.to_string()}),
            );
        }
        self.prompt.release_remote_steer(self.reservation);
    }
}

impl KernelRuntimeOwnedState {
    pub fn discard_unadmitted_trigger_resend(
        &self,
        session_id: &str,
        agent_id: &str,
        original_prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (active, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        if let Some(prompt) =
            active.filter(|prompt| prompt.trigger_resend_of() == Some(original_prompt_id))
        {
            self.prompt_state_owner.complete_active_prompt_if_matches(
                &session,
                agent_id,
                Some(prompt.id()),
            );
        }
        for prompt in queued
            .iter()
            .filter(|prompt| prompt.trigger_resend_of() == Some(original_prompt_id))
        {
            self.prompt_state_owner
                .remove_queued_prompt(&session, agent_id, prompt.id());
        }
        let (active, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        self.session_store
            .mirror_agent_prompt_state(session_id, agent_id, active, queued)?;
        Ok(())
    }
}

pub enum AgentTriggerFiring {
    Fired {
        prompt_id: String,
        outcome: AgentTriggerOutcome,
        steer_refusal: Option<String>,
    },
    /// The steer path already settled the trigger ahead of the queue removal.
    Settled {
        prompt_id: String,
    },
    Coalesced,
    AgentGone,
    /// The agent is archived: nothing fires, and the trigger waits for its next run.
    Deferred,
    Skipped,
}

impl KernelRuntimeState {
    pub async fn create_agent_trigger(
        &self,
        request: crate::local::CreateAgentTriggerRequest,
        caller_user_id: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let schedule = match request.source {
            crate::local::AgentTriggerSourceRequest::Http { .. } => {
                return self
                    .create_http_agent_trigger(request, caller_user_id)
                    .await
            }
            crate::local::AgentTriggerSourceRequest::Schedule {
                ref trigger,
                repeat,
                overlap_policy,
                max_runs,
            } => crate::session::AgentSchedule {
                trigger: trigger.clone(),
                repeat,
                overlap_policy: overlap_policy
                    .unwrap_or(crate::session::WorkflowScheduleOverlapPolicy::Skip),
                max_runs: match (repeat, max_runs) {
                    (AgentTriggerRepeat::Every, None) => {
                        Some(crate::session::DEFAULT_WORKFLOW_SCHEDULE_MAX_RUNS)
                    }
                    (_, max_runs) => max_runs.flatten(),
                },
            },
            crate::local::AgentTriggerSourceRequest::Notification { .. } => {
                return self
                    .create_notification_agent_trigger(request, caller_user_id)
                    .await
            }
        };
        let (trigger, session) = self.create_agent_schedule_trigger(
            &request.session_id,
            &request.agent_id,
            caller_user_id,
            schedule,
            request.busy_policy.unwrap_or(AgentTriggerBusyPolicy::Queue),
            request.prompt,
        )?;
        Ok(crate::local::LocalDaemonResponse::AgentTriggerCreated { trigger, session })
    }

    pub async fn update_agent_trigger(
        &self,
        request: crate::local::UpdateAgentTriggerRequest,
        caller_user_id: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        self.ensure_agent_trigger_owner_access(
            &request.session_id,
            &request.trigger_id,
            caller_user_id,
            "update agent trigger",
        )?;
        let (opened_agent_id, opened_url, open_gen) = if request.open_to_everybody == Some(true) {
            let agent_id = {
                let mut sessions = self.owned.session_store.write();
                // The change is taken or refused as a whole, so what cannot be opened is said first.
                if request.new_key {
                    sessions.ensure_agent_trigger_has_address(
                        &request.session_id,
                        &request.trigger_id,
                    )?;
                }
                sessions.require_trigger_address(&request.session_id, &request.trigger_id)?
            };
            let gen = self
                .owned
                .public_address_changes
                .bump(&request.session_id, &request.trigger_id);
            let url = self
                .open_cloud_address(&request.session_id, &agent_id, &request.trigger_id, gen)
                .await?;
            (Some(agent_id), url, Some(gen))
        } else {
            (None, None, None)
        };
        let mut had_prior_public_activity = false;
        let changed = {
            let mut sessions = self.owned.session_store.write();
            if let Some(expected_gen) = open_gen {
                if self
                    .owned
                    .public_address_changes
                    .current(&request.session_id, &request.trigger_id)
                    != expected_gen
                {
                    drop(sessions);
                    if let Some(agent_id) = opened_agent_id.as_deref() {
                        if !self.trigger_is_open(&request.session_id, &request.trigger_id) {
                            self.close_cloud_address(
                                &request.session_id,
                                agent_id,
                                &request.trigger_id,
                            );
                        }
                    }
                    return Err(super::agent_trigger_address::closed_while_opening());
                }
            }
            // Whatever is refused changes nothing: neither the key, visitors, nor public state.
            if request.new_key {
                sessions
                    .ensure_agent_trigger_has_address(&request.session_id, &request.trigger_id)?;
            }
            sessions
                .update_agent_trigger_and_visitor_access(
                    &request.session_id,
                    &request.trigger_id,
                    request.busy_policy,
                    request.prompt,
                    request.enabled,
                    request.visitor_access.as_ref(),
                )
                .and_then(|updated| {
                    if request.new_key {
                        sessions.renew_agent_address_key(&request.session_id, &request.trigger_id)
                    } else {
                        Ok(updated)
                    }
                })
                .and_then(|updated| match request.open_to_everybody {
                    Some(open) => {
                        if !open {
                            had_prior_public_activity = self
                                .owned
                                .public_address_changes
                                .current(&request.session_id, &request.trigger_id)
                                > 0;
                            // Invalidates any in-flight open before releasing session_store.
                            self.owned
                                .public_address_changes
                                .bump(&request.session_id, &request.trigger_id);
                        }
                        sessions.open_agent_trigger_to_everybody(
                            &request.session_id,
                            &request.trigger_id,
                            open,
                            opened_url.clone(),
                        )
                    }
                    None => Ok(updated),
                })
        };
        let trigger = match (changed, opened_agent_id, opened_url) {
            (Err(error), Some(agent_id), Some(_)) => {
                // Cloud had opened it already.
                self.close_cloud_address(&request.session_id, &agent_id, &request.trigger_id);
                return Err(error);
            }
            (changed, _, _) => changed?,
        };
        let session = self
            .owned
            .persist_agent_trigger_session(&request.session_id, "agent_trigger_updated")?;
        if request.open_to_everybody == Some(false)
            && (trigger.public_url().is_some() || had_prior_public_activity)
        {
            self.close_cloud_address(&request.session_id, trigger.agent_id(), trigger.id());
        }
        if request.new_key {
            // The new key is saved whatever happens here: a gateway that does not start is
            // started again, and reported at the trigger, by the regular check.
            let _ = self
                .restart_agent_trigger_gateway(&request.session_id, &trigger)
                .await;
        }
        if request.visitor_access.is_some() {
            self.keep_visitors_agents_to_the_owners_choice(
                &request.session_id,
                &request.trigger_id,
            )
            .await?;
        }
        Ok(crate::local::LocalDaemonResponse::AgentTriggerUpdated { trigger, session })
    }

    /// Row 2000: gives the owner's trigger a new key for `chariox.vault.generate`, which stores
    /// the address. The caller restarts the gateway.
    pub fn renew_agent_address(
        &self,
        session_id: &str,
        trigger_id: &str,
        owner_user_id: &str,
    ) -> Result<AgentTrigger, DaemonError> {
        self.ensure_agent_trigger_owner_access(
            session_id,
            trigger_id,
            owner_user_id,
            "store agent trigger address",
        )?;
        let trigger = self
            .owned
            .session_store
            .write()
            .renew_agent_address_key(session_id, trigger_id)?;
        self.owned
            .persist_agent_trigger_session(session_id, "agent_trigger_updated")?;
        Ok(trigger)
    }

    pub async fn delete_agent_trigger(
        &self,
        request: crate::local::DeleteAgentTriggerRequest,
        caller_user_id: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let (trigger, session) = self.delete_agent_trigger_by_id(
            &request.session_id,
            &request.trigger_id,
            caller_user_id,
        )?;
        self.detach_deleted_notification_trigger(&trigger).await;
        Ok(crate::local::LocalDaemonResponse::AgentTriggerDeleted { trigger, session })
    }

    /// Sends an unconfirmed firing once more, following its trigger's busy
    /// policy. A transient claim excludes concurrent clicks; the replacement's
    /// durable admission consumes the resend, including after a restart.
    pub async fn resend_trigger_delivery(
        &self,
        request: crate::local::ResendTriggerDeliveryRequest,
        caller_user_id: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        use crate::session::TriggerDeliveryState::NotConfirmed;
        let delivery = self
            .owned
            .session_store
            .get_session(&request.session_id)?
            .trigger_deliveries()
            .iter()
            .find(|delivery| delivery.prompt_id() == request.prompt_id)
            .cloned()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "resend trigger delivery",
                message: format!(
                    "no unconfirmed trigger firing `{}` in session `{}`",
                    request.prompt_id, request.session_id
                ),
            })?;
        self.owned.ensure_agent_prompt_access(
            delivery.agent_id(),
            caller_user_id,
            "resend trigger delivery",
        )?;
        if let Some(value) = &request.visitor {
            let store = &self.owned.durable_state_store;
            let (session_id, trigger_id) = (&request.session_id, delivery.trigger_id());
            let theirs = match store.trigger_visitor(session_id, trigger_id, value)? {
                Some(visitor) => store
                    .visitor_request(session_id, trigger_id, &visitor, &request.prompt_id)?
                    .is_some(),
                None => false,
            };
            if !theirs {
                return Err(DaemonError::LocalTransport {
                    operation: "resend trigger delivery",
                    message: "this visitor sent no such request".into(),
                });
            }
        }
        let key = (request.session_id.clone(), request.prompt_id.clone());
        let claims = Arc::clone(&self.owned.trigger_resend_claims);
        let reserved = claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone());
        if !reserved {
            return Err(DaemonError::LocalTransport {
                operation: "resend trigger delivery",
                message: format!(
                    "trigger firing `{}` is already being sent again",
                    request.prompt_id
                ),
            });
        }
        let _claim = TriggerResendClaim { key, claims };
        // Re-read after reserving: another request may have admitted its
        // replacement between the first snapshot and acquiring this claim.
        if self
            .owned
            .durable_state_store
            .trigger_resend_admitted(&request.session_id, &request.prompt_id)?
        {
            self.owned.session_store.write().move_trigger_delivery(
                &request.session_id,
                &request.prompt_id,
                crate::session::TriggerDeliveryState::NotConfirmed,
                crate::session::TriggerDeliveryState::Resent,
            )?;
        }
        let current = self.owned.session_store.get_session(&request.session_id)?;
        if !current
            .trigger_deliveries()
            .iter()
            .any(|known| known.prompt_id() == request.prompt_id && known.state() == NotConfirmed)
        {
            return Err(DaemonError::LocalTransport {
                operation: "resend trigger delivery",
                message: format!(
                    "trigger firing `{}` was already sent again",
                    request.prompt_id
                ),
            });
        }
        let dispatch = AgentTriggerDispatch {
            payload: None,
            input_kind: crate::session::TriggerInputKind::Http,
            claim_generation: 0,
            session_id: request.session_id.clone(),
            trigger_id: delivery.trigger_id().to_string(),
            agent_id: delivery.agent_id().to_string(),
            prompt: delivery.prompt().to_string(),
            busy_policy: delivery.busy_policy(),
            responsible: false,
            notification: None,
            sender: None,
        };
        self.deliver_agent_trigger_prompt(
            &dispatch,
            None,
            delivery.origin(),
            Some(&request.prompt_id),
        )
        .await?;
        let session = self.owned.session_snapshot(&request.session_id)?;
        Ok(crate::local::LocalDaemonResponse::TriggerDeliveryResent { session })
    }

    pub fn create_agent_schedule_trigger(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        schedule: crate::session::AgentSchedule,
        busy_policy: AgentTriggerBusyPolicy,
        prompt: Option<String>,
    ) -> Result<(AgentTrigger, crate::session::RuntimeSession), DaemonError> {
        let agent = self.owned.ensure_agent_prompt_access(
            agent_id,
            caller_user_id,
            "create agent trigger",
        )?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let trigger = self
            .owned
            .session_store
            .write()
            .create_agent_schedule_trigger(
                session_id,
                agent_id,
                caller_user_id,
                schedule,
                busy_policy,
                prompt,
            )?;
        let session = self
            .owned
            .persist_agent_trigger_session(session_id, "agent_trigger_created")?;
        Ok((trigger, session))
    }

    pub fn delete_agent_trigger_by_id(
        &self,
        session_id: &str,
        trigger_id: &str,
        caller_user_id: &str,
    ) -> Result<(AgentTrigger, crate::session::RuntimeSession), DaemonError> {
        self.ensure_agent_trigger_access(
            session_id,
            trigger_id,
            caller_user_id,
            "delete agent trigger",
        )?;
        let (trigger, had_prior_public_activity) = {
            let mut sessions = self.owned.session_store.write();
            let trigger = sessions.delete_agent_trigger(session_id, trigger_id)?;
            let had_prior = self
                .owned
                .public_address_changes
                .current(session_id, trigger_id)
                > 0;
            self.owned
                .public_address_changes
                .bump(session_id, trigger_id);
            (trigger, had_prior)
        };
        let session = self
            .owned
            .persist_agent_trigger_session(session_id, "agent_trigger_deleted")?;
        if trigger.public_url().is_some() || had_prior_public_activity {
            self.close_cloud_address(session_id, trigger.agent_id(), trigger_id);
        }
        // Its visitors' agents go with it.
        self.schedule_agent_lifecycle_sweep();
        Ok((trigger, session))
    }

    /// Only the agent's owner (or the owner's own agent) may change an agent trigger's settings,
    /// visitor access, address key, or public availability.
    pub fn ensure_agent_trigger_owner_access(
        &self,
        session_id: &str,
        trigger_id: &str,
        caller_user_id: &str,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(trigger) = session
            .agent_triggers()
            .iter()
            .find(|trigger| trigger.id() == trigger_id)
        else {
            return Err(DaemonError::LocalTransport {
                operation: "agent trigger",
                message: format!(
                    "agent trigger `{trigger_id}` was not found in session `{session_id}`"
                ),
            });
        };
        if trigger.responsible_for().is_some() {
            return Err(DaemonError::LocalTransport {
                operation,
                message: "this trigger follows a workflow's responsible agent; change who is responsible for the workflow instead".into(),
            });
        }
        match self
            .owned
            .ensure_agent_owner(trigger.agent_id(), caller_user_id, operation)
        {
            Err(DaemonError::AgentNotFound { .. }) => Ok(()),
            result => result.map(|_| ()),
        }
    }

    /// Whoever may prompt an agent may arm, change and remove its triggers.
    pub fn ensure_agent_trigger_access(
        &self,
        session_id: &str,
        trigger_id: &str,
        caller_user_id: &str,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(trigger) = session
            .agent_triggers()
            .iter()
            .find(|trigger| trigger.id() == trigger_id)
        else {
            return Err(DaemonError::LocalTransport {
                operation: "agent trigger",
                message: format!(
                    "agent trigger `{trigger_id}` was not found in session `{session_id}`"
                ),
            });
        };
        // The kernel keeps the trigger of a workflow's responsible agent; the workflow's
        // responsible is what changes.
        if trigger.responsible_for().is_some() {
            return Err(DaemonError::LocalTransport {
                operation,
                message: "this trigger follows a workflow's responsible agent; change who is responsible for the workflow instead".into(),
            });
        }
        match self
            .owned
            .ensure_agent_prompt_access(trigger.agent_id(), caller_user_id, operation)
        {
            // A trigger whose agent is already gone has no prompt access to
            // check; any session member may remove it.
            Err(DaemonError::AgentNotFound { .. }) => Ok(()),
            result => result.map(|_| ()),
        }
    }

    /// The window between an archive's state change and its trigger cleanup.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_agent_archived_without_cleanup_for_test(&self, agent_id: &str, archived: bool) {
        self.owned
            .agent_store
            .archive_agent(agent_id, archived, &mut self.owned.session_store.write())
            .expect("agent archive state should change");
    }

    pub fn resume_idle_agent_trigger_queues(
        &self,
        agents: impl IntoIterator<Item = (String, String)>,
    ) {
        for (session_id, agent_id) in agents.into_iter().collect::<BTreeSet<_>>() {
            if let Err(error) = self.resume_idle_agent_trigger_queue(&session_id, &agent_id) {
                crate::logging::error_with_fields(
                    "daemon.agent_trigger",
                    "failed to resume an idle agent queue",
                    serde_json::json!({"session_id":session_id,"agent_id":agent_id,"error":error.to_string()}),
                );
            }
        }
    }

    pub fn dispatch_due_agent_triggers(&self, now_ms: u64) {
        let recovered_steers = self.owned.reconcile_inactive_local_steers();
        self.resume_idle_agent_trigger_queues(
            recovered_steers
                .into_iter()
                .map(|(session_id, agent_id, _)| (session_id, agent_id)),
        );
        let dispatches = self
            .owned
            .session_store
            .write()
            .claim_due_agent_triggers(now_ms);
        self.spawn_trigger_firings(dispatches, now_ms);
    }

    pub fn settle_agent_trigger_firing(
        &self,
        dispatch: &AgentTriggerDispatch,
        result: Result<AgentTriggerFiring, DaemonError>,
        now_ms: u64,
    ) {
        let update = match result {
            Ok(AgentTriggerFiring::Fired {
                outcome,
                steer_refusal,
                ..
            }) => self.owned.session_store.write().mark_agent_trigger_fired(
                &dispatch.session_id,
                &dispatch.trigger_id,
                now_ms,
                outcome,
                steer_refusal,
            ),
            Ok(AgentTriggerFiring::Coalesced) => self
                .owned
                .session_store
                .write()
                .mark_agent_trigger_coalesced(&dispatch.session_id, &dispatch.trigger_id, now_ms),
            Ok(AgentTriggerFiring::Deferred) => self
                .owned
                .session_store
                .write()
                .defer_agent_trigger(&dispatch.session_id, &dispatch.trigger_id, now_ms),
            Ok(AgentTriggerFiring::Skipped | AgentTriggerFiring::Settled { .. }) => return,
            Ok(AgentTriggerFiring::AgentGone) => {
                self.record_agent_trigger_notice(
                    dispatch,
                    format!(
                        "Trigger `{}` was removed: its agent `{}` no longer exists",
                        dispatch.trigger_id, dispatch.agent_id
                    ),
                );
                self.owned
                    .session_store
                    .write()
                    .delete_agent_trigger(&dispatch.session_id, &dispatch.trigger_id)
                    .map(Some)
            }
            Err(error) => {
                self.record_agent_trigger_notice(
                    dispatch,
                    format!(
                        "Trigger `{}` could not deliver its prompt: {error}",
                        dispatch.trigger_id
                    ),
                );
                self.owned.session_store.write().mark_agent_trigger_failed(
                    &dispatch.session_id,
                    &dispatch.trigger_id,
                    now_ms,
                    error.to_string(),
                )
            }
        };
        if let Err(error) = update.and_then(|_| {
            self.owned
                .persist_agent_trigger_session(&dispatch.session_id, "agent_trigger_fired")
                .map(|_| ())
        }) {
            crate::logging::warn_with_fields(
                "daemon.agent_trigger",
                "agent trigger state update failed",
                serde_json::json!({
                    "session_id": dispatch.session_id,
                    "trigger_id": dispatch.trigger_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub async fn fire_agent_trigger(
        &self,
        dispatch: &AgentTriggerDispatch,
    ) -> Result<AgentTriggerFiring, DaemonError> {
        match self.owned.agent_store.get_agent(&dispatch.agent_id) {
            Err(DaemonError::AgentNotFound { .. }) => return Ok(AgentTriggerFiring::AgentGone),
            // Archive removes the agent's triggers; a firing claimed just
            // before that, or during an archive that is rolled back, must not
            // start a turn and must not keep its claim.
            Ok(agent) if agent.archived() => return Ok(AgentTriggerFiring::Deferred),
            result => result.map(|_| ())?,
        }
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let Some(trigger) = session.agent_triggers().iter().find(|trigger| {
            trigger.id() == dispatch.trigger_id
                && trigger.matches_dispatch_claim(dispatch.claim_generation)
        }) else {
            return Ok(AgentTriggerFiring::Skipped);
        };
        let (active, queued) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, &dispatch.agent_id);
        // Skip when running: one outstanding firing, queued or running. Queue
        // one pending run: a firing may wait behind its running predecessor,
        // but never two. The dispatch claim keeps overlapping ticks from
        // admitting another occurrence before this submission settles.
        let own = |prompt: &crate::session::PromptQueueItem| {
            prompt.agent_trigger_id() == Some(dispatch.trigger_id.as_str())
        };
        let pending = match trigger.overlap_policy() {
            Some(crate::session::WorkflowScheduleOverlapPolicy::Skip) => {
                active.iter().chain(queued.iter()).any(own)
            }
            Some(crate::session::WorkflowScheduleOverlapPolicy::Queue) => queued.iter().any(own),
            None => false,
        };
        if dispatch.payload.is_none() && pending {
            return Ok(AgentTriggerFiring::Coalesced);
        }
        let origin = if dispatch.payload.is_some() {
            match dispatch.input_kind {
                crate::session::TriggerInputKind::Http => crate::session::PromptOrigin::Http,
                crate::session::TriggerInputKind::Notification => {
                    crate::session::PromptOrigin::Notification
                }
            }
        } else {
            crate::session::PromptOrigin::Schedule
        };
        self.deliver_agent_trigger_prompt(dispatch, Some(dispatch), origin, None)
            .await
    }

    /// Admits the trigger's message as a labelled prompt of its agent. A
    /// resend has no claim: its trigger may be gone or not due.
    pub async fn deliver_agent_trigger_prompt(
        &self,
        dispatch: &AgentTriggerDispatch,
        claim: Option<&AgentTriggerDispatch>,
        origin: crate::session::PromptOrigin,
        resend_of: Option<&str>,
    ) -> Result<AgentTriggerFiring, DaemonError> {
        let source_attachment_id = self
            .owned
            .ensure_agent_trigger_attachment(&dispatch.session_id)?;
        let prompt_id = self.owned.session_store.reserve_prompt_id();
        let store = &self.owned.durable_state_store;
        let sent_at_ms = crate::session::unix_epoch_ms();
        if let Some(original_prompt_id) = resend_of {
            store.record_visitor_resend(
                &dispatch.session_id,
                original_prompt_id,
                &prompt_id,
                sent_at_ms,
            )?;
        } else if let (Some(sender), Some(payload)) = (&dispatch.sender, &dispatch.payload) {
            store.record_visitor_request(
                &dispatch.session_id,
                &dispatch.trigger_id,
                sender,
                crate::durable_state::trigger_visitors::NewVisitorRequest {
                    prompt_id: &prompt_id,
                    input: &payload["input"],
                    sent_at_ms,
                    agent_id: &dispatch.agent_id,
                },
            )?;
        }
        // A resent firing already carries its quoted input in the text.
        let template_id = match origin {
            crate::session::PromptOrigin::Notification => "runtime/notification",
            crate::session::PromptOrigin::Http => "runtime/agent-trigger",
            _ => "runtime/scheduled-prompt",
        };
        let prompt_text = match &dispatch.payload {
            None => dispatch.prompt.clone(),
            // The responsible's prompt is the kernel's own sentence from the occurrence's
            // typed fields; nothing a run produced is quoted into it.
            Some(payload) if dispatch.responsible => {
                super::workflow_responsible_prompt::responsible_prompt(&dispatch.prompt, payload)
            }
            // A notification's occurrence is in the agent's inbox; the prompt names it in one line.
            Some(_) if dispatch.input_kind == crate::session::TriggerInputKind::Notification => {
                dispatch.prompt.clone()
            }
            Some(payload) => {
                // JSON escaping prevents external text from closing the data block.
                let payload = payload
                    .to_string()
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e");
                format!(
                    "{}\n\n<chariox-trigger-input kind=\"{}\">\n{}\n</chariox-trigger-input>",
                    dispatch.prompt,
                    dispatch.input_kind.name(),
                    payload
                )
            }
        };
        let (scheduled_context, scheduled_manifest_entry) =
            crate::prompt_assembly::render_configured_prompt_with_manifest(
                template_id,
                crate::prompt_assembly::bundled_prompt_template(template_id)
                    .expect("scheduled prompt context must be registered"),
                &[("SCHEDULE_ID", &dispatch.trigger_id)],
            );
        let prompt = crate::session::PromptQueueItem::new(
            prompt_id.clone(),
            &source_attachment_id,
            &dispatch.agent_id,
            &prompt_text,
            crate::session::PromptStatus::Queued,
        )
        .with_agent_trigger(&dispatch.trigger_id)
        .with_prompt_origin(origin)
        .with_hidden_system_context(crate::prompt_assembly::attach_prompt_manifest_entry(
            scheduled_context,
            &scheduled_manifest_entry,
        ));
        let prompt = match &dispatch.notification {
            Some(notification) => prompt.with_queued_notification(notification.clone()),
            None => prompt,
        };
        let prompt = if origin == crate::session::PromptOrigin::Notification {
            if let Some(payload) = &dispatch.payload {
                use sha2::{Digest, Sha256};
                let operation_id =
                    crate::durable_state::workflow_notifications::agent_lineage::operation_id(
                        &dispatch.trigger_id,
                        payload,
                    )?;
                let deadline = payload
                    .get("deadline_ms")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| {
                        crate::durable_state::workflow_notifications::error(
                            "notification deadline missing",
                        )
                    })?;
                prompt
                    .with_notification_deadline(deadline)
                    .with_durable_operation(
                        operation_id,
                        format!("{:x}", Sha256::digest(prompt_text.as_bytes())),
                    )
            } else {
                prompt
            }
        } else {
            prompt
        };
        let prompt = if let Some(original_prompt_id) = resend_of {
            prompt.with_trigger_resend(original_prompt_id)
        } else {
            prompt
        };
        let admission_hold = if let Some(original_prompt_id) = resend_of {
            let reservation =
                prompt
                    .reserve_remote_steer()
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "resend trigger delivery",
                        message: "replacement prompt admission is already reserved".into(),
                    })?;
            Some(TriggerResendAdmissionHold {
                owned: self.owned.clone(),
                session_id: dispatch.session_id.clone(),
                agent_id: dispatch.agent_id.clone(),
                original_prompt_id: original_prompt_id.to_string(),
                prompt: prompt.clone(),
                reservation,
            })
        } else {
            None
        };
        let submission = self
            .submit_prepared_agent_trigger_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: dispatch.session_id.clone(),
                    prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                claim,
            )
            .await;
        drop(admission_hold);
        if submission.is_err() {
            self.owned.forget_refused_visitor_request(
                &dispatch.session_id,
                &dispatch.agent_id,
                &prompt_id,
            );
        }
        let mut submission = match submission {
            Err(DaemonError::LocalTransport {
                operation: "agent trigger claim",
                ..
            }) => return Ok(AgentTriggerFiring::Skipped),
            result => result?,
        };
        if let (
            crate::session::PromptSubmissionOutcome::Started { prompt },
            Some(runtime_dispatch),
        ) = (&submission.outcome, submission.dispatch.as_ref())
        {
            self.start_active_turn_with_trace_id(
                &runtime_dispatch.session_id,
                &runtime_dispatch.agent_id,
                prompt.id(),
                &runtime_dispatch.provider_run_id,
                "scheduled-prompt",
            );
        }
        if let Some(runtime_dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(runtime_dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(remote_dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(remote_dispatch);
        }
        let queued_prompt_id = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => {
                return Ok(AgentTriggerFiring::Fired {
                    prompt_id: prompt.id().to_string(),
                    outcome: AgentTriggerOutcome::Started,
                    steer_refusal: None,
                });
            }
            crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        };
        if resend_of.is_some() {
            self.resume_idle_agent_trigger_queue(&dispatch.session_id, &dispatch.agent_id)?;
        }
        if dispatch.busy_policy == AgentTriggerBusyPolicy::Queue
            || !self.owned.visitor_request_may_join_turn(
                &dispatch.session_id,
                &dispatch.trigger_id,
                &dispatch.agent_id,
                &queued_prompt_id,
            )?
        {
            return Ok(AgentTriggerFiring::Fired {
                prompt_id: queued_prompt_id.clone(),
                outcome: AgentTriggerOutcome::Queued,
                steer_refusal: None,
            });
        }
        // Steer the queued firing exactly as a person steers a queued prompt,
        // so local and leased agents share one path and its receipts. A
        // refused steer leaves the firing queued and says why.
        let settlement_started = std::sync::atomic::AtomicBool::new(false);
        let steer = self
            .steer_agent_trigger_prompt(
                &dispatch.session_id,
                &dispatch.agent_id,
                &source_attachment_id,
                &queued_prompt_id,
                |delivery| {
                    let unconfirmed = (delivery == TriggerSteerDelivery::Unconfirmed).then(|| {
                        crate::session::TriggerDelivery::not_confirmed(
                            &queued_prompt_id,
                            &dispatch.trigger_id,
                            &dispatch.agent_id,
                            origin,
                            &prompt_text,
                            dispatch.busy_policy,
                            crate::session::unix_epoch_ms(),
                        )
                    });
                    settlement_started.store(true, std::sync::atomic::Ordering::SeqCst);
                    self.owned.settle_steered_firing(
                        &dispatch.session_id,
                        claim.map(|_| dispatch.trigger_id.as_str()),
                        &queued_prompt_id,
                        unconfirmed,
                    )?;
                    Ok(())
                },
            )
            .await;
        match steer {
            Ok(TriggerSteerDelivery::Confirmed)
                if settlement_started.load(std::sync::atomic::Ordering::SeqCst) =>
            {
                Ok(AgentTriggerFiring::Settled {
                    prompt_id: queued_prompt_id.clone(),
                })
            }
            Ok(TriggerSteerDelivery::Confirmed) => Ok(AgentTriggerFiring::Fired {
                prompt_id: queued_prompt_id.clone(),
                outcome: AgentTriggerOutcome::Steered,
                steer_refusal: None,
            }),
            Ok(TriggerSteerDelivery::Unconfirmed) => {
                self.record_agent_trigger_notice(
                    dispatch,
                    format!(
                        "Trigger `{}`: the provider did not confirm the steer. It is not sent again by itself; resend it from the prompt if it did not arrive.",
                        dispatch.trigger_id
                    ),
                );
                Ok(AgentTriggerFiring::Settled {
                    prompt_id: queued_prompt_id.clone(),
                })
            }
            Err(error) if settlement_started.load(std::sync::atomic::Ordering::SeqCst) => {
                Err(error)
            }
            Err(error) => {
                let refusal = format!("steer refused, the firing stays queued: {error}");
                self.record_agent_trigger_notice(
                    dispatch,
                    format!("Trigger `{}`: {refusal}", dispatch.trigger_id),
                );
                Ok(AgentTriggerFiring::Fired {
                    prompt_id: queued_prompt_id.clone(),
                    outcome: AgentTriggerOutcome::Queued,
                    steer_refusal: Some(refusal),
                })
            }
        }
    }

    pub fn resume_idle_agent_trigger_queue(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        self.resume_idle_agent_queue(session_id, agent_id, false)
    }

    /// `person_sent`: the person just sent this agent a message. It replaces a stopped turn, as a
    /// message to an agent with an empty queue does.
    pub fn resume_idle_agent_queue(
        &self,
        session_id: &str,
        agent_id: &str,
        person_sent: bool,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let (active, queued) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, agent_id);
        if active.is_some() || queued.is_empty() {
            return Ok(());
        }
        let held = if person_sent {
            self.owned
                .agent_has_blocked_task_a_message_keeps(session_id, agent_id)?
        } else {
            self.owned
                .agent_has_open_blocked_task(session_id, agent_id)?
        };
        if held
            || self
                .owned
                .agent_has_pending_remote_prompt_settlement(session_id, agent_id)?
        {
            return Ok(());
        }
        if self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .is_none()
        {
            return self.spawn_idle_local_prompt_queue_promotion(session_id, agent_id);
        }
        let runtime = self.clone();
        let session_id = session_id.to_string();
        let agent_id = agent_id.to_string();
        tokio::spawn(async move {
            if let Err(error) = runtime
                .spawn_next_queued_remote_prompt(&session_id, &agent_id)
                .await
            {
                crate::logging::error_with_fields(
                    "daemon.agent_trigger",
                    "failed to promote queued work after trigger delivery",
                    serde_json::json!({"session_id":session_id,"agent_id":agent_id,"error":error.to_string()}),
                );
            }
        });
        Ok(())
    }

    pub fn record_agent_trigger_notice(&self, dispatch: &AgentTriggerDispatch, message: String) {
        self.owned.record_notice_for_agent(
            &dispatch.session_id,
            None,
            Some(&dispatch.agent_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(&dispatch.session_id),
            message,
        );
    }
}

impl KernelRuntimeOwnedState {
    pub fn ensure_current_agent_trigger_claim(
        &self,
        claim: &AgentTriggerDispatch,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(&claim.session_id)?;
        if session.agent_triggers().iter().any(|trigger| {
            trigger.id() == claim.trigger_id
                && trigger.matches_dispatch_claim(claim.claim_generation)
        }) {
            return Ok(());
        }
        Err(DaemonError::LocalTransport {
            operation: "agent trigger claim",
            message: "trigger was disabled, deleted, or its firing claim was invalidated before prompt admission".into(),
        })
    }

    pub fn ensure_agent_trigger_attachment(&self, session_id: &str) -> Result<String, DaemonError> {
        // Firings of different agents share this attachment. Keep lookup and
        // creation atomic so a concurrent attach cannot detach a firing's input.
        let client_id = format!(
            "{}{session_id}",
            crate::session::KERNEL_PROMPT_CLIENT_PREFIX
        );
        let mut sessions = self.session_store.write();
        let mut attachments = self.attachment_store.write();
        if let Some(attachment) = attachments
            .list_client_attachments(&client_id)
            .into_iter()
            .find(|attachment| attachment.session_id() == session_id)
        {
            return Ok(attachment.id().to_string());
        }
        let owner = sessions
            .get_session(session_id)?
            .owner_user_id()
            .to_string();
        let attachment = attachments.attach(
            &mut sessions,
            crate::attachment::AttachRequest::for_user(
                session_id,
                client_id,
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
                owner,
            ),
        )?;
        Ok(attachment.id().to_string())
    }

    pub fn persist_agent_trigger_session(
        &self,
        session_id: &str,
        reason: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session = self.session_snapshot(session_id)?;
        let durable_session = session.durable_runtime_snapshot();
        self.durable_state_store.append_event(
            "session.updated",
            Some(session_id.to_string()),
            serde_json::json!({
                "session": &durable_session,
                "reason": reason,
            }),
        )?;
        Ok(session)
    }
}
