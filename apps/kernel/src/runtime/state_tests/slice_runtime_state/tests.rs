use super::*;

#[test]
fn save_busy_agent_error_matches_the_user_recovery_contract() {
    assert_eq!(
            busy_slice_agents_message(
                "slice.state.save",
                &["agent-1".to_string(), "agent-2".to_string()]
            ),
            "cannot save slice while agents are running; wait for them to finish or stop them: agent-1,agent-2"
        );
}

#[test]
fn relaunch_binding_comparison_ignores_only_the_parked_provider_run() {
    let captured = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-1".to_string(),
        worker_machine_id: "slice:slice-1".to_string(),
        execution_lease_id: "lease-1".to_string(),
        leased_agent_id: "leased-agent-1".to_string(),
        active_worker_provider_run_id: Some("run-before-save".to_string()),
        relay_url: Some("ws://127.0.0.1:4100".to_string()),
        relay_token: Some("test-token".to_string()),
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    };
    let mut parked = captured.clone();
    parked.active_worker_provider_run_id = None;
    assert!(same_slice_relaunch_source_binding(&parked, &captured));

    let mut changed = parked;
    changed.execution_lease_id = "different-lease".to_string();
    assert!(!same_slice_relaunch_source_binding(&changed, &captured));
}

#[tokio::test]
async fn relaunch_manifests_ignore_stale_legacy_agent_busy_state() {
    let (_app, runtime, slice, _session_id, agent_id) = slice_runtime().await;

    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "codex",
            Some("gpt-5.6-sol".to_string()),
            Some("low".to_string()),
            Some("work".to_string()),
            crate::provider::ProviderResumeState::from_codex_thread_id("thread-before-save"),
        )
        .expect("agent runtime profile should update");
    runtime
        .owned
        .agent_store
        .update_agent_config(
            &agent_id,
            Some(Some(crate::provider::AgentExecutionMode::Plan)),
            Some(Some(crate::provider::AgentPermissionLevel::Required)),
            None,
            None,
        )
        .expect("agent execution config should update");
    runtime
        .owned
        .agent_store
        .set_agent_processing(&agent_id, true)
        .expect("stale processing flag should be set");
    runtime
        .owned
        .agent_store
        .set_agent_state(&agent_id, crate::agent::AgentState::Working)
        .expect("stale working state should be set");

    let manifests = runtime
        .slice_agent_relaunch_manifests(&slice, "slice.start")
        .expect("stale legacy state should not block relaunch manifests");

    assert_eq!(manifests.len(), 1);
    assert_eq!(manifests[0].agent_id, agent_id);
    assert!(
        manifests[0].native_terminal.is_none(),
        "an agent with no provider run starts it with its next prompt"
    );
    assert_eq!(
        manifests[0].source_remote_execution.worker_machine_id,
        format!("slice:{}", slice.id)
    );
    assert_eq!(
        manifests[0].execution_mode,
        crate::provider::AgentExecutionMode::Plan
    );
    assert_eq!(
        manifests[0].permission_level,
        crate::provider::AgentPermissionLevel::Required
    );
}

#[tokio::test]
async fn relaunch_manifests_block_when_prompt_owner_has_active_prompt() {
    let (app, runtime, slice, session_id, agent_id) = slice_runtime().await;
    let worker_provider_run_id = "busy-worker-provider-run";
    let projected_provider_run_id =
        crate::provider::projected_leased_provider_run_id("leased-agent-1", worker_provider_run_id);
    runtime
        .owned
        .agent_store
        .set_remote_execution_active_worker_provider_run_id(
            &agent_id,
            Some(worker_provider_run_id.to_string()),
        )
        .expect("busy worker provider run should bind to the slice agent");
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        "codex",
        "codex",
        "work",
        "gpt-5.6-sol",
    )
    .with_agent_id(&agent_id);
    let mut projected = crate::provider::RuntimeProviderRun::new(
        &projected_provider_run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "busy-projected-codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::path::PathBuf::from("/workspace")),
            structured_endpoint: Some("http://worker.invalid".to_string()),
        },
    );
    projected.mark_running();
    runtime.owned.provider_run_projection.update(projected);
    runtime
        .owned
        .session_store
        .set_active_provider_run(&session_id, Some(projected_provider_run_id.clone()))
        .expect("busy projected provider should be active in the home session");
    sync_active_prompt(&app, &session_id, &agent_id).await;

    let error = runtime
        .slice_agent_relaunch_manifests(&slice, "slice.start")
        .expect_err("active prompt ownership should block relaunch manifests");

    match error {
        DaemonError::LocalTransport { operation, message } => {
            assert_eq!(operation, "slice.start");
            assert!(message.contains("cannot start slice while agents are running"));
            assert!(message.contains(&agent_id));
        }
        other => panic!("expected active prompt ownership error, got {other:?}"),
    }
    assert_eq!(
        runtime
            .owned
            .provider_run_projection
            .get(&projected_provider_run_id)
            .expect("busy provider projection should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
        "busy-save rejection must not stop the active provider"
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available")
            .active_provider_run_id(),
        Some(projected_provider_run_id.as_str()),
        "busy-save rejection must not clear the active provider pointer"
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .remote_execution()
            .expect("slice binding should remain available")
            .active_worker_provider_run_id
            .as_deref(),
        Some(worker_provider_run_id),
        "busy-save rejection must not clear the worker provider binding"
    );
    assert!(
        runtime
            .active_saved_state_for_slice(&slice.id)
            .expect("saved-state lookup should succeed")
            .is_none(),
        "busy-save rejection must not create partial saved state"
    );
}

