// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Remote-agent prompt ownership transitions.
//!
//! This module owns prompt queue state for agents leased to remote kernels. Local provider prompt
//! lifecycle remains in `prompt`.

use super::*;
use crate::runtime::prompt_state::RemotePromptDelivery;

pub enum RemotePromptDispatchSettlement {
    Settled(crate::session::PromptQueueItem),
    /// The refused prompt is gone; the record carries the rest of its ending.
    Rejected(Box<crate::durable_state::remote_prompt_settlements::RemotePromptSettlement>),
    Superseded,
    BindingChanged(crate::session::PromptQueueItem),
    /// Refused while the person's Stop was ending it: nothing is committed, Stop ends the turn.
    Stopping,
}

impl KernelRuntimeOwnedState {
    /// The worker's answer to the dispatch: its run, or why it refused to start the turn.
    pub fn settle_remote_dispatch_if_current(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        result: Result<&str, &DaemonError>,
    ) -> Result<RemotePromptDispatchSettlement, DaemonError> {
        match result {
            Ok(run_id) => {
                // Prepared here because it reads the state the commit holds locked.
                let echo = self.prepare_remote_dispatch_echo(dispatch, run_id);
                let settlement = self.commit_remote_dispatch_if_current(
                    dispatch,
                    RemotePromptDelivery::Delivered(run_id),
                    None,
                    echo.as_ref(),
                )?;
                if echo.is_some()
                    && matches!(settlement, RemotePromptDispatchSettlement::Settled(_))
                {
                    self.notify_metaagent_trace_activity(
                        &dispatch.session_id,
                        Some(&dispatch.agent_id),
                    );
                }
                Ok(settlement)
            }
            Err(error) => self.commit_remote_dispatch_if_current(
                dispatch,
                RemotePromptDelivery::Rejected,
                Some(error),
                None,
            ),
        }
    }

    pub fn defer_remote_dispatch_for_memory(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        reason: &str,
    ) -> Result<RemotePromptDispatchSettlement, DaemonError> {
        self.commit_remote_dispatch_if_current(
            dispatch,
            RemotePromptDelivery::WaitingForMemory(reason),
            None,
            None,
        )
    }

