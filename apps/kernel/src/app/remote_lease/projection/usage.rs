//! MP-08 / MP-10 / MP-11: accepted worker counters persist under the home prompt before settlement.
use super::RemoteLeaseRuntime;
use crate::{
    error::DaemonError,
    history::{HistoryEventKind, HistoryEventRole, HistoryEventTurnContext},
    usage_accounting::report::{self, TurnUsage},
};
impl RemoteLeaseRuntime<'_> {
    #[cfg(test)]
    pub(crate) fn bind_worker_turn_usage_for_test(
        &self,
        leased: &crate::execution_lease::LeasedAgent,
        prompt: &str,
        run: &mut crate::provider::RuntimeProviderRun,
    ) {
        self.bind_worker_turn_usage(leased, &run.id().to_string(), &[], None, Some(prompt), run)
            .unwrap();
    }

    pub(super) fn bind_worker_turn_usage(
        &self,
        leased: &crate::execution_lease::LeasedAgent,
        run_id: &str,
        completions: &[crate::transport::relay_peer::RelayProjectedCompletion],
        verified_worker_prompt_id: Option<&str>,
        active_worker_prompt_id: Option<&str>,
        run: &mut crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let home_prompt = completions
            .first()
            .map(|c| c.home_prompt_id.as_deref())
            .unwrap_or(leased.active_home_prompt_id.as_deref());
        let same_prompt = completions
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
        run.set_turn_accounting_model(turn.as_ref().map(|turn| turn.model.clone()));
        let mut counters = run.usage();
        counters.turn_accounting = turn.as_ref().and_then(|turn| turn.usage);
        counters.accounting = turn.as_ref().and_then(|turn| turn.provider_counters);
        run.set_usage(counters);
        Ok(())
    }

    pub(super) fn persist_home_turn_usage(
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
