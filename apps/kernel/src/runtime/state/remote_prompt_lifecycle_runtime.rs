// SPDX-License-Identifier: AGPL-3.0-only

//! Remote leased-prompt cancellation and completion runtime.
//!
//! This module owns relay calls that settle or cancel an already-admitted remote prompt.

use super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_refresh_binding;
use super::*;

/// Names the prompt that repeats a leased turn after that turn.
const LEASED_TURN_REPEAT_PREFIX: &str = "repeat:";

impl KernelRuntimeState {
    pub(super) async fn cancel_remote_agent_prompt_if_remote(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected_prompt_id: Option<&str>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.cancel_remote_agent_prompt(
            session_id,
            target_agent_id,
            attachment_id,
            expected_prompt_id,
            authority,
            true,
        )
        .await
    }

    /// Sends the cancel of a turn whose cancellation already began (dispatch ACK, restart
    /// receipt). The attachment is only the prompt's submitter, so it never changes who
    /// initiated the cancel.
    pub(super) async fn continue_remote_agent_prompt_cancellation(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.cancel_remote_agent_prompt(
            session_id,
            target_agent_id,
            attachment_id,
            Some(prompt_id),
            None,
            false,
        )
        .await
    }

    async fn cancel_remote_agent_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected_prompt_id: Option<&str>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
        record_initiator: bool,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        let cancellation = self
            .cancel_remote_agent_prompt_recording(
                session_id,
                target_agent_id,
                attachment_id,
                expected_prompt_id,
                authority,
                record_initiator,
            )
            .await?;
        // Interactive cancellation keeps its no-active-prompt response. Exact
        // supervised cleanup calls the idempotent matching operation directly.
        if cancellation.is_none()
            && expected_prompt_id.is_some()
            && self
                .owned
                .agent_store
                .get_agent(target_agent_id)?
                .remote_execution()
                .is_some()
        {
            return Err(DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            });
        }
        Ok(cancellation)
    }

    pub(super) async fn cancel_remote_agent_prompt_if_matches(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected_prompt_id: Option<&str>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.cancel_remote_agent_prompt_recording(
            session_id,
            target_agent_id,
            attachment_id,
            expected_prompt_id,
            authority,
            true,
        )
        .await
    }

    async fn cancel_remote_agent_prompt_recording(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected_prompt_id: Option<&str>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
        record_initiator: bool,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.authorize_prompt_command(authority)?;
        let owned = &self.owned;
        let begin_cancellation = |prompt_id: &str| {
            if record_initiator {
                owned.begin_remote_prompt_cancellation_if_matches(
                    session_id,
                    target_agent_id,
                    attachment_id,
                    Some(prompt_id),
                )
            } else {
                owned.continue_remote_prompt_cancellation_if_matches(
                    session_id,
                    target_agent_id,
                    attachment_id,
                    Some(prompt_id),
                )
            }
        };
        if expected_prompt_id.is_none()
            && !crate::scheduler::runtime::is_workflow_prompt_attachment(attachment_id)
        {
            let _ = owned.ensure_attachment_in_session(session_id, attachment_id)?;
        }
        if owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .is_none()
        {
            return Ok(None);
        }
        let session = owned.session_store.get_session(session_id)?;
        let mut active_prompt = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        if expected_prompt_id.is_some_and(|id| {
            active_prompt.id() != id && active_prompt.pending_prompt_id() != Some(id)
        }) {
            return Ok(None);
        }
        if matches!(
            active_prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
                | Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        ) {
            // Persist the user's intent immediately. The dispatch remains held as this same
            // prompt until its normal ACK or a restart receipt proves the worker run.
            let Some(intent) = begin_cancellation(active_prompt.id())? else {
                return Ok(None);
            };
            self.end_stopped_remote_prompt_after_grace(
                session_id,
                target_agent_id,
                active_prompt.id(),
            );
            let current_session = owned.session_store.get_session(session_id)?;
            let current_prompt = owned
                .prompt_state_owner
                .active_prompt_for_agent(&current_session, target_agent_id)
                .filter(|prompt| prompt.id() == active_prompt.id());
            if let Some(current_prompt) = current_prompt.filter(|prompt| {
                prompt.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            }) {
                // The ACK may have settled between the initial read and durable intent write.
                // Continue through the exact-run path rather than leaving that race unserviced.
                active_prompt = current_prompt;
            } else {
                return Ok(Some(intent));
            }
        }

        // Route cancellation using the binding that owns the durable worker ACK,
        // never an unverified or stale target.
        let Some(remote_execution) = owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .cloned()
        else {
            return Ok(None);
        };
        if !remote_execution.relay_peer_protocol_compatible() {
            return Err(DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "worker relay peer protocol does not support run-scoped cancellation"
                    .to_string(),
            });
        }
        let delivered_run_id = active_prompt.durable_delivery_provider_run_id();
        if active_prompt.durable_delivery_phase()
            != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            || delivered_run_id.is_none()
            || remote_execution.active_worker_provider_run_id.as_deref() != delivered_run_id
        {
            // The agent's lease does not name the turn's run (renewed after its worker lost it),
            // so no worker answer can end this turn.
            if begin_cancellation(active_prompt.id())?.is_none() {
                return Ok(None);
            }
            return self.end_stopped_remote_prompt(session_id, target_agent_id, active_prompt.id());
        }
        let Some(cancellation_intent) = begin_cancellation(active_prompt.id())? else {
            return Ok(None);
        };
        self.end_stopped_remote_prompt_after_grace(session_id, target_agent_id, active_prompt.id());
        let Some(mut cancellation_claim) =
            self.try_claim_remote_prompt_cancellation_send(session_id, target_agent_id)
        else {
            return Ok(Some(cancellation_intent));
        };
        cancellation_claim.mark_active_prompt(active_prompt.id());
        let stopped_here = cancellation_intent.clone();
        let sent = tokio::time::timeout(
            super::remote_prompt_stop_runtime::STOP_WORKER_ANSWER_GRACE,
            self.send_remote_agent_prompt_cancellation_with_claim(
                session_id,
                target_agent_id,
                attachment_id,
                &active_prompt,
                cancellation_intent,
                &mut cancellation_claim,
            ),
        )
        .await;
        // Without the worker's word the home ends the turn; if it ended meanwhile, that counts.
        let cancellation = match sent {
            Ok(Ok(cancellation)) => Ok(cancellation),
            Ok(Err(_)) | Err(_) => self
                .end_stopped_remote_prompt(session_id, target_agent_id, active_prompt.id())
                .map(|ended| ended.or(Some(stopped_here))),
        };
        if cancellation_claim.release_or_restart() {
            let state = self.clone();
            let session_id = session_id.to_string();
            let target_agent_id = target_agent_id.to_string();
            tokio::spawn(async move {
                // Consume any deferred successor before rebuilding from authoritative state.
                // The pending dispatch is a wake signal, not permission to bypass phase checks.
                let _ = cancellation_claim.take_pending_dispatch();
                let dispatch = match state
                    .remote_prompt_dispatch_after_claim_restart(&session_id, &target_agent_id)
                    .await
                {
                    Ok(dispatch) => dispatch,
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "remote prompt claim restart could not prepare the current prompt",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": target_agent_id,
                                "error": error.to_string(),
                            }),
                        );
                        None
                    }
                };
                state
                    .run_remote_prompt_dispatch_with_claim(cancellation_claim, dispatch)
                    .await;
            });
        }
        cancellation
    }

    pub(super) async fn resume_remote_prompt_cancellation_with_claim(
        &self,
        session_id: &str,
        target_agent_id: &str,
        claim: &mut super::remote_prompt_claim_runtime::RemotePromptAgentClaim,
    ) -> Result<bool, DaemonError> {
        let agent = self.owned.agent_store.get_agent(target_agent_id)?;
        if agent.session_id() != session_id || agent.remote_execution().is_none() {
            return Ok(false);
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(active_prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id)
            .filter(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling)
        else {
            return Ok(false);
        };
        // Also a stop an earlier program of this kernel left waiting for its worker.
        self.end_stopped_remote_prompt_after_grace(session_id, target_agent_id, active_prompt.id());
        match active_prompt.durable_delivery_phase() {
            Some(crate::session::DurablePromptDeliveryPhase::Accepted) => {
                self.finalize_expected_remote_prompt_cancellation_and_advance(
                    session_id,
                    target_agent_id,
                    active_prompt.source_attachment_id(),
                    Some(active_prompt.id()),
                )?;
            }
            Some(crate::session::DurablePromptDeliveryPhase::Delivered) => {
                let attachment_id = active_prompt.source_attachment_id().to_string();
                let Some(cancellation_intent) =
                    self.owned.continue_remote_prompt_cancellation_if_matches(
                        session_id,
                        target_agent_id,
                        &attachment_id,
                        Some(active_prompt.id()),
                    )?
                else {
                    return Ok(false);
                };
                if let Err(error) = self
                    .send_remote_agent_prompt_cancellation_with_claim(
                        session_id,
                        target_agent_id,
                        &attachment_id,
                        &active_prompt,
                        cancellation_intent,
                        claim,
                    )
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "durable remote cancellation intent remains pending under the recovery claim",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": target_agent_id,
                            "prompt_id": active_prompt.id(),
                            "provider_run_id": active_prompt.durable_delivery_provider_run_id(),
                            "error": error.to_string(),
                        }),
                    );
                }
            }
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching) | None => {
                // The worker may own a run, but there is no durable ACK binding it yet.
                // Keep the exact prompt held for receipt recovery without sending by guess.
            }
        }
        Ok(true)
    }

    async fn send_remote_agent_prompt_cancellation_with_claim(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        active_prompt: &crate::session::PromptQueueItem,
        cancellation_intent: crate::app::KernelPromptCancellation,
        cancellation_claim: &mut super::remote_prompt_claim_runtime::RemotePromptAgentClaim,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        let remote_execution = self
            .owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .cloned()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "remote worker binding disappeared before cancellation".to_string(),
            })?;
        if !remote_execution.relay_peer_protocol_compatible() {
            return Err(DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "worker relay peer protocol does not support run-scoped cancellation"
                    .to_string(),
            });
        }
        let prompt_id = active_prompt.id().to_string();
        let delivered_run_id = active_prompt
            .durable_delivery_provider_run_id()
            .filter(|_| {
                active_prompt.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            })
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "remote prompt submission acknowledgement did not bind its worker run"
                    .to_string(),
            })?
            .to_string();
        if remote_execution.active_worker_provider_run_id.as_deref()
            != Some(delivered_run_id.as_str())
        {
            return Err(DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "remote prompt submission acknowledgement did not bind its worker run"
                    .to_string(),
            });
        }
        self.verify_remote_prompt_cancellation_run(
            session_id,
            target_agent_id,
            &prompt_id,
            &remote_execution.worker_kernel_id,
            &remote_execution.leased_agent_id,
            &delivered_run_id,
        )?;
        if cancellation_claim.cancellation_was_sent(&prompt_id, &delivered_run_id) {
            self.spawn_remote_prompt_projection_drain(
                session_id.to_string(),
                target_agent_id.to_string(),
            );
            return Ok(Some(cancellation_intent));
        }
        let relay_config = self
            .with_app_side_effect(|app| app.relay_config_for_remote_execution(&remote_execution))
            .await;
        self.verify_remote_prompt_cancellation_run(
            session_id,
            target_agent_id,
            &prompt_id,
            &remote_execution.worker_kernel_id,
            &remote_execution.leased_agent_id,
            &delivered_run_id,
        )?;
        let target = ClientTarget {
            daemon_id: Some(remote_execution.worker_kernel_id.clone()),
            daemon_alias: None,
        };
        let request = RelayPeerRequest::CancelLeasedPrompt {
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            home_prompt_id: prompt_id.clone(),
            worker_provider_run_id: delivered_run_id.clone(),
        };
        let cancellation_response =
            if let Some(relay_state) = self.transport_for_peer(&relay_config, &target).await {
                crate::transport::relay_client::send_peer_request_via_connected_relay(
                    &relay_config,
                    &relay_state,
                    target,
                    request,
                )
                .await
            } else {
                crate::transport::relay_client::send_peer_request_via_temporary_connection(
                    &relay_config,
                    target,
                    request,
                )
                .await
            };
        match cancellation_response {
            Ok(RelayPeerResponse::LeasedPromptCancelled { cancellation: _ }) => {
                // The response contains the worker's local prompt projection, whose ID is
                // intentionally distinct from the home prompt ID. The request carried both
                // durable identities and the worker compared them atomically before recording
                // its cancellation intent. A successful request is not a terminal receipt: the
                // worker still has to publish the run's completion projection.
                self.verify_remote_prompt_cancellation_run(
                    session_id,
                    target_agent_id,
                    &prompt_id,
                    &remote_execution.worker_kernel_id,
                    &remote_execution.leased_agent_id,
                    &delivered_run_id,
                )?;
                cancellation_claim.mark_cancellation_sent(&prompt_id, &delivered_run_id);
                self.spawn_remote_prompt_projection_drain(
                    session_id.to_string(),
                    target_agent_id.to_string(),
                );
                Ok(Some(cancellation_intent))
            }
            Ok(other) => Err(DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: format!("unexpected remote prompt cancellation response: {other:?}"),
            }),
            // Over there, or not restored yet after its program was replaced: the turn ends here,
            // and the worker is asked until one of the two is certain.
            Err(error) if error.is_no_active_prompt() => Ok(self
                .end_stopped_remote_prompt(session_id, target_agent_id, &prompt_id)?
                .or(Some(cancellation_intent))),
            Err(error) if remote_prompt_cancellation_should_treat_as_settled(&error) => {
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "remote prompt cancellation already settled on worker",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": target_agent_id,
                        "worker_kernel_id": remote_execution.worker_kernel_id,
                        "leased_agent_id": remote_execution.leased_agent_id,
                        "error": error.to_string(),
                    }),
                );
                self.verify_remote_prompt_cancellation_run(
                    session_id,
                    target_agent_id,
                    &prompt_id,
                    &remote_execution.worker_kernel_id,
                    &remote_execution.leased_agent_id,
                    &delivered_run_id,
                )?;
                Ok(Some(
                    self.finalize_expected_remote_prompt_cancellation_and_advance(
                        session_id,
                        target_agent_id,
                        attachment_id,
                        Some(&prompt_id),
                    )?,
                ))
            }
            Err(error) => Err(error),
        }
    }

    /// Activates the next queued prompt of an idle remote agent and starts its
    /// worker dispatch.
    pub(super) async fn spawn_next_queued_remote_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        let Some(submission) = self
            .owned
            .advance_next_queued_remote_prompt_dispatch(session_id, agent_id)?
        else {
            return Ok(None);
        };
        self.start_promoted_remote_prompt(submission).await
    }

    /// Starts a prompt just promoted from the remote queue: its workflow startup, then its
    /// projection drain and worker dispatch. Boxed: a prompt whose startup fails settles through
    /// the dispatch settlement, which may itself promote the next prompt here.
    pub(super) fn start_promoted_remote_prompt(
        &self,
        submission: crate::app::KernelPromptSubmission,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<Option<crate::app::KernelPromptSubmission>, DaemonError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(self.start_promoted_remote_prompt_inner(submission))
    }

    async fn start_promoted_remote_prompt_inner(
        &self,
        mut submission: crate::app::KernelPromptSubmission,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        if let Err(error) = self
            .finish_owned_prompt_submission(&mut submission, false)
            .await
        {
            // The prompt is already active; settle it as a failed dispatch so
            // the agent is not left holding a prompt the worker never got.
            let Some(dispatch) = submission.remote_dispatch.take() else {
                return Err(error);
            };
            // Given an error, this settles the prompt and returns that error.
            self.finish_remote_prompt_dispatch(dispatch, Err(error))
                .await?;
            return Ok(None);
        }
        self.spawn_remote_prompt_projection_drain_if_needed(&submission);
        if let Some(dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(Some(submission))
    }

    /// The leased send boundary withdrew this prompt (`relay_send_boundary`): its timers'
    /// cancels retired every fire it carried before the home relayed it, so the worker never got
    /// it. The prompt ends here: the task its admission opened is withdrawn, the prompt ends
    /// cancelled (also when a cancel already waits for an acknowledgement that will never come)
    /// and the agent's queue moves on.
    pub(super) fn end_withdrawn_remote_prompt(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
    ) -> Result<(), DaemonError> {
        let (room, agent) = (&dispatch.session_id, &dispatch.agent_id);
        let owned = &self.owned;
        let session = owned.session_store.get_session(room)?;
        let Some(prompt) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .filter(|prompt| prompt.id() == dispatch.prompt_id)
        else {
            return Ok(());
        };
        if owned
            .durable_state_store
            .agent_task(&dispatch.prompt_id)?
            .is_some()
        {
            owned.withdraw_agent_task(&dispatch.prompt_id)?;
        }
        if prompt.status() != crate::session::PromptStatus::Cancelling {
            if owned
                .prompt_state_owner
                .begin_cancelling_prompt_if_matches(&session, agent, Some(&dispatch.prompt_id))
                .is_none()
            {
                return Ok(());
            }
            owned.mirror_prompt_owner_agent_state(room, agent)?;
        }
        self.finalize_expected_remote_prompt_cancellation_and_advance(
            room,
            agent,
            prompt.source_attachment_id(),
            Some(prompt.id()),
        )?;
        Ok(())
    }

    /// The leased turn ended at home: its prompt clears, and its cancelled task settles at once
    /// outside the lanes, as a local Stop's does, so the parent hears of it now and not from a
    /// later supervision sweep that may hold the task behind its ask backoff.
    pub(super) fn finalize_remote_prompt_cancellation_at_home(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        let settlement_guard = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, target_agent_id)
                    .map(|prompt| prompt.id().to_string())
            })
            .and_then(|prompt_id| {
                self.owned
                    .remote_prompt_task(session_id, target_agent_id, &prompt_id)
                    .ok()
                    .flatten()
            })
            .and_then(|task| self.hold_task_settlement(&task.task_id));
        let cancellation = self
            .owned
            .finalize_remote_prompt_cancellation_after_worker_settled(
                session_id,
                target_agent_id,
                attachment_id,
                expected,
            )?;
        let prompt = &cancellation.cancellation.prompt;
        if let Some(task) =
            self.owned
                .remote_prompt_task(session_id, target_agent_id, prompt.id())?
        {
            self.owned.agent_wakes.task_settled(&task.task_id);
            self.spawn_stopped_task_settlement((task, false), prompt.clone(), settlement_guard);
        }
        Ok(cancellation)
    }

    pub(super) fn finalize_expected_remote_prompt_cancellation_and_advance(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        let mut cancellation = self.finalize_remote_prompt_cancellation_at_home(
            session_id,
            target_agent_id,
            attachment_id,
            expected,
        )?;
        // Local cancellation finalization cannot dispatch to the worker, so
        // advance the remote queue here and report the promoted prompt.
        if let Some(mut submission) = self
            .owned
            .advance_next_queued_remote_prompt_dispatch(session_id, target_agent_id)?
        {
            if let Some(dispatch) = submission.remote_dispatch.take() {
                self.spawn_remote_prompt_dispatch(dispatch);
            }
            if let crate::session::PromptSubmissionOutcome::Started { prompt } = submission.outcome
            {
                cancellation.cancellation.started_next = Some(prompt);
            }
            cancellation.session = submission.session;
        }
        self.schedule_agent_lifecycle_sweep();
        Ok(cancellation)
    }

    /// A10: a leased turn's completion settles its home task through the same
    /// settlement as a local turn, so delegators and reply waiters wake. A
    /// `failure` (the worker's provider run ended abnormally) never promotes
    /// the partial output to Done: the task ends like a failed local turn. A write that fails
    /// is returned, so a caller keeping the turn's ending retries it; the ledger ends a task once.
    pub(super) async fn settle_leased_agent_task(
        &self,
        session_id: &str,
        agent_id: &str,
        completed: &crate::session::PromptQueueItem,
        leased_agent_id: &str,
        worker_provider_run_id: &str,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<(), DaemonError> {
        let run = crate::provider::projected_leased_provider_run_id(
            leased_agent_id,
            worker_provider_run_id,
        );
        let cancelled = completed.status() == crate::session::PromptStatus::Cancelled;
        let repeats = self
            .repeats_unanswered_leased_turn(session_id, agent_id, completed, &run, failure)
            .unwrap_or_else(|error| {
                // The person then reads that the turn stopped.
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "a leased turn whose provider stopped answering is not sent again",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": completed.id(),
                        "error": error.to_string(),
                    }),
                );
                false
            });
        let settlement = (|| {
            if !cancelled
                && failure.is_none()
                && completed
                    .id()
                    .starts_with(crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX)
            {
                if let (Some(run_id), Some(node_id)) = (
                    completed.workflow_run_id(),
                    completed.workflow_node_run_id(),
                ) {
                    let session = self.owned.session_store.get_session(session_id)?;
                    let workflow = match session.workflow_run(run_id) {
                        Some(run) => Some(run.clone()),
                        None => self.owned.durable_state_store.resolve_workflow_run(
                            session.host_daemon_id(),
                            session_id,
                            run_id,
                        )?,
                    };
                    if workflow.is_some_and(|run| {
                        run.failure_events().iter().any(|event| {
                            event.source_node_run_id() == node_id
                                && event.kind()
                                    == crate::session::WorkflowFailureKind::MissingStructuredOutput
                        })
                    }) {
                        return self.owned.end_failed_agent_task_with_reason(
                            session_id,
                            agent_id,
                            completed,
                            &run,
                            crate::app::workflow_output_follow_up::EXHAUSTED_REASON,
                        );
                    }
                }
            }
            match failure {
                Some(outcome) => self
                    .owned
                    .end_failed_agent_task(session_id, agent_id, completed, &run, outcome),
                None => self.owned.settle_agent_task_answered_by(
                    session_id,
                    agent_id,
                    completed,
                    &run,
                    worker_provider_run_id,
                    cancelled,
                ),
            }
        })();
        let settled = match settlement {
            Ok(_) if repeats => {
                self.publish_task_change(session_id);
                Ok(())
            }
            Ok(settlement) => {
                Box::pin(self.finish_failed_agent_task_settlement(settlement, completed, failure))
                    .await
            }
            Err(error) => Err(error),
        };
        // A child held for its provider's background call hears the follow-up turn from its worker.
        if self
            .held_projection_drain_target(session_id, agent_id)
            .is_some()
        {
            self.spawn_remote_prompt_projection_drain(session_id.to_string(), agent_id.to_string());
        }
        settled
    }

    /// The home sends a leased turn again whose provider stopped answering, as it does for a turn
    /// of its own (row 1477). Its worker does not: only the home knows whether the person stopped
    /// the turn and what waits behind it. The repeat goes into the agent's stored queue before the
    /// failed turn's task ends and starts from there after the delay, so a home that restarts in
    /// between neither loses it nor sends it twice. True when it waits there or already runs.
    fn repeats_unanswered_leased_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        completed: &crate::session::PromptQueueItem,
        run: &str,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<bool, DaemonError> {
        use crate::durable_state::agent_lifecycle::ExecutionState;
        let owned = &self.owned;
        let unanswered = failure.is_some_and(|failure| {
            failure.retryable && failure.kind == crate::provider::TurnOutcomeKind::StreamEnded
        }) && completed.status() != crate::session::PromptStatus::Cancelled
            && completed.workflow_run_id().is_none();
        if !unanswered {
            owned.clear_unresponsive_turn_retries(agent_id);
            return Ok(false);
        }
        if !owned.config_projection.snapshot().room_agent_tools {
            return Ok(false);
        }
        owned.ensure_agent_task(session_id, agent_id, completed, Some(run))?;
        // An ending that is finished twice repeats its turn once.
        if owned
            .durable_state_store
            .agent_turn_task(session_id, agent_id, completed.id())?
            .is_none_or(|task| task.state != ExecutionState::Working || task.goal.is_some())
        {
            return Ok(false);
        }
        let repeat_id = format!("{LEASED_TURN_REPEAT_PREFIX}{}", completed.id());
        let session = owned.session_store.get_session(session_id)?;
        let (active, queued) = owned.prompt_state_owner.state_parts(&session, agent_id);
        if active
            .iter()
            .chain(&queued)
            .any(|prompt| prompt.id() == repeat_id)
        {
            return Ok(true);
        }
        // The next message goes on instead, and the person reads that this one stopped.
        if active.is_some() || !queued.is_empty() {
            owned.clear_unresponsive_turn_retries(agent_id);
            return Ok(false);
        }
        let Some((attempt, delay_ms)) = owned.next_unresponsive_turn_retry(agent_id) else {
            return Ok(false);
        };
        let agent = owned.agent_store.get_agent(agent_id)?;
        let mut repeat =
            self.interrupted_request_again(&agent, completed, repeat_id.clone(), None)?;
        repeat.force_queue = true;
        owned.admit_agent_task(&repeat)?;
        let waits = owned.submit_remote_prepared_prompt(&repeat);
        if !matches!(waits, Ok(Some(_))) {
            owned.withdraw_agent_task(&repeat_id)?;
            // `None`: the agent works on this machine by now.
            return waits.map(|_| false);
        }
        crate::logging::info_with_fields(
            "daemon.remote_prompt_dispatch",
            "a leased turn's provider stopped answering; the home sends the request again",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "prompt_id": completed.id(),
                "repeat_prompt_id": repeat_id,
                "attempt": attempt,
                "delay_ms": delay_ms,
            }),
        );
        self.start_leased_turn_repeat_after(session_id, agent_id, delay_ms);
        Ok(true)
    }

    /// Starts the queue the repeat waits in, unless something else did before.
    fn start_leased_turn_repeat_after(&self, session_id: &str, agent_id: &str, delay_ms: u64) {
        let state = self.clone();
        let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
        tokio::spawn(async move {
            let started = loop {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms.max(1))).await;
                // The failed turn's ending is written first.
                match state
                    .owned
                    .agent_has_pending_remote_prompt_settlement(&session_id, &agent_id)
                {
                    Ok(true) => {}
                    Ok(false) => {
                        break state.resume_idle_agent_trigger_queue(&session_id, &agent_id)
                    }
                    Err(error) => break Err(error),
                }
            };
            if let Err(error) = started {
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "could not start the repeat of a leased turn; it stays in the queue",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                );
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn delay_leased_turn_repeats_for_test(&self, delay_ms: u64) {
        self.owned
            .goal_continuation_retry_base_ms
            .store(delay_ms, std::sync::atomic::Ordering::Relaxed);
    }

    fn verify_remote_prompt_cancellation_run(
        &self,
        session_id: &str,
        target_agent_id: &str,
        prompt_id: &str,
        worker_kernel_id: &str,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let prompt_matches = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id)
            .is_some_and(|prompt| {
                prompt.id() == prompt_id
                    && prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                    && prompt.durable_delivery_provider_run_id() == Some(provider_run_id)
            });
        let binding_matches = self
            .owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .is_some_and(|binding| {
                binding.worker_kernel_id.as_str() == worker_kernel_id
                    && binding.leased_agent_id.as_str() == leased_agent_id
                    && binding.active_worker_provider_run_id.as_deref() == Some(provider_run_id)
            });
        if !prompt_matches || !binding_matches {
            return Err(DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "the active prompt or worker run changed before cancellation settled"
                    .to_string(),
            });
        }
        Ok(())
    }

    pub(super) async fn complete_remote_agent_prompt_if_remote(
        &self,
        session_id: &str,
        target_agent_id: &str,
        owned_provider_run_id: Option<String>,
        next_queued_prompt: Option<&crate::session::PromptQueueItem>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<Option<crate::session::PromptCompletion>, DaemonError> {
        let owned = &self.owned;
        let Some(remote_execution) = owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .cloned()
        else {
            return Ok(None);
        };
        let session = owned.session_store.get_session(session_id)?;
        let completion_prompt = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.into(),
            })?;
        let revalidate_receipt = || {
            let agent = owned.agent_store.get_agent(target_agent_id)?;
            let session = owned.session_store.get_session(session_id)?;
            if agent.session_id() != session_id
                || agent.remote_execution() != Some(&remote_execution)
                || owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, target_agent_id)
                    .as_ref()
                    .map(|prompt| prompt.id())
                    != Some(completion_prompt.id())
            {
                return Err(DaemonError::LocalTransport {
                    operation: "complete remote prompt",
                    message: "completion receipt was superseded".into(),
                });
            }
            Ok(())
        };
        let completion_worker_run_id = remote_execution
            .active_worker_provider_run_id
            .clone()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "complete remote prompt",
                message: "the worker provider run is not bound yet; retry completion".to_string(),
            })?;
        let relay_config = self
            .with_app_side_effect(|app| app.relay_config_for_remote_execution(&remote_execution))
            .await;
        let authorize = || {
            self.authorize_prompt_command(authority)?;
            revalidate_receipt()
        };
        authorize()?;
        // Completion follows the same worker route as submission. Recheck the
        // grant and active run after any wait for the connection.
        let completion_response = match self
            .enqueue_leased_worker_request_authorized(
                &relay_config,
                ClientTarget {
                    daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                    daemon_alias: None,
                },
                RelayPeerRequest::CompleteLeasedPrompt {
                    leased_agent_id: remote_execution.leased_agent_id.clone(),
                    home_prompt_id: completion_prompt.id().to_string(),
                    worker_provider_run_id: completion_worker_run_id,
                },
                std::time::Duration::from_millis(relay_config.relay_request_timeout_ms),
                authorize,
            )
            .await
        {
            Ok(waiter) => waiter.wait().await,
            Err(error) => Err(error),
        };
        let (remote_provider_run_id, provider_diagnostic, provider_termination) =
            match completion_response {
                Ok(RelayPeerResponse::LeasedPromptCompleted {
                    provider_run_id,
                    provider_diagnostic,
                    provider_termination,
                    git_observations,
                    workspace_live_sync_change,
                    ..
                }) => {
                    revalidate_receipt()?;
                    if provider_run_id.as_deref()
                        != remote_execution.active_worker_provider_run_id.as_deref()
                    {
                        return Err(DaemonError::LocalTransport {
                            operation: "complete remote prompt",
                            message: "completion receipt names another provider run".into(),
                        });
                    }
                    if let Err(error) = crate::git_observer::append_observations(
                        &owned.operational_history_store,
                        git_observations,
                    ) {
                        crate::logging::warn_with_fields(
                            "daemon.git_observer",
                            "failed to append remote git observations",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": target_agent_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    if let Some(change) = workspace_live_sync_change {
                        self.record_and_fanout_workspace_live_sync_change(
                            change,
                            Some(&remote_execution.worker_kernel_id),
                            Some(&remote_execution.worker_machine_id),
                        )
                        .await;
                    }
                    revalidate_receipt()?;
                    (
                        provider_run_id
                            .unwrap_or_else(|| "remote-provider-run-completed".to_string()),
                        provider_diagnostic,
                        provider_termination,
                    )
                }
                Err(error) if error.is_leased_prompt_run_changed() => {
                    // The same prompt still runs on the worker; the home settles nothing until it
                    // follows the successor run and the completion names it.
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "remote prompt completion names a provider run the worker left",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": target_agent_id,
                            "worker_kernel_id": remote_execution.worker_kernel_id,
                            "leased_agent_id": remote_execution.leased_agent_id,
                            "error": error.to_string(),
                        }),
                    );
                    return Err(DaemonError::LocalTransport {
                        operation: "complete remote prompt",
                        message: "the worker prompt moved to another provider run; retry the completion once the home follows it".to_string(),
                    });
                }
                Err(error) if remote_prompt_completion_should_treat_as_settled(&error) => {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "remote prompt completion already settled on worker",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": target_agent_id,
                            "worker_kernel_id": remote_execution.worker_kernel_id,
                            "leased_agent_id": remote_execution.leased_agent_id,
                            "error": error.to_string(),
                        }),
                    );
                    (
                        remote_execution
                            .active_worker_provider_run_id
                            .clone()
                            .or_else(|| owned_provider_run_id.clone())
                            .unwrap_or_else(|| "remote-provider-run-completed".to_string()),
                        None,
                        None,
                    )
                }
                Err(error)
                    if remote_prompt_error_should_refresh_binding(&error)
                        && remote_prompt_completion_should_wait_for_binding_repair(
                            owned
                                .agent_store
                                .get_agent(target_agent_id)?
                                .remote_execution(),
                            &remote_execution,
                        ) =>
                {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "remote prompt completion waiting for stale binding repair",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": target_agent_id,
                            "worker_kernel_id": remote_execution.worker_kernel_id,
                            "leased_agent_id": remote_execution.leased_agent_id,
                            "error": error.to_string(),
                        }),
                    );
                    return Err(DaemonError::LocalTransport {
                        operation: "complete remote prompt",
                        message: "remote prompt worker binding is being repaired; retry completion"
                            .to_string(),
                    });
                }
                Err(error) => return Err(error),
                Ok(other) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "complete remote prompt",
                        message: format!("unexpected remote prompt completion response: {other:?}"),
                    });
                }
            };
        let completion = self
            .settle_remote_prompt_receipt(
                session_id,
                target_agent_id,
                RemotePromptReceipt {
                    prompt_id: completion_prompt.id(),
                    binding: &remote_execution,
                    provider_run_id: &remote_provider_run_id,
                    termination: provider_termination,
                    diagnostic: provider_diagnostic,
                },
                next_queued_prompt,
            )
            .await?;
        Ok(Some(completion))
    }

    /// Settles the home side of a leased turn that ended on its worker: the
    /// prompt, its task and workflow node, then the next queued prompt.
    pub(super) async fn settle_remote_prompt_receipt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        receipt: RemotePromptReceipt<'_>,
        next_queued_prompt: Option<&crate::session::PromptQueueItem>,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        let owned = &self.owned;
        let RemotePromptReceipt {
            prompt_id,
            binding: remote_execution,
            provider_run_id: remote_provider_run_id,
            termination: provider_termination,
            diagnostic: provider_diagnostic,
        } = receipt;
        let adapter_key = owned
            .agent_store
            .get_agent(target_agent_id)?
            .provider()
            .to_string();
        let provider_failure = provider_termination
            .as_ref()
            .and_then(|termination| termination.failure.clone())
            .or_else(|| {
                provider_diagnostic
                    .as_deref()
                    .map(|message| crate::provider::TurnOutcome::classify(&adapter_key, message))
            });
        // The worker completion is committed; settle its home receipt even after revocation.
        let completion = match owned.complete_remote_prompt_owner_for_receipt(
            session_id,
            target_agent_id,
            remote_provider_run_id,
            next_queued_prompt,
            provider_termination,
            provider_failure,
            provider_diagnostic.as_deref(),
            Some((prompt_id, remote_execution)),
        ) {
            Ok(completion) => completion,
            Err(error) => {
                // What failed after the ending committed is finished from its record.
                if owned
                    .durable_state_store
                    .remote_prompt_ending_pending(session_id, prompt_id)
                {
                    self.retry_remote_prompt_settlement(session_id, prompt_id);
                }
                return Err(error);
            }
        };
        // The successor goes to its worker even if the ending cannot finish yet: its record
        // keeps it, and it is retried until written.
        let finished = self
            .resume_remote_prompt_settlement(session_id, completion.completed.id())
            .await;
        if finished.is_err() {
            self.retry_remote_prompt_settlement(session_id, completion.completed.id());
        }
        if let Some(started_next) = completion.started_next.as_ref() {
            let agent = self.owned.agent_store.get_agent(target_agent_id)?;
            let remote_prompt = started_next.prompt().to_string();
            let attachments = self
                .with_app_side_effect(|app| {
                    app.serialize_remote_prompt_attachments(started_next.attachments())
                })
                .await?;
            let workflow_context = if crate::scheduler::runtime::is_workflow_prompt_attachment(
                started_next.source_attachment_id(),
            ) {
                Some(
                    self.with_app_side_effect(|app| {
                        crate::app::RemoteWorkflowTurnContextResolver::new(app)
                            .remote_workflow_turn_context_for_prompt(
                                session_id,
                                target_agent_id,
                                started_next,
                            )
                    })
                    .await?,
                )
            } else {
                None
            };
            let session = owned.session_store.get_session(session_id)?;
            let mut dispatch = crate::app::KernelRemotePromptDispatch {
                session_id: session_id.to_string(),
                agent_id: target_agent_id.to_string(),
                prompt_id: started_next.id().to_string(),
                worker_kernel_id: remote_execution.worker_kernel_id.clone(),
                leased_agent_id: remote_execution.leased_agent_id.clone(),
                relay_url: remote_execution.relay_url.clone(),
                relay_token: remote_execution.relay_token.clone(),
                source_attachment_id: started_next.source_attachment_id().to_string(),
                prompt: remote_prompt.clone(),
                hidden_system_context: started_next.hidden_system_context().to_string(),
                attachments: started_next.attachments().to_vec(),
                workspace_live_sync_mode: Some(
                    crate::provider::provider_workspace_live_sync_mode_for_session(
                        agent.provider(),
                        &owned.config_projection.snapshot(),
                        Some(&session),
                    ),
                ),
                prompt_origin: started_next.prompt_origin(),
                external_provider: started_next.external_provider().map(str::to_string),
                external_provider_session_id: started_next
                    .external_provider_session_id()
                    .map(str::to_string),
                external_provider_turn_id: started_next
                    .external_provider_turn_id()
                    .map(str::to_string),
                workflow_context,
            };
            let Some(provider_run_id) = super::remote_prompt_worker_submission_runtime::submit_remote_prompt_to_worker_with_binding_refresh(
                self,
                &mut dispatch,
                remote_prompt,
                attachments,
            )
            .await?
            else {
                // The send boundary withdrew it and ended it; the queue already moved on.
                return Ok(completion);
            };
            // The worker accepted the successor: its acknowledgement retries on the same run
            // until it is written, without another submission.
            if let Err(error) = self.acknowledge_inline_successor(&dispatch, &provider_run_id) {
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "worker accepted the next prompt but its acknowledgement could not be written yet; retrying",
                    serde_json::json!({
                        "session_id": dispatch.session_id,
                        "agent_id": dispatch.agent_id,
                        "prompt_id": dispatch.prompt_id,
                        "error": error.to_string(),
                    }),
                );
                self.retry_inline_successor_acknowledgement(dispatch, provider_run_id);
            }
        }
        finished?;
        Ok(completion)
    }

    /// Acknowledged like any dispatch: the successor's delivery, its worker run and the agent
    /// state it leaves (out of a failed predecessor's Error) commit in one write under the
    /// ending's ownership locks.
    fn acknowledge_inline_successor(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        use super::remote_prompt_owned_state::RemotePromptDispatchSettlement;
        let owned = &self.owned;
        match owned.settle_remote_dispatch_if_current(dispatch, Ok(provider_run_id))? {
            RemotePromptDispatchSettlement::Settled(delivered) => {
                owned.settle_prompt_delivery(
                    &owned.session_store.get_session(&dispatch.session_id)?,
                    &dispatch.agent_id,
                    &delivered,
                );
                owned.provider_process_projection.invalidate();
                let _ = owned.session_snapshot(&dispatch.session_id)?;
                let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
                    &dispatch.leased_agent_id,
                    provider_run_id,
                );
                owned.echo_promoted_queued_prompt_to_attachments(
                    &dispatch.session_id,
                    &projected_provider_run_id,
                    &dispatch.prompt_id,
                    &dispatch.source_attachment_id,
                    &dispatch.prompt,
                    &dispatch.attachments,
                );
            }
            RemotePromptDispatchSettlement::BindingChanged(prompt) => {
                self.report_uncertain_remote_dispatch(dispatch, &prompt);
            }
            // The successor already ended or was cancelled; that path carries it.
            RemotePromptDispatchSettlement::Superseded
            | RemotePromptDispatchSettlement::Stopping
            | RemotePromptDispatchSettlement::Rejected(_) => {}
        }
        Ok(())
    }

    fn retry_inline_successor_acknowledgement(
        &self,
        dispatch: crate::app::KernelRemotePromptDispatch,
        provider_run_id: String,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut attempt = 0_u32;
            loop {
                attempt = attempt.saturating_add(1);
                tokio::time::sleep(
                    super::remote_prompt_claim_runtime::remote_prompt_recovery_delay(attempt),
                )
                .await;
                match state.acknowledge_inline_successor(&dispatch, &provider_run_id) {
                    Ok(()) => return,
                    Err(error) if is_terminal_inline_successor_ack_error(&error) => return,
                    Err(error) if attempt.is_multiple_of(12) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "an accepted prompt's acknowledgement could not be written yet; retrying",
                            serde_json::json!({
                                "session_id": dispatch.session_id,
                                "prompt_id": dispatch.prompt_id,
                                "attempt": attempt,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    Err(_) => {}
                }
            }
        });
    }
}

