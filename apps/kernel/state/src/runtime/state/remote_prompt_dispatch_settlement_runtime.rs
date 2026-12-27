//! Durable remote prompt dispatch settlement and its user-visible projection.

use super::*;

impl KernelRuntimeState {
    pub async fn finish_remote_prompt_dispatch(
        &self,
        dispatch: crate::app::KernelRemotePromptDispatch,
        result: Result<String, DaemonError>,
    ) -> Result<(), DaemonError> {
        self.finish_remote_prompt_dispatch_with_retry_hook(dispatch, result, || {})
            .await
    }

    pub async fn finish_remote_prompt_dispatch_with_retry_hook(
        &self,
        dispatch: crate::app::KernelRemotePromptDispatch,
        result: Result<String, DaemonError>,
        mut after_failed_ack: impl FnMut() + Send,
    ) -> Result<(), DaemonError> {
        use super::remote_prompt_owned_state::RemotePromptDispatchSettlement;
        if let Err(
            error @ DaemonError::RemotePromptRejected {
                reason: crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
            },
        ) = &result
        {
            let outcome = remote_dispatch_failure_outcome(error, &dispatch.worker_kernel_id);
            return self
                .end_interrupted_remote_prompt_admission(&dispatch, outcome)
                .await;
        }
        if let Some(reason) = result
            .as_ref()
            .err()
            .and_then(super::provider_turn_admission::provider_memory_wait_reason)
        {
            match self
                .owned
                .defer_remote_dispatch_for_memory(&dispatch, reason)?
            {
                RemotePromptDispatchSettlement::Settled(prompt)
                    if prompt.status() == crate::session::PromptStatus::Cancelling =>
                {
                    self.finalize_expected_remote_prompt_cancellation_and_advance(
                        &dispatch.session_id,
                        &dispatch.agent_id,
                        prompt.source_attachment_id(),
                        Some(prompt.id()),
                    )?;
                }
                RemotePromptDispatchSettlement::Settled(_) => {
                    self.owned
                        .update_metaagent_event_prompt_delivery_for_prompt(
                        &dispatch.prompt_id,
                        crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Queued,
                        Some(reason.to_owned()),
                    );
                    let _ = self.owned.session_snapshot(&dispatch.session_id)?;
                }
                RemotePromptDispatchSettlement::Superseded
                | RemotePromptDispatchSettlement::Stopping
                | RemotePromptDispatchSettlement::Rejected(_) => {}
                RemotePromptDispatchSettlement::BindingChanged(_) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "wait for provider memory",
                        message:
                            "the worker binding changed while its memory receipt was being settled"
                                .into(),
                    });
                }
            }
            return Ok(());
        }
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let mut append_retry = 0_u8;
        let settlement = loop {
            match self
                .owned
                .settle_remote_dispatch_if_current(&dispatch, result.as_ref().map(String::as_str))
            {
                Err(error)
                    if result.is_ok()
                        && (matches!(&error, DaemonError::SessionHistoryFailed { .. })
                            || crate::durable_state::is_retryable_durable_write_error(&error))
                        && append_retry < 2 =>
                {
                    append_retry += 1;
                    after_failed_ack();
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "worker accepted prompt but durable acknowledgement failed; retrying acknowledgement only",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "attempt": append_retry,
                            "error": error.to_string(),
                        }),
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(
                        50 * u64::from(append_retry),
                    ))
                    .await;
                }
                outcome => break outcome?,
            }
        };
        let (settled_prompt, remote_provider_run_id) = match (settlement, result) {
            (RemotePromptDispatchSettlement::Settled(prompt), Ok(run)) => {
                self.bind_leased_agent_task(&dispatch, &run);
                self.record_leased_event_receipt(&dispatch, Some(&run), "accepted");
                (prompt, run)
            }
            (RemotePromptDispatchSettlement::Rejected(settlement), result) => {
                self.owned.provider_process_projection.invalidate();
                self.end_rejected_remote_dispatch(&dispatch, &settlement)
                    .await;
                // The refusal stays this dispatch's result.
                return result.map(|_| ());
            }
            // The person's Stop came first: the turn ends stopped, and what waits goes on. A card
            // about the failed start would hold the queue for an answer already given.
            (RemotePromptDispatchSettlement::Stopping, result) => {
                self.record_leased_event_receipt(&dispatch, None, "rejected");
                if let Err(error) = &result {
                    self.owned
                        .update_metaagent_event_prompt_delivery_for_prompt(
                        &dispatch.prompt_id,
                        crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Failed,
                        Some(
                            remote_dispatch_failure_outcome(error, &dispatch.worker_kernel_id)
                                .reason,
                        ),
                    );
                }
                self.end_stopped_remote_prompt(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                )?;
                return result.map(|_| ());
            }
            (RemotePromptDispatchSettlement::Settled(_), Err(error)) => return Err(error),
            (RemotePromptDispatchSettlement::Superseded, _) => return Ok(()),
            (RemotePromptDispatchSettlement::BindingChanged(prompt), _) => {
                self.report_uncertain_remote_dispatch(&dispatch, &prompt);
                return Ok(());
            }
        };
        let owned = &self.owned;
        owned.provider_process_projection.invalidate();
        let _ = owned.session_snapshot(&dispatch.session_id)?;
        if settled_prompt.durable_initially_queued() == Some(true) {
            let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
                &dispatch.leased_agent_id,
                &remote_provider_run_id,
            );
            owned.echo_promoted_queued_prompt_to_attachments(
                &dispatch.session_id,
                &projected_provider_run_id,
                &dispatch.prompt_id,
                &dispatch.source_attachment_id,
                &dispatch.prompt,
                &dispatch.attachments,
            );
        } else {
            owned.echo_prompt_to_other_attachments(
                &dispatch.session_id,
                &remote_provider_run_id,
                &dispatch.prompt_id,
                &dispatch.source_attachment_id,
                &dispatch.prompt,
                &dispatch.attachments,
            );
        }
        owned.update_metaagent_event_prompt_delivery_for_prompt(
            &dispatch.prompt_id,
            crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Delivered,
            None,
        );
        if settled_prompt.status() != crate::session::PromptStatus::Cancelling {
            self.spawn_remote_prompt_projection_drain(session_id.clone(), agent_id.clone());
            return Ok(());
        }
        if let Err(error) = self
            .continue_remote_agent_prompt_cancellation(
                &session_id,
                &agent_id,
                settled_prompt.source_attachment_id(),
                settled_prompt.id(),
            )
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "durable remote cancellation intent remains pending after worker ACK",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": settled_prompt.id(),
                    "worker_kernel_id": dispatch.worker_kernel_id,
                    "leased_agent_id": dispatch.leased_agent_id,
                    "provider_run_id": settled_prompt.durable_delivery_provider_run_id(),
                    "error": error.to_string(),
                }),
            );
        }
        Ok(())
    }

    /// The worker took `prompt` but its binding changed before the acknowledgement: the prompt
    /// stays pending, neither replayed nor cancelled, and its delivery is shown uncertain.
    pub fn report_uncertain_remote_dispatch(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        prompt: &crate::session::PromptQueueItem,
    ) {
        self.record_leased_event_receipt(dispatch, None, "uncertain");
        let workflow_id = prompt.workflow_run_id().and_then(|run_id| {
            self.owned
                .session_store
                .get_session(&dispatch.session_id)
                .ok()
                .and_then(|session| {
                    session
                        .workflow_run(run_id)
                        .map(|run| run.workflow_id().to_string())
                })
        });
        let message = format!(
            "Remote delivery of prompt `{}` is uncertain because its worker binding changed before acknowledgement. The prompt remains pending; it was not replayed or cancelled. Check the previous worker's turn before deciding whether to retry.",
            dispatch.prompt_id,
        );
        crate::logging::warn_with_fields(
            "daemon.remote_prompt_dispatch",
            &message,
            serde_json::json!({
                "session_id": dispatch.session_id,
                "agent_id": dispatch.agent_id,
                "prompt_id": dispatch.prompt_id,
                "worker_kernel_id": dispatch.worker_kernel_id,
                "leased_agent_id": dispatch.leased_agent_id,
                "delivery_uncertain": true,
                "prompt_replayed": false,
            }),
        );
        let provider_run_id = format!("remote-dispatch:{}", dispatch.prompt_id);
        let merge_key = Some(format!("remote-dispatch-uncertain:{}", dispatch.prompt_id));
        let notice = super::remote_prompt_receipt_reconciliation_runtime::REMOTE_PROMPT_UNCONFIRMED_CONNECTION_REPLACED;
        self.owned.fan_out_remote_dispatch_error(
            dispatch,
            &provider_run_id,
            merge_key.clone(),
            notice,
        );
        self.show_unconfirmed_remote_prompt(dispatch, notice);
        self.owned.append_operational_history_entry_with_context(
            &SessionHistoryEntry::provider_output(
                &dispatch.session_id,
                &provider_run_id,
                Some(&dispatch.agent_id),
                crate::terminal::TerminalOutputKind::ProviderError,
                merge_key,
                notice,
            )
            .with_prompt_origin(dispatch.prompt_origin)
            .with_source_attachment_id(Some(dispatch.source_attachment_id.clone())),
            crate::history::HistoryEventTurnContext {
                session_id: Some(dispatch.session_id.clone()),
                agent_id: Some(dispatch.agent_id.clone()),
                provider_run_id: Some(provider_run_id),
                prompt_id: Some(dispatch.prompt_id.clone()),
                turn_id: Some(dispatch.prompt_id.clone()),
                workflow_id,
                workflow_run_id: prompt.workflow_run_id().map(str::to_string),
                workflow_node_id: prompt.workflow_node_run_id().map(str::to_string),
                ..Default::default()
            },
        );
    }

    /// The refused prompt is gone with its record: this run shows the refusal to the attached
    /// clients and writes its history even when none is captured, then finishes the record
    /// (worker run, receipt, task, workflow node). What fails here is retried from the record.
    async fn end_rejected_remote_dispatch(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        settlement: &crate::durable_state::remote_prompt_settlements::RemotePromptSettlement,
    ) {
        if let Some(failure) = settlement.failure.as_ref() {
            self.owned.fan_out_remote_dispatch_error(
                dispatch,
                &settlement.provider_run_id,
                Some(format!("remote-dispatch-error:{}", dispatch.prompt_id)),
                &failure.reason,
            );
        }
        let (session_id, prompt_id) = (&settlement.session_id, settlement.prompt.id());
        let finished = match self
            .owned
            .record_committed_remote_prompt_ending(session_id, prompt_id)
        {
            Ok(()) => {
                self.resume_remote_prompt_settlement(session_id, prompt_id)
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = finished {
            #[cfg(any(test, feature = "test-support"))]
            super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
                &format!("{}/{}", dispatch.session_id, dispatch.prompt_id),
                "rejected_ending_unfinished",
            );
            self.retry_remote_prompt_settlement(&settlement.session_id, settlement.prompt.id());
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "a refused dispatch is committed but its ending is not finished yet; it stays recorded and is retried",
                serde_json::json!({
                    "session_id": settlement.session_id,
                    "agent_id": settlement.agent_id,
                    "prompt_id": settlement.prompt.id(),
                    "error": error.to_string(),
                }),
            );
        }
    }
}

