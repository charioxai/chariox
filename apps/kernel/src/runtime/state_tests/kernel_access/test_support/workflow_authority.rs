// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::session_authority::external_command;
use super::*;
use crate::runtime::workflow_actor::WorkflowRuntime;
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};
use tokio::time::timeout;

// MP-08 / MP-10 / MP-11: these independent test kernels share the process's
// two-job compiler admission. Isolate fixtures, retaining each revocation race.
static WORKFLOW_COMPILER_CASES: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn revoked_workflow_cases() {
    {
        eprintln!("case: kernel_access_workflow_apply_rechecks_app_wait");
        revoked_workflow(false, false).await;
    }
    {
        eprintln!("case: kernel_access_workflow_run_rechecks_app_wait");
        revoked_workflow(true, false).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoked_workflow_compiler_cases() {
    {
        eprintln!("case: kernel_access_workflow_apply_rechecks_compiler_wait");
        revoked_workflow(false, true).await;
    }
    {
        eprintln!("case: kernel_access_workflow_run_rechecks_compiler_wait");
        revoked_workflow(true, true).await;
    }
}

async fn revoked_workflow(run: bool, compiler_wait: bool) {
    let _compiler_case = WORKFLOW_COMPILER_CASES.lock().await;
    let worktree = crate::test_support::TestWorktree::new("access-workflow-source");
    let root = crate::test_support::TestWorktree::new("access-workflow-state");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let artifact_root = config.workflow_code_artifact_root();
    let mut daemon = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let (session, meta) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(worktree.session_request())
        .unwrap();
    if run {
        daemon
            .agents_mut()
            .activate_agent_meta_mode(meta.id(), None)
            .unwrap();
        daemon
            .sessions_mut()
            .start_or_update_metaagent_task(session.id(), meta.id(), "hold workflow invocation")
            .unwrap();
    }
    let app = Arc::new(Mutex::new(daemon));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app.clone(), 32);
    let mut state = router.runtime_state();
    let probe = Arc::new(Notify::new());
    state.observe_app_lock_wait_for_test(probe.clone());
    let runtime = WorkflowRuntime::new(
        state.clone(),
        state.owned.session_projection.clone(),
        state.owned.agent_runtime_projection.clone(),
    );
    let grant = state.insert_access_grant_for_test(session.id());
    // Unique per test: concurrent tests compile the same workflow.
    let gate_marker = format!("// compiler gate {}", root.path().display());
    let source = gate_marker.clone()
        + r#"
workflow.define({ alias: "external-authority" })
const worker = workflow.node({ handle: "worker", agent: workflow.newAgent({ alias: "generated", provider: "dev-stub", model: "default" }), instructions: "Finish.", canCompleteWorkflowRun: true })
workflow.endpoint(worker, { handle: "entry", alias: "entry" })
"#;
    // The kernel ignores caller node paths, so hold the compilation in-process.
    let (compile_started, compile_release) = if compiler_wait {
        let (started, release) = crate::workflow_code::compile_gate_for_test::install(&gate_marker);
        (Some(started), Some(release))
    } else {
        (None, None)
    };
    let node_path = "node".to_string();
    let request = if run {
        LocalDaemonRequest::RunWorkflowCode(crate::local::RunWorkflowCodeRequest {
            session_id: session.id().into(),
            node_path: node_path.clone(),
            source,
            language: None,
            provider_rebindings: vec![],
            agent_rebindings: vec![],
            endpoint: Some("entry".into()),
            queue_ref: None,
            prompt: "run after Meta".into(),
        })
    } else {
        LocalDaemonRequest::ApplyWorkflowCode(crate::local::ApplyWorkflowCodeRequest {
            session_id: session.id().into(),
            node_path: node_path.clone(),
            source,
            language: None,
            provider_rebindings: vec![],
            agent_rebindings: vec![],
        })
    };
    let before = state.session_snapshot(session.id()).await.unwrap();
    let registry = crate::workflow_code::WorkflowCodeArtifactRegistry::new(vec![artifact_root]);
    let artifacts = registry.list().unwrap();
    let guard = if compiler_wait {
        None
    } else {
        Some(app.lock().await)
    };
    let pending = tokio::spawn({
        let runtime = runtime.clone();
        let request = request.clone();
        let command = external_command(&request, &grant);
        async move { runtime.dispatch_workflow_command(command, request).await }
    });
    if let Some(started) = compile_started {
        timeout(Duration::from_secs(5), started)
            .await
            .unwrap()
            .unwrap();
    } else {
        timeout(Duration::from_secs(3), probe.notified())
            .await
            .unwrap();
    }
    state
        .revoke_kernel_access(None, Some(&grant), "explicit_revoke")
        .unwrap();
    drop(guard);
    if let Some(release) = compile_release {
        release.send(()).unwrap();
    }
    let result = timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    let unchanged = state.session_snapshot(session.id()).await.unwrap();
    assert_eq!(
        unchanged.workflows().len(),
        before.workflows().len(),
        "revoked workflow created a definition"
    );
    assert_eq!(
        unchanged.agents().len(),
        before.agents().len(),
        "revoked workflow created an agent"
    );
    assert!(
        unchanged == before,
        "revoked workflow changed session/agents/runs"
    );
    assert_eq!(
        registry.list().unwrap(),
        artifacts,
        "revoked workflow saved an artifact"
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("grant revoked or expired"));
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "terminal-workflow-control",
        None,
        None,
        &request,
    );
    let response = runtime
        .dispatch_workflow_command(command, request)
        .await
        .unwrap();
    assert!(if run {
        matches!(response, LocalDaemonResponse::WorkflowCodeRun { .. })
    } else {
        matches!(response, LocalDaemonResponse::WorkflowCodeApplied { .. })
    });
    let after = state.session_snapshot(session.id()).await.unwrap();
    assert_eq!(after.workflows().len(), before.workflows().len() + 1);
    assert_eq!(after.agents().len(), before.agents().len() + 1);
    if run {
        assert_eq!(after.workflow_queued_prompts().len(), 1);
    } else {
        assert_eq!(registry.list().unwrap().len(), artifacts.len() + 1);
    }
}