/// Row 923: stop retrying an inline successor acknowledgement once its Room or Agent is gone.
fn is_terminal_inline_successor_ack_error(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::SessionNotFound { .. }
            | DaemonError::AgentNotFound { .. }
            | DaemonError::AgentNotInSession { .. }
    )
}

#[cfg(test)]
mod row_923_tests {
    use super::*;

    #[test]
    fn row_923_terminal_inline_successor_ack_errors_stop_retry() {
        assert!(is_terminal_inline_successor_ack_error(
            &DaemonError::SessionNotFound {
                session_id: "gone-room".into(),
            }
        ));
        assert!(is_terminal_inline_successor_ack_error(
            &DaemonError::AgentNotFound {
                agent_id: "gone-agent".into(),
            }
        ));
        assert!(is_terminal_inline_successor_ack_error(
            &DaemonError::AgentNotInSession {
                session_id: "room".into(),
                agent_id: "gone-agent".into(),
            }
        ));
        assert!(!is_terminal_inline_successor_ack_error(
            &DaemonError::LocalTransport {
                operation: "sqlite",
                message: "database is locked".into(),
            }
        ));
    }
}

/// The worker-side end of one leased home prompt.
pub(super) struct RemotePromptReceipt<'a> {
    pub(super) prompt_id: &'a str,
    /// The agent's current binding; settlement refuses a binding that changed.
    pub(super) binding: &'a crate::agent::RemoteAgentBinding,
    pub(super) provider_run_id: &'a str,
    pub(super) termination: Option<crate::provider::ProviderRunTermination>,
    pub(super) diagnostic: Option<String>,
}