    /// A refusal (`rejection`) removes the prompt and records the rest of its ending in one
    /// durable write, so a stop or failure after it still finishes that ending once.
    pub fn commit_remote_dispatch_if_current(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        delivery: RemotePromptDelivery<'_>,
        rejection: Option<&DaemonError>,
        echo: Option<&super::prompt_transcript_owned_state::PreparedPromptEcho>,
    ) -> Result<RemotePromptDispatchSettlement, DaemonError> {
        let delivered_run_id = match delivery {
            RemotePromptDelivery::Delivered(run_id) => Some(run_id),
            _ => None,
        };
        let waiting_for_memory = matches!(delivery, RemotePromptDelivery::WaitingForMemory(_));
        let activity_mutation = self.begin_managed_activity_mutation();
        let _writes = self.prompt_state_owner.lock_prompt_state_writes();
        let mut sessions = self.session_store.write();
        let session = sessions.get_session(&dispatch.session_id)?;
        let mut binding_changed = None;
        let mut rejected = None;
        let mut stopping = false;
        let settled = self
            .prompt_state_owner
            .settle_active_remote_dispatch_if_matches(
                &session,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                delivery,
                |previous, previous_queue, active, queued| {
                    // A failed turn holds the agent's queue, a stopped one lets it go on.
                    if rejection.is_some()
                        && previous.status() == crate::session::PromptStatus::Cancelling
                    {
                        stopping = true;
                        return Ok(false);
                    }
                    // Lock order: activity -> session -> prompt owner -> agent.
                    // No projection/history helper may reenter prompt ownership here.
                    let mut agents = self.agent_store.write();
                    let agent = agents.get_agent(&dispatch.agent_id)?;
                    if agent.archived() {
                        return Ok(false);
                    }
                    if !agent.remote_execution().is_some_and(|binding| {
                        binding.worker_kernel_id == dispatch.worker_kernel_id
                            && binding.leased_agent_id == dispatch.leased_agent_id
                    }) {
                        binding_changed = Some(previous.clone());
                        return Ok(false);
                    }
                    let mirrored = sessions.mirror_agent_prompt_state(
                        &dispatch.session_id,
                        &dispatch.agent_id,
                        active,
                        queued,
                    )?;
                    let record = rejection.map(|error| {
                        let mut ended = previous.clone();
                        ended.set_status(crate::session::PromptStatus::Cancelled);
                        crate::durable_state::remote_prompt_settlements::RemotePromptSettlement::dispatch_rejected(
                            &dispatch.session_id,
                            &dispatch.agent_id,
                            ended,
                            &dispatch.leased_agent_id,
                            super::remote_prompt_dispatch_settlement_runtime::remote_dispatch_failure_outcome(
                                error,
                                &dispatch.worker_kernel_id,
                            ),
                            error.to_string(),
                        )
                    });
                    // What this commit leaves on the agent, in its own event: an acknowledged
                    // turn binds its worker run and takes the agent out of a failed
                    // predecessor's Error; a memory wait leaves it Idle and a refusal in Error,
                    // both without a worker run.
                    let committed = crate::durable_prompt_state::CommittedAgentFields {
                        state: if delivered_run_id.is_some() {
                            (agent.state() == crate::agent::AgentState::Error)
                                .then_some(crate::agent::AgentState::Idle)
                        } else if waiting_for_memory {
                            Some(crate::agent::AgentState::Idle)
                        } else {
                            Some(crate::agent::AgentState::Error)
                        },
                        worker_run: Some(match delivered_run_id {
                            Some(run) => {
                                crate::durable_prompt_state::CommittedWorkerRun::Bound(run.to_string())
                            }
                            None => crate::durable_prompt_state::CommittedWorkerRun::Unbound,
                        }),
                    };
                    // Persist under the ownership locks so a successor cannot
                    // race the durable commit. This briefly blocks readers.
                    let persisted = match record.clone() {
                        Some(record) => crate::durable_prompt_state::append_durable_prompt_state_event_with_remote_settlement(
                            &self.durable_state_store,
                            &mirrored,
                            record,
                            committed.clone(),
                        ),
                        None => crate::durable_prompt_state::append_durable_prompt_state_event_leaving_agent(
                            &self.durable_state_store,
                            &mirrored,
                            &dispatch.agent_id,
                            committed.clone(),
                        ),
                    };
                    if let Err(error) = persisted {
                        sessions.mirror_agent_prompt_state(
                            &dispatch.session_id,
                            &dispatch.agent_id,
                            Some(previous.clone()),
                            previous_queue.clone(),
                        )?;
                        return Err(error);
                    }
                    agents.apply_committed_agent_fields(&dispatch.agent_id, &committed)?;
                    if delivered_run_id.is_none() {
                        agents.set_agent_processing(&dispatch.agent_id, false)?;
                    }
                    rejected = record;
                    // Whoever sees the receipt already finds the message in the open windows, and
                    // only the one commit that stores the receipt shows it. The terminal stream
                    // takes no ownership lock.
                    if let Some(echo) = echo {
                        self.show_prepared_prompt_echo(echo);
                    }
                    Ok(true)
                },
            )?;
        // Recording activity samples session state; never do it while holding
        // the session write lock or the nested ownership locks.
        drop(sessions);
        drop(_writes);
        if settled.is_some() {
            activity_mutation.record();
            if let Some(worker_run_id) = delivered_run_id {
                self.settled_worker_runs.record(
                    &dispatch.agent_id,
                    &dispatch.leased_agent_id,
                    worker_run_id,
                );
                // Receipt reconciliation reaches this same durable acknowledgement path.
                self.clear_accepted_remote_lease_context(dispatch);
            }
        }
        Ok(match (settled, rejected, binding_changed) {
            (Some(_), Some(record), _) => {
                RemotePromptDispatchSettlement::Rejected(Box::new(record))
            }
            (Some(prompt), None, _) => RemotePromptDispatchSettlement::Settled(prompt),
            (None, _, Some(prompt)) => RemotePromptDispatchSettlement::BindingChanged(prompt),
            (None, _, None) if stopping => RemotePromptDispatchSettlement::Stopping,
            (None, _, None) => RemotePromptDispatchSettlement::Superseded,
        })
    }

