// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Provider process liveness reconciliation and unexpected-exit settlement.

use super::*;

fn already_ended_termination(stopped_from_health: bool) -> crate::provider::ProviderRunTermination {
    let at_ms = crate::session::unix_epoch_ms();
    if stopped_from_health {
        crate::provider::ProviderRunTermination::outside_end(at_ms)
    } else {
        crate::provider::ProviderRunTermination::exit_unobserved(at_ms)
    }
}

impl KernelRuntimeState {
    async fn finish_cancelling_provider_exit(
        &self,
        session_id: &str,
        provider_run_id: &str,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<bool, DaemonError> {
        let Some(agent_id) = run.agent_instance_id() else {
            return Ok(false);
        };
        if self
            .owned
            .provider_store
            .get_latest_run_for_agent(session_id, agent_id)
            .is_none_or(|current| current.id() != provider_run_id)
        {
            return Ok(false);
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling)
        else {
            return Ok(false);
        };
        let dispatch = crate::app::KernelPromptAbortDispatch {
            session_id: session_id.into(),
            provider_run_id: provider_run_id.into(),
            prompt_id: prompt.id().into(),
            source_attachment_id: prompt.source_attachment_id().into(),
            pty_input: b"\x03",
        };
        // A reaped provider can still own a detached tool. Keep its PTY record
        // and birth witnesses until cancellation confirms physical cleanup.
        Box::pin(self.finish_owned_prompt_abort(&dispatch, false)).await?;
        if self
            .owned
            .cancelling_prompt_for_abort(session_id, provider_run_id, prompt.id())
            .is_some()
        {
            return Err(DaemonError::PtyCleanup {
                provider_run_id: provider_run_id.into(),
                message: "provider exit cancellation has not settled; retry cleanup".into(),
            });
        }
        self.owned.withdraw_stale_agent_interactions();
        self.owned
            .connector_adapter_processes
            .shutdown_run(provider_run_id)
            .await;
        Ok(true)
    }

    pub async fn reconcile_provider_run_exit(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        self.reconcile_provider_run_exit_inner(session_id, provider_run_id, false)
            .await
    }

    pub async fn reconcile_provider_run_exit_for_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        self.reconcile_provider_run_exit_inner(session_id, provider_run_id, true)
            .await
    }

