use super::*;

#[test]
fn rebuilds_the_same_workflow_from_bound_source_mappings() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    seed_agents(&mut service, session.id(), &["agent-1", "agent-2"]);
    let definition = workflow_code_definition();
    let report = service
        .apply_workflow_code_definition(
            session.id(),
            &definition,
            &BTreeMap::from([
                ("planner".to_string(), "agent-1".to_string()),
                ("worker".to_string(), "agent-2".to_string()),
            ]),
            &WorkflowCodeLimitsConfig::default(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
        )
        .expect("workflow code should apply");
    let workflow_id = report.workflow_id.clone();
    let applied_revision = service
        .resolve_workflow_ref(session.id(), &workflow_id)
        .expect("workflow should resolve")
        .revision();
    service
        .bind_workflow_code_source(
            session.id(),
            &workflow_id,
            Some(applied_revision),
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "source-artifact".to_string(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                source_sha256: "source-sha".to_string(),
                origin: crate::session::WorkflowCodeSourceOrigin::Authored,
            },
            report.clone(),
        )
        .expect("source should bind");
    let changed = service
        .apply_workflow_design_op(
            session.id(),
            crate::local::WorkflowDesignOp::WorkflowUpdate {
                workflow_id: workflow_id.clone(),
                patch: crate::local::WorkflowDesignWorkflowPatch {
                    alias: Some(Some("visually_changed".to_string())),
                    prompt: Some(Some("Visual prompt".to_string())),
                    flush_agent_context_before_run: None,
                    max_concurrent: None,
                    run_output_schema_ref: None,
                },
            },
            DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .expect("visual edit should apply");

    let rebuilt = service
        .rebuild_workflow_code_definition(
            session.id(),
            &workflow_id,
            changed.revision(),
            &definition,
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "source-artifact".to_string(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                source_sha256: "source-sha".to_string(),
                origin: crate::session::WorkflowCodeSourceOrigin::Authored,
            },
        )
        .expect("bound source should rebuild in place");

    assert_eq!(rebuilt.workflow_id, workflow_id);
    assert_eq!(rebuilt.node_ids, report.node_ids);
    assert_eq!(rebuilt.endpoint_ids, report.endpoint_ids);
    let workflow = service
        .resolve_workflow_ref(session.id(), &workflow_id)
        .expect("same workflow should remain");
    assert_eq!(workflow.alias(), Some("coded_flow"));
    assert_eq!(workflow.prompt(), Some("Run the coded flow."));
    assert!(workflow.revision() > changed.revision());
    assert_eq!(
        workflow
            .code_source()
            .expect("source should remain bound")
            .workflow_revision(),
        workflow.revision()
    );
}

#[test]
fn rebuild_revision_conflict_does_not_mutate_the_workflow() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    seed_agents(&mut service, session.id(), &["agent-1", "agent-2"]);
    let definition = workflow_code_definition();
    let report = service
        .apply_workflow_code_definition(
            session.id(),
            &definition,
            &BTreeMap::from([
                ("planner".to_string(), "agent-1".to_string()),
                ("worker".to_string(), "agent-2".to_string()),
            ]),
            &WorkflowCodeLimitsConfig::default(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
        )
        .expect("workflow code should apply");
    let revision = service
        .resolve_workflow_ref(session.id(), &report.workflow_id)
        .expect("workflow should resolve")
        .revision();
    service
        .bind_workflow_code_source(
            session.id(),
            &report.workflow_id,
            Some(revision),
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "source-artifact".to_string(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                source_sha256: "source-sha".to_string(),
                origin: crate::session::WorkflowCodeSourceOrigin::Generated,
            },
            report.clone(),
        )
        .expect("source should bind");
    let before = service
        .resolve_workflow_ref(session.id(), &report.workflow_id)
        .expect("workflow should resolve before conflict");
    let error = service
        .rebuild_workflow_code_definition(
            session.id(),
            &report.workflow_id,
            before.revision() - 1,
            &definition,
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "source-artifact".to_string(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                source_sha256: "source-sha".to_string(),
                origin: crate::session::WorkflowCodeSourceOrigin::Generated,
            },
        )
        .expect_err("stale rebuild should fail");
    assert!(error.to_string().contains("revision conflict"));
    assert_eq!(
        service
            .resolve_workflow_ref(session.id(), &report.workflow_id)
            .expect("workflow should remain")
            .revision(),
        before.revision()
    );
}

#[test]
fn rebuild_raising_concurrency_retargets_existing_runtime_instances_without_duplicate_primary() {
    let mut service = SessionService::new(&test_config());
    let session = service
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    seed_agents(&mut service, session.id(), &["agent-1", "agent-2"]);
    let mut definition = workflow_code_definition();
    definition.workflow.max_concurrent = Some(1);
    definition.endpoints[0].max_instances = Some(1);
    definition.queues[0].enabled = true;
    let report = service
        .apply_workflow_code_definition(
            session.id(),
            &definition,
            &BTreeMap::from([
                ("planner".to_string(), "agent-1".to_string()),
                ("worker".to_string(), "agent-2".to_string()),
            ]),
            &WorkflowCodeLimitsConfig::default(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
        )
        .expect("workflow code should apply");
    let revision = service
        .resolve_workflow_ref(session.id(), &report.workflow_id)
        .expect("workflow should resolve")
        .revision();
    service
        .bind_workflow_code_source(
            session.id(),
            &report.workflow_id,
            Some(revision),
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "source-artifact".to_string(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                source_sha256: "source-sha".to_string(),
                origin: crate::session::WorkflowCodeSourceOrigin::Generated,
            },
            report.clone(),
        )
        .expect("source should bind");
    let workflow = service
        .resolve_workflow_ref(session.id(), &report.workflow_id)
        .expect("workflow should resolve");
    let endpoint_id = workflow.endpoints()[0].id().to_string();
    let node_agent_ids = workflow
        .nodes()
        .iter()
        .map(|node| (node.id().to_string(), node.agent_id().to_string()))
        .collect::<BTreeMap<_, _>>();
    service
        .register_workflow_runtime_instance(
            session.id(),
            crate::session::WorkflowEndpointRuntimeInstance::new(
                "instance-primary",
                workflow.id(),
                &endpoint_id,
                workflow.revision(),
                1,
                true,
                node_agent_ids,
                "worktree",
            ),
        )
        .expect("primary instance should register");
    let queue_id = report.queue_ids["urgent"].clone();
    service
        .enqueue_workflow_prompt(
            session.id(),
            workflow.id(),
            &endpoint_id,
            Some("run 1".to_string()),
            Some(&queue_id),
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("first prompt should enqueue");
    service
        .dequeue_next_workflow_prompt_and_create_run(session.id())
        .expect("first run should start")
        .expect("primary instance should be claimed");
    service
        .enqueue_workflow_prompt(
            session.id(),
            workflow.id(),
            &endpoint_id,
            Some("run 2 waiting".to_string()),
            Some(&queue_id),
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("second prompt should enqueue");

    // Raise max_concurrent and max_instances from 1 -> 4 through workflow code rebuild.
    definition.workflow.max_concurrent = Some(4);
    definition.endpoints[0].max_instances = Some(4);
    let _ = service
        .rebuild_workflow_code_definition(
            session.id(),
            workflow.id(),
            workflow.revision(),
            &definition,
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "source-artifact".to_string(),
                language: crate::workflow_code::WorkflowCodeLanguage::JavaScript,
                source_sha256: "source-sha-v2".to_string(),
                origin: crate::session::WorkflowCodeSourceOrigin::Generated,
            },
        )
        .expect("rebuild raising concurrency should succeed");
    let updated_revision = service
        .resolve_workflow_ref(session.id(), workflow.id())
        .expect("workflow should resolve")
        .revision();
    let session_after = service
        .get_session(session.id())
        .expect("session should exist");
    let primary = session_after
        .workflow_runtime_instance("instance-primary")
        .expect("primary instance should remain");
    assert_eq!(
        primary.workflow_revision(),
        updated_revision,
        "raising concurrency via workflow code rebuild must retarget compatible runtime instances"
    );
    let candidate = service
        .workflow_runtime_instance_provision_candidate(session.id())
        .expect("candidate check should succeed")
        .expect("waiting prompt should plan an additional instance");
    assert!(
        !candidate.primary,
        "next provisioned instance must be a non-primary clone, never a duplicate primary sharing the busy agent"
    );
}