    pub fn advance_next_queued_remote_prompt_dispatch(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        self.prepare_queued_remote_prompt_dispatch(session_id, agent_id, None)
    }

    pub fn finish_remote_profile_transition(
        &self,
        session_id: &str,
        agent_id: &str,
        claim: crate::runtime::prompt_state::AgentProfileTransitionClaim,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        self.prepare_queued_remote_prompt_dispatch(session_id, agent_id, Some(claim))
    }

    pub fn prepare_queued_remote_prompt_dispatch(
        &self,
        session_id: &str,
        agent_id: &str,
        profile_transition: Option<crate::runtime::prompt_state::AgentProfileTransitionClaim>,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let Some(remote_execution) = agent.remote_execution().cloned() else {
            return Ok(None);
        };
        let session = self.session_store.get_session(session_id)?;
        let next_prompt = if profile_transition.is_none() {
            let Some(prompt) = self
                .prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
            else {
                return Ok(None);
            };
            if prompt.remote_steer_reserved() {
                return Ok(None);
            }
            Some(prompt)
        } else {
            None
        };
        if !self.provider_account_allows_queued_prompt_advance(
            session_id,
            &agent,
            "advance remote queued prompt",
        ) {
            return Ok(None);
        }
        let _admission = match self.begin_managed_activity_admission() {
            Ok(admission) => admission,
            Err(_) => return Ok(None),
        };
        let activity_mutation = self.begin_managed_activity_mutation();
        let started = if let Some(claim) = profile_transition {
            claim.finish_and_activate_next(&session, agent_id)?
        } else {
            let next_prompt = next_prompt.expect("ordinary queue advance checked its queue front");
            self.prompt_state_owner
                .activate_next_queued_prompt_for_dispatch(
                    &session,
                    agent_id,
                    Some(next_prompt.id()),
                )?
        };
        let Some(started) = started else {
            return Ok(None);
        };
        let started = self.add_pending_wakes_to_notification(&session, agent_id, started)?;
        let waiting = self.waits_before_promotion(session_id, agent_id, &started);
        let _ =
            self.record_started_user_prompt(session_id, started.source_attachment_id(), &started)?;
        self.mirror_prompt_owner_agent_state_with_activity_mutation(
            session_id,
            agent_id,
            activity_mutation,
        )?;
        self.close_waits_after_promotion(session_id, agent_id, &started, &waiting)?;
        let remote_dispatch = crate::app::KernelRemotePromptDispatch {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            prompt_id: started.id().to_string(),
            worker_kernel_id: remote_execution.worker_kernel_id,
            leased_agent_id: remote_execution.leased_agent_id,
            relay_url: remote_execution.relay_url,
            relay_token: remote_execution.relay_token,
            source_attachment_id: started.source_attachment_id().to_string(),
            prompt: started.prompt().to_string(),
            hidden_system_context: started.hidden_system_context().to_string(),
            attachments: started.attachments().to_vec(),
            workspace_live_sync_mode: Some(
                crate::provider::provider_workspace_live_sync_mode_for_session(
                    agent.provider(),
                    &self.config_projection.snapshot(),
                    Some(&session),
                ),
            ),
            prompt_origin: started.prompt_origin(),
            external_provider: started.external_provider().map(str::to_string),
            external_provider_session_id: started
                .external_provider_session_id()
                .map(str::to_string),
            external_provider_turn_id: started.external_provider_turn_id().map(str::to_string),
            workflow_context: None,
        };
        let session = self.session_snapshot(session_id)?;
        Ok(Some(crate::app::KernelPromptSubmission {
            outcome: crate::session::PromptSubmissionOutcome::Started { prompt: started },
            session,
            dispatch: None,
            remote_dispatch: Some(remote_dispatch),
        }))
    }

    pub fn submit_remote_prepared_prompt(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        self.submit_remote_prepared_prompt_with_queue_policy(prepared, true)
    }

