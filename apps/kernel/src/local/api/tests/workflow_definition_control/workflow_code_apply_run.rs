use super::*;

#[test]
fn local_request_api_queues_workflow_code_run_behind_active_meta_task() {
    let Some(node_path) = find_node_for_workflow_code_local_api_test() else {
        eprintln!("skipping workflow-code local API test because node is not available");
        return;
    };
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request("workspace-meta-queue"),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    harness.with_app_mut(|app| {
        app.agents_mut()
            .activate_agent_meta_mode(agent.id(), None)
            .expect("agent should enter meta mode");
        app.sessions_mut()
            .start_or_update_metaagent_task(session.id(), agent.id(), "finish the active task")
            .expect("meta task should start");
    });
    let source = format!(
        r#"
workflow.define({{ alias: "queued_behind_meta" }})
const worker = workflow.node({{
  handle: "worker",
  agent: workflow.existingAgent("{}"),
  instructions: "Complete the queued task.",
  canCompleteWorkflowRun: true
}})
workflow.endpoint(worker, {{ handle: "entry", alias: "entry" }})
"#,
        agent.id()
    );

    let response = harness
        .dispatch(LocalDaemonRequest::RunWorkflowCode(
            crate::local::RunWorkflowCodeRequest {
                session_id: session.id().to_string(),
                node_path: node_path.display().to_string(),
                source,
                language: None,
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
                endpoint: Some("entry".to_string()),
                queue_ref: None,
                prompt: "run after Meta".to_string(),
            },
        ))
        .expect("workflow-code run should enqueue behind active Meta");

    let LocalDaemonResponse::WorkflowCodeRun {
        result,
        session: queued_session,
    } = response
    else {
        panic!("unexpected local response");
    };
    let crate::workflow_code::WorkflowCodeRunInvocation::Enqueued { queued_prompt, .. } =
        result.invocation
    else {
        panic!("workflow-code run should be enqueued");
    };
    assert_eq!(queued_prompt.prompt(), Some("run after Meta"));
    assert_eq!(queued_session.workflow_queued_prompts().len(), 1);
    assert!(queued_session.has_active_metaagent_task());
    assert!(queued_session.workflow_runs().is_empty());
}

#[test]
fn local_request_api_validates_and_applies_workflow_code() {
    let Some(node_path) = find_node_for_workflow_code_local_api_test() else {
        eprintln!("skipping workflow-code local API test because node is not available");
        return;
    };
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request("workspace-workflow-code"),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let source = r#"
workflow.define({
  alias: "scripted_flow",
  flushAgentContextBeforeRun: true,
  maxConcurrent: 8
})
const planner = workflow.node({
  handle: "planner",
  agent: workflow.newAgent({ alias: "planner", provider: "dev-stub", model: "default" }),
  instructions: "Plan the task and produce a concise answer.",
  canCompleteWorkflowRun: true,
  canvas: { x: 20, y: 40 }
})
workflow.endpoint(planner, { handle: "entry", alias: "entry" })
"#;

    let validated = harness
        .dispatch(LocalDaemonRequest::ValidateWorkflowCode(
            crate::local::ValidateWorkflowCodeRequest {
                session_id: session.id().to_string(),
                node_path: node_path.display().to_string(),
                source: source.to_string(),
                language: None,
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
            },
        ))
        .expect("workflow-code should validate");
    match validated {
        LocalDaemonResponse::WorkflowCodeValidated { result } => {
            assert!(result.validation.ok, "{:?}", result.validation.diagnostics);
            assert_eq!(
                result.definition.workflow.alias.as_deref(),
                Some("scripted_flow")
            );
        }
        _ => panic!("unexpected local response"),
    }
    let listed = harness
        .dispatch(LocalDaemonRequest::ListWorkflows(ListWorkflowsRequest {
            session_id: session.id().to_string(),
            include_archived: false,
        }))
        .expect("workflow list should succeed");
    match listed {
        LocalDaemonResponse::WorkflowsListed { workflows } => assert!(workflows.is_empty()),
        _ => panic!("unexpected local response"),
    }

    let applied = harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowCode(
            crate::local::ApplyWorkflowCodeRequest {
                session_id: session.id().to_string(),
                node_path: node_path.display().to_string(),
                source: source.to_string(),
                language: None,
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
            },
        ))
        .expect("workflow-code should apply");
    match applied {
        LocalDaemonResponse::WorkflowCodeApplied { result, session } => {
            assert!(result.compile.validation.ok);
            assert_eq!(result.apply.node_ids.len(), 1);
            assert_eq!(result.apply.agent_ids.len(), 1);
            assert!(session
                .workflows()
                .iter()
                .any(|workflow| workflow.id() == result.apply.workflow_id));
        }
        _ => panic!("unexpected local response"),
    }
}