// MP-08 / MP-09 / MP-10 / MP-11 A10/G03: this worker has lost the
// exact lease whose cancellation we verified. Release cancelled work only;
// a missing lease remains insufficient evidence for successful completion.
pub(super) fn remote_prompt_cancellation_should_treat_as_settled(error: &DaemonError) -> bool {
    remote_prompt_completion_should_treat_as_settled(error)
        || matches!(
            error,
            DaemonError::RelayTransport {
                operation: "read relay peer response" | "read temporary relay peer response",
                code,
                retryable: false,
                ..
            } if code == "leased_agent_not_found"
        )
}

fn remote_prompt_completion_should_treat_as_settled(error: &DaemonError) -> bool {
    if error.is_leased_prompt_not_current() {
        return true;
    }
    match error {
        DaemonError::NoActivePrompt { .. } => true,
        DaemonError::RelayTransport {
            operation,
            code,
            message,
            retryable: false,
        } => {
            matches!(
                *operation,
                "read relay peer response" | "read temporary relay peer response"
            ) && (code == "no_active_prompt"
                || (code == "relay_request_failed"
                    && message
                        .strip_prefix("session `")
                        .and_then(|message| message.strip_suffix("` has no active prompt"))
                        .is_some_and(|session_id| !session_id.is_empty())))
        }
        _ => false,
    }
}