    async fn reconcile_provider_run_exit_inner(
        &self,
        session_id: &str,
        provider_run_id: &str,
        opportunistic: bool,
    ) -> Result<bool, DaemonError> {
        let owned = &self.owned;

        if let Some(exit) = owned.reconcile_provider_run_liveness_provider_phase(
            session_id,
            provider_run_id,
            None,
        )? {
            if self
                .finish_cancelling_provider_exit(session_id, provider_run_id, &exit.ended_run)
                .await?
            {
                return Ok(true);
            }
            owned.withdraw_stale_agent_interactions();
            // The mark goes with the run's process, so read it first.
            let stopped_from_health =
                crate::runtime::process_resources::outside_ended_for_key(provider_run_id);
            let _ = self.retire_provider_run_process(provider_run_id).await;
            self.owned
                .connector_adapter_processes
                .shutdown_run(provider_run_id)
                .await;
            self.end_background_tools_of_exited_run(&exit.ended_run)
                .await;
            let terminal_diagnostic = exit.ended_run.terminal_diagnostic().map(str::to_string);
            if let Some(diagnostic) = terminal_diagnostic.as_deref() {
                if owned.provider_run_has_active_prompt(session_id, &exit.ended_run)? {
                    let termination = already_ended_termination(stopped_from_health);
                    self.settle_unexpected_provider_run_exit_with_diagnostic(
                        session_id,
                        provider_run_id,
                        exit.ended_run.agent_instance_id().ok_or_else(|| {
                            DaemonError::AgentNotFound {
                                agent_id: "provider run has no agent".to_string(),
                            }
                        })?,
                        termination,
                        Some(diagnostic),
                    )
                    .await?;
                    return Ok(exit.already_ended);
                }
            }
            if self
                .settle_completed_claude_prompt_after_provider_exit(
                    session_id,
                    provider_run_id,
                    &exit.ended_run,
                )
                .await?
            {
                return Ok(exit.already_ended);
            }
            let session_outcome = if owned
                .provider_run_has_active_prompt(session_id, &exit.ended_run)?
            {
                let termination = already_ended_termination(stopped_from_health);
                let diagnosed = owned
                    .provider_store
                    .record_terminal_diagnostic(provider_run_id, termination.reason.clone())?;
                owned.provider_run_projection.update(diagnosed);
                self.settle_unexpected_provider_run_exit_with_diagnostic(
                    session_id,
                    provider_run_id,
                    exit.ended_run.agent_instance_id().ok_or_else(|| {
                        DaemonError::AgentNotFound {
                            agent_id: "provider run has no agent".to_string(),
                        }
                    })?,
                    termination,
                    None,
                )
                .await?
            } else {
                self.settle_owned_provider_prompt(session_id, provider_run_id, false, false, true)
                    .await?
            };
            if session_outcome.had_active_prompt
                && !session_outcome.cancelled_prompt
                && !stopped_from_health
            {
                let recipients = owned
                    .attachment_store
                    .list_session_attachment_ids(session_id);
                owned.record_internal_notice(
                    session_id,
                    Some(provider_run_id),
                    recipients,
                    format!(
                        "Provider run `{}` for `{}` was already ended during liveness reconciliation. {}",
                        provider_run_id,
                        exit.ended_run.provider(),
                        if session_outcome.started_next_prompt {
                            "The active prompt was closed and Chariox advanced the queued backlog onto the next available provider run."
                        } else {
                            "The active prompt was closed without starting the queued backlog."
                        }
                    ),
                );
            }
            return Ok(exit.already_ended);
        }

        let poll_process = |app: &mut DaemonApp| {
            let process_exit =
                crate::app::ProviderLaunchProcessRuntime::new(app).poll_exit(provider_run_id)?;
            // A rollback may replace the child under this app lock. Settle
            // this observation before releasing it so an old exit cannot
            // end the replacement process.
            let exit = owned.reconcile_provider_run_liveness_provider_phase(
                session_id,
                provider_run_id,
                Some(process_exit.is_none()),
            )?;
            Ok::<_, DaemonError>((process_exit, exit))
        };
        let observation = if opportunistic {
            self.try_with_app_side_effect(poll_process)
        } else {
            Some(self.with_app_side_effect(poll_process).await)
        };
        let Some(observation) = observation else {
            // Only the process observation is deferred. Ended provider state
            // above and native terminal/error evidence remain authoritative.
            return Ok(false);
        };
        let (process_exit, exit) = observation?;
        let process_terminal_diagnostic = process_exit
            .as_ref()
            .and_then(|exit| exit.terminal_diagnostic.clone());
        let Some(exit) = exit else {
            return Ok(false);
        };
        if self
            .finish_cancelling_provider_exit(session_id, provider_run_id, &exit.ended_run)
            .await?
        {
            return Ok(true);
        }
        owned.withdraw_stale_agent_interactions();
        let terminal_diagnostic = process_terminal_diagnostic
            .or_else(|| exit.ended_run.terminal_diagnostic().map(str::to_string));
        if let Some(diagnostic) = terminal_diagnostic.as_deref() {
            let run = owned
                .provider_store
                .record_terminal_diagnostic(provider_run_id, diagnostic.to_string())?;
            owned.provider_run_projection.update(run);
        }
        let _ = self.retire_provider_run_process(provider_run_id).await;
        self.owned
            .connector_adapter_processes
            .shutdown_run(provider_run_id)
            .await;
        self.end_background_tools_of_exited_run(&exit.ended_run)
            .await;
        if let Some(diagnostic) = terminal_diagnostic.as_deref() {
            if owned.provider_run_has_active_prompt(session_id, &exit.ended_run)? {
                let agent_id = exit.ended_run.agent_instance_id().ok_or_else(|| {
                    DaemonError::AgentNotFound {
                        agent_id: "provider run has no agent".to_string(),
                    }
                })?;
                let termination = process_exit
                    .as_ref()
                    .map(|exit| exit.termination_at(crate::session::unix_epoch_ms()))
                    .unwrap_or_else(|| {
                        crate::provider::ProviderRunTermination::unknown_process_exit(
                            crate::session::unix_epoch_ms(),
                        )
                    });
                self.settle_unexpected_provider_run_exit_with_diagnostic(
                    session_id,
                    provider_run_id,
                    agent_id,
                    termination,
                    Some(diagnostic),
                )
                .await?;
                return Ok(true);
            }
        }
        if exit.already_ended {
            let _ = self
                .settle_owned_provider_prompt(session_id, provider_run_id, false, false, true)
                .await?;
            return Ok(true);
        }

        if self
            .settle_completed_claude_prompt_after_provider_exit(
                session_id,
                provider_run_id,
                &exit.ended_run,
            )
            .await?
        {
            return Ok(true);
        }

        let agent_id =
            exit.ended_run
                .agent_instance_id()
                .ok_or_else(|| DaemonError::AgentNotFound {
                    agent_id: "provider run has no agent".to_string(),
                })?;
        let termination = process_exit
            .as_ref()
            .map(|exit| exit.termination_at(crate::session::unix_epoch_ms()))
            .unwrap_or_else(|| {
                crate::provider::ProviderRunTermination::unknown_process_exit(
                    crate::session::unix_epoch_ms(),
                )
            });
        self.settle_unexpected_provider_run_exit_with_diagnostic(
            session_id,
            provider_run_id,
            agent_id,
            termination,
            terminal_diagnostic.as_deref(),
        )
        .await?;
        Ok(true)
    }

