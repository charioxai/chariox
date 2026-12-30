// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

struct TestMetaRuntimeEnv {
    root: std::path::PathBuf,
}

impl TestMetaRuntimeEnv {
    fn new(label: &str) -> Self {
        let root = crate::test_support::test_workspace_root().join(format!(
            "chariox-m23-metaagent-runtime-{label}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("test meta runtime root should be created");
        Self { root }
    }
}

impl Drop for TestMetaRuntimeEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn mark_test_agent_controlled_by_metaagent(
    app: &mut DaemonApp,
    agent_id: &str,
    metaagent_id: &str,
) {
    app.agents_mut()
        .set_parent_agent(agent_id, Some(crate::agent::AgentRef::local(metaagent_id)))
        .expect("test agent should exist");
}

fn activate_test_agent_meta_mode(
    app: &mut DaemonApp,
    agent: crate::agent::AgentInstance,
) -> crate::agent::AgentInstance {
    app.agents_mut()
        .activate_agent_meta_mode(agent.id(), None)
        .expect("test agent should enter meta mode")
}

/// The apply reply carries ids, hash and validation only. This reads the compiled
/// definition (validate with the same arguments) and the stored session next to it, so
/// tests that check what apply created keep checking it.
async fn apply_with_definition_and_session(
    router: &CommandRouter,
    session_id: &str,
    metaagent_id: &str,
    arguments: serde_json::Value,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    let applied = router
        .runtime_state
        .dispatch_meta_runtime_tool_call_for_agent(
            session_id,
            metaagent_id,
            crate::transport::runtime_tools::META_WORKFLOW_CODE_APPLY_TOOL,
            arguments.clone(),
        )
        .await
        .expect("metaagent should apply workflow-code");
    let mut payload = applied.payload.clone();
    if applied.ok {
        let body = &applied.payload["WorkflowCodeApplied"];
        assert!(
            body.get("session").is_none(),
            "apply must not echo the session"
        );
        assert!(
            body["result"].get("compile").is_none(),
            "apply must not echo the definition"
        );
        // The definition is read where it stays readable: the saved artifact, or a plain
        // validation of the inline source (the local request keeps the full result).
        let definition = if let Some(name) = arguments.get("name").and_then(|name| name.as_str()) {
            let read = router
                .runtime_state
                .dispatch_meta_runtime_tool_call_for_agent(
                    session_id,
                    metaagent_id,
                    crate::transport::runtime_tools::META_WORKFLOW_CODE_READ_TOOL,
                    serde_json::json!({ "name": name }),
                )
                .await
                .expect("metaagent should read the applied artifact");
            read.payload["WorkflowCodeArtifact"]["artifact"]["definition"].clone()
        } else {
            let (response, _) = router
                .runtime_state
                .execute_workflow_request(
                    crate::local::LocalDaemonRequest::ValidateWorkflowCode(
                        crate::local::ValidateWorkflowCodeRequest {
                            session_id: session_id.to_string(),
                            node_path: crate::workflow_code::discover_workflow_code_node_path()
                                .expect("node should be available")
                                .display()
                                .to_string(),
                            source: arguments["source"].as_str().unwrap_or_default().to_string(),
                            language: arguments
                                .get("language")
                                .and_then(|language| serde_json::from_value(language.clone()).ok()),
                            provider_rebindings: Vec::new(),
                            agent_rebindings: Vec::new(),
                        },
                    ),
                    "local".to_string(),
                    Some(metaagent_id.to_string()),
                )
                .await;
            match response.expect("inline source should validate") {
                crate::local::LocalDaemonResponse::WorkflowCodeValidated { result } => {
                    serde_json::to_value(result.definition).expect("definition should serialize")
                }
                other => panic!("unexpected validate response: {other:?}"),
            }
        };
        let snapshot = router
            .runtime_state
            .session_snapshot(session_id)
            .await
            .expect("session should exist");
        payload["WorkflowCodeApplied"]["result"]["compile"] = serde_json::json!({
            "definition": definition,
        });
        payload["WorkflowCodeApplied"]["session"] =
            serde_json::to_value(snapshot).expect("session should serialize");
    }
    crate::transport::runtime_tools::RuntimeToolResult {
        ok: applied.ok,
        payload,
    }
}

fn run_large_stack_async_test<Fut>(name: &str, test: fn() -> Fut)
where
    Fut: std::future::Future<Output = ()> + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("test runtime should build")
                .block_on(test());
        })
        .expect("test thread should spawn")
        .join()
        .expect("test thread should not panic");
}

