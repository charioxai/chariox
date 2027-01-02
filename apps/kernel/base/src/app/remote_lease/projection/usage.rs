// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11: accepted worker counters persist under the home prompt before settlement.
use super::RemoteLeaseRuntime;
use crate::{
    error::DaemonError,
    history::{HistoryEventKind, HistoryEventRole, HistoryEventTurnContext},
    usage_accounting::report::{self, TurnUsage},
};
impl RemoteLeaseRuntime<'_> {
    /// Exact admitted-turn ledger query. It never drains output or changes prompt state.
    pub fn leased_turn_accounting(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        provider_run_id: &str,
        acknowledged: u64,
    ) -> Result<crate::transport::relay_peer::LeasedTurnAccounting, DaemonError> {
        let unavailable = |message: &str| DaemonError::LocalTransport {
            operation: "read leased turn accounting",
            message: message.into(),
        };
        let Some(leased) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            let turn = self
                .find_finished_leased_turn_for_prompt(leased_agent_id, home_prompt_id)?
                .filter(|turn| {
                    turn.final_provider_run_id == provider_run_id
                        || turn.admitted_provider_run_id == provider_run_id
                })
                .ok_or_else(|| unavailable("leased agent is not present"))?;
            self.acknowledge_leased_runtime_projection(leased_agent_id, acknowledged)?;
            let settled_turn = report::latest(
                &self.app.operational_history,
                &turn.binding.backing_session_id,
                &turn.backing_prompt_id,
                &turn.final_provider_run_id,
            )?
            .ok_or_else(|| unavailable("the admitted turn has no settled accounting record yet"))?;
            if settled_turn.agent_id != turn.binding.backing_agent_id {
                return Err(unavailable(
                    "ledger belongs to a different worker agent or provider",
                ));
            }
            if !settled_turn.completed {
                return Err(unavailable(
                    "accounting for the admitted turn has not settled",
                ));
            }
            return Ok(crate::transport::relay_peer::LeasedTurnAccounting {
                home_prompt_id: home_prompt_id.into(),
                provider_run_id: turn.final_provider_run_id,
                provider: settled_turn.provider,
                model: Some(settled_turn.model),
                usage: settled_turn.usage,
                provider_counters: settled_turn.provider_counters,
            });
        };
        if !self.app.execution_leases.contains_key(&leased.lease_id) {
            return Err(unavailable("execution lease is not present"));
        }
        let receipt = self.app.worker_prompt_receipts.get(leased_agent_id, home_prompt_id).cloned()
            .filter(|record| record.receipt.execution_lease_id == leased.lease_id
                && record.receipt.phase == crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted)
            .ok_or_else(|| unavailable("no matching admitted home prompt receipt"))?;
        let owns_run = |id: &str| {
            self.app.providers.get_run(id).ok().filter(|run| {
                run.session_id() == leased.backing_session_id
                    && run.agent_instance_id() == Some(leased.backing_agent_id.as_str())
            })
        };
        let run = owns_run(provider_run_id)
            .ok_or_else(|| unavailable("run is not owned by this leased agent"))?;
        let admitted_run = receipt
            .receipt
            .worker_provider_run_id
            .as_deref()
            .ok_or_else(|| unavailable("receipt has no admitted run"))?;
        if admitted_run != provider_run_id
            && !owns_run(admitted_run)
                .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Ended)
        {
            return Err(unavailable(
                "receipt does not admit this run or its ended predecessor",
            ));
        }
        let backing = receipt
            .backing_prompt_id
            .as_deref()
            .ok_or_else(|| unavailable("receipt has no backing prompt"))?;
        self.acknowledge_leased_runtime_projection(leased_agent_id, acknowledged)?;
        let turn = report::latest(
            &self.app.operational_history,
            &leased.backing_session_id,
            backing,
            provider_run_id,
        )?
        .ok_or_else(|| unavailable("the admitted turn has no settled accounting record yet"))?;
        if turn.agent_id != leased.backing_agent_id || turn.provider != run.provider() {
            return Err(unavailable(
                "ledger belongs to a different worker agent or provider",
            ));
        }
        if !turn.completed {
            return Err(unavailable(
                "accounting for the admitted turn has not settled",
            ));
        }
        Ok(crate::transport::relay_peer::LeasedTurnAccounting {
            home_prompt_id: home_prompt_id.into(),
            provider_run_id: provider_run_id.into(),
            provider: run.provider().into(),
            model: Some(turn.model),
            usage: turn.usage,
            provider_counters: turn.provider_counters,
        })
    }

    /// A stable same-lease snapshot; one unavailable row must not hide later work.
    pub fn pending_leased_accounting_targets(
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
        let Ok(agent) = self.app.agents.get_agent(agent_id) else {
            return Ok(Vec::new());
        };
        if agent.archived() || agent.session_id() != session_id {
            return Ok(Vec::new());
        }
        let Some(binding) = agent.remote_execution().cloned() else {
            return Ok(Vec::new());
        };
        let pending = self
            .app
            .operational_history
            .pending_leased_accounting(session_id, agent_id, &binding)?;
        Ok(pending
            .into_iter()
            .map(|pending| (binding.clone(), pending))
            .collect())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_leased_accounting_target(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<
        Option<(
            crate::agent::RemoteAgentBinding,
            crate::history::leased_projection::PendingLeasedAccounting,
        )>,
        DaemonError,
    > {
        Ok(self
            .pending_leased_accounting_targets(session_id, agent_id)?
            .into_iter()
            .next())
    }

    /// Accounting-only acknowledgement: no output fanout, profile change or settlement.
    pub fn apply_settled_leased_accounting(
        &mut self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        pending: &crate::history::leased_projection::PendingLeasedAccounting,
        accounting: crate::transport::relay_peer::LeasedTurnAccounting,
    ) -> Result<bool, DaemonError> {
        let Ok(agent) = self.app.agents.get_agent(&pending.agent_id) else {
            return Ok(false);
        };
        if agent.archived() || agent.session_id() != pending.session_id {
            return Ok(false);
        }
        let Some(binding) = agent.remote_execution().cloned() else {
            return Ok(false);
        };
        if !pending.matches(&pending.session_id, &pending.agent_id, &binding) {
            return Ok(false);
        }
        let Some(current) = self
            .app
            .operational_history
            .pending_leased_accounting_exact(pending)?
        else {
            return Ok(false);
        };
        if current != *pending
            || authority
                .peer
                .authorize_worker(&binding.worker_kernel_id)
                .is_err()
            || authority
                .expected_binding
                .as_ref()
                .is_some_and(|expected| expected != &binding)
            || accounting.home_prompt_id != pending.home_prompt_id
            || accounting.provider_run_id != pending.provider_run_id
            || accounting.provider != pending.provider
        {
            return Ok(false);
        }
        if self
            .app
            .prompt_owner_active_prompt_for_agent(&pending.session_id, &pending.agent_id)?
            .is_some_and(|prompt| prompt.id() == pending.home_prompt_id)
        {
            return Ok(false);
        }
        let projected_run = crate::provider::projected_leased_provider_run_id(
            &pending.leased_agent_id,
            &pending.provider_run_id,
        );
        let previous = report::latest(
            &self.app.operational_history,
            &pending.session_id,
            &pending.home_prompt_id,
            &projected_run,
        )?;
        if previous.as_ref().is_none_or(|turn| {
            !turn.completed
                || turn.agent_id != pending.agent_id
                || turn.provider != pending.provider
        }) {
            return Ok(false);
        }
        let model = accounting.model.clone().unwrap_or_else(|| "unknown".into());
        self.persist_home_turn_usage(
            &pending.session_id,
            &pending.agent_id,
            &pending.home_prompt_id,
            &projected_run,
            Some((
                crate::provider::ProviderRunTokenUsage {
                    accounting: accounting.provider_counters,
                    turn_accounting: accounting.usage,
                    ..Default::default()
                },
                accounting.provider,
                model.clone(),
            )),
        )?;
        // A reused run may already display a later turn. Only repair the cached
        // snapshot that explicitly names this pending prompt.
        if let Some(mut run) = self.app.provider_run_projection.get(&projected_run) {
            if run.pending_turn_accounting_prompt() == Some(pending.home_prompt_id.as_str()) {
                run.set_pending_turn_accounting_prompt(None);
                run.set_turn_accounting_model(Some(model));
                let mut usage = run.usage();
                usage.accounting = accounting.provider_counters;
                usage.turn_accounting = accounting.usage;
                run.set_usage(usage);
                self.app.update_remote_provider_run_projection(run);
            }
        }
        self.app
            .operational_history
            .remove_pending_leased_accounting(pending)?;
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_worker_turn_usage_for_test(
        &self,
        leased: &crate::execution_lease::LeasedAgent,
        prompt: &str,
        run: &mut crate::provider::RuntimeProviderRun,
    ) {
        let run_id = run.id().to_owned();
        self.bind_worker_turn_usage(leased, &run_id, &[], None, Some(prompt), run)
            .unwrap();
    }

    pub fn bind_worker_turn_usage(
        &self,
        leased: &crate::execution_lease::LeasedAgent,
        run_id: &str,
        completions: &[crate::transport::relay_peer::RelayProjectedCompletion],
        verified_worker_prompt_id: Option<&str>,
        active_worker_prompt_id: Option<&str>,
        run: &mut crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let prompt_completions: Vec<_> = completions
            .iter()
            .filter(|c| !c.is_notification_end())
            .collect();
        let home_prompt = prompt_completions
            .first()
            .map(|c| c.home_prompt_id.as_deref())
            .unwrap_or(leased.active_home_prompt_id.as_deref());
        let same_prompt = prompt_completions
            .iter()
            .all(|c| c.home_prompt_id.as_deref() == home_prompt);
        let worker_prompt_id = if !same_prompt {
            None
        } else if home_prompt.is_some() {
            // The drain already checked the receipt's lease/run ownership,
            // including an ended predecessor and its admitted successor.
            verified_worker_prompt_id.map(str::to_string)
        } else {
            // A worker-native turn has no home admission receipt. Its active or
            // settled worker prompt remains the accounting identity.
            active_worker_prompt_id.map(str::to_string).or_else(|| {
                self.app
                    .completed_git_turn_snapshot_store()
                    .latest_projection_for_agent(
                        &leased.backing_session_id,
                        &leased.backing_agent_id,
                    )
                    .filter(|turn| turn.provider_run_id == run_id)
                    .map(|turn| turn.prompt_id)
            })
        };
        let turn = worker_prompt_id
            .as_deref()
            .map(|prompt| {
                report::latest(
                    &self.app.operational_history,
                    &leased.backing_session_id,
                    prompt,
                    run_id,
                )
            })
            .transpose()?
            .flatten()
            .filter(|turn| {
                turn.agent_id == leased.backing_agent_id && turn.provider == run.provider()
            });
        run.set_pending_turn_accounting_prompt(None);
        run.set_turn_accounting_model(turn.as_ref().map(|turn| turn.model.clone()));
        let mut counters = run.usage();
        counters.turn_accounting = turn.as_ref().and_then(|turn| turn.usage);
        counters.accounting = turn.as_ref().and_then(|turn| turn.provider_counters);
        run.set_usage(counters);
        Ok(())
    }

    pub fn persist_home_turn_usage(
        &self,
        session: &str,
        agent_id: &str,
        prompt: &str,
        run_id: &str,
        projected: Option<(crate::provider::ProviderRunTokenUsage, String, String)>,
    ) -> Result<(), DaemonError> {
        let previous = report::latest(&self.app.operational_history, session, prompt, run_id)?;
        let (counters, identity) = match projected {
            Some((counters, provider, model)) => (Some(counters), Some((provider, model))),
            None => (
                None,
                previous
                    .as_ref()
                    .map(|turn| (turn.provider.clone(), turn.model.clone())),
            ),
        };
        let agent = self.app.agents.get_agent(agent_id)?;
        let turn = TurnUsage {
            session_id: session.into(),
            agent_id: agent_id.into(),
            parent_agent_id: agent.parent_agent_id().map(str::to_string),
            prompt_id: prompt.into(),
            provider_run_id: run_id.into(),
            provider: identity
                .as_ref()
                .map(|value| value.0.clone())
                .unwrap_or_else(|| "unknown".into()),
            model: identity
                .as_ref()
                .map(|value| value.1.clone())
                .unwrap_or_else(|| "unknown".into()),
            completed: true,
            usage: counters
                .map(|u| u.turn_accounting)
                .unwrap_or_else(|| previous.as_ref().and_then(|t| t.usage)),
            provider_counters: counters
                .map(|u| u.accounting)
                .unwrap_or_else(|| previous.as_ref().and_then(|t| t.provider_counters)),
        };
        if previous.as_ref() == Some(&turn) {
            return Ok(());
        }
        self.app.operational_history.append_operational_event(
            HistoryEventKind::ProviderStatus,
            Some(HistoryEventRole::System),
            None,
            std::collections::BTreeMap::from([(
                report::METADATA_KEY.into(),
                serde_json::json!(turn),
            )]),
            HistoryEventTurnContext {
                session_id: Some(session.into()),
                agent_id: Some(agent_id.into()),
                prompt_id: Some(prompt.into()),
                provider_run_id: Some(run_id.into()),
                provider: Some(turn.provider.clone()),
                model: Some(turn.model.clone()),
                ..Default::default()
            },
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderPromptSignalBatch,
        ProviderRunTokenUsage, RuntimeProviderRun,
    };
    #[test]
    fn worker_accounting_model_preserves_selection_across_two_bound_turns() {
        let root = crate::test_support::TestWorktree::new("worker-accounted-model");
        let mut config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(root.path().join("history"));
        config.user_config_path = root.path().join("config.toml");
        config.user_config.history.operational.path =
            Some(root.path().join("history.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.path().join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.path().join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .unwrap();
        let request = LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_agent_id(agent.id());
        let mut run = RuntimeProviderRun::new(
            "worker-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "accounting-fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let leased = crate::execution_lease::LeasedAgent::new(
            "leased".into(),
            "lease".into(),
            "home-agent".into(),
            "claude".into(),
            "default".into(),
            Some("claude-sonnet-4-6".into()),
            None,
            None,
            None,
            session.id().into(),
            agent.id().into(),
            "attachment".into(),
        );
        for prompt_id in ["worker-prompt-one", "worker-prompt-two"] {
            let prompt = crate::session::PromptQueueItem::new(
                prompt_id,
                "attachment",
                agent.id(),
                "task",
                crate::session::PromptStatus::Running,
            );
            let usage = crate::usage_accounting::Usage {
                input: Some(10),
                cached_input: Some(0),
                output: Some(1),
                ..Default::default()
            };
            let metadata = ProviderPromptSignalBatch {
                resolved_model: Some("claude/claude-sonnet-4-6".into()),
                ..Default::default()
            };
            assert!(crate::usage_accounting::record::should_record(&metadata));
            crate::usage_accounting::record::provider_batch(
                &app.operational_history,
                &run,
                &agent,
                &prompt,
                &metadata,
            )
            .unwrap();
            let batch = ProviderPromptSignalBatch {
                resolved_model: None,
                resolved_usage: Some(ProviderRunTokenUsage {
                    accounting: Some(usage),
                    turn_accounting: Some(usage),
                    ..Default::default()
                }),
                prompt_completed: true,
                ..Default::default()
            };
            crate::usage_accounting::record::provider_batch(
                &app.operational_history,
                &run,
                &agent,
                &prompt,
                &batch,
            )
            .unwrap();
            RemoteLeaseRuntime::new(&mut app)
                .bind_worker_turn_usage(&leased, "worker-run", &[], None, Some(prompt_id), &mut run)
                .unwrap();
            assert_eq!(run.model(), "claude-sonnet-4-6");
            assert_eq!(
                run.turn_accounting_model(),
                Some("claude/claude-sonnet-4-6")
            );
            assert_eq!(run.usage().turn_accounting, Some(usage));
            run = serde_json::from_value(serde_json::to_value(&run).unwrap()).unwrap();
            assert_eq!(run.model(), "claude-sonnet-4-6");
            assert_eq!(
                run.turn_accounting_model(),
                Some("claude/claude-sonnet-4-6")
            );
        }
        let unknown = crate::session::PromptQueueItem::new(
            "unknown-model-turn",
            "attachment",
            agent.id(),
            "task",
            crate::session::PromptStatus::Running,
        );
        let counters = run.usage();
        crate::usage_accounting::record::provider_batch(
            &app.operational_history,
            &run,
            &agent,
            &unknown,
            &ProviderPromptSignalBatch {
                resolved_usage: Some(counters),
                prompt_completed: true,
                ..Default::default()
            },
        )
        .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .bind_worker_turn_usage(
                &leased,
                "worker-run",
                &[],
                None,
                Some(unknown.id()),
                &mut run,
            )
            .unwrap();
        assert_eq!(run.model(), "claude-sonnet-4-6");
        assert_eq!(run.turn_accounting_model(), Some("unknown"));
        assert_eq!(run.usage().turn_accounting, counters.turn_accounting);
        RemoteLeaseRuntime::new(&mut app)
            .bind_worker_turn_usage(
                &leased,
                "worker-run",
                &[],
                None,
                Some("unmeasured-next-prompt"),
                &mut run,
            )
            .unwrap();
        assert_eq!(run.model(), "claude-sonnet-4-6");
        assert_eq!(run.turn_accounting_model(), None);
        assert_eq!(run.usage().turn_accounting, None);
    }
}