#[test]
fn resumed_slice_agent_launch_must_keep_the_captured_provider_session() {
    let terminal = SliceAgentNativeTerminal {
        adapter_key: "opencode".to_string(),
        provider: "opencode".to_string(),
        account_profile: "work".to_string(),
        model: "opencode/gpt-5.6-sol".to_string(),
        variant: None,
        provider_session_id: Some("session-before-save".to_string()),
    };

    let response = |provider_session_id: Option<&str>| {
        let request = crate::provider::LaunchProviderRequest::new(
            "session-1",
            &terminal.adapter_key,
            &terminal.provider,
            &terminal.account_profile,
            &terminal.model,
        )
        .with_agent_id("agent-1")
        .with_resume_state(match provider_session_id {
            Some(provider_session_id) => {
                crate::provider::ProviderResumeState::from_opencode_session_id(provider_session_id)
            }
            None => crate::provider::ProviderResumeState::default(),
        });
        let provider_run = crate::provider::RuntimeProviderRun::new(
            "provider-run-1",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "opencode-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: Some(std::path::PathBuf::from("/workspace")),
                structured_endpoint: Some("http://worker.invalid".to_string()),
            },
        );
        crate::local::LocalDaemonResponse::ProviderRunLaunched {
            provider_run: provider_run.into(),
        }
    };

    assert!(validate_slice_agent_relaunch_response(
        "agent-1",
        &terminal,
        Some(response(Some("session-before-save")))
    )
    .is_ok());
    for result in [response(None), response(Some("different-session"))] {
        let error = validate_slice_agent_relaunch_response("agent-1", &terminal, Some(result))
            .expect_err("blank or changed provider session must not count as resumed");
        assert!(error
            .to_string()
            .contains("refusing to accept a blank or different provider thread"));
        assert!(error.to_string().contains("session-before-save"));
    }
    let error = validate_slice_agent_relaunch_response("agent-1", &terminal, None)
        .expect_err("missing provider launch response must not count as a relaunch");
    assert!(error
        .to_string()
        .contains("provider launch returned no run"));
}