#[test]
fn local_request_api_runs_workflow_code_with_generated_agent() {
    let Some(node_path) = find_node_for_workflow_code_local_api_test() else {
        eprintln!("skipping workflow-code run local API test because node is not available");
        return;
    };
    let workspace_root = std::env::temp_dir().join(format!(
        "chariox-workflow-code-run-{}",
        crate::session::unix_epoch_ms()
    ));
    let worktree_root = workspace_root.join("worktree");
    // Provider launch requires the session worktree itself to exist.
    std::fs::create_dir_all(&worktree_root).expect("temporary worktree should be created");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                workspace_root.display().to_string(),
                worktree_root.display().to_string(),
            ),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let source = r#"
const finalOutput = workflow.schema({
  handle: "final",
  alias: "Final",
  schema: {
    type: "object",
    required: ["value"],
    properties: {
      value: { type: "number" }
    },
    additionalProperties: false
  }
})
const progressOutput = workflow.schema({
  handle: "progress",
  alias: "Progress",
  schema: {
    type: "object",
    required: ["event", "status"],
    properties: {
      event: { type: "string" },
      status: { type: "string" }
    },
    additionalProperties: false
  }
})
workflow.define({
  alias: "scripted_run_flow",
  prompt: "Use the workflow-code default invocation prompt.",
  maxConcurrent: 4,
  runOutputSchema: finalOutput
})
const planner = workflow.node({
  handle: "planner",
  agent: workflow.newAgent({ alias: "run-planner", provider: "dev-stub", model: "default" }),
  publicLabel: "Planner",
  instructions: "Submit schema-valid intermediate progress and complete the workflow run with final JSON.",
  canCompleteWorkflowRun: true,
  canEmitIntermediateRunOutput: true,
  intermediateOutputSchema: progressOutput,
  maxTurns: 2,
  canvas: { x: 24, y: 48 }
})
workflow.queue({
  handle: "fast_lane",
  alias: "urgent",
  priority: 9,
  enabled: true
})
workflow.endpoint(planner, { handle: "entry", alias: "entry" })
"#;

    let response = harness
        .dispatch(LocalDaemonRequest::RunWorkflowCode(
            crate::local::RunWorkflowCodeRequest {
                session_id: session.id().to_string(),
                node_path: node_path.display().to_string(),
                source: source.to_string(),
                language: None,
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
                endpoint: Some("entry".to_string()),
                queue_ref: Some("fast_lane".to_string()),
                prompt: String::new(),
            },
        ))
        .expect("workflow-code should apply and run");

    let LocalDaemonResponse::WorkflowCodeRun {
        result,
        session: run_session,
    } = response
    else {
        panic!("unexpected local response");
    };
    assert!(
        result.apply.compile.validation.ok,
        "{:?}",
        result.apply.compile.validation.diagnostics
    );
    assert_eq!(
        result.apply.compile.definition.workflow.alias.as_deref(),
        Some("scripted_run_flow")
    );
    assert_eq!(result.apply.apply.schema_refs.len(), 2);
    assert_eq!(result.apply.apply.node_ids.len(), 1);
    assert_eq!(result.apply.apply.agent_ids.len(), 1);
    assert_eq!(result.apply.apply.endpoint_ids.len(), 1);
    assert!(result.apply.apply.canvas_layout_applied);
    assert!(run_session
        .agents()
        .iter()
        .any(|agent| agent.alias() == Some("run-planner")
            && agent.provider() == "dev-stub"
            && agent.model() == Some("default")
            && Some(agent.id())
                == result
                    .apply
                    .apply
                    .agent_ids
                    .get("planner")
                    .map(String::as_str)));
    let workflow = run_session
        .workflows()
        .iter()
        .find(|workflow| workflow.id() == result.apply.apply.workflow_id)
        .expect("generated workflow should be in returned session");
    assert_eq!(workflow.alias(), Some("scripted_run_flow"));
    assert_eq!(workflow.schemas().len(), 2);
    assert_eq!(
        workflow.run_output_schema_ref(),
        result
            .apply
            .apply
            .schema_refs
            .get("final")
            .map(String::as_str)
    );
    let planner_node_id = result
        .apply
        .apply
        .node_ids
        .get("planner")
        .expect("planner node id should be reported");
    let planner_node = workflow
        .nodes()
        .iter()
        .find(|node| node.id() == planner_node_id)
        .expect("planner node should be materialized");
    assert!(planner_node.can_emit_intermediate_run_output());
    assert_eq!(
        planner_node.intermediate_output_schema_ref(),
        result
            .apply
            .apply
            .schema_refs
            .get("progress")
            .map(String::as_str)
    );
    assert!(workflow
        .endpoints()
        .iter()
        .any(|endpoint| endpoint.alias() == Some("entry")
            && Some(endpoint.id())
                == result
                    .apply
                    .apply
                    .endpoint_ids
                    .get("entry")
                    .map(String::as_str)));
    assert!(run_session.workflow_prompt_queues().iter().any(|queue| {
        queue.workflow_id() == workflow.id()
            && Some(queue.id())
                == result
                    .apply
                    .apply
                    .queue_ids
                    .get("fast_lane")
                    .map(String::as_str)
            && queue.alias() == "urgent"
            && queue.priority() == 9
    }));

    let (workflow_run, workflow_from_run, endpoint_from_run) = match result.invocation {
        crate::workflow_code::WorkflowCodeRunInvocation::Started {
            workflow_run,
            workflow,
            endpoint,
        } => (workflow_run, workflow, endpoint),
        crate::workflow_code::WorkflowCodeRunInvocation::Enqueued { .. }
        | crate::workflow_code::WorkflowCodeRunInvocation::EntryAccepted { .. } => {
            panic!("single generated-node workflow should start immediately")
        }
    };
    assert_eq!(workflow_from_run.id(), workflow.id());
    assert_eq!(
        endpoint_from_run.id(),
        result
            .apply
            .apply
            .endpoint_ids
            .get("entry")
            .expect("entry endpoint id should be reported")
    );
    assert_eq!(workflow_run.workflow_id(), workflow.id());
    assert_eq!(workflow_run.endpoint_id(), endpoint_from_run.id());
    assert_eq!(
        workflow_run.invocation_prompt(),
        Some("Use the workflow-code default invocation prompt.")
    );
    assert_eq!(format!("{:?}", workflow_run.status()), "Running");
    assert_eq!(workflow_run.node_runs().len(), 1);
    assert!(run_session
        .workflow_runs()
        .iter()
        .any(|run| run.id() == workflow_run.id()));
    let durable_events = harness.with_app(|app| {
        app.durable_state_store()
            .load_events_after(0)
            .expect("durable state events should load")
    });
    assert!(durable_events
        .iter()
        .any(|event| event.kind == "workflow_code.applied"
            && event.subject_id.as_deref() == Some(workflow.id())));
    let run_event = durable_events
        .iter()
        .find(|event| {
            event.kind == "workflow_code.run" && event.subject_id.as_deref() == Some(workflow.id())
        })
        .expect("workflow-code run should persist a durable audit event");
    assert_eq!(run_event.payload["session_id"], session.id());
    assert_eq!(run_event.payload["caller_user_id"], "local");
    assert_eq!(
        run_event.payload["controlled_by_metaagent_id"],
        serde_json::Value::Null
    );
    assert_eq!(run_event.payload["outcome"], "invoked");
    assert_eq!(run_event.payload["workflow_id"], workflow.id());
    assert_eq!(run_event.payload["endpoint_id"], endpoint_from_run.id());
    assert_eq!(run_event.payload["workflow_run_id"], workflow_run.id());

    let provider_run_id = harness.wait_for_active_provider_run(session.id());
    let runtime_mcp_auth_token = harness.with_app(|app| {
        app.providers()
            .get_run(&provider_run_id)
            .expect("active provider run should resolve")
            .runtime_mcp_auth_token()
            .expect("workflow provider should have runtime MCP auth token")
            .to_string()
    });
    let delivery_token = harness.with_app(|app| {
        let session = app
            .sessions()
            .get_session(session.id())
            .expect("session should resolve while reading workflow turn envelope");
        let run = session
            .workflow_run(workflow_run.id())
            .expect("workflow run should resolve while reading workflow turn envelope");
        run.node_runs()[0]
            .turn_envelope()
            .expect("workflow node run should have a delivery token")
            .delivery_token()
            .to_string()
    });

    let acked = harness
        .dispatch_runtime_tool(
            &runtime_mcp_auth_token,
            crate::transport::runtime_tools::ACK_WORKFLOW_TURN_TOOL,
            serde_json::json!({ "delivery_token": delivery_token.clone() }),
        )
        .expect("workflow turn ack should validate");
    assert!(acked.ok, "{:?}", acked.payload);

    let invalid_intermediate = harness
        .dispatch_runtime_tool(
            &runtime_mcp_auth_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_INTERMEDIATE_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "delivery_token": delivery_token.clone(),
                "workflow_output_json": "{\"value\":1841}"
            }),
        )
        .expect("invalid intermediate workflow output should return a validation result");
    assert!(
        invalid_intermediate.ok,
        "{:?}",
        invalid_intermediate.payload
    );
    assert_eq!(invalid_intermediate.payload["valid"], false);
    assert!(invalid_intermediate.payload["warning"]
        .as_str()
        .is_some_and(|warning| !warning.trim().is_empty()));

    let intermediate = harness
        .dispatch_runtime_tool(
            &runtime_mcp_auth_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_INTERMEDIATE_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "delivery_token": delivery_token.clone(),
                "workflow_output_json": "{\"event\":\"started\",\"status\":\"working\"}"
            }),
        )
        .expect("intermediate workflow output should validate");
    assert!(intermediate.ok, "{:?}", intermediate.payload);
    assert_eq!(intermediate.payload["valid"], true);

    let second_intermediate = harness
        .dispatch_runtime_tool(
            &runtime_mcp_auth_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_INTERMEDIATE_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "delivery_token": delivery_token.clone(),
                "workflow_output_json": "{\"event\":\"checked\",\"status\":\"still-working\"}"
            }),
        )
        .expect("second intermediate workflow output should validate in the same turn");
    assert!(second_intermediate.ok, "{:?}", second_intermediate.payload);
    assert_eq!(second_intermediate.payload["valid"], true);

    let invalid_final = harness
        .dispatch_runtime_tool(
            &runtime_mcp_auth_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "delivery_token": delivery_token.clone(),
                "workflow_output_json": "{\"value\":\"not-a-number\"}"
            }),
        )
        .expect("invalid final workflow output should return a validation result");
    assert!(invalid_final.ok, "{:?}", invalid_final.payload);
    assert_eq!(invalid_final.payload["valid"], false);
    assert!(invalid_final.payload["warning"]
        .as_str()
        .is_some_and(|warning| !warning.trim().is_empty()));

    let final_submission = harness
        .dispatch_runtime_tool(
            &runtime_mcp_auth_token,
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL,
            serde_json::json!({
                "delivery_token": delivery_token,
                "workflow_output_json": "{\"value\":1842}"
            }),
        )
        .expect("final workflow output should validate");
    assert!(final_submission.ok, "{:?}", final_submission.payload);
    assert_eq!(final_submission.payload["valid"], true);

    match harness
        .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
            session_id: session.id().to_string(),
        }))
        .expect("workflow-code prompt should complete")
    {
        LocalDaemonResponse::PromptCompleted { .. } => {}
        _ => panic!("unexpected local response"),
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let completed_run = loop {
        let resolved = match harness
            .dispatch(LocalDaemonRequest::GetWorkflowRun(GetWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: workflow_run.id().to_string(),
            }))
            .expect("workflow run should resolve")
        {
            LocalDaemonResponse::WorkflowRun { workflow_run } => workflow_run,
            _ => panic!("unexpected local response"),
        };
        if resolved.status() == WorkflowRunStatus::Completed || Instant::now() >= deadline {
            break resolved;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let recent_history = if completed_run.status() != WorkflowRunStatus::Completed {
        harness.with_app_mut(|app| {
            crate::app::KernelSessionReadService::new(app)
                .session_history(session.id())
                .expect("session history should load")
                .into_iter()
                .rev()
                .take(8)
                .map(|entry| {
                    format!(
                        "{:?} {:?}: {}",
                        entry.kind, entry.provider_run_id, entry.text
                    )
                })
                .collect::<Vec<_>>()
                .join("\n---\n")
        })
    } else {
        String::new()
    };
    assert_eq!(
        completed_run.status(),
        WorkflowRunStatus::Completed,
        "workflow-code run should complete; failures: {:?}; recent history:\n{}",
        completed_run.failure_events(),
        recent_history
    );
    assert_eq!(completed_run.intermediate_outputs().len(), 2);
    let intermediate_events = completed_run
        .intermediate_outputs()
        .iter()
        .map(|intermediate| {
            assert!(intermediate.valid());
            assert_eq!(intermediate.warning(), None);
            serde_json::from_str::<serde_json::Value>(intermediate.output().message())
                .expect("intermediate output message should be JSON")
        })
        .collect::<Vec<_>>();
    assert_eq!(intermediate_events[0]["event"], "started");
    assert_eq!(intermediate_events[0]["status"], "working");
    assert_eq!(intermediate_events[1]["event"], "checked");
    assert_eq!(intermediate_events[1]["status"], "still-working");
    assert_eq!(completed_run.final_output_valid(), Some(true));
    assert_eq!(completed_run.final_output_warning(), None);
    let final_output = completed_run
        .final_output()
        .expect("completed workflow run should store final output");
    let final_json: serde_json::Value =
        serde_json::from_str(final_output.message()).expect("final output message should be JSON");
    assert_eq!(final_json["value"], 1842);

    std::fs::remove_dir_all(&workspace_root).expect("temporary workspace should be removed");
}

#[test]
fn row_844_registry_reuses_one_copy_per_version_and_pins_runs() {
    let Some(node_path) = find_node_for_workflow_code_local_api_test() else {
        eprintln!("skipping row 844 test because node is not available");
        return;
    };
    let workspace_root = std::env::temp_dir().join(format!(
        "chariox-row844-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock should advance")
            .as_nanos()
    ));
    std::fs::create_dir_all(&workspace_root).expect("temp workspace should be created");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request(workspace_root.to_string_lossy().as_ref()),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    let v1_source = r#"
workflow.define({ alias: "catalog_flow", maxConcurrent: 2 })
const worker = workflow.node({
  handle: "worker",
  agent: workflow.newAgent({ alias: "worker-v1", provider: "dev-stub", model: "default" }),
  instructions: "Version 1 instructions.",
  canCompleteWorkflowRun: true
})
workflow.endpoint(worker, { handle: "entry", alias: "entry" })
"#;
    let v2_source = r#"
workflow.define({ alias: "catalog_flow", maxConcurrent: 2 })
const worker = workflow.node({
  handle: "worker",
  agent: workflow.newAgent({ alias: "worker-v2", provider: "dev-stub", model: "default" }),
  instructions: "Version 2 instructions.",
  canCompleteWorkflowRun: true
})
workflow.endpoint(worker, { handle: "entry", alias: "entry" })
"#;

    let added_v1 = match harness
        .dispatch(LocalDaemonRequest::AddWorkflowRegistryEntry(
            crate::local::AddWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "catalog-flow".to_string(),
                scope: Some(crate::workflow_code::WorkflowRegistrySourceScope::Workspace),
                node_path: node_path.display().to_string(),
                source: crate::workflow_code::WorkflowRegistrySourceInput::SingleFile {
                    source: v1_source.to_string(),
                    source_path: Some("catalog-flow.js".to_string()),
                },
            },
        ))
        .expect("v1 registry add should succeed")
    {
        LocalDaemonResponse::WorkflowRegistryEntryAdded { entry } => entry,
        other => panic!("unexpected add response: {other:?}"),
    };

    let run_once = |prompt: &str| match harness
        .dispatch(LocalDaemonRequest::RunWorkflowRegistryEntry(
            crate::local::RunWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "catalog-flow".to_string(),
                parameters: std::collections::BTreeMap::new(),
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
                endpoint: Some("entry".to_string()),
                queue_ref: None,
                prompt: prompt.to_string(),
            },
        ))
        .expect("registry run should succeed")
    {
        LocalDaemonResponse::WorkflowRegistryEntryRun {
            entry,
            result,
            session,
        } => (entry, result, session),
        other => panic!("unexpected run response: {other:?}"),
    };

    // Cell 1: two starts of the same entry + version reuse ONE installed workflow copy.
    let (_entry1, res1, session1) = run_once("first v1 run");
    let wf_v1_first = res1.apply.apply.workflow_id.clone();
    let run1_id = match &res1.invocation {
        crate::workflow_code::WorkflowCodeRunInvocation::Started { workflow_run, .. } => {
            workflow_run.id().to_string()
        }
        other => panic!("expected started run 1, got {other:?}"),
    };
    assert_eq!(session1.workflows().len(), 1);
    let agents_after_first = session1.agents().len();

    let (_entry2, res2, session2) = run_once("second v1 run");
    assert_eq!(
        res2.apply.apply.workflow_id, wf_v1_first,
        "second start of same catalog entry + version must reuse the one installed copy"
    );
    assert_eq!(
        session2.workflows().len(),
        1,
        "two starts of the same entry + version must keep ONE installed workflow copy"
    );
    assert_eq!(
        session2.agents().len(),
        agents_after_first,
        "reusing the installed copy must not duplicate node agents"
    );
    // With default max_instances=1, run2 is queued behind active run1 on v1 (reserving its run id).
    let queued_run_id = match &res2.invocation {
        crate::workflow_code::WorkflowCodeRunInvocation::Enqueued { queued_prompt, .. } => {
            queued_prompt
                .workflow_run_id()
                .expect("queued prompt should reserve run id")
                .to_string()
        }
        crate::workflow_code::WorkflowCodeRunInvocation::Started { workflow_run, .. } => {
            workflow_run.id().to_string()
        }
        other => panic!("unexpected second v1 invocation: {other:?}"),
    };

    // Update catalog entry from v1 -> v2 while run1 is active and run2 is queued on v1.
    harness
        .dispatch(LocalDaemonRequest::DeleteWorkflowRegistryEntry(
            crate::local::DeleteWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "catalog-flow".to_string(),
                scope: Some(crate::workflow_code::WorkflowRegistrySourceScope::Workspace),
            },
        ))
        .expect("delete v1 entry");
    let added_v2 = match harness
        .dispatch(LocalDaemonRequest::AddWorkflowRegistryEntry(
            crate::local::AddWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "catalog-flow".to_string(),
                scope: Some(crate::workflow_code::WorkflowRegistrySourceScope::Workspace),
                node_path: node_path.display().to_string(),
                source: crate::workflow_code::WorkflowRegistrySourceInput::SingleFile {
                    source: v2_source.to_string(),
                    source_path: Some("catalog-flow.js".to_string()),
                },
            },
        ))
        .expect("add v2 entry")
    {
        LocalDaemonResponse::WorkflowRegistryEntryAdded { entry } => entry,
        other => panic!("unexpected v2 add response: {other:?}"),
    };
    assert_ne!(added_v1.source_sha256, added_v2.source_sha256);

    // Cell 2: stopping run1 after catalog updated to v2 admits queued run2 on v1 copy and keeps v1 version.
    harness
        .dispatch(LocalDaemonRequest::CancelWorkflowRun(
            crate::local::CancelWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: run1_id.clone(),
            },
        ))
        .expect("cancel run1 to free v1 slot and admit queued run2");

    // Cell 3: start after catalog update uses a new installed copy for v2; a second start on v2 reuses v2's copy.
    let (_entry_v2_1, res_v2_1, session_v2_1) = run_once("first v2 run");
    let wf_v2 = res_v2_1.apply.apply.workflow_id.clone();
    assert_ne!(
        wf_v2, wf_v1_first,
        "start after update must install v2 copy without mutating v1"
    );
    assert_eq!(session_v2_1.workflows().len(), 2);
    let run_v2_id = match &res_v2_1.invocation {
        crate::workflow_code::WorkflowCodeRunInvocation::Started { workflow_run, .. } => {
            workflow_run.id().to_string()
        }
        other => panic!("expected started v2 run, got {other:?}"),
    };

    let (_entry_v2_2, res_v2_2, session_v2_2) = run_once("second v2 run");
    assert_eq!(
        res_v2_2.apply.apply.workflow_id, wf_v2,
        "second start of v2 must reuse v2 copy"
    );
    assert_eq!(session_v2_2.workflows().len(), 2);

    // Cell 4: run details (GetWorkflowRun) record and expose the exact catalog entry + version.
    let get_run_json = |run_id: &str| match harness
        .dispatch(LocalDaemonRequest::GetWorkflowRun(
            crate::local::GetWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: run_id.to_string(),
            },
        ))
        .expect("get workflow run should succeed")
    {
        LocalDaemonResponse::WorkflowRun { workflow_run } => {
            serde_json::to_value(&workflow_run).expect("workflow_run should serialize")
        }
        other => panic!("unexpected get run response: {other:?}"),
    };
    let run1_json = get_run_json(&run1_id);
    assert_eq!(run1_json["registry_source"]["entry_name"], "catalog-flow");
    assert_eq!(
        run1_json["registry_source"]["version"],
        added_v1.source_sha256
    );

    let queued_run_json = get_run_json(&queued_run_id);
    assert_eq!(queued_run_json["workflow_id"], wf_v1_first);
    assert_eq!(
        queued_run_json["registry_source"]["entry_name"],
        "catalog-flow"
    );
    assert_eq!(
        queued_run_json["registry_source"]["version"],
        added_v1.source_sha256
    );

    let run_v2_json = get_run_json(&run_v2_id);
    assert_eq!(run_v2_json["workflow_id"], wf_v2);
    assert_eq!(run_v2_json["registry_source"]["entry_name"], "catalog-flow");
    assert_eq!(
        run_v2_json["registry_source"]["version"],
        added_v2.source_sha256
    );

    // Verify v1 workflow instructions stayed untouched after v2 update.
    let wf_v1_after = session_v2_2
        .workflow(&wf_v1_first)
        .expect("v1 workflow copy should remain intact");
    assert_eq!(
        wf_v1_after.nodes()[0].instructions(),
        Some("Version 1 instructions.")
    );
    let wf_v2_after = session_v2_2
        .workflow(&wf_v2)
        .expect("v2 workflow copy should exist");
    assert_eq!(
        wf_v2_after.nodes()[0].instructions(),
        Some("Version 2 instructions.")
    );
    assert_eq!(
        wf_v1_after.registry_source().map(|s| s.version.as_str()),
        Some(added_v1.effective_version())
    );
    assert_eq!(
        wf_v2_after.registry_source().map(|s| s.version.as_str()),
        Some(added_v2.effective_version())
    );

    // Archiving the v2 copy forces the next v2 start to install a fresh copy instead of reusing the archived one.
    harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "row844-test".to_string(),
                op_id: "op-archive-v2".to_string(),
                op: crate::local::WorkflowDesignOp::WorkflowArchive {
                    workflow_id: wf_v2.clone(),
                    archived: true,
                },
            },
        ))
        .expect("archive v2 workflow");
    let (_entry_v2_3, res_v2_3, _session_v2_3) = run_once("v2 run after archive");
    assert_ne!(
        res_v2_3.apply.apply.workflow_id, wf_v2,
        "archived catalog copy must not be reused"
    );

    // Non-catalog workflows omit registry_source on their runs.
    let manual_session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request(workspace_root.to_string_lossy().as_ref()),
        ))
        .expect("manual session create")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected manual session response: {other:?}"),
    };
    let manual_wf = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(
            crate::local::CreateWorkflowRequest {
                session_id: manual_session.id().to_string(),
                alias: Some("manual-flow".to_string()),
            },
        ))
        .expect("manual workflow create")
    {
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => workflow,
        other => panic!("unexpected create workflow response: {other:?}"),
    };
    let manual_agent = match harness
        .dispatch(LocalDaemonRequest::SpawnAgent(
            crate::local::SpawnAgentRequest {
                instructions: None,
                initial_task: None,
                notify: None,
                peer_spawn: None,
                max_context_tokens: None,
                no_subscribe: false,
                account_profile: None,
                session_id: manual_session.id().to_string(),
                alias: Some("manual-worker".to_string()),
                provider: Some("dev-stub".to_string()),
                model: Some("default".to_string()),
                effort: None,
                service_tier: None,
                execution_mode: None,
                permission_level: None,
                worktree_id: None,
                kernel_ref: None,
                slice_ref: None,
                worktree_placement: None,
                metaagent: false,
            },
        ))
        .expect("manual agent spawn")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent,
        other => panic!("unexpected spawn response: {other:?}"),
    };
    let manual_node = match harness
        .dispatch(LocalDaemonRequest::AddWorkflowNode(
            crate::local::AddWorkflowNodeRequest {
                session_id: manual_session.id().to_string(),
                workflow_ref: manual_wf.id().to_string(),
                agent_id: manual_agent.id().to_string(),
                expected_workflow_revision: None,
            },
        ))
        .expect("manual add node")
    {
        LocalDaemonResponse::WorkflowNodeAdded { node, .. } => node,
        other => panic!("unexpected add node response: {other:?}"),
    };
    let manual_ep = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            crate::local::CreateWorkflowEndpointRequest {
                session_id: manual_session.id().to_string(),
                workflow_ref: manual_wf.id().to_string(),
                entry_node_id: manual_node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("manual create endpoint")
    {
        LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } => endpoint,
        other => panic!("unexpected create endpoint response: {other:?}"),
    };
    let manual_run_id = match harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            crate::local::InvokeWorkflowEndpointRequest {
                session_id: manual_session.id().to_string(),
                workflow_ref: manual_wf.id().to_string(),
                endpoint_ref: manual_ep.id().to_string(),
                prompt: Some("manual run".to_string()),
                queue_ref: None,
                publication_invocation: None,
            },
        ))
        .expect("manual invoke")
    {
        LocalDaemonResponse::WorkflowRunInvoked { workflow_run, .. } => {
            workflow_run.id().to_string()
        }
        other => panic!("unexpected invoke response: {other:?}"),
    };
    let manual_run_json = match harness
        .dispatch(LocalDaemonRequest::GetWorkflowRun(
            crate::local::GetWorkflowRunRequest {
                session_id: manual_session.id().to_string(),
                workflow_run_ref: manual_run_id,
            },
        ))
        .expect("get manual run")
    {
        LocalDaemonResponse::WorkflowRun { workflow_run } => {
            serde_json::to_value(&workflow_run).expect("manual workflow_run should serialize")
        }
        other => panic!("unexpected manual get run response: {other:?}"),
    };
    assert!(
        manual_run_json.get("registry_source").is_none(),
        "non-catalog runs must omit registry_source"
    );

    std::fs::remove_dir_all(&workspace_root).expect("temporary workspace should be removed");
}

