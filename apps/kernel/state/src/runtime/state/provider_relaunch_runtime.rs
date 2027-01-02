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
        let state = self.clone();
        tokio::spawn(async move {
            let terminated_run_id_for_policy = terminated_run_id.clone();
            if let Some(terminated_run_id) = terminated_run_id.as_deref() {
                let _ = state.retire_provider_run_process(terminated_run_id).await;
            }
            if launch_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(launch_delay_ms)).await;
            }
            let mut launch_request = launch_request;
            state
                .pre_resolve_provider_launch_hook_node(&mut launch_request)
                .await;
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
                state
                    .drop_leased_prompt_without_relaunch(terminated_run_id.as_deref(), &error)
                    .await;
                return;
            }
            let started = match state.owned.start_provider_launch(launch_request) {
                Ok(started) => started,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "provider policy relaunch failed",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    state
                        .drop_leased_prompt_without_relaunch(terminated_run_id.as_deref(), &error)
                        .await;
                    return;
                }
            };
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
                state.fail_provider_launch_in_lane(&started, &error).await;
                return;
            }
            state
                .owned
                .provider_run_projection
                .update(started.run.clone());
            drop(permit);
            if let Err(error) = state.authorize_current_external_command() {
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
                        state.fail_provider_launch(&started, &error).await;
                        return;
                    }
                    state.finish_provider_launch(&started, binding).await;
                }
                Ok(Err(error)) | Err(error) => {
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

    #[cfg(unix)]
    #[tokio::test]
    async fn row3110_p3_relaunch_and_launch_check_existing_run_after_hook_node_lookup() {
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-p3-race");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let hang_dir = dir.path().join("bin-hang");
        let node24_dir = dir.path().join("bin24");
        let home_dir = dir.path().join("home");
        for sub in [&hang_dir, &node24_dir, &home_dir] {
            std::fs::create_dir(sub).unwrap();
            std::fs::set_permissions(sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let compile = |folder: &std::path::Path, src_code: &str| {
            let src = folder.join("node.c");
            let bin = folder.join("node");
            std::fs::write(&src, src_code).unwrap();
            let cc = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
            let status = std::process::Command::new(cc)
                .args(["-O0", "-o"])
                .arg(&bin)
                .arg(&src)
                .status()
                .expect("cc available");
            let _ = std::fs::remove_file(&src);
            assert!(status.success());
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        compile(
            &hang_dir,
            "#include <unistd.h>\nint main(void){sleep(30);return 0;}\n",
        );
        let node24 = compile(
            &node24_dir,
            "#include <stdio.h>\nint main(void){puts(\"v24.20.2\");return 0;}\n",
        );
        let canonical24 = std::fs::canonicalize(&node24).unwrap();

        std::env::remove_var("CHARIOX_NODE_BIN");
        std::env::set_var("HOME", &home_dir);
        std::env::set_var(
            "PATH",
            std::env::join_paths([&hang_dir, &node24_dir]).unwrap(),
        );

        let worktree = crate::test_support::TestWorktree::new("r3110-p3-relaunch-race");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let agent_b = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(
                session.id(),
                "dev-stub",
            ))
            .unwrap();
        let owner_user_id = agent_b.owner_user_id().to_string();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;

        // 1. provider_relaunch_runtime: while relaunch awaits hook-node lookup (5s hang),
        //    a newer run starts for agent_a. The stale relaunch MUST re-check after lookup
        //    and skip without overwriting the newer run.
        let relaunch_req = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude",
            "default",
            "haiku",
        )
        .with_agent_id(agent_a.id())
        .with_working_directory(worktree.path().to_path_buf());
        runtime.spawn_provider_relaunch(relaunch_req, 0, Some("old-run-0".into()), 0);
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let mut newer_req = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude",
            "default",
            "haiku",
        )
        .with_agent_id(agent_a.id())
        .with_working_directory(worktree.path().to_path_buf());
        newer_req.resolved_hook_node = Some(Some(canonical24.clone()));
        let newer_started = runtime.owned.start_provider_launch(newer_req).unwrap();
        let newer_run_id = newer_started.run.id().to_string();

        // Wait past the 5s hanging node timeout so the stale relaunch completes its lookup.
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        let current_a = runtime
            .owned
            .provider_store
            .get_run_for_agent(session.id(), agent_a.id())
            .expect("agent_a must still have its newer run");
        assert_eq!(
            current_a.id(),
            newer_run_id,
            "stale provider relaunch must not overwrite a newer run started during hook-node lookup"
        );

        // 2. start_provider_launch_with_grant: while launch awaits hook-node lookup (5s hang),
        //    a reusable run starts for agent_b. The launch MUST check reuse after lookup and
        //    reuse it rather than starting a second run that ends the first. Use a distinct
        //    hanging binary so Part 1's hook-probe cooldown does not skip the 5s wait.
        let hang_dir_2 = dir.path().join("hang-bin-2");
        std::fs::create_dir_all(&hang_dir_2).unwrap();
        std::fs::set_permissions(&hang_dir_2, std::fs::Permissions::from_mode(0o755)).unwrap();
        let hang_node_2 = hang_dir_2.join("node");
        std::fs::copy(hang_dir.join("node"), &hang_node_2).unwrap();
        std::fs::set_permissions(&hang_node_2, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(
            "PATH",
            std::env::join_paths([&hang_dir_2, &node24_dir]).unwrap(),
        );
        let local_req = crate::local::LaunchProviderRunRequest {
            session_id: session.id().to_string(),
            agent_id: Some(agent_b.id().to_string()),
            adapter_key: "dev-stub".to_string(),
            provider: "claude".to_string(),
            account_profile: "default".to_string(),
            model: "haiku".to_string(),
            variant: None,
            structured_endpoint: None,
            provider_session_id: None,
            native_tui: true,
            native_checkpoint_binding: None,
        };
        let local_req_for_launch = local_req.clone();
        let rt_clone = runtime.clone();
        let launch_task = tokio::spawn(async move {
            rt_clone
                .start_provider_launch_with_grant(local_req_for_launch, owner_user_id, None)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let mut reusable_req = runtime
            .prepare_provider_launch_request_with_vault(
                runtime
                    .owned
                    .launch_provider_request_from_local_request(local_req),
                "test reusable launch",
            )
            .await
            .unwrap();
        reusable_req.resolved_hook_node = Some(Some(canonical24));
        let reusable_started = runtime.owned.start_provider_launch(reusable_req).unwrap();
        let reusable_run_id = reusable_started.run.id().to_string();

        let outcome = launch_task
            .await
            .expect("launch task joined")
            .expect("launch must succeed");
        match outcome {
            crate::runtime::state::ProviderLaunchStartOutcome::Reused(run) => {
                assert_eq!(
                    run.id(),
                    reusable_run_id,
                    "must reuse the run started during hook-node lookup"
                );
            }
            crate::runtime::state::ProviderLaunchStartOutcome::Started(started, _) => {
                panic!(
                    "expected Reused({reusable_run_id}), but started a competing run {} (previous={:?})",
                    started.run.id(),
                    started.previous_active_run_id
                );
            }
        }
    }
}
