//! Provider relaunch task orchestration.

use super::*;

impl KernelRuntimeState {
    pub fn spawn_provider_relaunch(
        &self,
        launch_request: crate::provider::LaunchProviderRequest,
        runtime_init_delay_ms: u64,
        terminated_run_id: Option<String>,
        launch_delay_ms: u64,
    ) {
        let (workflow_tools_enabled, workflow_fresh_context_node_run_id) = terminated_run_id
            .as_deref()
            .and_then(|run_id| self.owned.provider_store.get_run(run_id).ok())
            .map(|run| {
                (
                    run.workflow_tools_enabled(),
                    run.workflow_fresh_context_node_run_id().map(str::to_string),
                )
            })
            .unwrap_or((false, None));
        self.spawn_provider_relaunch_with_workflow_scope(
            launch_request,
            runtime_init_delay_ms,
            terminated_run_id,
            launch_delay_ms,
            workflow_tools_enabled,
            workflow_fresh_context_node_run_id,
        );
    }

    pub fn spawn_provider_relaunch_with_workflow_scope(
        &self,
        launch_request: crate::provider::LaunchProviderRequest,
        runtime_init_delay_ms: u64,
        terminated_run_id: Option<String>,
        launch_delay_ms: u64,
        workflow_tools_enabled: bool,
        workflow_fresh_context_node_run_id: Option<String>,
    ) {
        let state = self.clone();
        let agent_id_for_failure = launch_request.agent_id.clone();
        tokio::spawn(async move {
            let record_failure = |error: &DaemonError| {
                if let Some(agent_id) = agent_id_for_failure.as_deref() {
                    state
                        .owned
                        .pending_mcp_continuations
                        .record_relaunch_failure(agent_id, error.to_string());
                }
            };
            let terminated_run_id_for_policy = terminated_run_id.clone();
            if let Some(terminated_run_id) = terminated_run_id.as_deref() {
                let _ = state.retire_provider_run_process(terminated_run_id).await;
            }
            if launch_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(launch_delay_ms)).await;
            }
            if let Some(agent_id) = launch_request.agent_id.as_deref() {
                if let Some(current_run) = state
                    .owned
                    .provider_store
                    .get_run_for_agent(&launch_request.session_id, agent_id)
                {
                    let stale_relaunch = terminated_run_id_for_policy
                        .as_deref()
                        .is_none_or(|terminated| current_run.id() != terminated);
                    if stale_relaunch {
                        crate::logging::info_with_fields(
                            "daemon.provider",
                            "skipping stale provider policy relaunch",
                            serde_json::json!({
                                "session_id": launch_request.session_id,
                                "agent_id": agent_id,
                                "current_provider_run_id": current_run.id(),
                                "terminated_provider_run_id": terminated_run_id_for_policy,
                            }),
                        );
                        return;
                    }
                }
            }
            if let Err(error) = state.authorize_current_external_command() {
                crate::logging::info_with_fields(
                    "daemon.provider",
                    "provider policy relaunch authority invalidated",
                    serde_json::json!({"error":error.to_string()}),
                );
                record_failure(&error);
                state
                    .drop_leased_prompt_without_relaunch(terminated_run_id.as_deref(), &error)
                    .await;
                return;
            }
            let mut started = match state.owned.start_provider_launch(launch_request) {
                Ok(started) => started,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "provider policy relaunch failed",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    record_failure(&error);
                    state
                        .drop_leased_prompt_without_relaunch(terminated_run_id.as_deref(), &error)
                        .await;
                    return;
                }
            };
            if workflow_tools_enabled {
                match state
                    .owned
                    .provider_store
                    .enable_workflow_tools(started.run.id())
                {
                    Ok(run) => started.run = run,
                    Err(error) => {
                        record_failure(&error);
                        state.fail_provider_launch(&started, &error).await;
                        return;
                    }
                }
            }
            if let Some(node_run_id) = workflow_fresh_context_node_run_id.as_deref() {
                match state
                    .owned
                    .provider_store
                    .mark_workflow_fresh_context(started.run.id(), node_run_id)
                {
                    Ok(run) => started.run = run,
                    Err(error) => {
                        record_failure(&error);
                        state.fail_provider_launch(&started, &error).await;
                        return;
                    }
                }
            }
            if runtime_init_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(runtime_init_delay_ms)).await;
            }
            let permit = state.provider_runtime_lanes.acquire(started.run.id()).await;
            let spawn_result = state
                .with_app_side_effect(|app| {
                    state.authorize_current_external_command()?;
                    // MP-08/MP-10/MP-11: recovery can retire a slow replacement
                    // before its initialization delay ends. Never spawn it later.
                    if state
                        .owned
                        .provider_store
                        .get_run(started.run.id())?
                        .state()
                        != crate::provider::ProviderRunState::Starting
                    {
                        return Ok(false);
                    }
                    crate::app::ProviderLaunchProcessRuntime::new(app)
                        .spawn_for_launch_with_credentials(
                            &started.run,
                            &started.provider_credential_env,
                        )
                        .map(|_| true)
                })
                .await;
            if matches!(spawn_result, Ok(false)) {
                return;
            }
            if let Err(error) = spawn_result {
                record_failure(&error);
                state.fail_provider_launch_in_lane(&started, &error).await;
                return;
            }
            state
                .owned
                .provider_run_projection
                .update(started.run.clone());
            drop(permit);
            if let Err(error) = state.authorize_current_external_command() {
                record_failure(&error);
                state.fail_provider_launch(&started, &error).await;
                return;
            }
            let run = started.run.clone();
            let provider_credential_env = started.provider_credential_env.clone();
            let binding_state = state.clone();
            let binding = tokio::task::spawn_blocking(move || {
                binding_state.initialize_provider_runtime_binding(&run, &provider_credential_env)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "initialize provider runtime",
                message: error.to_string(),
            });
            match binding {
                Ok(Ok(binding)) => {
                    if let Err(error) = state.authorize_current_external_command() {
                        record_failure(&error);
                        state.fail_provider_launch(&started, &error).await;
                        return;
                    }
                    state.finish_provider_launch(&started, binding).await;
                }
                Ok(Err(error)) | Err(error) => {
                    record_failure(&error);
                    let _permit = state.provider_runtime_lanes.acquire(started.run.id()).await;
                    if state
                        .owned
                        .provider_store
                        .get_run(started.run.id())
                        .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Starting)
                    {
                        state.fail_provider_launch_in_lane(&started, &error).await;
                    }
                }
            }
        });
    }

    /// The run a leased prompt waited for was ended for a replacement that never starts.
    async fn drop_leased_prompt_without_relaunch(
        &self,
        terminated_run_id: Option<&str>,
        error: &DaemonError,
    ) {
        if let Some(run) =
            terminated_run_id.and_then(|id| self.owned.provider_store.get_run(id).ok())
        {
            self.drop_leased_prompt_of_failed_start(&run, Some(error))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    async fn owned_runtime_state(app: &Arc<Mutex<DaemonApp>>) -> KernelRuntimeState {
        let (
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        ) = {
            let app_locked = app.lock().await;
            (
                app_locked.config_projection_store(),
                app_locked.session_state_store(),
                app_locked.agents().clone(),
                app_locked.attachments().clone(),
                app_locked.providers().clone(),
                app_locked.provider_process_tracking_store(),
                app_locked.slices(),
                app_locked.session_state_projection_store(),
                app_locked.provider_run_projection_store(),
                app_locked.operational_history_store(),
                app_locked.durable_state_store(),
                app_locked.prompt_state_owner(),
                app_locked.active_turn_store(),
                app_locked.prompt_activity_store(),
                app_locked.prompt_workspace_claim_store(),
                app_locked.structured_output_record_store(),
                app_locked.terminal_stream_store(),
                app_locked.workflow_design_event_store(),
                app_locked.metaagent_event_store(),
                app_locked.workspace_coordinator(),
            )
        };
        KernelRuntimeState::new_with_owned_state(
            Arc::clone(app),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    // MP-08/MP-10/MP-11 F01: policy reloads deliver ephemeral credentials
    // to both process seams while persisted run metadata remains public.
    #[tokio::test]
    async fn policy_relaunch_preserves_selected_claude_credentials() {
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("policy-relaunch-credentials");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let probe = crate::provider::ProviderCredentialDeliveryProbe::install(
            "provider-run-1",
            &[("CLAUDE_CODE_OAUTH_TOKEN", "synthetic-relaunch-credential")],
        );
        let mut credentials = crate::provider::ProviderCredentialEnvironment::default();
        credentials.insert(
            "CLAUDE_CODE_OAUTH_TOKEN",
            zeroize::Zeroizing::new("synthetic-relaunch-credential".into()),
        );
        let request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude",
            "selected",
            "haiku",
        )
        .with_agent_id(agent.id())
        .with_working_directory(worktree.path().to_path_buf())
        .with_provider_credential_env(credentials);
        runtime.spawn_provider_relaunch(request, 0, None, 0);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if runtime
                    .owned
                    .provider_store
                    .get_run_for_agent(session.id(), agent.id())
                    .is_some_and(|r| r.state() == crate::provider::ProviderRunState::Running)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("replacement runtime must initialize");
        let run = runtime
            .owned
            .provider_store
            .get_run_for_agent(session.id(), agent.id())
            .unwrap();
        assert!(!run.pty_env().contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
        assert!(
            probe.observed_exactly("pty_spawn"),
            "reload must deliver the selected credential at process spawn"
        );
        assert!(
            probe.observed_exactly("runtime_binding"),
            "reload must deliver the selected credential at structured initialization"
        );
    }

    /// A Claude agent that starts again after its process ended, a policy change or a
    /// login is a cold start too: its folder is trusted before Claude runs again.
    #[tokio::test]
    async fn a_relaunch_trusts_the_agents_workspace_before_claude_starts() {
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("relaunch-trusts-workspace");
        let profile = worktree.path().join("claude-profile");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude",
            "selected",
            "haiku",
        )
        .with_agent_id(agent.id())
        .with_working_directory(worktree.path().to_path_buf())
        .with_provider_account_env(std::collections::BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            profile.to_string_lossy().into_owned(),
        )]));
        runtime.spawn_provider_relaunch(request, 0, None, 0);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if runtime
                    .owned
                    .provider_store
                    .get_run_for_agent(session.id(), agent.id())
                    .is_some_and(|r| r.state() == crate::provider::ProviderRunState::Running)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the relaunch must start the run");
        let own = worktree.path().canonicalize().unwrap();
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(profile.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(
            state["projects"][own.to_str().unwrap()]["hasTrustDialogAccepted"],
            true
        );
        let notices: Vec<String> = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(session.id(), Some(agent.id()))
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::Notice)
            .map(|entry| entry.text)
            .collect();
        assert_eq!(
            notices
                .iter()
                .filter(
                    |text| **text == format!("Chariox trusted {} for Claude Code.", own.display())
                )
                .count(),
            1,
            "{notices:?}"
        );
    }

    #[tokio::test]
    async fn delayed_policy_relaunch_aborts_when_agent_has_newer_run() {
        let worktree = crate::test_support::TestWorktree::new(
            "delayed_policy_relaunch_aborts_when_agent_has_newer_run",
        );
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let first = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("first provider should launch");
        app.update_provider_run_projection(first.clone());

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let ended = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), first.id())
            .expect("first provider should terminate");
        runtime
            .owned
            .clear_active_provider_run_session_pointer(session.id(), first.id())
            .expect("active pointer should clear");
        runtime
            .owned
            .provider_run_projection
            .update(ended.into_run());

        runtime.spawn_provider_relaunch(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
            0,
            Some(first.id().to_string()),
            25,
        );

        let newer = runtime
            .owned
            .start_provider_launch(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("newer prompt-owned provider launch should start")
            .run;
        runtime.owned.provider_run_projection.update(newer.clone());

        tokio::time::sleep(std::time::Duration::from_millis(75)).await;

        let live_runs = runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == session.id()
                    && run.agent_instance_id() == Some(agent.id())
                    && run.state() != crate::provider::ProviderRunState::Ended
            })
            .map(|run| run.id().to_string())
            .collect::<Vec<_>>();
        assert_eq!(live_runs, vec![newer.id().to_string()]);
    }

    /// MP-08/MP-10/MP-11: a reload (runtime tool catalog, MCP continuation,
    /// login recovery) keeps the account's Vault launch credential. Without it
    /// `claude -p` reports "Not logged in" and the replayed prompt is blocked.
    #[tokio::test]
    async fn relaunch_delivers_the_resolved_launch_credential() {
        let worktree = crate::test_support::TestWorktree::new(
            "relaunch_delivers_the_resolved_launch_credential",
        );
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let request = || {
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id())
        };
        let first = app
            .launch_provider(request())
            .expect("first provider should launch");
        app.update_provider_run_projection(first.clone());
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let ended = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), first.id())
            .expect("first provider should terminate");
        runtime
            .owned
            .clear_active_provider_run_session_pointer(session.id(), first.id())
            .expect("active pointer should clear");
        runtime
            .owned
            .provider_run_projection
            .update(ended.into_run());
        let number: u64 = first
            .id()
            .strip_prefix("provider-run-")
            .and_then(|n| n.parse().ok())
            .expect("sequential provider run id");
        let next = format!("provider-run-{}", number + 1);
        let probe = crate::provider::ProviderCredentialDeliveryProbe::install(
            &next,
            &[("CLAUDE_CODE_OAUTH_TOKEN", "relaunch-setup-token")],
        );
        let mut credentials = crate::provider::ProviderCredentialEnvironment::default();
        credentials.insert(
            "CLAUDE_CODE_OAUTH_TOKEN",
            zeroize::Zeroizing::new("relaunch-setup-token".to_string()),
        );
        runtime.spawn_provider_relaunch(
            request().with_provider_credential_env(credentials),
            0,
            Some(first.id().to_string()),
            0,
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !(probe.observed_exactly("pty_spawn")
                && probe.observed_exactly("runtime_binding"))
            {
                if runtime
                    .owned
                    .provider_store
                    .get_run(&next)
                    .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("relaunch should finish");
        assert!(
            probe.observed_exactly("pty_spawn"),
            "spawn got the credential"
        );
        assert!(
            probe.observed_exactly("runtime_binding"),
            "runtime binding got the credential"
        );
    }
}
