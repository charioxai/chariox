//! Structured prompt submission and the background handoff brief fold.
use super::context_handoff::PendingAgentContextHandoff;
use super::*;

/// Whether a steering dispatch waits for the provider's receipt. A caller that reads "accepted" as "the provider holds it"
/// (trigger, leased-agent and active-turn steering) waits. Only notification delivery ignores it: it persists its own submit
/// intent and settles through the finished-submit reapers, and it runs inside the global App event pass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SteerReceipt {
    Ignored,
    Awaited,
    /// Awaited, for a person's message that keeps its place in the queue: the durable mark that
    /// the provider may have it is written where the message enters the provider, like the
    /// Dispatching mark of a normal turn. Until then a stop leaves the message queued.
    AwaitedFromQueue,
    /// Awaited, for an agent's instruction whose giver was already told "steered": what was not
    /// sent becomes the next turn. It has no place in the queue yet, so nothing is marked there.
    AwaitedForInstruction,
}

impl SteerReceipt {
    /// Every failure but `ProviderPromptSteerUnconfirmed` proves that nothing was sent.
    pub fn tells_unsent(self) -> bool {
        matches!(self, Self::AwaitedFromQueue | Self::AwaitedForInstruction)
    }
}

/// Whether the outcome of a `tells_unsent` steer proves that the provider never got it.
pub fn steer_was_not_sent(sent: &Result<bool, DaemonError>) -> bool {
    !matches!(
        sent,
        Ok(true) | Err(DaemonError::ProviderPromptSteerUnconfirmed { .. })
    )
}

impl KernelRuntimeState {
    /// Brings the agent's handoff brief up to date in the background: the
    /// turn already went out with the stored brief and the newest history, and
    /// the next handoff carries the folded brief.
    pub fn spawn_handoff_brief_fold(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        provider_run: crate::provider::RuntimeProviderRun,
        handoff: PendingAgentContextHandoff,
    ) {
        let handoffs = &self.owned.pending_agent_context_handoffs;
        if !handoffs.begin_brief_fold(&dispatch.session_id, &dispatch.agent_id) {
            return;
        }
        let state = self.clone();
        let (session_id, agent_id, prompt_id) = (
            dispatch.session_id.clone(),
            dispatch.agent_id.clone(),
            dispatch.prompt_id.clone(),
        );
        tokio::spawn(async move {
            state
                .with_current_handoff_brief(
                    &state.owned,
                    handoff,
                    &session_id,
                    &agent_id,
                    &prompt_id,
                    &provider_run,
                    || true,
                )
                .await;
            state
                .owned
                .pending_agent_context_handoffs
                .end_brief_fold(&session_id, &agent_id);
        });
    }