fn remote_prompt_completion_should_wait_for_binding_repair(
    current_binding: Option<&crate::agent::RemoteAgentBinding>,
    attempted_binding: &crate::agent::RemoteAgentBinding,
) -> bool {
    let Some(current_binding) = current_binding else {
        return false;
    };
    current_binding.leased_agent_id != attempted_binding.leased_agent_id
        || current_binding.active_worker_provider_run_id.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(
        leased_agent_id: &str,
        active_run: Option<&str>,
    ) -> crate::agent::RemoteAgentBinding {
        crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker-kernel".to_string(),
            worker_machine_id: "worker-machine".to_string(),
            execution_lease_id: "lease".to_string(),
            leased_agent_id: leased_agent_id.to_string(),
            active_worker_provider_run_id: active_run.map(str::to_string),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn queued_remote_prompt_settles_when_its_workflow_start_fails() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .expect("session should be created");
        app.agents
            .bind_remote_execution(agent.id(), binding("leased-agent-1", None))
            .expect("agent should bind to the worker");
        let workflow_prompt = crate::session::PromptQueueItem::new(
            "pending:workflow",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id("missing-run"),
            agent.id(),
            "workflow turn",
            crate::session::PromptStatus::Queued,
        )
        .with_workflow_context("missing-run", "missing-node");
        app.prompt_owner_submit_prepared_prompt(session.id(), workflow_prompt, true)
            .expect("workflow prompt should queue");
        let (session_id, agent_id) = (session.id().to_string(), agent.id().to_string());
        let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::clone(&app),
            1,
        )
        .runtime_state();

        assert!(state
            .spawn_next_queued_remote_prompt(&session_id, &agent_id)
            .await
            .is_err());

        let mut app = app.lock().await;
        assert!(
            app.prompt_owner_active_prompt_for_agent(&session_id, &agent_id)
                .expect("prompt state should load")
                .is_none(),
            "a prompt that never reached the worker must not stay active"
        );
        assert_eq!(
            app.agents()
                .get_agent(&agent_id)
                .expect("agent should load")
                .state(),
            crate::agent::AgentState::Error
        );
    }

    #[test]
    fn binding_cases() {
        {
            eprintln!("case: remote_completion_waits_when_binding_has_no_active_worker_run");
            let attempted = binding("leased-agent-old", None);

            assert!(remote_prompt_completion_should_wait_for_binding_repair(
                Some(&attempted),
                &attempted,
            ));
        }
        {
            eprintln!("case: remote_completion_waits_when_binding_already_changed");
            let attempted = binding("leased-agent-old", Some("worker-run-old"));
            let current = binding("leased-agent-new", Some("worker-run-new"));

            assert!(remote_prompt_completion_should_wait_for_binding_repair(
                Some(&current),
                &attempted,
            ));
        }
        {
            eprintln!("case: remote_completion_does_not_wait_when_submitted_binding_matches");
            let attempted = binding("leased-agent-old", Some("worker-run-old"));

            assert!(!remote_prompt_completion_should_wait_for_binding_repair(
                Some(&attempted),
                &attempted,
            ));
        }
    }

    // MP-08 / MP-09 / MP-10 / MP-11 A10/G03: a cancelled lost lease
    // cannot release a success receipt, but its exact worker denial settles
    // cancellation. A disconnected target never proves that.
    #[test]
    fn remote_cancellation_settles_exact_missing_lease_without_completing_it() {
        let missing = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "leased_agent_not_found".to_string(),
            message: "leased agent `lost-lease` was not found".to_string(),
            retryable: false,
        };
        assert!(remote_prompt_cancellation_should_treat_as_settled(&missing));
        assert!(!remote_prompt_completion_should_treat_as_settled(&missing));
        for (operation, code, retryable) in [
            ("write relay peer request", "leased_agent_not_found", false),
            ("read relay peer response", "leased_agent_not_found", true),
            ("read relay peer response", "target_not_connected", true),
            ("read relay peer response", "unauthorized", false),
        ] {
            assert!(!remote_prompt_cancellation_should_treat_as_settled(
                &DaemonError::RelayTransport {
                    operation,
                    code: code.to_string(),
                    message: "leased agent `lost-lease` was not found".to_string(),
                    retryable,
                }
            ));
        }
    }

    #[test]
    fn settled_remote_completion_accepts_only_exact_worker_no_active_prompt() {
        assert!(remote_prompt_completion_should_treat_as_settled(
            &DaemonError::NoActivePrompt {
                session_id: "worker-session".to_string(),
            }
        ));
        assert!(remote_prompt_completion_should_treat_as_settled(
            &DaemonError::RelayTransport {
                // map_relay_error falls back to relay_request_failed and the typed
                // NoActivePrompt display string for this worker response.
                operation: "read relay peer response",
                code: "relay_request_failed".to_string(),
                message: "session `worker-session` has no active prompt".to_string(),
                retryable: false,
            }
        ));
        assert!(remote_prompt_completion_should_treat_as_settled(
            &DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "no_active_prompt".to_string(),
                message: "worker reports no active prompt".to_string(),
                retryable: false,
            }
        ));
        // A completion naming a prompt the worker no longer runs: the home's prompt settled there.
        assert!(remote_prompt_completion_should_treat_as_settled(
            &DaemonError::RelayTransport {
                operation: "read temporary relay peer response",
                code: "leased_prompt_not_current".to_string(),
                message: "worker is running another prompt".to_string(),
                retryable: false,
            }
        ));
        assert!(!remote_prompt_completion_should_treat_as_settled(
            &DaemonError::RelayTransport {
                operation: "read temporary relay peer response",
                code: "leased_prompt_not_current".to_string(),
                message: "worker is running another prompt".to_string(),
                retryable: true,
            }
        ));
        // The same home prompt still runs on the worker, on another provider run: not settled.
        let run_changed = DaemonError::RelayTransport {
            operation: "read temporary relay peer response",
            code: "leased_prompt_run_changed".to_string(),
            message: "the prompt is still running on another provider run".to_string(),
            retryable: false,
        };
        assert!(run_changed.is_leased_prompt_run_changed());
        assert!(!run_changed.is_leased_prompt_not_current());
        assert!(!remote_prompt_completion_should_treat_as_settled(
            &run_changed
        ));
        assert!(!remote_prompt_cancellation_should_treat_as_settled(
            &run_changed
        ));
        for error in [
            DaemonError::LocalTransport {
                operation: "cancel remote prompt",
                message: "session `worker-session` has no active prompt".to_string(),
            },
            DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "relay_request_failed".to_string(),
                message: "worker said there is no active prompt while another error occurred"
                    .to_string(),
                retryable: false,
            },
            DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "unauthorized".to_string(),
                message: "request denied: no_active_prompt was mentioned".to_string(),
                retryable: false,
            },
            DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "relay_request_failed".to_string(),
                message:
                    "timed out waiting for worker: session `worker-session` has no active prompt"
                        .to_string(),
                retryable: false,
            },
            DaemonError::RelayTransport {
                operation: "write relay peer request",
                code: "relay_request_failed".to_string(),
                message: "session `worker-session` has no active prompt".to_string(),
                retryable: false,
            },
            DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "relay_request_failed".to_string(),
                message: "session `worker-session` has no active prompt".to_string(),
                retryable: true,
            },
            DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "no_active_prompt".to_string(),
                message: "worker reports no active prompt".to_string(),
                retryable: true,
            },
        ] {
            assert!(
                !remote_prompt_completion_should_treat_as_settled(&error),
                "untyped remote errors must not prove the worker run settled: {error}"
            );
        }
    }
}

#[cfg(test)]
#[path = "remote_prompt_lifecycle_runtime/cancellation_tests.rs"]
mod cancellation_tests;