#[test]
fn row_844_registry_reuse_preserves_endpoint_identity_after_remove_and_recreate() {
    let Some(node_path) = find_node_for_workflow_code_local_api_test() else {
        eprintln!("skipping row 844 endpoint-identity test because node is not available");
        return;
    };
    let workspace_root = std::env::temp_dir().join(format!(
        "chariox-row844-ep-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock should advance")
            .as_nanos()
    ));
    std::fs::create_dir_all(&workspace_root).expect("temp workspace should be created");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request(workspace_root.to_string_lossy().as_ref()),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    let source = r#"
workflow.define({ alias: "two_ep_flow", maxConcurrent: 4 })
const nodeA = workflow.node({
  handle: "nodeA",
  agent: workflow.newAgent({ alias: "worker-a", provider: "dev-stub", model: "default" }),
  instructions: "Handle endpoint A work.",
  canCompleteWorkflowRun: true
})
const nodeB = workflow.node({
  handle: "nodeB",
  agent: workflow.newAgent({ alias: "worker-b", provider: "dev-stub", model: "default" }),
  instructions: "Handle endpoint B work.",
  canCompleteWorkflowRun: true
})
workflow.endpoint(nodeA, { handle: "A", alias: "alpha" })
workflow.endpoint(nodeB, { handle: "B", alias: "beta" })
"#;

    harness
        .dispatch(LocalDaemonRequest::AddWorkflowRegistryEntry(
            crate::local::AddWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "two-ep-flow".to_string(),
                scope: Some(crate::workflow_code::WorkflowRegistrySourceScope::Workspace),
                node_path: node_path.display().to_string(),
                source: crate::workflow_code::WorkflowRegistrySourceInput::SingleFile {
                    source: source.to_string(),
                    source_path: Some("two-ep-flow.js".to_string()),
                },
            },
        ))
        .expect("registry add should succeed");

    let loaded = match harness
        .dispatch(LocalDaemonRequest::LoadWorkflowRegistryEntry(
            crate::local::LoadWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "two-ep-flow".to_string(),
                parameters: std::collections::BTreeMap::new(),
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
            },
        ))
        .expect("registry load should succeed")
    {
        LocalDaemonResponse::WorkflowRegistryEntryLoaded { result, .. } => result,
        other => panic!("unexpected load response: {other:?}"),
    };
    let wf_id = loaded.apply.workflow_id.clone();
    let node_a_id = loaded.apply.node_ids["nodeA"].clone();
    let node_b_id = loaded.apply.node_ids["nodeB"].clone();
    let orig_ep_a_id = loaded.apply.endpoint_ids["A"].clone();
    let orig_ep_b_id = loaded.apply.endpoint_ids["B"].clone();

    // Remove endpoint A and recreate it so installed endpoints order becomes [B, A'].
    harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-remove-a".to_string(),
                op: crate::local::WorkflowDesignOp::EndpointRemove {
                    workflow_id: wf_id.clone(),
                    endpoint_id: orig_ep_a_id.clone(),
                },
            },
        ))
        .expect("endpoint remove A should succeed");

    let recreated_ep_a_id = "ep-a-recreated".to_string();
    harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-add-a".to_string(),
                op: crate::local::WorkflowDesignOp::EndpointAdd {
                    workflow_id: wf_id.clone(),
                    endpoint: crate::local::WorkflowDesignEndpoint {
                        id: recreated_ep_a_id.clone(),
                        entry_node_id: node_a_id.clone(),
                        alias: Some("alpha".to_string()),
                        max_instances: None,
                    },
                    position: None,
                },
            },
        ))
        .expect("endpoint add A' should succeed");

    // Starting the catalog entry with handle "A" must invoke recreated A' (targeting nodeA), NOT B!
    let (res_a, sess_a) = match harness
        .dispatch(LocalDaemonRequest::RunWorkflowRegistryEntry(
            crate::local::RunWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "two-ep-flow".to_string(),
                parameters: std::collections::BTreeMap::new(),
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
                endpoint: Some("A".to_string()),
                queue_ref: None,
                prompt: "route to nodeA".to_string(),
            },
        ))
        .expect("registry run A should succeed")
    {
        LocalDaemonResponse::WorkflowRegistryEntryRun {
            result, session, ..
        } => (result, session),
        other => panic!("unexpected run A response: {other:?}"),
    };
    assert_eq!(
        res_a.apply.apply.workflow_id, wf_id,
        "recreated matching endpoint should still reuse the installed copy"
    );
    assert_eq!(sess_a.workflows().len(), 1);
    assert_eq!(
        res_a.apply.apply.endpoint_ids["A"], recreated_ep_a_id,
        "handle A must bind to recreated endpoint A', not positional endpoint B"
    );
    assert_eq!(res_a.apply.apply.endpoint_ids["B"], orig_ep_b_id);
    let run_a = match &res_a.invocation {
        crate::workflow_code::WorkflowCodeRunInvocation::Started { workflow_run, .. } => {
            workflow_run
        }
        other => panic!("expected started run A, got {other:?}"),
    };
    assert_eq!(run_a.endpoint_id(), recreated_ep_a_id);
    assert_eq!(
        run_a.node_runs()[0].node_id(),
        node_a_id,
        "run A must dispatch to nodeA, not nodeB"
    );
    assert_ne!(run_a.node_runs()[0].node_id(), node_b_id);

    // If an edited copy diverges (replaces A' with an endpoint targeting nodeB instead of nodeA),
    // reuse must be rejected and a clean copy installed so handle A still targets nodeA.
    harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-remove-a2".to_string(),
                op: crate::local::WorkflowDesignOp::EndpointRemove {
                    workflow_id: wf_id.clone(),
                    endpoint_id: recreated_ep_a_id.clone(),
                },
            },
        ))
        .expect("endpoint remove A' should succeed");
    harness
        .dispatch(LocalDaemonRequest::ApplyWorkflowDesignOp(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-add-diverged".to_string(),
                op: crate::local::WorkflowDesignOp::EndpointAdd {
                    workflow_id: wf_id.clone(),
                    endpoint: crate::local::WorkflowDesignEndpoint {
                        id: "ep-diverged".to_string(),
                        entry_node_id: node_b_id.clone(),
                        alias: Some("alpha".to_string()),
                        max_instances: None,
                    },
                    position: None,
                },
            },
        ))
        .expect("diverged endpoint add should succeed");

    let (res_clean, sess_clean) = match harness
        .dispatch(LocalDaemonRequest::RunWorkflowRegistryEntry(
            crate::local::RunWorkflowRegistryEntryRequest {
                session_id: session.id().to_string(),
                name: "two-ep-flow".to_string(),
                parameters: std::collections::BTreeMap::new(),
                provider_rebindings: Vec::new(),
                agent_rebindings: Vec::new(),
                endpoint: Some("A".to_string()),
                queue_ref: None,
                prompt: "clean copy route to nodeA".to_string(),
            },
        ))
        .expect("registry run after divergence should succeed")
    {
        LocalDaemonResponse::WorkflowRegistryEntryRun {
            result, session, ..
        } => (result, session),
        other => panic!("unexpected clean run response: {other:?}"),
    };
    assert_ne!(
        res_clean.apply.apply.workflow_id, wf_id,
        "diverged endpoint binding must not be reused"
    );
    assert_eq!(sess_clean.workflows().len(), 2);
    let clean_node_a_id = res_clean.apply.apply.node_ids["nodeA"].clone();
    let run_clean = match &res_clean.invocation {
        crate::workflow_code::WorkflowCodeRunInvocation::Started { workflow_run, .. } => {
            workflow_run
        }
        other => panic!("expected started clean run, got {other:?}"),
    };
    assert_eq!(run_clean.node_runs()[0].node_id(), clean_node_a_id);

    std::fs::remove_dir_all(&workspace_root).expect("temporary workspace should be removed");
}