/// The search for the worker found no such machine; nothing was sent.
fn worker_was_not_found(error: &DaemonError) -> bool {
    match error {
        DaemonError::NoRemoteKernelAvailable { message, .. } => {
            message.starts_with(crate::app::remote_kernel_selection::NO_LIVE_KERNEL_FOUND)
        }
        DaemonError::LocalTransport { operation, .. } => *operation == "get_live_kernel",
        _ => false,
    }
}

/// Why a remote prompt could not start, in words for the person looking at the
/// agent: the card and the turn carry this instead of a bare Error.
pub fn remote_dispatch_failure_outcome(
    error: &DaemonError,
    worker_kernel_id: &str,
) -> crate::provider::TurnOutcome {
    use crate::provider::TurnOutcomeKind;
    use crate::transport::relay_peer::{
        LeasedPromptRejection, LEASED_TURN_STILL_RUNNING_CODE,
        REMOTE_PROVIDER_ACCOUNT_MISSING_CODE, REMOTE_PROVIDER_ACCOUNT_UNUSABLE_CODE,
    };
    let cause = match error {
        DaemonError::LocalTransport { operation, message }
            if *operation
                == super::remote_prompt_worker_submission_runtime::UNAVAILABLE_SLICE_OPERATION =>
        {
            return crate::provider::TurnOutcome::new(TurnOutcomeKind::Other, false, message);
        }
        DaemonError::LocalTransport { operation, .. }
            if *operation
                == super::remote_prompt_worker_submission_runtime::UNREACHED_BEFORE_SEND_OPERATION =>
        {
            return crate::provider::TurnOutcome::new(
                TurnOutcomeKind::Network,
                true,
                "The other machine could not be reached in time, so the message was not sent. Send it again.",
            );
        }
        DaemonError::LocalTransport { operation, message }
            if *operation
                == super::remote_prompt_stop_runtime::EARLIER_RUN_NOT_STOPPED_OPERATION =>
        {
            return crate::provider::TurnOutcome::new(TurnOutcomeKind::Network, true, message);
        }
        DaemonError::CloudDiscoveryLimited { seconds } => {
            return crate::provider::TurnOutcome::new(
                TurnOutcomeKind::Other,
                true,
                &format!("Chariox Cloud asked this machine to wait before it looks for other machines again, so the message was not sent. Wait {seconds} seconds."),
            );
        }
        DaemonError::LocalTransport { operation, .. }
            if *operation == "connect relay metadata socket" =>
        {
            return crate::provider::TurnOutcome::new(
                TurnOutcomeKind::Other,
                true,
                "This machine cannot reach the relay right now, so the message was not sent. Check this machine's internet connection.",
            );
        }
        // Kind `Other`: `Network` would add "Check the connection to the provider".
        error if worker_was_not_found(error) => {
            return crate::provider::TurnOutcome::new(
                TurnOutcomeKind::Other,
                true,
                &format!("The other machine (worker kernel {worker_kernel_id}) cannot be reached right now, so the message was not sent. It connects again by itself once Chariox is running there and the machine is online."),
            );
        }
        DaemonError::RemotePromptRejected { reason } => *reason,
        DaemonError::RelayTransport { code, .. } => match code.as_str() {
            REMOTE_PROVIDER_ACCOUNT_MISSING_CODE | "provider_profile_unavailable" => {
                LeasedPromptRejection::AccountMissing
            }
            REMOTE_PROVIDER_ACCOUNT_UNUSABLE_CODE
            | "provider_profile_unverified"
            | "provider_profile_unauthenticated"
            | "provider_profile_usage_exhausted" => LeasedPromptRejection::AccountUnusable,
            "vault_locked" | "target_vault_locked" => LeasedPromptRejection::VaultLocked,
            LEASED_TURN_STILL_RUNNING_CODE => {
                return crate::provider::TurnOutcome::new(
                    TurnOutcomeKind::Other,
                    true,
                    &format!("Worker kernel {worker_kernel_id} was still finishing the agent's last turn, so this turn did not start."),
                );
            }
            "target_not_connected" => {
                return crate::provider::TurnOutcome::new(
                    TurnOutcomeKind::Network,
                    true,
                    &format!("Worker kernel {worker_kernel_id} is not connected. Reconnect it and retry."),
                );
            }
            _ => LeasedPromptRejection::Other,
        },
        error => LeasedPromptRejection::from_error(error),
    };
    let (kind, reason) = match cause {
        LeasedPromptRejection::AccountMissing => (
            TurnOutcomeKind::SignInRequired,
            format!("Worker kernel {worker_kernel_id} does not hold the selected account. Copy it there in Provider Accounts or choose another account."),
        ),
        LeasedPromptRejection::AccountUnusable => (
            TurnOutcomeKind::SignInRequired,
            format!("The selected provider account is unavailable for use on worker kernel {worker_kernel_id}. Check its sign-in in Provider Accounts or choose another account."),
        ),
        LeasedPromptRejection::ExecutableMissing => (
            TurnOutcomeKind::Other,
            format!("The provider program is not installed on worker kernel {worker_kernel_id}. Install it on that machine."),
        ),
        LeasedPromptRejection::VaultLocked => (
            TurnOutcomeKind::Other,
            format!("The provider could not open the Vault for worker kernel {worker_kernel_id}. Unlock the Vault in Chariox and retry."),
        ),
        LeasedPromptRejection::NotReceived => {
            return crate::provider::TurnOutcome::new(
                TurnOutcomeKind::Network,
                true,
                &format!("This turn never started on worker kernel {worker_kernel_id}, so nothing ran. Send it again."),
            );
        }
        LeasedPromptRejection::Interrupted => {
            return crate::provider::TurnOutcome::new(
                TurnOutcomeKind::InterruptedByRestart,
                false,
                &format!("Worker kernel {worker_kernel_id} restarted while starting this turn, so it may have partly run."),
            );
        }
        LeasedPromptRejection::Other => (
            TurnOutcomeKind::Other,
            format!("Worker kernel {worker_kernel_id} could not start the provider. Check the provider setup on that machine and retry."),
        ),
    };
    crate::provider::TurnOutcome::new(kind, false, &reason)
}