    /// A provider process that ended took its background commands with it,
    /// whether or not a prompt was still running: the settlement reads the
    /// run's stored rows, so the queued ones go first.
    async fn end_background_tools_of_exited_run(&self, run: &crate::provider::RuntimeProviderRun) {
        match self.flush_provider_history(run.id()).await {
            Ok(()) => self.owned.end_background_provider_tools_of_ended_run(run),
            Err(error) => crate::logging::warn_with_fields(
                "daemon.history",
                "failed to flush history before ending background provider tools",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "error": error.to_string(),
                }),
            ),
        }
    }

    async fn settle_completed_claude_prompt_after_provider_exit(
        &self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<bool, DaemonError> {
        // Claude's Stop hook can be lost when the PTY exits immediately after the
        // final transcript flush. Only trust transcript completion at process exit;
        // tool-use turns keep running and never set this completion marker.
        if !crate::provider::provider_run_uses_claude_native_bridge(provider_run)
            || !self.owned.prompt_completion_recorded(provider_run_id)
        {
            return Ok(false);
        }
        let _ = self
            .settle_owned_provider_prompt(session_id, provider_run_id, false, false, true)
            .await?;
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn settle_unexpected_provider_run_exit(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        termination: crate::provider::ProviderRunTermination,
    ) -> Result<crate::app::ProviderRunExitSessionSummary, DaemonError> {
        self.settle_unexpected_provider_run_exit_with_diagnostic(
            session_id,
            provider_run_id,
            agent_id,
            termination,
            None,
        )
        .await
    }

    pub async fn settle_unexpected_provider_run_exit_with_diagnostic(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        termination: crate::provider::ProviderRunTermination,
        terminal_diagnostic: Option<&str>,
    ) -> Result<crate::app::ProviderRunExitSessionSummary, DaemonError> {
        if let Some(diagnostic) =
            terminal_diagnostic.filter(|diagnostic| !diagnostic.trim().is_empty())
        {
            crate::logging::info_with_fields(
                "daemon.provider",
                "provider terminal diagnostic",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "diagnostic": crate::secret_redaction::redact_secrets(diagnostic),
                }),
            );
        }
        let provider_run = self
            .owned
            .ensure_provider_run_in_session(session_id, provider_run_id)?;
        if !self
            .owned
            .provider_run_has_active_prompt(session_id, &provider_run)?
        {
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        let active_prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&self.owned.session_store.get_session(session_id)?, agent_id);
        let Some(active_prompt) = active_prompt else {
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        };
        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            return self
                .settle_owned_provider_prompt(session_id, provider_run_id, false, false, true)
                .await;
        }
        use super::provider_prompt_failure_runtime::{FailureOutput, FailureSettlement};
        use crate::history::{RuntimeNoticeKind, SessionHistoryEntry};
        use crate::provider::{ProviderRunTerminationCategory, TurnOutcome, TurnOutcomeKind};

        // An already ended run may retain the adapter's diagnostic but no typed exit.
        // Restore sign-in and usage failures before recovery decides who owns the notice.
        let stopped_from_health =
            termination.category == ProviderRunTerminationCategory::OutsideEnd;
        let mut termination = termination;
        if !stopped_from_health
            && termination
                .failure
                .as_ref()
                .is_some_and(|f| f.kind == TurnOutcomeKind::ProviderCrashed)
        {
            if let Some(diagnostic) = terminal_diagnostic {
                let failure = TurnOutcome::classify(provider_run.adapter_key(), diagnostic);
                match failure.kind {
                    TurnOutcomeKind::UsageLimit => {
                        termination = termination.with_process_failure(Some(&failure));
                    }
                    TurnOutcomeKind::SignInRequired => termination.failure = Some(failure),
                    _ => {}
                }
            }
        }
        let message = if active_prompt.delivery_pending() {
            crate::provider::provider_exit_before_delivery_message(
                &termination,
                terminal_diagnostic,
            )
        } else {
            match terminal_diagnostic {
            Some(diagnostic) if !diagnostic.trim().is_empty() => format!(
                "Provider run `{provider_run_id}` ended unexpectedly: {}. Provider terminal diagnostic: {diagnostic}",
                termination.reason
            ),
            _ => format!(
                "Provider run `{provider_run_id}` ended unexpectedly: {}.",
                termination.reason
            ),
        }
        };
        // Claim this prompt before retirement awaits the app lock. A second
        // liveness observer must not publish another failure for the same turn.
        let settled = self
            .settle_provider_failure_if_matches(
                session_id,
                provider_run_id,
                &message,
                // Health owns a deliberate stop. For a crash, defer the line until
                // we know whether this message or a different one will run next.
                if stopped_from_health {
                    FailureOutput::ProjectDiagnostic
                } else {
                    FailureOutput::DeferredExit
                },
                (!active_prompt.is_external()).then_some(active_prompt.id()),
                Some(termination.clone()),
                None,
            )
            .await?;
        let mut summary = crate::app::ProviderRunExitSessionSummary {
            had_active_prompt: false,
            cancelled_prompt: false,
            started_next_prompt: false,
        };
        let mut successor_error = None;
        match settled {
            FailureSettlement::Unclaimed => return Ok(summary),
            FailureSettlement::Continued => {}
            FailureSettlement::SuccessorFailed(error) => {
                summary.had_active_prompt = true;
                successor_error = Some(error);
            }
            FailureSettlement::Failed => {
                let next = self.owned.prompt_state_owner.active_prompt_for_agent(
                    &self.owned.session_store.get_session(session_id)?,
                    agent_id,
                );
                summary.had_active_prompt = next
                    .as_ref()
                    .is_none_or(|prompt| prompt.id() != active_prompt.id());
                summary.started_next_prompt = next.is_some();
            }
        }
        if !stopped_from_health {
            // One entry feeds history and the live stream, tied to the failed
            // prompt even if the successor is already active.
            let (kind, text) = match summary.exit_notice(
                active_prompt.delivery_pending(),
                &termination,
                terminal_diagnostic,
            ) {
                Some(line) => (RuntimeNoticeKind::Error, line),
                None => (
                    RuntimeNoticeKind::Internal,
                    termination
                        .failure
                        .as_ref()
                        .map(TurnOutcome::notice)
                        .unwrap_or(termination.reason),
                ),
            };
            let text = self.owned.scrub_room_provider_diagnostic(session_id, text);
            self.owned.record_notice_entry_in_turn(
                SessionHistoryEntry::notice(
                    session_id,
                    Some(provider_run_id),
                    Some(agent_id),
                    text,
                )
                .with_notice_kind(kind),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(session_id),
                Some(active_prompt.id()),
            );
        }
        if let Some(error) = successor_error {
            return Err(error);
        }
        Ok(summary)
    }
}