    pub fn submit_remote_prepared_prompt_with_queue_policy(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        allow_queue: bool,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        let session_id = prepared.session_id.clone();
        let attachment_id = prepared.prompt.source_attachment_id().to_string();
        let source_attachment =
            if crate::scheduler::runtime::is_workflow_prompt_attachment(&attachment_id) {
                None
            } else {
                Some(self.ensure_attachment_in_session(&session_id, &attachment_id)?)
            };
        let target_agent_id = prepared.prompt.target_agent_id().to_string();
        let target_agent = self.agent_store.get_agent(&target_agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id,
                agent_id: target_agent_id,
            });
        }
        let Some(remote_execution) = target_agent.remote_execution().cloned() else {
            return Ok(None);
        };
        self.require_agent_account_authenticated(&target_agent, None, "submit remote prompt")?;
        if target_agent.state() == crate::agent::AgentState::Error {
            let _ = self
                .agent_store
                .set_agent_state(&target_agent_id, crate::agent::AgentState::Idle)?;
        }
        let session = self.session_store.get_session(&session_id)?;
        let queued_while_active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &target_agent_id)
            .is_some();
        let will_queue = prepared.force_queue || queued_while_active;
        let prompt = if let Some(source_attachment) = source_attachment.as_ref() {
            prepared
                .prompt
                .clone()
                .with_source_attachment(source_attachment)
        } else {
            prepared.prompt.clone()
        };
        // Kernel-owned wake and correction turns keep the id their receipts name.
        let prompt = if will_queue
            || self.config_projection.snapshot().room_agent_tools
            || crate::session::is_internal_prompt_echo_id(prompt.id())
            || prompt.is_visitor_request()
        {
            prompt
        } else {
            prompt.with_id(self.session_store.reserve_prompt_id())
        };
        let sudo_deferred = self.sudo_work_defers(&session, &target_agent_id, prompt.id());
        let _admission = self.begin_managed_activity_admission()?;
        let activity_mutation = self.begin_managed_activity_mutation();
        let prompt_sent_at_ms = crate::session::unix_epoch_ms();
        // Store first, memory second: persist the updated `(active, queued)` state to SQLite
        // before exposing it in `prompt_state_owner`, so a fenced writer or crash can never leave
        // a prompt visible in memory without being durable on disk.
        let _writes = self.prompt_state_owner.lock_prompt_state_writes();
        let mut sessions = self.session_store.write();
        let session = sessions.get_session(&session_id)?;
        let prev_active = session.active_prompt_for_agent(&target_agent_id).cloned();
        let prev_queued = session
            .queued_prompts_for_agent(&target_agent_id)
            .cloned()
            .unwrap_or_default();
        let is_ephemeral = sessions.is_ephemeral_session(&session_id);
        let mut committed_session = None;
        let (outcome, replayed) = self.prompt_state_owner.submit_prepared_prompt_with_commit(
            &session,
            prompt,
            prepared.force_queue,
            allow_queue,
            |next_active, next_queued, ended_turn, outcome| {
                let outcome_agent_id = match outcome {
                    crate::session::PromptSubmissionOutcome::Started { prompt }
                    | crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                        prompt.target_agent_id()
                    }
                };
                let mut mirrored = sessions.mirror_agent_prompt_state(
                    &session_id,
                    outcome_agent_id,
                    next_active.cloned(),
                    next_queued.clone(),
                )?;
                let _ = sessions.note_session_activity(&session_id, prompt_sent_at_ms);
                if let crate::session::PromptSubmissionOutcome::Started { .. } = outcome {
                    let mut agents = self.agent_store.write();
                    let _ = agents.note_prompt_sent_at(outcome_agent_id, prompt_sent_at_ms);
                    let _ =
                        sessions.note_prompt_sent(&session_id, outcome_agent_id, prompt_sent_at_ms);
                    mirrored = sessions.get_session(&session_id)?;
                }
                if !is_ephemeral {
                    let payload =
                        crate::durable_prompt_state::DurablePromptStateEventPayload::capture_parts(
                            &mirrored,
                            outcome_agent_id,
                            next_active.cloned(),
                            next_queued.clone(),
                            ended_turn.cloned(),
                        );
                    if let Err(error) = crate::durable_prompt_state::append_prompt_state_payload(
                        &self.durable_state_store,
                        payload,
                    ) {
                        let _ = sessions.mirror_agent_prompt_state(
                            &session_id,
                            outcome_agent_id,
                            prev_active.clone(),
                            prev_queued.clone(),
                        );
                        return Err(error);
                    }
                }
                committed_session = Some(mirrored);
                Ok(())
            },
        )?;
        drop(sessions);
        drop(_writes);
        self.note_sudo_deferred_prompt(sudo_deferred, &outcome, &session_id, &target_agent_id);
        let outcome_agent_id = match &outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt }
            | crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                prompt.target_agent_id().to_string()
            }
        };
        if !replayed {
            let committed = match committed_session {
                Some(session) => session,
                None => self.session_store.get_session(&session_id)?,
            };
            self.finish_prompt_owner_agent_state_commit(
                &committed,
                &outcome_agent_id,
                false,
                activity_mutation,
                true,
            )?;
        } else {
            drop(activity_mutation);
        }
        let remote_dispatch = match &outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => {
                self.append_started_user_prompt_history(
                    &session_id,
                    prompt.source_attachment_id(),
                    prompt,
                    prompt_sent_at_ms,
                )?;
                Some(crate::app::KernelRemotePromptDispatch {
                    session_id: session_id.clone(),
                    agent_id: target_agent_id.clone(),
                    prompt_id: prompt.id().to_string(),
                    worker_kernel_id: remote_execution.worker_kernel_id,
                    leased_agent_id: remote_execution.leased_agent_id,
                    relay_url: remote_execution.relay_url,
                    relay_token: remote_execution.relay_token,
                    source_attachment_id: prompt.source_attachment_id().to_string(),
                    prompt: prompt.prompt().to_string(),
                    hidden_system_context: prompt.hidden_system_context().to_string(),
                    attachments: prompt.attachments().to_vec(),
                    workspace_live_sync_mode: Some(
                        crate::provider::provider_workspace_live_sync_mode_for_session(
                            target_agent.provider(),
                            &self.config_projection.snapshot(),
                            Some(&session),
                        ),
                    ),
                    prompt_origin: prompt.prompt_origin(),
                    external_provider: prompt.external_provider().map(str::to_string),
                    external_provider_session_id: prompt
                        .external_provider_session_id()
                        .map(str::to_string),
                    external_provider_turn_id: prompt
                        .external_provider_turn_id()
                        .map(str::to_string),
                    workflow_context: None,
                })
            }
            crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                self.record_internal_notice_for_agent(
                    &session_id,
                    None,
                    Some(&target_agent_id),
                    self.other_attachment_ids(&session_id, prompt.source_attachment_id()),
                    format!(
                        "Attachment `{}` queued prompt `{}` for agent `{}`.",
                        prompt.source_attachment_id(),
                        prompt.id(),
                        target_agent_id
                    ),
                );
                None
            }
        };
        let session = if prepared.refresh_projection {
            self.session_snapshot(&session_id)?
        } else {
            self.session_snapshot_without_projection_update(&session_id)?
        };
        Ok(Some(crate::app::KernelPromptSubmission {
            outcome,
            session,
            dispatch: None,
            remote_dispatch,
        }))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn complete_remote_prompt_owner(
        &self,
        session_id: &str,
        agent_id: &str,
        remote_provider_run_id: &str,
        next_queued_prompt: Option<&crate::session::PromptQueueItem>,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        self.complete_remote_prompt_owner_for_receipt(
            session_id,
            agent_id,
            remote_provider_run_id,
            next_queued_prompt,
            None,
            None,
            None,
            None,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the receipt binding and native failure separate from process termination evidence"
    )]
    pub fn complete_remote_prompt_owner_for_receipt(
        &self,
        session_id: &str,
        agent_id: &str,
        remote_provider_run_id: &str,
        next_queued_prompt: Option<&crate::session::PromptQueueItem>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: Option<crate::provider::TurnOutcome>,
        diagnostic: Option<&str>,
        receipt: Option<(&str, &crate::agent::RemoteAgentBinding)>,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        let settlement = self.commit_remote_prompt_ending(
            session_id,
            agent_id,
            remote_provider_run_id,
            provider_termination,
            failure,
            diagnostic,
            receipt,
        )?;
        let completed = settlement.prompt.clone();
        // Before any successor starts; the queue goes on even if this fails: finishing the
        // record does what is left.
        if let Err(error) = self.record_committed_remote_prompt_ending(session_id, completed.id()) {
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "a leased turn's ending is committed but not all of it is written yet",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": completed.id(),
                    "error": error.to_string(),
                }),
            );
        }
        let session = self.session_store.get_session(session_id)?;
        // The caller read the queue before the ending: a held message may have left it since, and
        // the one behind it takes its place.
        let next_queued_prompt = next_queued_prompt.and_then(|_| {
            self.prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
        });
        let started_next = if let Some(expected_next) = next_queued_prompt.as_ref() {
            match self.begin_managed_activity_admission() {
                Err(_) => None,
                Ok(_admission) => {
                    let activity_mutation = self.begin_managed_activity_mutation();
                    let active = self
                        .prompt_state_owner
                        .activate_next_queued_prompt_for_dispatch(
                            &session,
                            agent_id,
                            Some(expected_next.id()),
                        )?;
                    let active = active
                        .map(|prompt| {
                            self.add_pending_wakes_to_notification(&session, agent_id, prompt)
                        })
                        .transpose()?;
                    let waiting = active.as_ref().map_or_else(Vec::new, |prompt| {
                        self.waits_before_promotion(session_id, agent_id, prompt)
                    });
                    if active.is_some() {
                        self.mirror_prompt_owner_agent_state_with_activity_mutation(
                            session_id,
                            agent_id,
                            activity_mutation,
                        )?;
                    }
                    if let Some(prompt) = active.as_ref() {
                        self.close_waits_after_promotion(session_id, agent_id, prompt, &waiting)?;
                    }
                    if let Some(active_prompt) = active.as_ref() {
                        let _ = self.record_started_user_prompt(
                            session_id,
                            active_prompt.source_attachment_id(),
                            active_prompt,
                        )?;
                    }
                    active
                }
            }
        } else {
            None
        };
        // The ending (and any successor it started) is already durable.
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        self.finish_prompt_owner_mirror(
            &self.session_store.get_session(session_id)?,
            agent_id,
            active_prompt.is_none() && queued_prompts.is_empty(),
            self.begin_managed_activity_mutation(),
            true,
        )?;
        Ok(crate::session::PromptCompletion {
            completed,
            started_next,
        })
    }

    /// Removes the exact active prompt of a leased turn that ended, and records its settlement,
    /// in one durable write. If it fails the prompt stays active for a retry; once written, the
    /// prompt leaves the prompt owner and every other effect of the ending is a step of the
    /// record's finisher (right after it, on a retry of the receipt, or after a restart).
    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the receipt binding and native failure separate from process termination evidence"
    )]
    pub fn commit_remote_prompt_ending(
        &self,
        session_id: &str,
        agent_id: &str,
        remote_provider_run_id: &str,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: Option<crate::provider::TurnOutcome>,
        diagnostic: Option<&str>,
        receipt: Option<(&str, &crate::agent::RemoteAgentBinding)>,
    ) -> Result<crate::durable_state::remote_prompt_settlements::RemotePromptSettlement, DaemonError>
    {
        let activity_mutation = self.begin_managed_activity_mutation();
        let _writes = self.prompt_state_owner.lock_prompt_state_writes();
        let mut sessions = self.session_store.write();
        let session = sessions.get_session(session_id)?;
        let mut settlement = None;
        let completed = self
            .prompt_state_owner
            .complete_active_prompt_with_commit(
                &session,
                agent_id,
                receipt.map(|(prompt, _)| prompt),
                |previous, queued| {
                    // Lock order: activity -> session -> prompt owner -> agent.
                    let mut agents = self.agent_store.write();
                    let agent = agents.get_agent(agent_id)?;
                    if agent.session_id() != session_id {
                        return Err(DaemonError::AgentNotInSession {
                            session_id: session_id.to_string(),
                            agent_id: agent_id.to_string(),
                        });
                    }
                    if receipt.is_some_and(|(_, expected)| {
                        agent.remote_execution() != Some(expected)
                            || expected
                                .active_worker_provider_run_id
                                .as_deref()
                                .is_some_and(|run| run != remote_provider_run_id)
                    }) {
                        return Err(DaemonError::LocalTransport {
                            operation: "settle remote prompt receipt",
                            message: "remote binding changed before completion settled".into(),
                        });
                    }
                    let cancelling =
                        previous.status() == crate::session::PromptStatus::Cancelling;
                    let mut ended = previous.clone();
                    ended.set_status(if cancelling {
                        crate::session::PromptStatus::Cancelled
                    } else {
                        crate::session::PromptStatus::Completed
                    });
                    let record = crate::durable_state::remote_prompt_settlements::RemotePromptSettlement::new(
                        session_id,
                        agent_id,
                        ended,
                        agent
                            .remote_execution()
                            .map(|binding| binding.leased_agent_id.clone()),
                        remote_provider_run_id,
                        crate::session::unix_epoch_ms(),
                        if cancelling {
                            None
                        } else {
                            provider_termination.clone()
                        },
                        if cancelling { None } else { failure.clone() },
                        if cancelling {
                            None
                        } else {
                            diagnostic.map(str::to_string)
                        },
                    );
                    let mirrored = sessions.mirror_agent_prompt_state(
                        session_id,
                        agent_id,
                        None,
                        queued.clone(),
                    )?;
                    // Record an explicit /clear boundary BEFORE committing durable settlement so a
                    // crash between durable commit and post-lock cleanup can never lose the clear.
                    if !cancelling
                        && failure.is_none()
                        && provider_termination.is_none()
                        && crate::history::is_explicit_clear_prompt(previous.prompt())
                    {
                        if let Err(error) = self
                            .operational_history_store
                            .record_agent_clear_boundary(session_id, agent_id, previous.id())
                        {
                            sessions.mirror_agent_prompt_state(
                                session_id,
                                agent_id,
                                Some(previous.clone()),
                                queued.clone(),
                            )?;
                            return Err(error);
                        }
                    }
                    // The ended worker run leaves the binding, and a failed turn puts its
                    // agent in Error.
                    let committed = crate::durable_prompt_state::CommittedAgentFields {
                        state: record.failed().then_some(crate::agent::AgentState::Error),
                        worker_run: Some(crate::durable_prompt_state::CommittedWorkerRun::Unbound),
                    };
                    if let Err(error) =
                        crate::durable_prompt_state::append_durable_prompt_state_event_with_remote_settlement(
                            &self.durable_state_store,
                            &mirrored,
                            record.clone(),
                            committed.clone(),
                        )
                    {
                        sessions.mirror_agent_prompt_state(
                            session_id,
                            agent_id,
                            Some(previous.clone()),
                            queued.clone(),
                        )?;
                        return Err(error);
                    }
                    // Under the lock a successor's acknowledgement takes, so none is admitted
                    // in between.
                    agents.apply_committed_agent_fields(agent_id, &committed)?;
                    settlement = Some(record);
                    Ok(())
                },
            )?;
        if completed.is_none() {
            return Err(DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            });
        }
        let settlement = settlement.expect("the ending committed its settlement record");
        let _ = sessions.note_session_activity(session_id, crate::session::unix_epoch_ms())?;
        // Recording activity samples session state: never under the session write lock.
        drop(sessions);
        drop(_writes);
        if !settlement.failed()
            && settlement.prompt.status() == crate::session::PromptStatus::Completed
        {
            self.apply_completed_explicit_clear(
                session_id,
                agent_id,
                settlement.prompt.id(),
                settlement.prompt.prompt(),
                None,
            );
        }
        activity_mutation.record();
        Ok(settlement)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn begin_remote_prompt_cancellation(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        self.begin_remote_prompt_cancellation_inner(
            session_id,
            target_agent_id,
            attachment_id,
            None,
            false,
        )?
        .ok_or_else(|| DaemonError::NoActivePrompt {
            session_id: session_id.to_string(),
        })
    }

    /// A cancel request: `attachment_id` is whoever asks, and is recorded as the initiator.
    pub fn begin_remote_prompt_cancellation_if_matches(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.begin_remote_prompt_cancellation_inner(
            session_id,
            target_agent_id,
            attachment_id,
            expected,
            true,
        )
    }

    /// Continues a cancellation that already began (recovery, settlement). The attachment is
    /// only the prompt's submitter, not whoever cancelled, so it never changes the initiator.
    pub fn continue_remote_prompt_cancellation_if_matches(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.begin_remote_prompt_cancellation_inner(
            session_id,
            target_agent_id,
            attachment_id,
            expected,
            false,
        )
    }

    pub fn begin_remote_prompt_cancellation_inner(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
        record_initiator: bool,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        if expected.is_none()
            && !crate::scheduler::runtime::is_workflow_prompt_attachment(attachment_id)
        {
            let _ = self.ensure_attachment_in_session(session_id, attachment_id)?;
        }
        let target_agent = self.agent_store.get_agent(target_agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: target_agent_id.to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        let Some(active_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id)
            .filter(|prompt| expected.is_none_or(|id| prompt.id() == id))
        else {
            return Ok(None);
        };
        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            if record_initiator {
                self.note_turn_cancel(
                    session_id,
                    target_agent_id,
                    active_prompt.id(),
                    attachment_id,
                    false,
                );
            }
            let session = self.session_snapshot(session_id)?;
            return Ok(Some(crate::app::KernelPromptCancellation {
                cancellation: crate::session::PromptCancellation {
                    prompt: active_prompt,
                    started_next: None,
                },
                session,
                dispatch: None,
            }));
        }
        let Some(prompt) = self.prompt_state_owner.begin_cancelling_prompt_if_matches(
            &session,
            target_agent_id,
            expected,
        ) else {
            return Ok(None);
        };
        self.store_begun_cancellation(session_id, target_agent_id, &active_prompt)?;
        // Only a stop that counts names who asked for it: after one that was taken back, the next
        // one is the first again.
        if record_initiator {
            self.note_turn_cancel(
                session_id,
                target_agent_id,
                prompt.id(),
                attachment_id,
                true,
            );
        }
        let worker_kernel_id = target_agent
            .remote_execution()
            .map(|remote| remote.worker_kernel_id.clone())
            .unwrap_or_else(|| "remote".to_string());
        self.record_internal_notice(
            session_id,
            None,
            self.other_attachment_ids(session_id, attachment_id),
            format!(
                "Attachment `{attachment_id}` requested cancellation of active remote prompt `{}` on worker kernel `{}`.",
                prompt.id(),
                worker_kernel_id
            ),
        );
        let session = self.session_snapshot(session_id)?;
        Ok(Some(crate::app::KernelPromptCancellation {
            cancellation: crate::session::PromptCancellation {
                prompt,
                started_next: None,
            },
            session,
            dispatch: None,
        }))
    }

    /// Ends the running prompt, or only `expected` if it names one: another prompt that runs by
    /// now is `NoActivePrompt`, and goes on. A named prompt ends although the window that sent
    /// it is gone.
    pub fn finalize_remote_prompt_cancellation_after_worker_settled(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        let started = self
            .begin_remote_prompt_cancellation_inner(
                session_id,
                target_agent_id,
                attachment_id,
                expected,
                false,
            )?
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        self.cancel_settled_remote_prompt_task(
            session_id,
            target_agent_id,
            started.cancellation.prompt.id(),
        )?;
        let cancellation = self.finalize_local_prompt_cancellation_with_queued_advance(
            session_id,
            target_agent_id,
            started.cancellation.prompt.id(),
            None,
        )?;
        let session = self.session_snapshot(session_id)?;
        Ok(crate::app::KernelPromptCancellation {
            cancellation: cancellation.cancellation,
            session,
            dispatch: None,
        })
    }
}