#[tokio::test]
async fn a_parked_native_terminal_relaunches_with_its_projected_provider_selection() {
    let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "codex",
            Some("gpt-5.6-sol".to_string()),
            Some("high".to_string()),
            Some("work".to_string()),
            crate::provider::ProviderResumeState::from_codex_thread_id("thread-projected"),
        )
        .expect("projected provider selection should persist on the agent");
    runtime
        .owned
        .agent_store
        .update_agent_config(
            &agent_id,
            Some(Some(crate::provider::AgentExecutionMode::Plan)),
            Some(Some(crate::provider::AgentPermissionLevel::Required)),
            None,
            None,
        )
        .expect("agent execution config should update");
    let worker_provider_run_id = "worker-provider-run";
    let projected_provider_run_id =
        crate::provider::projected_leased_provider_run_id("leased-agent-1", worker_provider_run_id);
    runtime
        .owned
        .agent_store
        .set_remote_execution_active_worker_provider_run_id(
            &agent_id,
            Some(worker_provider_run_id.to_string()),
        )
        .expect("worker provider run should bind to the slice agent");
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        "codex",
        "codex",
        "work",
        "gpt-5.6-sol",
    )
    .with_agent_id(&agent_id)
    .with_variant(Some("high".to_string()))
    .with_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
        "thread-projected",
    ))
    .with_execution_mode(crate::provider::AgentExecutionMode::Plan)
    .with_permission_level(crate::provider::AgentPermissionLevel::Required)
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let mut projected = crate::provider::RuntimeProviderRun::new(
        &projected_provider_run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "projected-codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::path::PathBuf::from("/workspace")),
            structured_endpoint: Some("http://old-worker.invalid".to_string()),
        },
    );
    projected.mark_running();
    runtime.owned.provider_run_projection.update(projected);
    runtime
        .owned
        .session_store
        .set_active_provider_run(&session_id, Some(projected_provider_run_id.clone()))
        .expect("projected provider should be active in the home session");

    let manifests = runtime
        .slice_agent_relaunch_manifests(&slice, "slice.state.save")
        .expect("active projected provider should be captured");
    assert_eq!(manifests.len(), 1);
    let manifest = &manifests[0];
    let terminal = manifest
        .native_terminal
        .as_ref()
        .expect("a running native terminal relaunches with the restarted slice");
    assert_eq!(terminal.adapter_key, "codex");
    assert_eq!(terminal.provider, "codex");
    assert_eq!(terminal.account_profile, "work");
    assert_eq!(terminal.model, "gpt-5.6-sol");
    assert_eq!(terminal.variant.as_deref(), Some("high"));
    assert_eq!(
        terminal.provider_session_id.as_deref(),
        Some("thread-projected")
    );
    assert_eq!(
        manifest.existing_provider_run_id.as_deref(),
        Some(projected_provider_run_id.as_str())
    );
    assert_eq!(
        manifest.execution_mode,
        crate::provider::AgentExecutionMode::Plan
    );
    assert_eq!(
        manifest.permission_level,
        crate::provider::AgentPermissionLevel::Required
    );
    runtime
        .park_slice_agent_provider_runs(&manifests)
        .await
        .expect("projected provider should park for slice shutdown");
    assert_eq!(
        runtime
            .owned
            .provider_run_projection
            .get(&projected_provider_run_id)
            .expect("projected provider run should remain queryable")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available")
            .active_provider_run_id(),
        None
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .remote_execution()
            .expect("slice binding should remain available")
            .active_worker_provider_run_id,
        None
    );
    let recaptured = runtime
        .slice_agent_relaunch_manifests(&slice, "slice.start")
        .expect("a parked slice agent should still rebind on start");

    assert_eq!(recaptured.len(), 1);
    assert_eq!(recaptured[0].agent_id, agent_id);
    assert!(
        recaptured[0].native_terminal.is_none(),
        "no provider runs once parked: the next prompt or native client starts it"
    );
}

