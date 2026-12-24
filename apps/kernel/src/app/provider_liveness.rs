use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::provider::{ProviderRunLivenessReconciliation, RuntimeProviderRun};
use crate::pty::PtyProcessState;
use crate::session::PromptStatus;

use super::provider_processes::ProviderProcessTracker;
use super::provider_run_read::ProviderRunReadService;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum ProviderRunExitPromptSettlement {
    FinalizeCancellation,
    FailActivePrompt,
    SyncIdleProvider,
}

impl ProviderRunExitPromptSettlement {
    fn from_active_prompt_status(active_prompt_status: Option<PromptStatus>) -> Self {
        match active_prompt_status {
            Some(PromptStatus::Cancelling) => Self::FinalizeCancellation,
            Some(_) => Self::FailActivePrompt,
            None => Self::SyncIdleProvider,
        }
    }
}

pub(crate) struct ProviderRunLivenessRuntime<'a> {
    app: &'a mut DaemonApp,
}

#[derive(Debug, Clone)]
struct ProviderRunLivenessOutcome {
    ended_run: RuntimeProviderRun,
    session_id: String,
    provider_run_id: String,
    agent_id: String,
    provider_termination: Option<crate::provider::ProviderRunTermination>,
    transition: ProviderRunLivenessTransition,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum ProviderRunLivenessTransition {
    AlreadyEnded,
    UnexpectedExit,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct ProviderRunExitSessionOutcome {
    had_active_prompt: bool,
    cancelled_prompt: bool,
    started_next_prompt: bool,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) struct ProviderRunExitSessionSummary {
    pub(crate) had_active_prompt: bool,
    pub(crate) cancelled_prompt: bool,
    pub(crate) started_next_prompt: bool,
}

struct ProviderRunLivenessProcesses;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderProcessExit {
    pub(crate) memory_limit_bytes: Option<u64>,
    pub(crate) memory_stop_notice: Option<String>,
    /// The memory controller killed the process at the agent-work limit.
    pub(crate) oom_kill: Option<crate::runtime::process_resources::OomKill>,
    pub(crate) outside_ended: bool,
    pub(crate) exit_code: Option<u32>,
    pub(crate) signal: Option<String>,
    pub(crate) terminal_diagnostic: Option<String>,
    failure_diagnostic: Option<crate::provider::TurnOutcome>,
}

impl ProviderProcessExit {
    pub(crate) fn termination_at(&self, at_ms: u64) -> crate::provider::ProviderRunTermination {
        if let Some(limit) = self.memory_limit_bytes {
            return crate::provider::ProviderRunTermination::memory_limit_with_notice(
                limit,
                self.memory_stop_notice.clone(),
                at_ms,
            );
        }
        if let Some(kill) = self.oom_kill {
            return crate::provider::ProviderRunTermination::out_of_memory(kill, at_ms);
        }
        if self.outside_ended {
            return crate::provider::ProviderRunTermination::outside_end(at_ms);
        }
        let termination = match (self.exit_code, self.signal.as_deref()) {
            (_, Some(signal)) => crate::provider::ProviderRunTermination::signal(signal, at_ms),
            (Some(code), None) => {
                crate::provider::ProviderRunTermination::process_exit(code, at_ms)
            }
            _ => crate::provider::ProviderRunTermination::unknown_process_exit(at_ms),
        };
        termination.with_process_failure(self.failure_diagnostic.as_ref())
    }
}

impl ProviderRunLivenessProcesses {
    fn poll_process_exit(
        app: &mut DaemonApp,
        provider_run_id: &str,
    ) -> Result<Option<ProviderProcessExit>, DaemonError> {
        match app.pty.poll_process_state(provider_run_id) {
            Ok(PtyProcessState::Running) => Ok(None),
            Ok(PtyProcessState::Exited { exit_code, signal }) => {
                let terminal_output = app
                    .pty
                    .drain_output(provider_run_id)?
                    .into_iter()
                    .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
                    .collect::<String>();
                let terminal_diagnostic =
                    crate::provider::sanitize_provider_diagnostic(&terminal_output);
                // Output pumping can consume the last bytes before liveness
                // observes exit. The PTY's bounded tail survives that drain.
                let tail = app
                    .pty
                    .exited_output_tail(provider_run_id)
                    .unwrap_or_default();
                let tail = String::from_utf8_lossy(&tail);
                let retained_tail = crate::provider::sanitize_provider_diagnostic(&tail);
                let retained_tail = (!retained_tail.is_empty()).then_some(retained_tail);
                let mut exit = ProviderProcessExit {
                    memory_limit_bytes: app.pty.memory_limit_bytes(provider_run_id),
                    memory_stop_notice: app.pty.memory_stop_notice(provider_run_id),
                    oom_kill: app.pty.oom_killed(provider_run_id, signal.as_deref()),
                    outside_ended: crate::runtime::process_resources::outside_ended_for_key(
                        provider_run_id,
                    ),
                    exit_code,
                    signal,
                    terminal_diagnostic: (!terminal_diagnostic.is_empty())
                        .then_some(terminal_diagnostic)
                        .or_else(|| retained_tail.clone()),
                    failure_diagnostic: None,
                };
                if let Ok(run) = app.providers.get_run(provider_run_id) {
                    let pending_delivery = run.agent_instance_id().is_some_and(|agent_id| {
                        app.prompt_owner_active_prompt_for_agent(run.session_id(), agent_id)
                            .ok()
                            .flatten()
                            .is_some_and(|prompt| prompt.delivery_pending())
                    });
                    if crate::provider::provider_run_is_claude_headless(&run) && pending_delivery {
                        let startup =
                            super::provider_output_claude_native::claude_native_startup_exit(
                                &run,
                                retained_tail.as_deref(),
                            );
                        // Native terminal output can contain the queued task.
                        // Only fixed startup facts cross this diagnostic seam.
                        let message = crate::provider::provider_exit_before_delivery_message(
                            &exit.termination_at(crate::session::unix_epoch_ms()),
                            startup.detail,
                        );
                        let mut fields = startup.fields;
                        fields["provider_run_id"] = serde_json::json!(provider_run_id);
                        fields["agent_id"] = serde_json::json!(run.agent_instance_id());
                        fields["exit_code"] = serde_json::json!(exit.exit_code);
                        fields["signal"] = serde_json::json!(exit.signal);
                        crate::logging::warn_with_fields(
                            "daemon.claude_headless",
                            "Claude exited before prompt delivery",
                            fields,
                        );
                        let diagnosed = app
                            .providers
                            .record_terminal_diagnostic(provider_run_id, message.clone())?;
                        app.update_provider_run_projection(diagnosed);
                        exit.terminal_diagnostic = Some(message);
                    } else {
                        exit.failure_diagnostic =
                            crate::provider::provider_exit_error_message(&tail)
                                .or_else(|| {
                                    crate::provider::provider_exit_error_message(&terminal_output)
                                })
                                .map(|message| {
                                    crate::provider::TurnOutcome::classify(
                                        run.adapter_key(),
                                        &message,
                                    )
                                });
                    }
                }
                Ok(Some(exit))
            }
            Err(DaemonError::PtyProcessNotFound { .. }) => Ok(Some(ProviderProcessExit {
                memory_limit_bytes: None,
                memory_stop_notice: None,
                oom_kill: None,
                outside_ended: false,
                exit_code: None,
                signal: None,
                terminal_diagnostic: None,
                failure_diagnostic: None,
            })),
            Err(error) => Err(error),
        }
    }

    fn remove_tracked_process(
        app: &mut DaemonApp,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        ProviderProcessTracker::new(app).remove_run(provider_run_id)
    }
}

struct ProviderRunLivenessState;

impl ProviderRunLivenessState {
    fn reconcile_run_liveness(
        app: &mut DaemonApp,
        session_id: &str,
        provider_run_id: &str,
        process_running: Option<bool>,
    ) -> Result<ProviderRunLivenessReconciliation, DaemonError> {
        let reconciliation = app.providers.reconcile_run_liveness_provider_only(
            session_id,
            provider_run_id,
            process_running,
        )?;
        Self::sync_ended_provider_run_session_state(
            app,
            session_id,
            provider_run_id,
            &reconciliation,
        )?;
        Ok(reconciliation)
    }

    fn sync_ended_provider_run_session_state(
        app: &mut DaemonApp,
        session_id: &str,
        provider_run_id: &str,
        reconciliation: &ProviderRunLivenessReconciliation,
    ) -> Result<(), DaemonError> {
        if !matches!(
            reconciliation,
            ProviderRunLivenessReconciliation::AlreadyEnded(_)
                | ProviderRunLivenessReconciliation::NewlyEnded(_)
        ) {
            return Ok(());
        }
        clear_active_provider_run_session_pointer(app, session_id, provider_run_id)
    }
}

pub(super) fn poll_provider_run_process_exit(
    app: &mut DaemonApp,
    provider_run_id: &str,
) -> Result<Option<ProviderProcessExit>, DaemonError> {
    ProviderRunLivenessProcesses::poll_process_exit(app, provider_run_id)
}

pub(crate) fn clear_active_provider_run_session_pointer(
    app: &mut DaemonApp,
    session_id: &str,
    provider_run_id: &str,
) -> Result<(), DaemonError> {
    if app
        .sessions
        .get_session(session_id)?
        .active_provider_run_id()
        == Some(provider_run_id)
    {
        app.sessions.set_active_provider_run(session_id, None)?;
    }
    Ok(())
}

struct ProviderRunLivenessNotices;

impl ProviderRunLivenessNotices {
    fn record_provider_exit(
        app: &mut DaemonApp,
        session_id: &str,
        provider_run_id: &str,
        message: String,
    ) {
        let recipients = app.attachments.list_session_attachment_ids(session_id);
        app.record_notice(session_id, Some(provider_run_id), recipients, message);
    }
}

struct ProviderRunLivenessSessionEffects;

impl ProviderRunLivenessSessionEffects {
    fn apply_provider_exit(
        app: &mut DaemonApp,
        outcome: &ProviderRunLivenessOutcome,
    ) -> Result<ProviderRunExitSessionOutcome, DaemonError> {
        // The run's end settles only the prompt that held it, never a newer one.
        let active_prompt_status =
            if app.provider_run_has_active_prompt(&outcome.session_id, &outcome.ended_run)? {
                app.prompt_owner_active_prompt_for_agent(&outcome.session_id, &outcome.agent_id)?
                    .and_then(|prompt| prompt.is_chariox_owned().then(|| prompt.status()))
            } else {
                None
            };
        let had_active_prompt = active_prompt_status.is_some();
        let cancelled_prompt = active_prompt_status == Some(PromptStatus::Cancelling);
        let started_next_prompt = match ProviderRunExitPromptSettlement::from_active_prompt_status(
            active_prompt_status,
        ) {
            ProviderRunExitPromptSettlement::FinalizeCancellation => app
                .finalize_active_prompt_cancellation(
                    &outcome.session_id,
                    &outcome.agent_id,
                    Some(&outcome.provider_run_id),
                )?
                .started_next
                .is_some(),
            ProviderRunExitPromptSettlement::FailActivePrompt => app
                .fail_active_prompt_with_termination(
                    &outcome.session_id,
                    &outcome.agent_id,
                    Some(&outcome.provider_run_id),
                    outcome.provider_termination.clone(),
                    None,
                )?
                .started_next
                .is_some(),
            ProviderRunExitPromptSettlement::SyncIdleProvider => {
                app.sync_focused_provider_run_if_idle(&outcome.session_id)?;
                false
            }
        };
        if !cancelled_prompt
            && app
                .agents
                .mark_unexpected_provider_exit_error(&outcome.agent_id, had_active_prompt)?
        {
            let _ = crate::app::KernelSessionReadService::new(app)
                .session_snapshot(&outcome.session_id)?;
        }

        Ok(ProviderRunExitSessionOutcome {
            had_active_prompt,
            cancelled_prompt,
            started_next_prompt,
        })
    }
}

impl<'a> ProviderRunLivenessRuntime<'a> {
    pub(crate) fn new(app: &'a mut DaemonApp) -> Self {
        Self { app }
    }

    pub(crate) fn reconcile_provider_run_exit(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some(outcome) =
            self.reconcile_provider_run_exit_provider_phase(session_id, provider_run_id)?
        else {
            return Ok(false);
        };
        if outcome.transition == ProviderRunLivenessTransition::AlreadyEnded {
            return Ok(true);
        }

        let pending_delivery = self
            .app
            .prompt_owner_active_prompt_for_agent(&outcome.session_id, &outcome.agent_id)?
            .is_some_and(|prompt| prompt.delivery_pending());
        let termination = outcome.provider_termination.clone().unwrap_or_else(|| {
            crate::provider::ProviderRunTermination::unknown_process_exit(
                crate::session::unix_epoch_ms(),
            )
        });
        let reason = if pending_delivery {
            crate::provider::provider_exit_before_delivery_message(
                &termination,
                outcome.ended_run.terminal_diagnostic(),
            )
        } else {
            format!(
                "Provider run `{}` for `{}` ended unexpectedly: {}.",
                outcome.provider_run_id,
                outcome.ended_run.provider(),
                termination.reason
            )
        };
        super::provider_output_fanout::ProviderOutputFanout::new(self.app).fail_pending_tools(
            &self.app.prompt_activity_store(),
            &outcome.session_id,
            &outcome.provider_run_id,
            &termination.reason,
        );
        let session_outcome =
            ProviderRunLivenessSessionEffects::apply_provider_exit(self.app, &outcome)?;
        if !session_outcome.had_active_prompt || session_outcome.cancelled_prompt {
            return Ok(true);
        }
        ProviderRunLivenessNotices::record_provider_exit(
            self.app,
            &outcome.session_id,
            &outcome.provider_run_id,
            format!(
                "{} {}",
                reason,
                if session_outcome.started_next_prompt {
                    "The active prompt was closed and Chariox advanced the queued backlog onto the next available provider run."
                } else {
                    "The active prompt was closed without starting the queued backlog."
                }
            ),
        );

        Ok(true)
    }

    fn reconcile_provider_run_exit_provider_phase(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<ProviderRunLivenessOutcome>, DaemonError> {
        let provider_run = ProviderRunReadService::new(self.app)
            .ensure_provider_run_in_session(session_id, provider_run_id)?;
        let agent_id = provider_run
            .agent_instance_id()
            .map(str::to_string)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: "provider run has no agent".to_string(),
            })?;
        match ProviderRunLivenessState::reconcile_run_liveness(
            self.app,
            session_id,
            provider_run_id,
            None,
        )? {
            ProviderRunLivenessReconciliation::AlreadyEnded(run) => {
                self.app.update_provider_run_projection(run.clone());
                let _ = ProviderRunLivenessProcesses::remove_tracked_process(
                    self.app,
                    provider_run_id,
                )?;
                return Ok(Some(ProviderRunLivenessOutcome {
                    ended_run: run,
                    session_id: session_id.to_string(),
                    provider_run_id: provider_run_id.to_string(),
                    agent_id,
                    provider_termination: None,
                    transition: ProviderRunLivenessTransition::AlreadyEnded,
                }));
            }
            ProviderRunLivenessReconciliation::ExternalEndpoint(_)
            | ProviderRunLivenessReconciliation::NewlyEnded(_) => return Ok(None),
            ProviderRunLivenessReconciliation::StillRunning(_) => {}
        }

        let process_exit =
            ProviderRunLivenessProcesses::poll_process_exit(self.app, provider_run_id)?;
        if let Some(diagnostic) = process_exit
            .as_ref()
            .and_then(|exit| exit.terminal_diagnostic.as_deref())
        {
            let run = self
                .app
                .providers
                .record_terminal_diagnostic(provider_run_id, diagnostic.to_string())?;
            self.app.update_provider_run_projection(run);
        }
        let ended_run = match ProviderRunLivenessState::reconcile_run_liveness(
            self.app,
            session_id,
            provider_run_id,
            Some(process_exit.is_none()),
        )? {
            ProviderRunLivenessReconciliation::AlreadyEnded(run)
            | ProviderRunLivenessReconciliation::NewlyEnded(run) => run,
            ProviderRunLivenessReconciliation::ExternalEndpoint(_)
            | ProviderRunLivenessReconciliation::StillRunning(_) => return Ok(None),
        };
        self.app.update_provider_run_projection(ended_run.clone());
        let _ = ProviderRunLivenessProcesses::remove_tracked_process(self.app, provider_run_id)?;
        let provider_termination = process_exit
            .as_ref()
            .map(|exit| exit.termination_at(crate::session::unix_epoch_ms()));

        Ok(Some(ProviderRunLivenessOutcome {
            ended_run,
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.to_string(),
            agent_id,
            provider_termination,
            transition: ProviderRunLivenessTransition::UnexpectedExit,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::KernelSessionService;
    use crate::attachment::{AttachRequest, ClientCapabilityLevel};
    use crate::provider::LaunchProviderRequest;

    #[test]
    fn app_provider_exit_marks_error_only_when_unexpected() {
        eprintln!("case app_unexpected_provider_exit_marks_active_agent_error");
        assert_app_provider_exit_state(false);
        eprintln!("case app_cancelled_provider_exit_does_not_mark_agent_error");
        assert_app_provider_exit_state(true);
    }

    fn assert_app_provider_exit_state(cancelling: bool) {
        let worktree = crate::test_support::TestWorktree::new("app-unexpected-exit");
        let mut app =
            crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
                .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "client-app-unexpected-exit",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(session.id(), "dev-stub", "codex", "default", "gpt-5")
                    .with_agent_id(agent.id()),
            )
            .expect("provider should launch");
        app.submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "do work\n",
            Vec::new(),
        )
        .expect("prompt should start");
        if cancelling {
            app.prompt_owner_begin_cancelling_active_prompt(session.id(), agent.id())
                .expect("cancellation should precede provider exit");
        }
        let ended_run = app
            .providers_mut()
            .mark_run_ended_provider_only(session.id(), run.id())
            .expect("provider should end")
            .into_run();
        let outcome = ProviderRunLivenessOutcome {
            ended_run,
            session_id: session.id().to_string(),
            provider_run_id: run.id().to_string(),
            agent_id: agent.id().to_string(),
            provider_termination: None,
            transition: ProviderRunLivenessTransition::UnexpectedExit,
        };

        let session_outcome =
            ProviderRunLivenessSessionEffects::apply_provider_exit(&mut app, &outcome)
                .expect("unexpected exit effects should apply");

        assert!(session_outcome.had_active_prompt);
        assert_eq!(session_outcome.cancelled_prompt, cancelling);
        assert!(app
            .sessions()
            .get_session(session.id())
            .expect("session should remain available")
            .active_prompt_for_agent(agent.id())
            .is_none());
        let state = app
            .agents
            .get_agent(agent.id())
            .expect("agent should remain available")
            .state();
        if cancelling {
            assert_ne!(state, crate::agent::AgentState::Error);
            let turn = app
                .completed_git_turn_snapshot_store()
                .latest_projection_for_agent(session.id(), agent.id())
                .expect("cancelled turn outcome should be projected even without Git changes");
            assert_eq!(
                turn.settlement_status,
                crate::git_observer::CompletedTurnSettlementStatus::Cancelled
            );
            assert_eq!(turn.provider_run_id, run.id());
        } else {
            assert_eq!(state, crate::agent::AgentState::Error);
        }
    }

    /// The stop can end the provider's process before the turn is stored as stopped. The home
    /// waits for the turn's completion before it hands over the next message.
    #[test]
    fn a_stopped_leased_turn_whose_run_ended_first_still_reaches_its_home() {
        use crate::app::RemoteLeaseRuntime;
        use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;

        let mut config = crate::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = DaemonApp::bootstrap(config).expect("worker should boot");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home", "session", "agent", false, "user")
            .expect("lease should be created");
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let home_prompt_id = "home-prompt-stopped-young";
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, home_prompt_id)
            .unwrap();
        let (run_id, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "work\n",
                Vec::new(),
                None,
                Some(crate::transport::relay_peer::RemoteGitTurnContext {
                    home_session_id: lease.home_session_id.clone(),
                    home_agent_id: lease.home_agent_id.clone(),
                    home_prompt_id: home_prompt_id.to_string(),
                    home_turn_id: home_prompt_id.to_string(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    prompt_origin: None,
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "work".to_string(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("worker should start the prompt");
        RemoteLeaseRuntime::new(&mut app)
            .update_leased_prompt_receipt(
                &leased.id,
                home_prompt_id,
                WorkerPromptReceiptPhase::Accepted,
                Some(&run_id),
            )
            .unwrap();

        app.prompt_owner_begin_cancelling_active_prompt(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
        .expect("the stop should reach the turn");
        let ended_run = app
            .providers_mut()
            .mark_run_ended_provider_only(&leased.backing_session_id, &run_id)
            .expect("the run should end")
            .into_run();
        ProviderRunLivenessSessionEffects::apply_provider_exit(
            &mut app,
            &ProviderRunLivenessOutcome {
                ended_run,
                session_id: leased.backing_session_id.clone(),
                provider_run_id: run_id.clone(),
                agent_id: leased.backing_agent_id.clone(),
                provider_termination: None,
                transition: ProviderRunLivenessTransition::UnexpectedExit,
            },
        )
        .expect("the exit should end the stopped turn");

        let (_, event) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, &run_id, false)
            .expect("the home should drain")
            .expect("the stopped turn's end should be there");
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            completions,
            ..
        } = event;
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some(home_prompt_id)
        );
    }
}

#[cfg(test)]
mod terminal_diagnostic_loss;