#[tokio::test]
async fn kernel_access_artifact_registry_authorizes_all_local_sources() {
    let _compiler_case = WORKFLOW_COMPILER_CASES.lock().await;
    let worktree = crate::test_support::TestWorktree::new("access-artifact-source");
    let root = crate::test_support::TestWorktree::new("access-artifact-state");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let artifact_root = config.workflow_code_artifact_root();
    let mut daemon = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let (allowed, _) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(worktree.session_request())
        .unwrap();
    let (other, _) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(worktree.session_request())
        .unwrap();
    let app = Arc::new(Mutex::new(daemon));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app, 32);
    let state = router.runtime_state();
    let runtime = WorkflowRuntime::new(
        state.clone(),
        state.owned.session_projection.clone(),
        state.owned.agent_runtime_projection.clone(),
    );
    let source = "workflow.define({alias: 'private-source'})\nconst n = workflow.node({handle: 'n', agent: workflow.newAgent({provider: 'dev-stub', model: 'default'}), instructions: 'Finish.', canCompleteWorkflowRun: true})\nworkflow.endpoint(n, {handle: 'entry'})".to_string();
    let request = LocalDaemonRequest::ApplyWorkflowCode(crate::local::ApplyWorkflowCodeRequest {
        session_id: other.id().into(),
        node_path: "node".into(),
        source: source.clone(),
        language: None,
        provider_rebindings: vec![],
        agent_rebindings: vec![],
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "terminal-save-private-source",
        None,
        None,
        &request,
    );
    runtime
        .dispatch_workflow_command(command, request)
        .await
        .unwrap();
    let registry = crate::workflow_code::WorkflowCodeArtifactRegistry::new(vec![artifact_root]);
    let artifacts = registry.list().unwrap();
    assert_eq!(artifacts.len(), 1);
    let name = artifacts[0].name.clone();
    let grant = state.insert_access_grant_for_test(allowed.id());
    let requests = vec![
        LocalDaemonRequest::GetWorkflowCodeArtifact(crate::local::GetWorkflowCodeArtifactRequest {
            session_id: allowed.id().into(),
            name: name.clone(),
        }),
        LocalDaemonRequest::ListWorkflowCodeArtifacts(
            crate::local::ListWorkflowCodeArtifactsRequest {
                session_id: allowed.id().into(),
            },
        ),
        LocalDaemonRequest::UpdateWorkflowCodeArtifact(
            crate::local::UpdateWorkflowCodeArtifactRequest {
                session_id: allowed.id().into(),
                name: name.clone(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                node_path: "node".into(),
                source: source.clone(),
            },
        ),
        LocalDaemonRequest::CreateWorkflowCodeArtifact(
            crate::local::CreateWorkflowCodeArtifactRequest {
                session_id: allowed.id().into(),
                name: name.clone(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                node_path: "node".into(),
                source,
            },
        ),
        LocalDaemonRequest::DeleteWorkflowCodeArtifact(
            crate::local::DeleteWorkflowCodeArtifactRequest {
                session_id: allowed.id().into(),
                name: name.clone(),
            },
        ),
        LocalDaemonRequest::ExportWorkflowCodeArtifact(
            crate::local::ExportWorkflowCodeArtifactRequest {
                session_id: allowed.id().into(),
                name: name.clone(),
            },
        ),
        LocalDaemonRequest::ExportWorkflowCodePackage(
            crate::local::ExportWorkflowCodePackageRequest {
                session_id: allowed.id().into(),
                name: name.clone(),
                target: None,
                agent_mode: Default::default(),
            },
        ),
        LocalDaemonRequest::ExportWorkflowCodeSource(
            crate::local::ExportWorkflowCodeSourceRequest {
                session_id: allowed.id().into(),
                target: crate::local::WorkflowCodeSourceExportTarget::Artifact {
                    name: name.clone(),
                },
                format: Default::default(),
                agent_mode: Default::default(),
            },
        ),
    ];
    for request in requests {
        assert!(state.authorize_external_request(&grant, &request).is_ok());
    }
    let request =
        LocalDaemonRequest::GetWorkflowCodeArtifact(crate::local::GetWorkflowCodeArtifactRequest {
            session_id: other.id().into(),
            name,
        });
    let command = external_command(&request, &grant);
    assert!(matches!(
        runtime
            .dispatch_workflow_command(command, request)
            .await
            .unwrap(),
        LocalDaemonResponse::WorkflowCodeArtifact { .. }
    ));
}

#[tokio::test]
async fn row_2527_workflow_gate_filters_manual_entries_without_a_module_upload() {
    use crate::durable_state::workflow_gate::Disposition;
    let _compiler_case = WORKFLOW_COMPILER_CASES.lock().await;
    let worktree = crate::test_support::TestWorktree::new("inline-gate-source");
    let root = crate::test_support::TestWorktree::new("inline-gate-state");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let mut daemon = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(worktree.session_request())
        .unwrap();
    let app = Arc::new(Mutex::new(daemon));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app, 32);
    let state = router.runtime_state();
    let runtime = WorkflowRuntime::new(
        state.clone(),
        state.owned.session_projection.clone(),
        state.owned.agent_runtime_projection.clone(),
    );
    for (kind, expected) in [
        ("schedule", Disposition::Dropped),
        ("manual", Disposition::Queued),
    ] {
        let source = r#"
          workflow.define({alias: 'only-KIND', gate: {when: {kind: 'KIND'}}})
          const node = workflow.node({handle: 'n', agent: workflow.newAgent({provider: 'dev-stub', model: 'default'}), instructions: 'Finish.', canCompleteWorkflowRun: true})
          workflow.endpoint(node, {handle: 'entry', alias: 'start'})
        "#.replace("KIND", kind);
        let request =
            LocalDaemonRequest::ApplyWorkflowCode(crate::local::ApplyWorkflowCodeRequest {
                session_id: session.id().into(),
                node_path: "node".into(),
                source,
                language: None,
                provider_rebindings: vec![],
                agent_rebindings: vec![],
            });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "apply-inline-gate",
            None,
            None,
            &request,
        );
        runtime
            .dispatch_workflow_command(command, request)
            .await
            .expect("apply a declarative gate without put_module");
        let (response, _) = state
            .execute_workflow_invoke_endpoint_request(
                crate::local::InvokeWorkflowEndpointRequest {
                    session_id: session.id().into(),
                    workflow_ref: format!("only-{kind}"),
                    endpoint_ref: "start".into(),
                    prompt: Some("review the change".into()),
                    queue_ref: None,
                    publication_invocation: None,
                },
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
            )
            .await;
        let LocalDaemonResponse::WorkflowEntryAccepted { entry } = response.unwrap() else {
            panic!("expected gated admission");
        };
        state.owned.pump_workflow_gates();
        let result = state
            .owned
            .durable_state_store
            .gate_entry(session.owner_user_id(), &entry.entry_id)
            .unwrap();
        assert_eq!(result.disposition, expected, "{result:?}");
    }
}