    pub async fn submit_structured_prompt_with_handoff(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        provider_run: &crate::provider::RuntimeProviderRun,
        handoff: Option<PendingAgentContextHandoff>,
        hidden_system_context: &str,
        receipt_policy: SteerReceipt,
        marks_dispatching: bool,
    ) -> Result<bool, DaemonError> {
        let owned = &self.owned;
        let _room_guard = owned
            .room_secret_observations
            .barrier(&dispatch.session_id)?
            .read_owned()
            .await;
        if !owned.ensure_prompt_dispatch_matches_active_prompt(dispatch)? {
            return Ok(false);
        }
        let current = owned
            .ensure_provider_run_in_session(&dispatch.session_id, &dispatch.provider_run_id)?;
        if current.state() != crate::provider::ProviderRunState::Running {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: dispatch.provider_run_id.clone(),
                state: current.state(),
                operation: "submit prompt",
            });
        }
        let handoff = handoff
            .map(|handoff| {
                owned.revalidate_context_handoff(
                    handoff,
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                )
            })
            .transpose()?;
        let prompt_text = owned.text_for_provider(dispatch)?;
        let explicit_handoff = handoff.as_ref().filter(|handoff| !handoff.derived);
        let prompt = match explicit_handoff {
            Some(handoff) => super::context_handoff::inject_protected_context_handoff(
                &prompt_text,
                handoff,
                |context| {
                    owned
                        .room_secret_observations
                        .scrub(&dispatch.session_id, context)
                },
            )?,
            None => prompt_text,
        };
        let render_handoff = |room| {
            let text = handoff
                .as_ref()
                .map(|handoff| handoff.render_switch(room))
                .unwrap_or_default();
            owned
                .room_secret_observations
                .scrub(&dispatch.session_id, text)
        };
        let hidden_system_context = hidden_system_context.to_string();
        // Preparation can outlive a Room policy change. Protect every retained
        // input, including failed-request and skill context, at final admission.
        let (hidden_system_context, attachments) =
            owned.room_secret_observations.scrub_prompt_inputs(
                &dispatch.session_id,
                (hidden_system_context, dispatch.attachments.clone()),
            )?;
        let (source_client_id, _source_user_id) =
            owned.active_prompt_source_attribution(&dispatch.session_id, &dispatch.agent_id)?;
        let mode = crate::prompt_assembly::provider_turn_mode_for_prompt(
            &dispatch.agent_id,
            owned
                .agent_store
                .get_agent(&dispatch.agent_id)?
                .is_metaagent(),
            source_client_id.as_deref(),
            &hidden_system_context,
        );
        if !owned.ensure_prompt_dispatch_matches_active_prompt(dispatch)? {
            return Ok(false);
        }
        let private_assessment_evidence = owned.private_evidence_for_dispatch(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
            &dispatch.provider_run_id,
            dispatch.prompt_origin,
            dispatch.steering,
        );
        // The durable pre-send mark and the mailbox registration share one reload admission
        // (row 741): a planned reload either refuses both, and the prompt stays Accepted for
        // the next kernel to submit, or sees the run busy until the submit settles. Marked
        // before the awaited preparation, a reload committing meanwhile would leave a
        // Dispatching prompt that never reached the provider. The reservation holds no lock
        // across the provider calls below.
        #[cfg(unix)]
        let reservation = owned
            .provider_store
            .reserve_provider_work(&dispatch.provider_run_id)
            .map_err(|reason| DaemonError::LocalTransport {
                operation: "submit structured prompt",
                message: reason.to_string(),
            })?;
        let current = owned
            .ensure_provider_run_in_session(&dispatch.session_id, &dispatch.provider_run_id)?;
        if current.state() != crate::provider::ProviderRunState::Running {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: dispatch.provider_run_id.clone(),
                state: current.state(),
                operation: "submit prompt",
            });
        }
        if !owned.bind_agent_event_submission(dispatch)? {
            return Ok(false);
        }
        if marks_dispatching {
            owned.mark_active_prompt_delivery(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(dispatch.provider_run_id.clone()),
                current.provider_session_id().map(str::to_string),
            )?;
        }
        if receipt_policy == SteerReceipt::AwaitedFromQueue {
            owned.hold_local_queued_prompt_steer(dispatch, true)?;
        }
        let result = owned.provider_store.enqueue_structured_prompt_submit(
            dispatch.session_id.clone(),
            dispatch.provider_run_id.clone(),
            dispatch.agent_id.clone(),
            dispatch.prompt_id.clone(),
            dispatch
                .target_active_prompt_id
                .as_deref()
                .unwrap_or(&dispatch.prompt_id),
            provider_run,
            &prompt,
            &hidden_system_context,
            &attachments,
            mode.with_prompt_origin(dispatch.prompt_origin),
            private_assessment_evidence,
            dispatch.steering,
            handoff
                .as_ref()
                .filter(|handoff| handoff.derived)
                .map(|_| &render_handoff as &crate::provider::switch_turn::RenderHandoff<'_>),
        );
        // The submit is queued (or refused): never held across the receipt's await.
        #[cfg(unix)]
        drop(reservation);
        let receipt = result?;
        // MP-08/MP-09/MP-10: a trigger's queued steer is recoverable until the
        // structured provider accepts it, even after mailbox admission. Only a
        // definitive rejection permits replay.
        if dispatch.steering && receipt_policy != SteerReceipt::Ignored {
            drop(_room_guard);
            match receipt.await {
                Ok(crate::provider::ProviderPromptSubmitReceipt::Accepted) => {}
                Ok(crate::provider::ProviderPromptSubmitReceipt::Rejected) => {
                    return Err(DaemonError::ProviderPromptSteerRejected {
                        source: Box::new(DaemonError::LocalTransport {
                            operation: "steer queued prompt",
                            message: "provider rejected the queued prompt steer; the message remains queued"
                                .into(),
                        }),
                    });
                }
                Ok(crate::provider::ProviderPromptSubmitReceipt::SteeredTurnEnded(provider)) => {
                    return Err(DaemonError::SteeredTurnEnded {
                        provider_run_id: dispatch.provider_run_id.clone(),
                        provider,
                    }
                    .steer_not_submitted(true));
                }
                Ok(crate::provider::ProviderPromptSubmitReceipt::OpenCodeConflict) => {
                    return Err(DaemonError::OpenCodeSteerConflict);
                }
                Ok(crate::provider::ProviderPromptSubmitReceipt::Uncertain) | Err(_) => {
                    return Err(DaemonError::ProviderPromptSteerUnconfirmed {
                        provider_run_id: dispatch.provider_run_id.clone(),
                    });
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Row 2157: only the provider's acceptance and a lost receipt keep an instruction in the turn
    /// it was given to; everything else is sent again, as the next turn.
    #[test]
    fn row2157_only_an_accepted_or_unconfirmed_steer_counts_as_sent() {
        let local = || DaemonError::LocalTransport {
            operation: "steer prompt",
            message: "a human-authorized sudo turn cannot receive steering input".into(),
        };
        for not_sent in [
            Ok(false),
            Err(DaemonError::OpenCodeSteerConflict),
            Err(local()),
            Err(local().steer_not_submitted(true)),
        ] {
            assert!(steer_was_not_sent(&not_sent), "{not_sent:?}");
        }
        for sent in [
            Ok(true),
            Err(DaemonError::ProviderPromptSteerUnconfirmed {
                provider_run_id: "run".into(),
            }),
        ] {
            assert!(!steer_was_not_sent(&sent), "{sent:?}");
        }
    }
}