#[tokio::test]
async fn stopped_slice_reconciliation_uses_canonical_session_without_projection() {
    let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
    runtime
        .owned
        .agent_store
        .bind_remote_execution(
            &agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "previous-worker-kernel".to_string(),
                worker_machine_id: "slice:previous-worker".to_string(),
                execution_lease_id: "previous-lease".to_string(),
                leased_agent_id: "previous-leased-agent".to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("remote execution should bind");
    runtime.owned.session_projection.remove(&session_id);

    let reconciled = runtime
        .reconcile_slice_agent_attachments(&slice)
        .await
        .expect("stopped slice attachments should reconcile");

    assert_eq!(reconciled.agent_ids, vec![agent_id]);
}

#[tokio::test]
async fn slice_reconciliation_restores_missing_canonical_remote_attachment() {
    let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
    runtime
        .owned
        .agent_store
        .bind_remote_execution(
            &agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel-1".to_string(),
                worker_machine_id: format!("slice:{}", slice.id),
                execution_lease_id: "lease-1".to_string(),
                leased_agent_id: "leased-agent-1".to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("remote execution should bind");
    let detached = runtime
        .owned
        .slice_store
        .detach_agent(&slice.id, &agent_id, 3)
        .expect("attachment should detach for the regression setup");
    runtime.owned.session_projection.remove(&session_id);

    let reconciled = runtime
        .reconcile_slice_agent_attachments(&detached)
        .await
        .expect("missing canonical attachment should reconcile");

    assert_eq!(reconciled.session_ids, vec![session_id]);
    assert_eq!(reconciled.agent_ids, vec![agent_id]);
}

#[tokio::test]
async fn slice_reconciliation_removes_stale_nonexistent_attachment() {
    let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
    let with_stale_attachment = runtime
        .owned
        .slice_store
        .attach_agents(
            vec![crate::slice::SliceAgentAttachment {
                slice_ref: slice.id.clone(),
                session_id: "missing-session".to_string(),
                agent_id: "missing-agent".to_string(),
            }],
            3,
        )
        .expect("stale fixture attachment should be recorded")
        .into_iter()
        .next()
        .expect("updated slice should be returned");
    assert!(with_stale_attachment
        .agent_ids
        .iter()
        .any(|id| id == "missing-agent"));

    let reconciled = runtime
        .reconcile_slice_agent_attachments(&with_stale_attachment)
        .await
        .expect("stale slice attachment should reconcile");

    assert_eq!(reconciled.session_ids, vec![session_id]);
    assert_eq!(reconciled.agent_ids, vec![agent_id]);
}

#[tokio::test]
async fn empty_slice_development_has_a_broker_safe_workspace_and_preserves_edits() {
    use std::fs;
    use std::io::Write;
    use std::process::Stdio;

    const ISOLATED: &str = "CHARIOX_TEST_EMPTY_SLICE_ISOLATED";
    if std::env::var_os(ISOLATED).is_none() {
        // Managed provider children inherit a slice root that takes precedence over
        // config. Isolate this test without mutating the parallel test process.
        let result = crate::process_spawn::command(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "runtime::state::slice_runtime_state::tests::empty_slice_development_has_a_broker_safe_workspace_and_preserves_edits",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(ISOLATED, "1")
                .env_remove("CHARIOX_SLICE_ROOT")
                .output()
                .unwrap();
        assert!(
            result.status.success(),
            "isolated regression failed:\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "chariox-empty-slice-regression-{}",
        rand::random::<u64>()
    )));
    fs::create_dir_all(&scratch.0).unwrap();
    let root = fs::canonicalize(&scratch.0).unwrap();
    let share = root.join("share");
    let source = root.join("home/state/managed-context-empty-workspaces/context/workspace");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&share).unwrap();
    fs::write(source.join("parent-only.txt"), "do not copy or modify").unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    config.user_config.slices.root = Some(share.join("slices").display().to_string());
    assert_eq!(config.slice_root(), share.join("slices"));
    config = config.with_session_history_root(root.join("history"));
    config.user_config.history.operational.path =
        Some(root.join("operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let runtime = owned_runtime_state(&app).await;
    let created = runtime
        .create_slice(crate::local::CreateSliceRequest {
            source_slice_ref: None,
            name: "empty-regression".into(),
            backend: crate::slice::SliceBackendKind::LocalDocker,
            os: "linux".into(),
            display_mode: crate::slice::SliceDisplayMode::Headed,
            display_backend: crate::slice::SliceDisplayBackend::Selkies,
            workspace_id: Some(source.display().to_string()),
            worktree_id: Some(source.display().to_string()),
            workspace_mount: Some(source.display().to_string()),
            development: Some(
                crate::managed_context::package::ManagedContextDevelopmentSelection::Empty,
            ),
            worker_kernel_ref: None,
            display_url: None,
            provider_auth: Vec::new(),
            from_saved_state: None,
            base: Some(crate::local::SliceCreateBase::Clean),
        })
        .await
        .unwrap();
    let materialized = runtime
        .materialize_slice_development_context(&created)
        .unwrap();
    let workspace = std::path::Path::new(materialized.workspace_mount.as_ref().unwrap());
    let owner = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        [vec![4], vec![1; 64]].concat(),
    );
    let request = serde_json::json!({
        "kind": "provisioner", "action": "provision", "files": [],
        "environment": {
            "CHARIOX_SLICE_NAME": format!("chariox-{}", created.id),
            "CHARIOX_SLICE_ID": created.id,
            "CHARIOX_SLICE_HOME_VOLUME": "chariox-slice-regression-home",
            "CHARIOX_SLICE_OWNER_PUBLIC_KEY": owner,
            "CHARIOX_SLICE_WORKSPACE": workspace,
        }
    });
    let mut broker = crate::process_spawn::command("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../slice-linux-docker/managed-docker-broker.mjs"
        ))
        .arg("--validate-request")
        .env("CHARIOX_SLICE_DOCKER_SHARE_ROOT", &share)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    broker
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let result = broker.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(workspace.starts_with(&share));
    assert!(!workspace.join("parent-only.txt").exists());
    fs::write(workspace.join("edited.txt"), "keep after restart").unwrap();
    let recovered = runtime
        .materialize_slice_development_context(&materialized)
        .unwrap();
    assert_eq!(recovered.workspace_mount, materialized.workspace_mount);
    assert_eq!(
        fs::read_to_string(workspace.join("edited.txt")).unwrap(),
        "keep after restart"
    );
    runtime
        .cleanup_slice_development_context(&recovered)
        .unwrap();
    assert!(!workspace.exists());
    assert_eq!(
        fs::read_to_string(source.join("parent-only.txt")).unwrap(),
        "do not copy or modify"
    );
}

pub(super) async fn slice_runtime() -> (
    Arc<Mutex<DaemonApp>>,
    KernelRuntimeState,
    crate::slice::SliceRecord,
    String,
    String,
) {
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace-1",
            "worktree-1",
        ))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let slice = app
        .slices()
        .create(
            "owner-kernel-1",
            "owner-machine-1",
            crate::slice::CreateSliceInput {
                source_slice_ref: None,
                name: "slice-1".to_string(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: crate::slice::SliceDisplayMode::Headless,
                display_backend: Default::default(),
                workspace_id: Some("workspace-1".to_string()),
                worktree_id: Some("worktree-1".to_string()),
                workspace_mount: None,
                development: None,
                worker_kernel_ref: Some("worker-kernel-1".to_string()),
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                now_ms: 1,
            },
        )
        .expect("slice should be created");
    let slice = app
        .slices()
        .attach_agent(&slice.id, &session_id, &agent_id, 2)
        .expect("agent should attach to slice");
    app.agents_mut()
        .bind_remote_execution(
            &agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel-1".to_string(),
                worker_machine_id: format!("slice:{}", slice.id),
                execution_lease_id: "lease-1".to_string(),
                leased_agent_id: "leased-agent-1".to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("slice agent should bind to its worker");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    (app, runtime, slice, session_id, agent_id)
}

async fn sync_active_prompt(app: &Arc<Mutex<DaemonApp>>, session_id: &str, agent_id: &str) {
    let prompt = crate::session::PromptQueueItem::new(
        "active-prompt",
        "attachment-1",
        agent_id,
        "active prompt",
        crate::session::PromptStatus::Running,
    );
    app.lock()
        .await
        .prompt_owner_sync_external_active_prompt(session_id, agent_id, Some(prompt))
        .expect("active prompt should sync");
}

#[tokio::test]
async fn slice_development_defaults_to_the_projects_primary_workspace() {
    let root = std::env::temp_dir().join(format!(
        "chariox-slice-project-selection-{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let primary = root.join("primary");
    let supporting = root.join("supporting");
    for repository in [&primary, &supporting] {
        std::fs::create_dir_all(repository).unwrap();
        let status = crate::process_spawn::command("git")
            .args(["init", "-q"])
            .current_dir(repository)
            .status()
            .unwrap();
        assert!(status.success());
        // Source-project selection requires a registered, committed worktree.
        let status = crate::process_spawn::command("git")
            .args([
                "-c",
                "user.name=MP fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "--allow-empty",
                "-m",
                "initial fixture",
            ])
            .current_dir(repository)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    config = config.with_session_history_root(root.join("history"));
    config.user_config.history.operational.path =
        Some(root.join("operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let runtime = owned_runtime_state(&app).await;
    let primary = primary.display().to_string();
    let supporting = supporting.display().to_string();
    let mut project = crate::session::RuntimeProject::new(
        "project-1",
        crate::session::DEFAULT_LOCAL_USER_ID,
        &primary,
        "Imported",
        crate::session::RuntimeProjectKind::Named,
    );
    project.replace_workspace_ids(vec![primary.clone(), supporting.clone()]);
    runtime.owned.session_store.restore_projects(vec![project]);

    let (selection, workspace, worktree) = runtime
        .slice_development_selection_for_project("project-1", None, None)
        .expect("default to the primary Workspace");
    assert_eq!(
        (workspace.as_str(), worktree.as_str()),
        (primary.as_str(), primary.as_str())
    );
    let (_, repositories) = selection
        .single_source_project()
        .expect("source-project selection expected");
    assert_eq!(repositories.len(), 2);
    assert_eq!(
        repositories[0].worktree_id.as_deref(),
        Some(primary.as_str())
    );
    assert_eq!(repositories[1].workspace_id, supporting);
    assert_eq!(repositories[1].worktree_id, None);

    let (_, workspace, worktree) = runtime
        .slice_development_selection_for_project("project-1", Some(&supporting), None)
        .expect("a supporting Workspace can be primary for the slice");
    assert_eq!((workspace, worktree), (supporting.clone(), supporting));
    let source = runtime
        .slice_development_selection_for_project("project-1", Some("/source/kernel/repo"), None)
        .expect_err("a source-kernel path is not a Workspace here");
    assert!(source.to_string().contains("does not include Workspace"));
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) async fn owned_runtime_state(app: &Arc<Mutex<DaemonApp>>) -> KernelRuntimeState {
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