#[cfg(test)]
fn termination_for_process_exit(
    process_exit: Option<(Option<u32>, Option<&str>)>,
    occurred_at_ms: u64,
) -> crate::provider::ProviderRunTermination {
    match process_exit {
        Some((exit_code, signal)) => match (exit_code, signal) {
            (Some(exit_code), _) => {
                crate::provider::ProviderRunTermination::process_exit(exit_code, occurred_at_ms)
            }
            (None, Some(signal)) => {
                crate::provider::ProviderRunTermination::signal(signal, occurred_at_ms)
            }
            (None, None) => {
                crate::provider::ProviderRunTermination::unknown_process_exit(occurred_at_ms)
            }
        },
        None => crate::provider::ProviderRunTermination::unknown_process_exit(occurred_at_ms),
    }
}

#[cfg(test)]
mod tests {
    use super::termination_for_process_exit;

    #[test]
    fn process_exit_mapping_keeps_code_signal_and_unknown_distinct() {
        let exit_code = termination_for_process_exit(Some((Some(1), None)), 42);
        assert_eq!(
            exit_code.category,
            crate::provider::ProviderRunTerminationCategory::ProcessExit
        );
        assert!(exit_code.reason.ends_with("status 1"));

        let signal = termination_for_process_exit(Some((None, Some("SIGTERM"))), 43);
        assert_eq!(
            signal.category,
            crate::provider::ProviderRunTerminationCategory::Signal
        );
        assert!(signal.reason.ends_with("signal SIGTERM"));

        let unknown = termination_for_process_exit(Some((None, None)), 44);
        assert_eq!(
            unknown.category,
            crate::provider::ProviderRunTerminationCategory::Unknown
        );
        assert!(unknown.reason.contains("without an available status"));
        assert_eq!(
            termination_for_process_exit(None, 45).category,
            crate::provider::ProviderRunTerminationCategory::Unknown
        );
    }
}