#[tokio::test]
async fn runtime_mcp_advertises_meta_tools_only_to_metaagent_provider_runs() {
    let env = TestMetaRuntimeEnv::new("tool-visibility");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, standard_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let metaagent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("meta"))
        .expect("metaagent should spawn");
    let metaagent = activate_test_agent_meta_mode(&mut app, metaagent);
    let standard_run = launch_test_provider(
        &mut app,
        session.id(),
        standard_agent.id(),
        "dev-stub",
        "dev-stub",
        "worker-model",
    );
    let meta_run = launch_test_provider(
        &mut app,
        session.id(),
        metaagent.id(),
        "dev-stub",
        "dev-stub",
        "meta-model",
    );
    let standard_auth_token = standard_run
        .runtime_mcp_auth_token()
        .expect("standard run should expose runtime MCP auth token")
        .to_string();
    let meta_auth_token = meta_run
        .runtime_mcp_auth_token()
        .expect("meta run should expose runtime MCP auth token")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let standard_specs = router
        .runtime_state
        .runtime_tool_specs_for_auth_token(&standard_auth_token);
    assert!(
        standard_specs.iter().all(|spec| {
            spec.name != crate::transport::runtime_tools::META_SESSION_OVERVIEW_TOOL
        }),
        "standard agents must not see metaagent runtime tools"
    );

    let meta_specs = router
        .runtime_state
        .runtime_tool_specs_for_auth_token(&meta_auth_token);
    let shared_actions = [
        "chariox.device.wifi",
        "chariox.cloud_account",
        "chariox.store.list",
        "chariox.store.get",
        "chariox.store.install",
    ];
    for specs in [&standard_specs, &meta_specs] {
        for action in shared_actions {
            assert_eq!(
                specs.iter().filter(|spec| spec.name == action).count(),
                1,
                "both Room roles should discover `{action}` exactly once"
            );
        }
    }
    assert!(
        meta_specs
            .iter()
            .any(|spec| spec.name == crate::transport::runtime_tools::META_SESSION_OVERVIEW_TOOL),
        "metaagents should see the metaagent runtime MCP tools"
    );
    for workflow_code_tool in [
        crate::transport::runtime_tools::META_WORKFLOW_CODE_CREATE_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_READ_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_LIST_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_UPDATE_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_DELETE_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_VALIDATE_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_APPLY_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_RUN_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_EXPORT_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_IMPORT_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL,
    ] {
        assert!(
            meta_specs
                .iter()
                .any(|spec| spec.name == workflow_code_tool),
            "metaagents should see workflow-code runtime MCP tool `{workflow_code_tool}`"
        );
    }
    for workflow_registry_tool in [
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_LIST_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_GET_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_ADD_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_ADD_FROM_WORKFLOW_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_DELETE_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_LOAD_TOOL,
        crate::transport::runtime_tools::META_WORKFLOW_REGISTRY_RUN_TOOL,
    ] {
        assert!(
            meta_specs
                .iter()
                .any(|spec| spec.name == workflow_registry_tool),
            "metaagents should see workflow registry runtime MCP tool `{workflow_registry_tool}`"
        );
    }
    assert!(
        meta_specs
            .iter()
            .any(|spec| spec.name == crate::transport::runtime_tools::READ_ARTIFACT_TOOL),
        "metaagents should see read-only workspace context tools"
    );
    assert!(
        meta_specs
            .iter()
            .any(|spec| spec.name == crate::transport::runtime_tools::SEARCH_RECALL_TOOL),
        "metaagents should see recall tools"
    );
    assert!(
        meta_specs
            .iter()
            .any(|spec| spec.name == "chariox.environment.read"),
        "metaagents offload work to helpers and make their Environment ready with the Environment tools"
    );
    assert!(
        meta_specs
            .iter()
            .all(|spec| spec.name.starts_with("chariox.meta.")
                || spec.name.starts_with("chariox.environment.")
                || spec.name == "chariox_kernel_request"
                || shared_actions.contains(&spec.name.as_str())
                || spec.name == "chariox.vault.generate"
                || spec.name == "chariox.whats_new"
                || spec.name == "chariox.owner_view"
                || spec.name == "chariox.load_kernel_browser"
                || spec.name == "chariox.load_kernel_computer"
                || spec.name == "chariox.vault.capture_command"
                || spec.name == "chariox.vault.use_env"
                || spec.name == "chariox.privileged.run"
                || spec.name == "chariox.slices.repair"
                || spec.name == "chariox.vault.copy_for_use"
                || spec.name == "chariox.vault.capture_file"
                || spec.name == "chariox.vault.write_file"
                || spec.name == "chariox.vault.remove_capture"
                || spec.name == "chariox.agent_auth.register"
                || spec.name == "chariox.file.copy"
                || spec.name.starts_with("chariox.files.")
                || spec.name.starts_with("chariox.machines.")
                || spec.name == "chariox.kernels.enroll"
                || spec.name == "chariox.kernels.restart"
                || spec.name.starts_with("chariox.ui_")
                || spec.name.starts_with("chariox.appearance_")
                || matches!(spec.name.as_str(), "chariox.visual.show" | "chariox.visual.preview")
                || matches!(spec.name.as_str(), "chariox.store.list" | "chariox.store.get" | "chariox.store.install")
                || matches!(spec.name.as_str(), "chariox.mandate.record_resource" | "chariox.mandate.list_resources" | "chariox.mandate.revoke_resource" | "chariox.mandate.set_resource_revoke")
                || spec.name == crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL
                || spec.name == crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL
                || spec.name == crate::transport::runtime_tools::PEEK_AGENT_TOOL
                || spec.name == crate::transport::runtime_tools::READ_AGENT_ENTRY_TOOL
                || spec.name == crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL
                || spec.name == crate::transport::runtime_tools::LIST_SKILLS_TOOL
                || spec.name == crate::transport::runtime_tools::LOAD_SKILL_TOOL
                || spec.name == crate::transport::runtime_tools::MANAGE_SKILLS_TOOL
                || spec.name == crate::transport::runtime_tools::PROMOTE_AGENT_MESSAGE_TOOL
                || spec.name == crate::transport::runtime_tools::READ_ARTIFACT_TOOL
                || spec.name == crate::transport::runtime_tools::SEARCH_RECALL_TOOL
                || spec.name == crate::transport::runtime_tools::QUERY_RECALL_TOOL),
        "metaagents should only see the cached sudo interface (kernel request, Wi-Fi and Vault generation, capture and use), meta, Environment, agent collaboration, Skills, file copy to leased agents, Files on the owner's machines, machine acquisition, Store, agent peek, read-only workspace, and recall tools: {meta_specs:?}"
    );

    // Discovery lets the official harness cache the interface before sudo.
    // A meta-agent's ordinary run still has no kernel-wide sudo authority.
    let denied_kernel_request = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &meta_auth_token,
            "chariox_kernel_request",
            serde_json::json!({"request": {"ListSessions": null}}),
        )
        .await
        .expect("ordinary meta-agent kernel requests should return a structured denial");
    assert!(
        !denied_kernel_request.ok
            && denied_kernel_request
                .payload
                .get("error")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|message| message.contains("not available to agents in Meta mode"))
    );

    let denied_direct_tool = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &meta_auth_token,
            crate::transport::runtime_tools::WRITE_ARTIFACT_TOOL,
            serde_json::json!({ "path": "README.md", "content_text": "nope" }),
        )
        .await
        .expect("metaagent direct mutation tools should return structured denials");
    assert!(
        !denied_direct_tool.ok
            && denied_direct_tool
                .payload
                .get("error")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|message| message.contains("not available to agents in Meta mode")),
        "{:?}",
        denied_direct_tool.payload
    );

    let canvas_contract = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &meta_auth_token,
            crate::transport::runtime_tools::META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL,
            serde_json::json!({}),
        )
        .await
        .expect("metaagent should read workflow-code canvas contract");
    assert!(canvas_contract.ok, "{:?}", canvas_contract.payload);
    assert_eq!(
        canvas_contract
            .payload
            .pointer("/canvas_contract/coordinate_space")
            .and_then(serde_json::Value::as_str),
        Some(crate::workflow_code::WORKFLOW_CODE_CANVAS_COORDINATE_SPACE)
    );
    assert_eq!(
        canvas_contract
            .payload
            .pointer("/canvas_contract/minimum_gap")
            .and_then(serde_json::Value::as_i64),
        Some(crate::workflow_code::WORKFLOW_CODE_CANVAS_MIN_GAP)
    );

    let denied = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &standard_auth_token,
            crate::transport::runtime_tools::META_SESSION_OVERVIEW_TOOL,
            serde_json::json!({}),
        )
        .await
        .expect_err("standard agents should not be able to guess-call meta tools");
    assert!(
        denied
            .to_string()
            .contains("exactly one active provider run for an agent in Meta mode"),
        "{denied:?}"
    );
}

mod event_subscriptions;
mod events;
mod interactions;
mod overview_docs;
mod owner_context_review;
mod run_command_delegation;
mod run_command_lifecycle;
mod scoped_requests;
mod task_scope;
mod trace_projection;
mod workflow_code_crud;
mod workflow_code_patterns;
mod workflow_code_reply_size;
mod workflow_responsible;

mod agents_run;
mod authority_limit;
mod decisions;
mod first_spawn_prompt;
mod hidden_subagents;
mod kernel_ref_placement;
mod message_without_model_list;
mod parent_waits_on_children;
mod peer_spawn;
mod person_inbox_notify;
mod reach_lists;
mod remote_spawn_deadline;
mod room_admission;
mod room_create;
mod room_goal_edit;
mod room_list_waiting;
mod room_prompt_dispatch;
mod room_workflow_archive;
mod room_workflow_queued_start;
mod room_workflow_turn;
mod self_settings;
// The stand-in shell runs on a private D-Bus, which only Linux device services use.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
mod shell_notifications;
mod subtree;

mod card_outlives_turn;
mod card_state;
mod cross_room_cards;
mod phone_surface_parity;
