// MP-08 / MP-10 / MP-11, A01: supplementary red-capable admission checks.
use super::*;

// MP-08 / MP-11, P1: retain the caller epoch while a cold peer waits on the app.
#[test]
fn room_admission_delegated_prompt_rechecks_caller_after_app_wait() {
    run_large_stack_async_test("room-stale-delegated-prompt", stale_delegated_prompt);
}

async fn stale_delegated_prompt() {
    let env = TestMetaRuntimeEnv::new("room-stale-delegated-prompt");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("cold-peer"))
        .unwrap();
    app.agents()
        .set_parent_agent(peer.id(), Some(crate::agent::AgentRef::local(actor.id())))
        .unwrap();
    crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            format!("metaagent:{}:commands", actor.id()),
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth = run.runtime_mcp_auth_token().unwrap().to_owned();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    assert!(router
        .runtime_state
        .client_attachment_for_session(&format!("metaagent:{}:commands", actor.id()), session.id())
        .is_some());
    // The MCP bridge first checks remote forwarding under the app mutex. Start
    // after that preflight, with the exact local caller it retains for dispatch.
    let mut bound = router.clone();
    bound.runtime_state = router
        .runtime_state
        .with_room_provider_origin(Some(actor.id()), Some(run.id()));
    let mut guard = app.lock().await;
    let call = bound.dispatch_meta_run_command(
        &auth,
        serde_json::json!({"command":"prompt cold-peer never admitted"}),
    );
    tokio::pin!(call);
    assert!(
        futures_util::poll!(call.as_mut()).is_pending(),
        "cold peer launch must wait on the held app mutex"
    );
    assert_eq!(
        guard
            .durable_state_store()
            .load_events_by_kind("room.obligation.registered")
            .unwrap()
            .len(),
        1,
        "the wait must be inside delegated prompt admission, after registration"
    );
    guard
        .providers_mut()
        .terminate_run_provider_only(session.id(), run.id())
        .unwrap();
    launch_test_provider(
        &mut guard,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "replacement-model",
    );
    drop(guard);
    let result = call.await;
    let guard = app.lock().await;
    assert!(
        guard
            .providers()
            .get_run_for_agent(session.id(), peer.id())
            .is_none(),
        "stale invocation must not launch the cold peer: {result:?}"
    );
    assert!(
        !result.as_ref().is_ok_and(|result| result.ok),
        "replaced room caller must not delegate: {result:?}"
    );
    let session = guard.sessions().get_session(session.id()).unwrap();
    assert!(
        !serde_json::to_string(&session)
            .unwrap()
            .contains("never admitted"),
        "stale invocation must not admit a queued or active peer prompt"
    );
}

#[test]
fn room_admission_named_source_lookup_stays_in_room() {
    run_large_stack_async_test("room-inline-source-history", inline_source_history);
}

async fn inline_source_history() {
    let env = TestMetaRuntimeEnv::new("room-inline-source");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let (room, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room.id(), "dev-stub").with_alias("peer"),
        )
        .unwrap();
    let actor_run = launch_test_provider(
        &mut app,
        room.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let peer_run = launch_test_provider(
        &mut app,
        room.id(),
        peer.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let actor_auth = actor_run.runtime_mcp_auth_token().unwrap().to_owned();
    let peer_auth = peer_run.runtime_mcp_auth_token().unwrap().to_owned();
    let registry = crate::workflow_code::WorkflowCodeArtifactRegistry::new(vec![config
        .workflow_code_artifact_root()
        .join("rooms")
        .join(room.id())]);
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let source = format!(
        r#"workflow.define({{alias: "inline-review"}});
const review = workflow.node({{handle:"review",agent:workflow.existingAgent("{}"),canCompleteWorkflowRun:true}});
workflow.endpoint(review,{{handle:"entry"}});"#,
        peer.id()
    );
    let created = router
        .dispatch_authenticated_runtime_tool_call(
            &peer_auth,
            "chariox.workflow_code.create",
            serde_json::json!({"name":"peer-inline","source":source}),
        )
        .await
        .unwrap();
    assert!(created.ok, "{created:?}");
    let before = registry.get("peer-inline").unwrap().unwrap();
    let validation = router
        .dispatch_authenticated_runtime_tool_call(
            &actor_auth,
            "chariox.workflow_code.validate",
            serde_json::json!({"name":"peer-inline"}),
        )
        .await;
    assert!(
        validation.as_ref().is_ok_and(|v| v.ok),
        "A01 named validation must resolve the actual room artifact: {validation:?}"
    );
    let validation = validation.unwrap();
    assert_eq!(
        validation
            .payload
            .pointer("/WorkflowCodeValidated/result/validation/ok"),
        Some(&serde_json::json!(false))
    );
    assert!(validation
        .payload
        .to_string()
        .contains("unauthorized_existing_agent_binding"));
    assert!(validation
        .payload
        .pointer("/WorkflowCodeValidated/result/definition")
        .is_none());
    let legacy = crate::workflow_code::WorkflowCodeArtifactRegistry::new(vec![
        config.workflow_code_artifact_root()
    ]);
    legacy
        .save(
            "legacy-only",
            before.metadata.language,
            &before.source,
            before.definition.clone(),
            before.metadata.validation.clone(),
            crate::workflow_code::WorkflowCodeArtifactActor::new(
                actor.owner_user_id(),
                Some(actor.id().to_owned()),
            ),
            crate::workflow_code::WorkflowCodeArtifactHistoryAction::Created,
        )
        .unwrap();
    let outside = router
        .dispatch_authenticated_runtime_tool_call(
            &actor_auth,
            "chariox.workflow_code.validate",
            serde_json::json!({"name":"legacy-only"}),
        )
        .await;
    assert!(
        outside.is_err(),
        "A01 room tools must not fall back to owner-wide legacy artifact roots"
    );
    for tool in ["chariox.workflow_code.apply", "chariox.workflow_code.run"] {
        let error = router
            .dispatch_authenticated_runtime_tool_call(
                &actor_auth,
                tool,
                serde_json::json!({"name":"peer-inline","source":source}),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("pass either name or source, not both"),
            "{error}"
        );
    }
    let after = registry.get("peer-inline").unwrap().unwrap();
    assert_eq!(
        after.metadata, before.metadata,
        "A01 inline source/name must not rewrite peer artifact metadata"
    );
}

#[test]
fn room_admission_regular_spawn_and_direct_child_control() {
    run_large_stack_async_test(
        "room-admission-lineage",
        regular_spawn_and_direct_child_control,
    );
}

async fn regular_spawn_and_direct_child_control() {
    let env = TestMetaRuntimeEnv::new("room-admission");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        a.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth = run.runtime_mcp_auth_token().unwrap().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let specs = router.runtime_tool_specs_for_auth_token(&auth);
    assert!(
        specs.iter().any(|s| s.name == "chariox.room.run_command"),
        "A01: ordinary agent has room tools"
    );
    let created = router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.room.run_command",
            serde_json::json!({"command":"agent spawn child --provider dev-stub"}),
        )
        .await
        .unwrap();
    assert!(created.ok, "{created:?}");
    let child = &created.payload["response"]["agent"];
    assert_eq!(child["parent_agent_id"], a.id());
    let alias = router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.room.run_command",
            serde_json::json!({"command":"agent alias child renamed"}),
        )
        .await
        .unwrap();
    assert!(alias.ok, "{alias:?}");
    let self_delete = router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.room.run_command",
            serde_json::json!({"command":format!("agent delete {}", a.id())}),
        )
        .await
        .unwrap();
    assert!(!self_delete.ok);
}

#[test]
fn room_admission_grandchild_peer_and_workflow_boundaries() {
    run_large_stack_async_test("room-admission-boundaries", room_boundaries);
}

async fn room_command(
    router: &CommandRouter,
    auth: &str,
    command: &str,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    router
        .dispatch_authenticated_runtime_tool_call(
            auth,
            "chariox.room.run_command",
            serde_json::json!({"command":command}),
        )
        .await
        .unwrap()
}

async fn room_boundaries() {
    let env = TestMetaRuntimeEnv::new("room-boundaries");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("peer"))
        .unwrap();
    let a_run = launch_test_provider(
        &mut app,
        session.id(),
        a.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let peer_run = launch_test_provider(
        &mut app,
        session.id(),
        peer.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth_a = a_run.runtime_mcp_auth_token().unwrap().to_string();
    let auth_peer = peer_run.runtime_mcp_auth_token().unwrap().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let listed = room_command(&router, &auth_a, "agent list").await;
    assert!(listed.ok);
    assert!(
        listed.payload["response"]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|agent| agent["id"] == peer.id()),
        "room listing includes pre-existing peer"
    );
    assert!(
        room_command(&router, &auth_a, "agent spawn b --provider dev-stub")
            .await
            .ok
    );
    let auth_b = {
        let mut app = app.lock().await;
        let b = app
            .agents()
            .get_session_agents(session.id())
            .into_iter()
            .find(|a| a.alias() == Some("b"))
            .unwrap();
        launch_test_provider(
            &mut app,
            session.id(),
            b.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        )
        .runtime_mcp_auth_token()
        .unwrap()
        .to_string()
    };
    let grandchild = room_command(&router, &auth_b, "agent spawn d --provider dev-stub").await;
    assert!(grandchild.ok, "grandchild admission: {grandchild:?}");
    // Row 405 (PA11): the grandparent renames d; the person's focus stays the person's.
    let renamed = room_command(&router, &auth_a, "agent alias d by-grandparent").await;
    assert!(renamed.ok, "{renamed:?}");
    assert!(!room_command(&router, &auth_a, "agent focus peer").await.ok);
    assert!(
        room_command(&router, &auth_b, "agent alias by-grandparent direct-child")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_b, "agent delete direct-child")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_b, "workflow new child-flow")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_a, "workflow alias child-flow parent-edited")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_peer, "workflow new peer-flow")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_a, "workflow resolve peer-flow")
            .await
            .ok
    );
    assert!(
        !room_command(&router, &auth_a, "workflow alias peer-flow stolen")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_a, "workflow new own-flow")
            .await
            .ok
    );
    // MP-11 F3: a peer binding can reset the peer's provider context at run start.
    assert!(
        !room_command(&router, &auth_a, "workflow node add own-flow peer")
            .await
            .ok,
        "MP-11 F3: peers are not workflow execution resources"
    );
    assert!(
        room_command(&router, &auth_a, "workflow node add own-flow b")
            .await
            .ok
    );
    // MP-08/MP-11 A01/G18: invalid queue rejects before admission, not an open intent.
    let node = room_command(&router, &auth_a, "workflow resolve own-flow").await;
    let node_id = node.payload["response"]["workflow"]["nodes"][0]["id"]
        .as_str()
        .unwrap();
    assert!(
        room_command(
            &router,
            &auth_a,
            &format!("workflow endpoint new own-flow {node_id} start")
        )
        .await
        .ok
    );
    let (failed, _) = router
        .runtime_state
        .execute_workflow_request(
            LocalDaemonRequest::InvokeWorkflowEndpoint(
                crate::local::InvokeWorkflowEndpointRequest {
                    session_id: session.id().into(),
                    workflow_ref: "own-flow".into(),
                    endpoint_ref: "start".into(),
                    queue_ref: Some("missing-queue".into()),
                    prompt: Some("never dispatched".into()),
                    publication_invocation: None,
                },
            ),
            a.owner_user_id().into(),
            Some(a.id().into()),
        )
        .await;
    assert!(failed.is_err());
    let app_guard = app.lock().await;
    let db = rusqlite::Connection::open(app_guard.durable_state_store().path()).unwrap();
    let rejected: i64 = db.query_row("SELECT count(*) FROM durable_state_events WHERE kind='room.obligation.dispatch_receipt' AND json_extract(payload_json,'$.dispatch_state')='rejected'", [], |r|r.get(0)).unwrap();
    assert_eq!(
        rejected, 1,
        "known queue rejection must close only its dispatch intent"
    );
    drop(app_guard);
    // MP-08 / MP-10 / MP-11 A01-S04: caller-owned saved runs retain their public
    // execution bindings. Running does not permit editing the peer.
    let legacy_run = {
        let app = app.lock().await;
        let mut sessions = app.sessions_mut();
        let workflow = sessions
            .create_workflow_controlled_by_metaagent(
                session.id(),
                Some("legacy-peer-binding".into()),
                Some(a.id().into()),
            )
            .unwrap();
        let node = sessions
            .add_workflow_node(session.id(), workflow.id(), a.id())
            .unwrap();
        sessions
            .add_workflow_node(session.id(), workflow.id(), peer.id())
            .unwrap();
        let endpoint = sessions
            .create_workflow_endpoint(session.id(), workflow.id(), node.id(), None)
            .unwrap();
        let run = sessions
            .invoke_workflow_endpoint(session.id(), workflow.id(), endpoint.id(), None)
            .unwrap();
        let mut restored = sessions.get_session(session.id()).unwrap();
        let stored = restored.workflow_run_mut(run.id()).unwrap();
        *stored = stored.clone().with_creator(Some(a.id().into()));
        stored.set_status(crate::session::WorkflowRunStatus::Paused);
        sessions.restore_session(restored);
        run.id().to_string()
    };
    let (resumed, _) = router
        .runtime_state
        .execute_workflow_request(
            LocalDaemonRequest::ResumeWorkflowRun(crate::local::ResumeWorkflowRunRequest {
                session_id: session.id().into(),
                workflow_run_ref: legacy_run,
            }),
            a.owner_user_id().into(),
            Some(a.id().into()),
        )
        .await;
    // This restored fixture has no rendered stopped turn to resume. Admission
    // must reach the run-state check rather than reject its public peer graph.
    assert!(
        matches!(
            resumed,
            Err(crate::DaemonError::InvalidWorkflowRunState { .. })
        ),
        "MP-08 / MP-10 / MP-11 A01-S04: public peer graph passes admission: {resumed:?}"
    );
    // Row 405 (PA11): the owner's agent renames another of the owner's agents.
    let peer_alias = room_command(&router, &auth_a, "agent alias peer stolen").await;
    assert!(peer_alias.ok, "{peer_alias:?}");
    // The raw/native typed request path agrees.
    assert!(router
        .runtime_state
        .authorize_room_agent_request(
            a.id(),
            &LocalDaemonRequest::AliasAgent(crate::local::AliasAgentRequest {
                session_id: session.id().into(),
                agent_id: peer.id().into(),
                alias: "stolen".into()
            })
        )
        .is_ok());
    // MP-11: raw/native host-shaped requests cannot broaden descendant rights.
    let project_id = app
        .lock()
        .await
        .session_state_store()
        .get_session(session.id())
        .unwrap()
        .project_id()
        .to_string();
    // Row 405 (PA8): ending and archiving are the owner's ordinary actions, deleting a Project too.
    // Deleting a Room stays the creator's: the Room the agent runs in is the owner's to delete.
    let delete_room: LocalDaemonRequest = serde_json::from_value(
        serde_json::json!({"DeleteSession":{"session_ref":session.id(),"workspace_id":null}}),
    )
    .unwrap();
    assert!(router
        .runtime_state
        .authorize_room_agent_request(a.id(), &delete_room)
        .is_err());
    for value in [
        serde_json::json!({"EndSession":{"session_id":session.id()}}),
        serde_json::json!({"ArchiveProject":{"project_id":project_id}}),
        serde_json::json!({"DeleteProject":{"project_id":project_id}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
        assert!(router
            .runtime_state
            .authorize_room_agent_request(a.id(), &request)
            .is_ok());
    }
    let takeover: LocalDaemonRequest = serde_json::from_value(serde_json::json!(
        {"UpdateAgentProfile":{"session_id":session.id(),"agent_id":peer.id(),"model":"takeover"}}
    ))
    .unwrap();
    // Row 405: a peer of the same owner, at the same permission, controls it too.
    assert!(router
        .runtime_state
        .authorize_room_agent_request(a.id(), &takeover)
        .is_ok());
    // Neither aliases nor a stale provider-run credential can revive an actor.
    // Row 405 (PA11): the owner's agent's rename above took effect.
    {
        let app = app.lock().await;
        assert_eq!(
            app.agents().get_agent(peer.id()).unwrap().alias(),
            Some("stolen")
        );
    }
    router
        .runtime_state
        .authorize_room_provider_epoch(Some(a.id()), Some("stale-run"))
        .unwrap_err();
}

// MP-08 / MP-11, A01/G18: fail the real writer before the creation side effect.
#[test]
fn room_admission_writer_failure_prevents_agent_creation() {
    let env = TestMetaRuntimeEnv::new("room-writer-failure");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, session.id(), actor.id());
    let connection = rusqlite::Connection::open(app.durable_state_store().path()).unwrap();
    connection.execute_batch("CREATE TRIGGER fail_room_intent BEFORE INSERT ON durable_state_events WHEN NEW.kind = 'room.obligation.registered' BEGIN SELECT RAISE(FAIL, 'injected room registration failure'); END;").unwrap();
    // Base compatibility: old decoders ignore the authoritative creator field.
    let mut value = serde_json::to_value(
        CreateAgentRequest::new(session.id(), "dev-stub").with_alias("not-created"),
    )
    .unwrap();
    value["parent_agent_id"] = serde_json::json!({"agent_id": actor.id()});
    let request = serde_json::from_value(value).unwrap();
    let failed = crate::app::KernelSessionService::new(&mut app).spawn_agent(request);
    assert!(
        failed.is_err(),
        "A01/G18: no success before durable registration"
    );
    assert_eq!(app.agents().get_session_agents(session.id()).len(), 1);
    connection
        .execute_batch("DROP TRIGGER fail_room_intent;")
        .unwrap();
    let mut value = serde_json::to_value(
        CreateAgentRequest::new(session.id(), "dev-stub").with_alias("created-on-retry"),
    )
    .unwrap();
    value["parent_agent_id"] = serde_json::json!({"agent_id": actor.id()});
    let created = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(serde_json::from_value(value).unwrap())
        .unwrap();
    assert_eq!(app.agents().get_session_agents(session.id()).len(), 2);
    let count: i64 = connection
        .query_row(
            "SELECT count(*) FROM durable_state_events WHERE kind = 'room.obligation.registered'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "one committed creation intent after retry");
    let json = serde_json::to_value(created).unwrap();
    assert_eq!(json["parent_agent_id"]["agent_id"], actor.id());
}

// MP-08 / MP-11, A01/G10: a bounded trace wait cannot return on a replaced run.
#[test]
fn room_admission_trace_result_rechecks_provider_epoch() {
    run_large_stack_async_test("room-stale-trace-result", stale_trace_result);
}

async fn stale_trace_result() {
    let env = TestMetaRuntimeEnv::new("room-stale-trace");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("peer"))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth = run.runtime_mcp_auth_token().unwrap().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let subscribed = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.trace.subscribe",
            serde_json::json!({"agent_ref":peer.id()}),
        )
        .await
        .unwrap();
    assert!(subscribed.ok);
    let bound = router
        .runtime_state
        .with_room_provider_origin(Some(actor.id()), Some(run.id()));
    let future = bound.dispatch_meta_runtime_tool_call_for_agent(
        session.id(),
        actor.id(),
        "chariox.trace.wait",
        serde_json::json!({
            "subscription_id":subscribed.payload["subscription"]["subscription_id"],
            "wait_ms":100, "until":"worker_output", "limit":1
        }),
    );
    tokio::pin!(future);
    assert!(
        futures_util::poll!(future.as_mut()).is_pending(),
        "wait must cross a real async boundary"
    );
    {
        let mut app = app.lock().await;
        app.providers_mut()
            .terminate_run_provider_only(session.id(), run.id())
            .unwrap();
        launch_test_provider(
            &mut app,
            session.id(),
            actor.id(),
            "dev-stub",
            "dev-stub",
            "replacement-model",
        );
    }
    assert!(
        future.await.is_err(),
        "A01/G10: a stale provider run must not receive a post-wait result"
    );
}

// MP-08 / MP-11, A01/G18: distinguish rejected creation from committed effects.
#[test]
fn room_admission_receipt_failure_preserves_created_resource_identity() {
    assert_post_creation_failure_identifies_resource("room.obligation.dispatch_receipt");
}

#[test]
fn room_admission_creation_event_failure_preserves_created_resource_identity() {
    assert_post_creation_failure_identifies_resource("agent.created");
}

fn assert_post_creation_failure_identifies_resource(kind: &str) {
    assert!(["agent.created", "room.obligation.dispatch_receipt"].contains(&kind));
    let env = TestMetaRuntimeEnv::new("room-receipt-failure");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, session.id(), actor.id());
    let db = rusqlite::Connection::open(app.durable_state_store().path()).unwrap();
    db.execute_batch(&format!("CREATE TRIGGER fail_receipt BEFORE INSERT ON durable_state_events WHEN NEW.kind='{kind}' BEGIN SELECT RAISE(FAIL, 'effect metadata failure'); END;")).unwrap();
    let failed = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("created-despite-receipt-error")
                .with_parent_agent_id(actor.id()),
        )
        .unwrap_err();
    let child = app
        .agents()
        .get_session_agents(session.id())
        .into_iter()
        .find(|a| a.alias() == Some("created-despite-receipt-error"))
        .unwrap();
    let message = failed.to_string();
    assert!(
        message.contains(child.id()),
        "accepted resource identity missing: {message}"
    );
    assert!(
        message.contains("accepted") && message.contains("obligation-"),
        "dispatch disposition missing: {message}"
    );
}

#[test]
fn room_admission_known_creation_rejection_records_failed_intent() {
    let env = TestMetaRuntimeEnv::new("room-rejected-creation");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, session.id(), actor.id());
    let request = || {
        CreateAgentRequest::new(session.id(), "dev-stub")
            .with_alias("duplicate")
            .with_parent_agent_id(actor.id())
    };
    crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(request())
        .unwrap();
    assert!(crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(request())
        .is_err());
    let db = rusqlite::Connection::open(app.durable_state_store().path()).unwrap();
    let rejected: i64 = db.query_row("SELECT count(*) FROM durable_state_events WHERE kind='room.obligation.dispatch_receipt' AND json_extract(payload_json,'$.dispatch_state')='rejected'", [], |r|r.get(0)).unwrap();
    assert_eq!(
        rejected, 1,
        "known rejection must not leave an open dispatch intent"
    );
}

// MP-08/MP-11 A01: binding a peer is not implicit capability administration.
#[test]
fn room_admission_workflow_binding_cannot_grant_peer_extensions() {
    crate::test_support::isolated_env_test!();
    let env = TestMetaRuntimeEnv::new("room-peer-capability");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    // Supplementary authored capability in disposable test workspace, never acceptance.
    let script = workspace.join(".chariox/scripts/am1-source-regression-only");
    std::fs::create_dir_all(&script).unwrap();
    std::fs::write(script.join("script.py"), "print('ok')\n").unwrap();
    std::fs::write(
        script.join("metadata.json"),
        format!(
            r#"{{"name":"am1-source-regression-only","runtime":"python","entrypoint":"script.py","description":"Source regression capability.","input_schema":{{}},"definition_hash":"{}"}}"#,
            "a".repeat(64)
        ),
    )
    .unwrap();
    let envs = workspace.join(".chariox/envs");
    std::fs::create_dir_all(&envs).unwrap();
    std::fs::write(
        envs.join("python.json"),
        r#"{"name":"python","runtime":{"type":"python","python":"/usr/bin/python3"}}"#,
    )
    .unwrap();
    crate::runtime::capability_registry::ensure_script_exists(
        Some(&workspace.to_string_lossy()),
        "am1-source-regression-only",
    )
    .unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("peer"))
        .unwrap();
    let definition: crate::workflow_code::WorkflowCodeDefinition = serde_json::from_value(serde_json::json!({
        "workflow":{"alias":"unadmitted-peer-grants"},
        "nodes":[{"handle":"review", "agent":{"kind":"existing","agent_ref":peer.id()},
            "can_complete_workflow_run":true, "extensions":[{"kind":"script","name":"am1-source-regression-only","environment":"python"}]}],
        "endpoints":[{"handle":"entry","entry_node":"review"}],
    })).unwrap();
    // MP-08/MP-11: target validation must report the same provisioning fence as apply.
    let limits = crate::config::WorkflowCodeLimitsConfig::default();
    let (_, validation) = crate::app::KernelSessionService::new(&mut app)
        .validate_workflow_code_definition_with_rebindings(
            session.id(),
            &definition,
            &limits,
            &[],
            &[],
            Some(actor.id()),
        )
        .unwrap();
    assert!(
        !validation.ok,
        "room validation must reject unadmitted capability provisioning: {validation:?}"
    );
    assert!(
        validation
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "unauthorized_extension_provisioning"),
        "{validation:?}"
    );
    let (_, owner_validation) = crate::app::KernelSessionService::new(&mut app)
        .validate_workflow_code_definition_with_rebindings(
            session.id(),
            &definition,
            &limits,
            &[],
            &[],
            None,
        )
        .unwrap();
    assert!(
        owner_validation.ok,
        "owner-authored validation retains its existing capability path: {owner_validation:?}"
    );
    let failed = crate::app::KernelSessionService::new(&mut app).apply_workflow_code_definition(
        session.id(),
        &definition,
        &crate::config::WorkflowCodeLimitsConfig::default(),
        actor.owner_user_id().into(),
        Some(actor.id().into()),
    );
    assert!(
        failed.is_err(),
        "regular room workflow cannot provision peer capabilities"
    );
    assert!(app
        .agents()
        .get_agent(peer.id())
        .unwrap()
        .extension_grants()
        .is_empty());
    assert!(app
        .sessions()
        .get_session(session.id())
        .unwrap()
        .workflows()
        .is_empty());
}

// MP-11 F7: a compiler wait must not lock unrelated runtime traffic.
#[test]
fn security_f7_compiler_wait_releases_global_app_mutex() {
    run_large_stack_async_test("security-f7-compile-lock", compiler_does_not_lock_app);
}

async fn compiler_does_not_lock_app() {
    let env = TestMetaRuntimeEnv::new("security-f7-compile-lock");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut daemon = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(daemon));
    let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
    let marker = format!("// MP-11 F7 {}", workspace.display());
    let (started, release) = crate::workflow_code::compile_gate_for_test::install(&marker);
    let request =
        LocalDaemonRequest::ValidateWorkflowCode(crate::local::ValidateWorkflowCodeRequest {
            session_id: session.id().into(),
            node_path: "node".into(),
            source: marker + "\nworkflow.define({alias:'compile-lock'});",
            language: None,
            provider_rebindings: vec![],
            agent_rebindings: vec![],
        });
    let pending = tokio::spawn(async move {
        router
            .runtime_state
            .execute_workflow_request(request, "local-user".into(), None)
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .unwrap()
        .unwrap();
    let available = tokio::time::timeout(Duration::from_millis(200), app.lock())
        .await
        .is_ok();
    drop(release);
    let _ = pending.await.unwrap();
    assert!(available, "MP-11 F7: compiler holds the global app lock");
}

// MP-11 F7 / review R1: exercise authenticated Room create/update, not just validation.
#[test]
fn security_f7_room_artifact_create_timeout_keeps_other_rooms_responsive() {
    run_large_stack_async_test("security-f7-artifact-create", || artifact_timeout(false));
}

#[test]
fn security_f7_room_artifact_update_timeout_keeps_other_rooms_responsive() {
    run_large_stack_async_test("security-f7-artifact-update", || artifact_timeout(true));
}

async fn artifact_timeout(update: bool) {
    let env = TestMetaRuntimeEnv::new("security-f7-artifact-timeout");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.user_config.workflow.code = Some(crate::config::UserWorkflowCodeConfig {
        script_timeout_ms: Some(2_000),
        ..Default::default()
    });
    let mut daemon = DaemonApp::bootstrap(config.clone()).unwrap();
    let (room, actor) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let actor_run = launch_test_provider(
        &mut daemon,
        room.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth = actor_run.runtime_mcp_auth_token().unwrap().to_owned();
    let (_, other) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let other_run = launch_test_provider(
        &mut daemon,
        other.session_id(),
        other.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let other_auth = other_run.runtime_mcp_auth_token().unwrap().to_owned();
    let registry = crate::workflow_code::WorkflowCodeArtifactRegistry::new(vec![config
        .workflow_code_artifact_root()
        .join("rooms")
        .join(room.id())]);
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(daemon)), 4);
    if update {
        let created = router.dispatch_authenticated_runtime_tool_call(&auth, "chariox.workflow_code.create", serde_json::json!({"name":"timeout-check", "source":format!("workflow.define({{alias:'timeout-check'}});const node=workflow.node({{handle:'self',agent:workflow.existingAgent('{}'),canCompleteWorkflowRun:true}});workflow.endpoint(node,{{handle:'entry'}});",actor.id())})).await.unwrap();
        assert!(created.ok, "{created:?}");
    }
    let before = registry.get("timeout-check").unwrap();
    let marker = format!("// MP-11 F7 {}", workspace.display());
    let (started, release) = crate::workflow_code::compile_gate_for_test::install(&marker);
    let pending = tokio::spawn({
        let router = router.clone();
        async move {
            router.dispatch_authenticated_runtime_tool_call(&auth, if update {"chariox.workflow_code.update"} else {"chariox.workflow_code.create"}, serde_json::json!({"name":"timeout-check", "source":format!("{marker}\nwhile (true) {{}}") })).await
        }
    });
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .unwrap()
        .unwrap();
    // Release the test gate: the actual isolated script runs to its real timeout.
    drop(release);
    let responsive = tokio::time::timeout(
        Duration::from_millis(500),
        router.dispatch_authenticated_runtime_tool_call(
            &other_auth,
            "chariox.workflow_code.list",
            serde_json::json!({}),
        ),
    )
    .await;
    let compiler_result = pending.await.unwrap();
    let failure = compiler_result.as_ref().err().map(ToString::to_string);
    assert!(failure.as_deref().is_some_and(|message| message.contains("timeout") || message.contains("timed out")), "MP-11 F7: script must reach its execution timeout, not fail during compiler startup: {compiler_result:?}");
    assert_eq!(
        registry.get("timeout-check").unwrap().map(|a| a.metadata),
        before.map(|a| a.metadata),
        "timed-out compilation must not change stored source"
    );
    assert!(
        responsive.is_ok_and(|result| result.is_ok_and(|result| result.ok)),
        "MP-11 F7: Room artifact compilation blocks another room's command"
    );
}

// MP-11 F5: a command admitted under a provider epoch must retain it in the lane.
#[test]
fn security_f5_workflow_lane_rechecks_queued_provider_epoch() {
    run_large_stack_async_test("security-f5-workflow-epoch", queued_workflow_epoch);
}

async fn queued_workflow_epoch() {
    let env = TestMetaRuntimeEnv::new("security-f5-workflow-epoch");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut daemon = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut daemon,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let app = Arc::new(Mutex::new(daemon));
    let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
    let mut state = router.runtime_state.clone();
    let probe = Arc::new(tokio::sync::Notify::new());
    state.observe_app_lock_wait_for_test(probe.clone());
    let lane = crate::runtime::workflow_actor::WorkflowRuntime::new(
        state.clone(),
        router.session_projection.clone(),
        router.agent_runtime_projection.clone(),
    );
    let mut guard = app.lock().await;
    let request =
        LocalDaemonRequest::ValidateWorkflowCode(crate::local::ValidateWorkflowCodeRequest {
            session_id: session.id().into(),
            node_path: "node".into(),
            source: "workflow.define({alias:'lane-blocker'});".into(),
            language: None,
            provider_rebindings: vec![],
            agent_rebindings: vec![],
        });
    let first = tokio::spawn({
        let lane = lane.clone();
        async move {
            let command = crate::runtime::command::KernelCommand::from_local_request(
                "f5-blocker",
                None,
                None,
                &request,
            );
            lane.dispatch_workflow_command(command, request).await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), probe.notified())
        .await
        .unwrap();
    state
        .authorize_room_provider_epoch(Some(actor.id()), Some(run.id()))
        .unwrap();
    let request = LocalDaemonRequest::CreateWorkflow(crate::local::CreateWorkflowRequest {
        session_id: session.id().into(),
        alias: Some("stale-mutation".into()),
    });
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "f5-stale", None, None, &request,
    );
    command.caller.metaagent_id = Some(actor.id().into());
    command.provider_run_id = Some(run.id().into());
    let second = tokio::spawn({
        let lane = lane.clone();
        async move { lane.dispatch_workflow_command(command, request).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while lane
            .queue_snapshots()
            .await
            .iter()
            .all(|queue| queue.queued_commands == 0)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    guard
        .providers_mut()
        .terminate_run_provider_only(session.id(), run.id())
        .unwrap();
    launch_test_provider(
        &mut guard,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "replacement",
    );
    drop(guard);
    let _ = first.await.unwrap();
    let response = second.await.unwrap();
    assert!(
        response.is_err(),
        "MP-11 F5: stale queued workflow mutation succeeded: {response:?}"
    );
    assert!(app
        .lock()
        .await
        .sessions()
        .resolve_workflow_ref(session.id(), "stale-mutation")
        .is_err());
}

// MP-11 R1: two authenticated Room callers must not publish the same name.
#[test]
fn room_admission_concurrent_registry_add_preserves_winner_identity() {
    run_large_stack_async_test("room-registry-add-race", concurrent_registry_add);
}

async fn concurrent_registry_add() {
    let env = TestMetaRuntimeEnv::new("room-registry-add-race");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.user_config.state.path = Some(env.root.join("state/state.db").display().to_string());
    let mut daemon = DaemonApp::bootstrap(config.clone()).unwrap();
    let (room, actor) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut daemon)
        .spawn_agent(CreateAgentRequest::new(room.id(), "dev-stub").with_alias("peer"))
        .unwrap();
    let mut auth = Vec::new();
    for agent in [&actor, &peer] {
        let run = launch_test_provider(
            &mut daemon,
            room.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        auth.push(run.runtime_mcp_auth_token().unwrap().to_owned());
    }
    let registry_root = config
        .workflow_registry_root()
        .join("rooms")
        .join(room.id());
    let registry = crate::workflow_code::WorkflowRegistry::new(None, Some(registry_root.clone()));
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(daemon)), 4);
    let marker = format!("// MP-11 R1 {}", workspace.display());
    let source = format!("{marker}\nworkflow.define({{alias:'winner'}});const node=workflow.node({{handle:'self',agent:workflow.existingAgent('{}'),canCompleteWorkflowRun:true}});workflow.endpoint(node,{{handle:'entry'}});", actor.id());
    let losing_source = source
        .replace("winner", "loser")
        .replace(actor.id(), peer.id());
    let (started, release) = crate::workflow_code::compile_gate_for_test::install(&marker);
    let first = tokio::spawn({
        let router = router.clone();
        let auth = auth[0].clone();
        let source = source.clone();
        async move {
            router.dispatch_authenticated_runtime_tool_call(&auth, "chariox.workflow_registry.add", serde_json::json!({"name":"same-name", "source":{"kind":"single_file", "source":source}})).await
        }
    });
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .unwrap()
        .unwrap();
    // The first job has written source and is compiling outside the app mutex.
    let second = tokio::time::timeout(Duration::from_secs(10),
        router.dispatch_authenticated_runtime_tool_call(&auth[1], "chariox.workflow_registry.add", serde_json::json!({"name":"same-name", "source":{"kind":"single_file", "source":losing_source}}))).await;
    drop(release);
    let first = first.await.unwrap();
    let second = second.expect("same-name addition should reject without waiting on compilation");
    assert!(
        second
            .as_ref()
            .err()
            .is_some_and(|e| e.to_string().contains("conflict")),
        "MP-11 R1: losing Room job needs a clear name conflict: {second:?}"
    );
    let first = first.expect("reserved first job must publish its own entry");
    assert!(first.ok, "{first:?}");
    let winner = registry
        .resolve("same-name")
        .expect("winner source and file hashes must resolve together");
    assert_eq!(winner.source, source);
    assert_eq!(
        winner.metadata.created_by_agent_id.as_deref(),
        Some(actor.id())
    );
    assert_eq!(
        winner.metadata.source_sha256,
        crate::workflow_code::sha256_hex(source.as_bytes())
    );
    let compile = crate::workflow_code::compile_workflow_code_javascript(
        "node",
        &source,
        &config.workflow_code_limits(),
    )
    .unwrap();
    assert_eq!(
        winner.metadata.definition_sha256,
        Some(crate::workflow_code::workflow_code_definition_sha256_hex(
            &compile.definition
        ))
    );
    let added_entry = &first.payload["WorkflowRegistryEntryAdded"]["entry"];
    let stored = serde_json::to_value(&winner.metadata).unwrap();
    for field in ["name", "source_sha256", "definition_sha256", "validation"] {
        assert_eq!(added_entry[field], stored[field], "{field}");
    }
    assert!(
        !std::fs::read_dir(&registry_root).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".tmp-")),
        "each job must remove only its own staging directory"
    );
}

// MP-08 / MP-10 / MP-11 (VS-S4-1, VS-S4-2): a room agent subscribes itself and only itself.
#[test]
fn room_admission_agent_subscribes_only_itself_to_a_notification() {
    run_large_stack_async_test(
        "room-notification-subscribe",
        room_notification_subscription,
    );
}

async fn room_notification_subscription() {
    let env = TestMetaRuntimeEnv::new("room-notification-subscribe");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("peer"))
        .unwrap();
    let auth = launch_test_provider(
        &mut app,
        session.id(),
        a.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    )
    .runtime_mcp_auth_token()
    .unwrap()
    .to_string();
    let workflow = {
        let mut sessions = app.sessions_mut();
        let workflow = sessions
            .create_workflow(session.id(), Some("pipeline".into()))
            .unwrap();
        let node = sessions
            .add_workflow_node(session.id(), workflow.id(), "agent")
            .unwrap();
        let mut state = sessions.get_session(session.id()).unwrap();
        state
            .workflow_mut(workflow.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        sessions.restore_session(state);
        workflow.id().to_string()
    };
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let runtime = router.runtime_state();
    let owner = {
        let app = app.lock().await;
        let state = app.sessions().get_session(session.id()).unwrap();
        app.durable_state_store()
            .persist_workflow_runtime_transition(&state, "room notification fixture")
            .unwrap();
        state.owner_user_id().to_owned()
    };
    runtime
        .execute_workflow_notification_request(
            crate::local::LocalDaemonRequest::RegisterWorkflowNotificationSource(
                crate::local::RegisterWorkflowNotificationSourceRequest {
                    session_id: session.id().into(),
                    workflow_ref: workflow,
                    exit_node_id: "exit-1".into(),
                    enabled: true,
                },
            ),
            &owner,
        )
        .unwrap();

    let triggers = |agent: String| {
        let app = Arc::clone(&app);
        let room = session.id().to_string();
        async move {
            app.lock()
                .await
                .sessions()
                .get_session(&room)
                .unwrap()
                .agent_triggers()
                .iter()
                .filter(|t| t.agent_id() == agent)
                .cloned()
                .collect::<Vec<_>>()
        }
    };
    let created = room_command(
        &router,
        &auth,
        "trigger notification pipeline Summarize what failed",
    )
    .await;
    assert!(created.ok, "{:?}", created.payload);
    assert_eq!(created.payload["response"]["type"], "AgentTriggerCreated");
    let own = triggers(a.id().to_string()).await;
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].prompt(), "Summarize what failed");
    assert!(matches!(
        own[0].source(),
        crate::session::AgentTriggerSource::Notification { display_name, .. } if display_name == "pipeline"
    ));
    assert!(
        triggers(peer.id().to_string()).await.is_empty(),
        "a peer is never subscribed"
    );

    for refused in [
        "trigger notification pipeline --agent peer",
        "trigger notification nothing-like-this",
        "trigger steer",
    ] {
        assert!(!room_command(&router, &auth, refused).await.ok, "{refused}");
    }
    assert!(triggers(peer.id().to_string()).await.is_empty());

    // An agent removes only its own triggers.
    let peer_trigger = app
        .lock()
        .await
        .sessions_mut()
        .create_agent_schedule_trigger(
            session.id(),
            peer.id(),
            &owner,
            crate::session::AgentSchedule::interval(60, crate::session::AgentTriggerRepeat::Every),
            crate::session::AgentTriggerBusyPolicy::Queue,
            None,
        )
        .unwrap();
    assert!(
        !room_command(
            &router,
            &auth,
            &format!("trigger remove {}", peer_trigger.id())
        )
        .await
        .ok
    );
    let removed = room_command(&router, &auth, &format!("trigger remove {}", own[0].id())).await;
    assert!(removed.ok, "{:?}", removed.payload);
    assert!(triggers(a.id().to_string()).await.is_empty());
    let listed = router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.notification_sources",
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert!(listed.ok);
    let source = listed.payload["workflows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|source| source["display_name"] == "pipeline")
        .unwrap()["source"]
        .clone();
    assert!(router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.notification_subscribe",
            serde_json::json!({"source":source,"prompt":"Read the run","agent":peer.id()})
        )
        .await
        .is_err());
    assert!(router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.notification_subscribe",
            serde_json::json!({"source":source,"prompt":"Read the run","delivery":"steer"})
        )
        .await
        .is_err());
    let created = router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "mcp__chariox__chariox_notification_subscribe",
            serde_json::json!({"source":source,"prompt":"Read the run and reply"}),
        )
        .await
        .unwrap();
    assert!(created.ok, "{:?}", created.payload);
    let own = triggers(a.id().to_string()).await;
    assert_eq!(own.len(), 1);
    assert!(router
        .dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox.notification_unsubscribe",
            serde_json::json!({"trigger_id":peer_trigger.id()})
        )
        .await
        .is_err());
    assert!(
        router
            .dispatch_authenticated_runtime_tool_call(
                &auth,
                "chariox.notification_unsubscribe",
                serde_json::json!({"trigger_id":own[0].id()})
            )
            .await
            .unwrap()
            .ok
    );
    assert!(triggers(a.id().to_string()).await.is_empty());
}

// A room agent's typed request is confined to its own room whichever way the request names the
// room: a plain `session_id`, a batch over several rooms, or a kernel request whose membership
// scope is empty because the handler checks the agent owner itself.
#[test]
fn room_admission_fence_reads_every_way_a_request_names_another_room() {
    run_large_stack_async_test("room-fence-other-room", other_room_fence);
}

async fn other_room_fence() {
    let env = TestMetaRuntimeEnv::new("room-fence-other-room");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut room = |name: &str| {
        let workspace = env.root.join(name);
        std::fs::create_dir_all(&workspace).unwrap();
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap()
    };
    let (own, actor) = room("own");
    let (other, _) = room("other");
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let launch = |session: &str| {
        serde_json::json!({"session_id":session,"agent_id":null,"adapter_key":"dev-stub",
            "provider":"dev-stub","account_profile":"default","model":"m","variant":null})
    };
    let naming = |room: &str| {
        [
            (
                "UndoTurn",
                serde_json::json!({"UndoTurn":{"session_id":room}}),
            ),
            (
                "SetWorkspaceLiveSyncMode",
                serde_json::json!({"SetWorkspaceLiveSyncMode":{"session_id":room,"mode":"tracked"}}),
            ),
            (
                "GenerateWorkspaceCommitMessage",
                serde_json::json!({"GenerateWorkspaceCommitMessage":{"workspace_id":"w",
                    "worktree_id":"w","compare_ref":null,"session_id":room,"agent_id":"x"}}),
            ),
            (
                "AcceptAppHostAction",
                serde_json::json!({"AcceptAppHostAction":{"session_id":room,"operation_id":"o"}}),
            ),
            (
                "SaveAppFileExport",
                serde_json::json!({"SaveAppFileExport":{"session_id":room,"operation_id":"o"}}),
            ),
            (
                "GrantAppFile",
                serde_json::json!({"GrantAppFile":{"session_id":room,"operation_id":"o","files":[]}}),
            ),
            (
                "ApplyWorkflowCodeArtifact",
                serde_json::json!({"ApplyWorkflowCodeArtifact":{"session_id":room,"name":"n",
                    "provider_rebindings":[],"agent_rebindings":[]}}),
            ),
            (
                "RunWorkflowCodeArtifact",
                serde_json::json!({"RunWorkflowCodeArtifact":{"session_id":room,"name":"n",
                    "provider_rebindings":[],"agent_rebindings":[],"endpoint":null,
                    "queue_ref":null,"prompt":"p"}}),
            ),
            (
                "RebuildWorkflowCodeSource",
                serde_json::json!({"RebuildWorkflowCodeSource":{"session_id":room,
                    "workflow_ref":"w","expected_workflow_revision":1,"confirm":true}}),
            ),
            (
                "UpdateWorkflowCodeSourceFromWorkflow",
                serde_json::json!({"UpdateWorkflowCodeSourceFromWorkflow":{"session_id":room,
                    "workflow_ref":"w","expected_workflow_revision":1,
                    "expected_generated_source_sha256":null,"confirm":true}}),
            ),
        ]
    };
    let admitted = |value: serde_json::Value| {
        let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
        router
            .runtime_state
            .authorize_room_agent_request(actor.id(), &request)
            .is_ok()
    };
    let leaked: Vec<_> = naming(other.id())
        .into_iter()
        .filter(|(_, value)| admitted(value.clone()))
        .map(|(name, _)| name)
        .collect();
    assert!(leaked.is_empty(), "admitted for another room: {leaked:?}");
    let refused_own: Vec<_> = naming(own.id())
        .into_iter()
        .filter(|(_, value)| !admitted(value.clone()))
        .map(|(name, _)| name)
        .collect();
    assert!(
        refused_own.is_empty(),
        "refused in its own room: {refused_own:?}"
    );
    let batch = |rooms: &[&str]| {
        serde_json::json!({"LaunchProviderRuns":{"launches":
            rooms.iter().map(|room| launch(room)).collect::<Vec<_>>()}})
    };
    assert!(admitted(batch(&[own.id(), own.id()])));
    assert!(
        !admitted(batch(&[own.id(), other.id()])),
        "a batch reaching another room"
    );
}

// Row 405 (PA8): ending, deleting and archiving the owner's Rooms and Projects are ordinary owner
// actions for the owner's agents, whether or not the Room tool surface is switched on.
#[test]
fn room_admission_admits_teardown_with_room_agent_tools_off() {
    run_large_stack_async_test("room-teardown-tools-off", teardown_with_tools_off);
}

async fn teardown_with_tools_off() {
    let env = TestMetaRuntimeEnv::new("room-teardown-tools-off");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = false;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let project_id = session.project_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    assert!(!router.runtime_state.room_agent_tools_enabled());
    for value in [
        serde_json::json!({"EndSession":{"session_id":session.id()}}),
        serde_json::json!({"DeleteSession":{"session_ref":session.id(),"workspace_id":null}}),
        serde_json::json!({"ArchiveProject":{"project_id":project_id}}),
        serde_json::json!({"DeleteProject":{"project_id":project_id}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(
            router
                .runtime_state
                .authorize_room_agent_request(actor.id(), &request)
                .is_ok(),
            "{value} was refused to the owner's agent"
        );
    }
}

// L10-RECURRING-SCHEDULE: an agent sets up its own heartbeat as one recurring schedule trigger.
#[test]
fn room_admission_agent_sets_up_its_own_recurring_schedule() {
    run_large_stack_async_test("room-own-schedule", room_own_schedule);
}

async fn room_own_schedule() {
    let env = TestMetaRuntimeEnv::new("room-own-schedule");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("peer"))
        .unwrap();
    let auth = launch_test_provider(
        &mut app,
        session.id(),
        a.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    )
    .runtime_mcp_auth_token()
    .unwrap()
    .to_string();
    let prompt_owner = app.prompt_state_owner();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let triggers = |agent: String| {
        let app = Arc::clone(&app);
        let room = session.id().to_string();
        async move {
            app.lock()
                .await
                .sessions()
                .get_session(&room)
                .unwrap()
                .agent_triggers()
                .iter()
                .filter(|t| t.agent_id() == agent)
                .cloned()
                .collect::<Vec<_>>()
        }
    };

    let every = room_command(
        &router,
        &auth,
        "trigger add schedule --every 2m --prompt 'Heartbeat: check the build'",
    )
    .await;
    assert!(every.ok, "{:?}", every.payload);
    assert_eq!(every.payload["response"]["type"], "AgentTriggerCreated");
    let cron = room_command(
        &router,
        &auth,
        "trigger add schedule --cron '0 */5 * * * *' --timezone Europe/Berlin",
    )
    .await;
    assert!(cron.ok, "{:?}", cron.payload);
    let own = triggers(a.id().to_string()).await;
    assert_eq!(own.len(), 2);
    let heartbeat = serde_json::to_value(&own[0]).unwrap();
    assert_eq!(heartbeat["prompt"], "Heartbeat: check the build");
    assert_eq!(
        heartbeat["source"],
        serde_json::json!({
            "kind": "schedule", "trigger": {"kind": "interval", "every_seconds": 120},
            "repeat": "every", "overlap_policy": "skip",
            "next_run_at_ms": own[0].next_run_at_ms(),
        }),
        "until it is deleted: no max runs"
    );
    assert_eq!(
        serde_json::to_value(&own[1]).unwrap()["source"]["trigger"],
        serde_json::json!({"kind": "cron", "expression": "0 */5 * * * *", "timezone": "Europe/Berlin"})
    );
    assert!(triggers(peer.id().to_string()).await.is_empty());

    for refused in [
        "trigger add schedule --every 0m",
        "trigger add schedule --every 2x",
        "trigger add schedule --every 30秒",
        "trigger add schedule --cron '0 9 * * *'",
        "trigger add schedule --cron '0 0 9 * * *' --timezone Mars/Olympus",
        "trigger add schedule --every 2m --cron '0 0 9 * * *'",
        "trigger add schedule --every 2m --agent peer",
        "trigger add schedule",
        "trigger add http",
    ] {
        let result = room_command(&router, &auth, refused).await;
        assert!(!result.ok, "{refused}: {:?}", result.payload);
    }
    assert_eq!(triggers(a.id().to_string()).await.len(), 2);

    let listed = room_command(&router, &auth, "trigger list").await;
    assert!(listed.ok, "{:?}", listed.payload);
    let rows = listed.payload["response"]["triggers"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], own[0].id());
    assert_eq!(rows[0]["schedule"], "every 120s");
    assert_eq!(rows[1]["schedule"], "0 */5 * * * * · Europe/Berlin");

    // Each firing is one prompt of the agent that set it up, queued behind its running turn.
    router
        .runtime_state()
        .fire_due_agent_triggers(own[0].next_run_at_ms())
        .await;
    let (active, queued) = prompt_owner.state_parts(&session, a.id());
    let firings = active
        .iter()
        .chain(queued.iter())
        .filter(|prompt| prompt.agent_trigger_id() == Some(own[0].id()))
        .count();
    assert_eq!(firings, 1);
    assert!(prompt_owner.state_parts(&session, peer.id()).1.is_empty());

    let removed = room_command(&router, &auth, &format!("trigger remove {}", own[0].id())).await;
    assert!(removed.ok, "{:?}", removed.payload);
    let left = triggers(a.id().to_string()).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id(), own[1].id());
}

// PA10 (row 419): an orchestrator in one room takes back and re-arms the usage-limit resume of the
// owner's agent in another room with no card, as the owner can in the agent pane. Other settings
// of an agent in another room stay out of reach.
#[test]
fn room_admission_takes_back_a_resume_in_another_room_of_the_owner() {
    run_large_stack_async_test("room-resume-other-room", resume_in_other_room);
}

async fn resume_in_other_room() {
    let env = TestMetaRuntimeEnv::new("room-resume-other-room");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut room = |name: &str| {
        let workspace = env.root.join(name);
        std::fs::create_dir_all(&workspace).unwrap();
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap()
    };
    let (orchestrator_room, orchestrator) = room("orchestrator");
    let (other, stopped) = room("stopped");
    crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            orchestrator_room.id(),
            format!("metaagent:{}:commands", orchestrator.id()),
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
        ))
        .unwrap();
    let auth = launch_test_provider(
        &mut app,
        orchestrator_room.id(),
        orchestrator.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    )
    .runtime_mcp_auth_token()
    .unwrap()
    .to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let change = |usage_limit, permission_level| {
        LocalDaemonRequest::UpdateAgentConfig(crate::local::UpdateAgentConfigRequest {
            session_id: other.id().to_string(),
            agent_id: stopped.id().to_string(),
            execution_mode: None,
            clear_execution_mode: false,
            permission_level,
            clear_permission_level: false,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            workspace_id: None,
            clear_workspace_id: false,
            worktree_id: None,
            clear_worktree_id: false,
            usage_limit,
            reason: None,
        })
    };
    for action in [
        crate::local::UsageLimitStopAction::Cancel,
        crate::local::UsageLimitStopAction::ResumeWhenBack,
    ] {
        let request = change(Some(action.clone()), None);
        let admitted = router
            .runtime_state
            .authorize_room_agent_request(orchestrator.id(), &request);
        assert!(admitted.is_ok(), "{action:?}: {admitted:?}");
    }
    // PA11: other settings too, as another of the owner's agents whose permission covers it.
    let settings = change(None, Some(crate::provider::AgentPermissionLevel::Required));
    assert!(router
        .runtime_state
        .authorize_room_agent_request(orchestrator.id(), &settings)
        .is_ok());
    // The Room command end to end (the live drill found the session store refusing a caller
    // from another room here): the target has no usage-limit stop, so the kernel answers from
    // that state, past every authority check.
    for command in ["agent resume cancel", "agent resume"] {
        let command = format!("{command} {} --room {}", stopped.id(), other.id());
        let result = room_command(&router, &auth, &command).await;
        let error = result.payload["error"].as_str().unwrap_or_default();
        assert!(
            !result.ok && error.contains("not stopped by a usage limit"),
            "{command}: {result:?}"
        );
    }
}

// Row 405 (review of #1695): `agent resume` and `agent resume cancel` of a BLOCKED peer's task,
// through the Room command itself (parser, router, admission, settlement), for an agent in
// another Room of the same owner. A peer whose permission is lower than the target's is refused
// and the task stays blocked.
#[test]
fn room_admission_resumes_and_cancels_a_blocked_peer_in_another_room() {
    run_large_stack_async_test("room-blocked-peer", blocked_peer_in_other_room);
}

async fn blocked_peer_in_other_room() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    use crate::provider::AgentPermissionLevel::{Required, Yolo};
    let env = TestMetaRuntimeEnv::new("room-blocked-peer");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut room = |name: &str| {
        let workspace = env.root.join(name);
        std::fs::create_dir_all(&workspace).unwrap();
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap()
    };
    let (orchestrator_room, orchestrator) = room("orchestrator");
    let (other, to_resume) = room("blocked");
    let mut peer = |alias: &str| {
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(other.id(), "dev-stub").with_alias(alias))
            .unwrap()
    };
    let to_cancel = peer("to-cancel");
    let above = peer("above");
    for agent in [to_resume.id(), to_cancel.id(), above.id()] {
        crate::test_support::admit_room_test_turn(&mut app, other.id(), agent);
    }
    for (agent, level) in [
        (orchestrator.id(), Required),
        (to_resume.id(), Required),
        (to_cancel.id(), Required),
        (above.id(), Yolo),
    ] {
        app.agents()
            .update_agent_config(agent, None, Some(Some(level)), None, None)
            .unwrap();
    }
    crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            orchestrator_room.id(),
            format!("metaagent:{}:commands", orchestrator.id()),
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
        ))
        .unwrap();
    let auth = launch_test_provider(
        &mut app,
        orchestrator_room.id(),
        orchestrator.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    )
    .runtime_mcp_auth_token()
    .unwrap()
    .to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime = &router.runtime_state;
    let block = |agent: &str| runtime.block_admitted_task_for_test(other.id(), agent);
    let state = |task: &str| runtime.task_state_for_test(task);
    let (resume_task, cancel_task, held_task) = (
        block(to_resume.id()),
        block(to_cancel.id()),
        block(above.id()),
    );
    // A peer of the same permission resumes one and cancels the other, in another Room.
    let command = format!("agent resume {} --room {}", to_resume.id(), other.id());
    let result = room_command(&router, &auth, &command).await;
    assert!(result.ok, "{command}: {result:?}");
    assert_ne!(state(&resume_task), ExecutionState::Blocked, "{command}");
    let command = format!(
        "agent resume cancel {} --room {}",
        to_cancel.id(),
        other.id()
    );
    let result = room_command(&router, &auth, &command).await;
    assert!(result.ok, "{command}: {result:?}");
    assert_eq!(state(&cancel_task), ExecutionState::Cancelled, "{command}");
    // A peer with less permission than the target settles nothing.
    for command in ["agent resume cancel", "agent resume"] {
        let command = format!("{command} {} --room {}", above.id(), other.id());
        let result = room_command(&router, &auth, &command).await;
        assert!(!result.ok, "{command}: {result:?}");
        assert_eq!(state(&held_task), ExecutionState::Blocked, "{command}");
    }
}

// Row 405 (review of #1695): the owner's live agent reaches the downstream handlers of the owner's
// kernel too, not only the reach classifier: kernel files, access grants and the owner's cards
// through `chariox_kernel_request`.
#[test]
fn room_admission_an_owners_agent_reaches_kernel_files_grants_and_cards() {
    run_large_stack_async_test("room-owner-agent-handlers", owner_agent_handlers);
}

async fn owner_agent_handlers() {
    let env = TestMetaRuntimeEnv::new("room-owner-agent-handlers");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth = run.runtime_mcp_auth_token().unwrap().to_owned();
    let run_id = run.id().to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let file = workspace.join("owner-file.txt");
    std::fs::write(&file, "x").unwrap();
    let call = |request: serde_json::Value| {
        router.dispatch_authenticated_runtime_tool_call(
            &auth,
            "chariox_kernel_request",
            serde_json::json!({ "request": request }),
        )
    };
    for request in [
        serde_json::json!({"StatKernelFile": {"path": file.to_string_lossy(), "with_sha256": false}}),
        serde_json::json!({"ListKernelDirectory": {"path": workspace.to_string_lossy()}}),
        serde_json::json!({"ListKernelAccessGrants": {}}),
        serde_json::json!({"ListOwnerInteractions": {}}),
    ] {
        let result = call(request.clone()).await;
        assert!(matches!(&result, Ok(r) if r.ok), "{request}: {result:?}");
    }
    // Revoking a grant that does not exist may fail, but never for who is asking.
    let result =
        call(serde_json::json!({"RevokeKernelAccessGrant": {"grant_id": "no-such-grant"}})).await;
    let message = match &result {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(
        !message.contains("only a Chariox terminal")
            && !message.contains("only the kernel's owner"),
        "{result:?}"
    );
    // The file-change subscription asks the same question with only the caller: the owner's live
    // agent may watch files; a reach identity of a run that does not exist may not.
    let caller = |id: String| {
        let mut caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalIpc,
        )
        .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        caller.caller_id = id;
        caller.user_id = Some(agent.owner_user_id().to_owned());
        caller
    };
    let watch = |id: String| {
        router.authorize_file_watch(
            crate::runtime::command::KernelCommandSource::LocalIpc,
            caller(id),
        )
    };
    assert!(
        watch(format!("reach:{run_id}")).is_ok(),
        "the owner's live agent watches files"
    );
    assert!(
        watch("reach:no-such-run".into()).is_err(),
        "an unknown run's identity is refused"
    );
}

// PA11 (row 363): after a handover, an orchestrator controls a predecessor's agents in the same
// room (re-parents, renames, deletes) with no card: owner authority, not tree position.
#[test]
fn room_admission_an_owners_agent_controls_a_predecessors_agents() {
    run_large_stack_async_test("room-predecessor-lanes", predecessor_lanes);
}

async fn predecessor_lanes() {
    let env = TestMetaRuntimeEnv::new("room-predecessor-lanes");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, predecessor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let successor = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("successor"))
        .unwrap();
    let lane = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("lane"))
        .unwrap();
    app.agents()
        .set_parent_agent(
            lane.id(),
            Some(crate::agent::AgentRef::local(predecessor.id())),
        )
        .unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    for value in [
        serde_json::json!({"SetAgentParent":{"session_id":session.id(),"agent_id":lane.id(),
            "parent_agent_id":successor.id()}}),
        serde_json::json!({"AliasAgent":{"session_id":session.id(),"agent_id":lane.id(),"alias":"adopted"}}),
        serde_json::json!({"DestroyAgent":{"session_id":session.id(),"agent_id":lane.id()}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        let admitted = router
            .runtime_state
            .authorize_room_agent_request(successor.id(), &request);
        assert!(admitted.is_ok(), "{value}: {admitted:?}");
    }
}

// PA12 (row 405): an orchestrator in Room A names a predecessor's sub-agent in Room B by alias
// with `--room` and messages, resumes and deletes it, as the owner could. (The guest half, a
// refusal that names its reason, is peer_rooms::kernels_sender::a_guest_reaches_only_the_agents_of_its_own_room.)
#[test]
fn room_admission_an_orchestrator_names_a_predecessors_sub_agent_in_another_room() {
    run_large_stack_async_test(
        "room-predecessor-sub-agent",
        predecessor_sub_agent_in_another_room,
    );
}

async fn predecessor_sub_agent_in_another_room() {
    let env = TestMetaRuntimeEnv::new("room-predecessor-sub-agent");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut room = |name: &str| {
        let workspace = env.root.join(name);
        std::fs::create_dir_all(&workspace).unwrap();
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap()
    };
    let (orchestrator_room, orchestrator) = room("orchestrator");
    let (predecessor_room, predecessor) = room("predecessor");
    let lane = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(predecessor_room.id(), "dev-stub").with_alias("lane"))
        .unwrap();
    app.agents()
        .set_parent_agent(
            lane.id(),
            Some(crate::agent::AgentRef::local(predecessor.id())),
        )
        .unwrap();
    crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            orchestrator_room.id(),
            format!("metaagent:{}:commands", orchestrator.id()),
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
        ))
        .unwrap();
    let auth = launch_test_provider(
        &mut app,
        orchestrator_room.id(),
        orchestrator.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    )
    .runtime_mcp_auth_token()
    .unwrap()
    .to_owned();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let other = predecessor_room.id();

    let message = room_command(
        &router,
        &auth,
        &format!("agent message lane handover --room {other}"),
    )
    .await;
    assert!(message.ok, "{message:?}");
    // No usage-limit stop is armed, so the kernel answers from that state, past every authority check.
    let resume = room_command(
        &router,
        &auth,
        &format!("agent resume cancel lane --room {other}"),
    )
    .await;
    assert!(
        resume.payload["error"]
            .as_str()
            .is_some_and(|error| error.contains("not stopped by a usage limit")),
        "{resume:?}"
    );
    let delete = room_command(&router, &auth, &format!("agent delete lane --room {other}")).await;
    assert!(delete.ok, "{delete:?}");
    assert!(app
        .lock()
        .await
        .agents()
        .get_agent(lane.id())
        .map_or(true, |agent| agent.archived()));
}

#[test]
fn kernel_map_returns_this_kernel_through_the_room_command() {
    run_large_stack_async_test("room-kernel-map", || async {
        let env = TestMetaRuntimeEnv::new("room-kernel-map");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        config.daemon_id = "kernel-fixture".to_owned();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-kernel-map-grant".into()),
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_owned(),
            ..Default::default()
        });
        config.machine_name_for_tests = Some("fixture-machine".into());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            session.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = run.runtime_mcp_auth_token().unwrap().to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let result = room_command(&router, &auth, "kernel status").await;
        assert!(result.ok, "{result:?}");
        let response = &result.payload["response"];
        assert_eq!(response["kernel"]["kernel_id"], "kernel-fixture");
        assert_eq!(response["kernel"]["cloud"]["kernel_id"], "kernel-fixture");
        assert_eq!(response["kernel"]["label"], "fixture-machine");
        assert_eq!(response["kernel"]["running"], true);
        assert!(response["kernel"]["workload"]["last_room_activity_at_ms"]
            .as_u64()
            .is_some());
        assert!(!response.to_string().contains("synthetic-kernel-map-grant"));
        let list = room_command(&router, &auth, "kernel list-local").await;
        assert!(list.ok, "{list:?}");
        assert!(list.payload["response"]["kernels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["kernel"]["cloud"]["kernel_id"] == "kernel-fixture" }));
        let invalid = room_command(&router, &auth, "kernel list-local --machine remote").await;
        assert!(!invalid.ok);
    });
}

#[test]
fn row275_deferred_agent_move_settles_after_controller_turn_ends() {
    run_large_stack_async_test("row275-deferred-move-after-controller-ends", || async {
        let env = TestMetaRuntimeEnv::new("row275-deferred-move-after-controller-ends");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_attach = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                format!("metaagent:{}:commands", controller.id()),
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
            ))
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();
        // Make `busy-child` actively busy on a prompt turn.
        let active_prompt = crate::session::PromptQueueItem::new(
            "row275-active-turn",
            controller_attach.id(),
            child.id(),
            "still working",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), active_prompt, false)
            .expect("child prompt should start");

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        let queued = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await
            .expect("deferred move command dispatched");
        assert!(queued.ok, "queued move should succeed: {queued:?}");
        assert_eq!(queued.payload["response"]["type"], "AgentMoveQueued");
        assert_eq!(queued.payload["response"]["status"], "waiting_for_turn");
        assert_eq!(queued.payload["response"]["destination"], "local");
        assert_eq!(
            queued.payload["response"]["agent_move"]["state"],
            "waiting_for_turn"
        );

        // Controller finishes its provider run BEFORE the busy child finishes its turn.
        app.lock()
            .await
            .providers_mut()
            .terminate_run_provider_only(session.id(), controller_run.id())
            .unwrap();

        // Now the child finishes its turn; the kernel-owned deferred move must execute without
        // failing on the controller's ended provider run.
        app.lock()
            .await
            .prompt_owner_complete_active_prompt_only(session.id(), child.id())
            .expect("child turn ends");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let settled_move = loop {
            let status = app
                .lock()
                .await
                .agents()
                .get_agent(child.id())
                .unwrap()
                .agent_move()
                .cloned();
            if !matches!(
                status.as_ref().map(|s| &s.stage),
                Some(crate::agent_move::AgentMoveStage::WaitingForTurn)
                    | Some(crate::agent_move::AgentMoveStage::Moving)
            ) {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "deferred move never advanced after child turn ended"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        let Some(crate::agent_move::AgentMoveStatus {
            stage: crate::agent_move::AgentMoveStage::Failed { reason },
            ..
        }) = settled_move
        else {
            panic!("expected deferred move to reach local check after authorization passed, got {settled_move:?}");
        };
        assert!(
            reason.contains("already executes at home"),
            "deferred move must run past authorization as kernel instead of rejecting the ended controller run, got: {reason}"
        );
    });
}

#[test]
fn row275_revoked_deferred_move_admission_releases_fence_and_promotes_queued_prompt() {
    run_large_stack_async_test("row275-revoked-defer-promotes-queue", || async {
        let env = TestMetaRuntimeEnv::new("row275-revoked-defer-promotes-queue");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_attach = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                format!("metaagent:{}:commands", controller.id()),
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
            ))
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        // `launch_test_provider` already admitted one active turn on `busy-child`; queue
        // `row275-turn-2` directly behind it so completing the active turn leaves only turn 2 queued.
        assert!(
            app.prompt_owner_active_prompt_for_agent(session.id(), child.id())
                .unwrap()
                .is_some(),
            "busy-child starts with an active turn"
        );
        let queued_prompt = crate::session::PromptQueueItem::new(
            "row275-turn-2",
            controller_attach.id(),
            child.id(),
            "second queued turn",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), queued_prompt, true)
            .expect("second prompt queues behind active turn");
        assert_eq!(
            app.prompt_owner_queued_prompt_count_for_agent(session.id(), child.id())
                .unwrap(),
            1,
            "exactly one prompt is queued behind the active turn"
        );

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // Hold the app mutex so `defer_agent_move` acquires the dispatch fence and blocks while
        // trying to publish `WaitingForTurn`.
        let mut guard = app.lock().await;
        let call = bound.dispatch_meta_run_command(
            &auth,
            serde_json::json!({"command": "agent move busy-child --local"}),
        );
        tokio::pin!(call);
        assert!(
            futures_util::poll!(call.as_mut()).is_pending(),
            "deferred move admission must wait on the held app mutex"
        );
        assert!(
            router
                .runtime_state
                .agent_move_dispatch_fenced(session.id(), child.id()),
            "move admission holds the dispatch fence while awaiting app lock"
        );

        // Child finishes turn 1 while the dispatch fence is held (so turn 2 stays queued), AND
        // the controller's provider run ends before move admission can commit.
        guard
            .prompt_owner_complete_active_prompt_only(session.id(), child.id())
            .expect("child finishes first turn while fenced");
        guard
            .providers_mut()
            .terminate_run_provider_only(session.id(), controller_run.id())
            .expect("controller run ends");
        drop(guard);

        let result = call.await;
        assert!(
            !result.as_ref().is_ok_and(|r| r.ok),
            "revoked controller must not admit deferred move: {result:?}"
        );
        assert!(
            !router
                .runtime_state
                .agent_move_dispatch_fenced(session.id(), child.id()),
            "dispatch fence must be released on authorization failure"
        );
        assert!(
            app.lock()
                .await
                .agents()
                .get_agent(child.id())
                .unwrap()
                .agent_move()
                .is_none(),
            "revoked deferred move must never leave a stale WaitingForTurn status"
        );

        // Queue promotion must kick turn 2 out of the queue instead of leaving it stranded idle.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let (active, queued_count) = {
                let mut locked = app.lock().await;
                let active = locked
                    .prompt_owner_active_prompt_for_agent(session.id(), child.id())
                    .unwrap();
                let queued_count = locked
                    .prompt_owner_queued_prompt_count_for_agent(session.id(), child.id())
                    .unwrap();
                (active, queued_count)
            };
            if active.is_some_and(|p| p.id() == "row275-turn-2") || queued_count == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "queued prompt row275-turn-2 stayed idle after revoked move released the fence"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
}

#[test]
fn row275_deferred_move_persistence_failure_leaves_agent_unmarked_and_releases_fence() {
    run_large_stack_async_test("row275-defer-persist-fail", || async {
        let env = TestMetaRuntimeEnv::new("row275-defer-persist-fail");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // Fail durable event persistence after runtime bootstrap, right before the deferred move.
        app.lock()
            .await
            .durable_state_store()
            .set_writer_fatal_for_test(true);

        let result = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await;
        assert!(
            !result.as_ref().is_ok_and(|r| r.ok),
            "deferred move must fail when status event persistence fails: {result:?}"
        );
        let result_debug = format!("{result:?}");
        assert!(
            result_debug.contains("durable_state.fenced")
                || result_debug.contains("durable writer"),
            "expected durable persistence failure, got: {result_debug}"
        );
        assert!(
            app.lock()
                .await
                .agents()
                .get_agent(child.id())
                .unwrap()
                .agent_move()
                .is_none(),
            "failed event append must never leave a phantom WaitingForTurn status on the live agent"
        );
        assert!(
            !router
                .runtime_state
                .agent_move_dispatch_fenced(session.id(), child.id()),
            "failed event append must release the dispatch fence so status and fence agree"
        );
    });
}

#[test]
fn row275_failed_move_status_clear_recovers_after_persistence_restores_without_overwriting_newer_move(
) {
    run_large_stack_async_test("row275-clear-retry", || async {
        let env = TestMetaRuntimeEnv::new("row275-clear-retry");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // 1. Accept a deferred Move while the child's turn is busy.
        let queued = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await
            .expect("deferred move command succeeds");
        assert!(queued.ok, "{queued:?}");
        assert!(
            matches!(
                app.lock()
                    .await
                    .agents()
                    .get_agent(child.id())
                    .unwrap()
                    .agent_move()
                    .map(|status| &status.stage),
                Some(crate::agent_move::AgentMoveStage::WaitingForTurn)
            ),
            "deferred move published WaitingForTurn"
        );

        // 2. Fail durable event persistence once while cancelling the wait.
        app.lock()
            .await
            .durable_state_store()
            .set_writer_fatal_for_test(true);
        let first_abort = router
            .runtime_state
            .abort_agent_move(session.id(), child.agent_ref(), child.owner_user_id())
            .await;
        assert!(
            first_abort.is_err(),
            "initial cancel status clear must fail while durable writer is fenced"
        );
        assert!(
            !router
                .runtime_state
                .agent_move_dispatch_fenced(session.id(), child.id()),
            "wait fence released even when the status clear write failed transiently"
        );

        // 3. Restore persistence: the running kernel clears the canceled status without a restart.
        app.lock()
            .await
            .durable_state_store()
            .set_writer_fatal_for_test(false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let cleared = app
                .lock()
                .await
                .agents()
                .get_agent(child.id())
                .unwrap()
                .agent_move()
                .is_none();
            if cleared {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "canceled Move status stayed stuck as WaitingForTurn after persistence recovered"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // 4. Start Move #1, fail its cancel clear write, then restore persistence and immediately
        // start Move #2: Move #1's stale settlement retry must NOT overwrite Move #2's status.
        let queued_1 = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await
            .expect("Move #1 queued");
        assert!(queued_1.ok, "{queued_1:?}");
        app.lock()
            .await
            .durable_state_store()
            .set_writer_fatal_for_test(true);
        assert!(router
            .runtime_state
            .abort_agent_move(session.id(), child.agent_ref(), child.owner_user_id())
            .await
            .is_err());

        // Restore persistence and immediately accept Move #2 before Move #1's retry fires.
        app.lock()
            .await
            .durable_state_store()
            .set_writer_fatal_for_test(false);
        let queued_2 = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await
            .expect("Move #2 queued");
        assert!(queued_2.ok, "{queued_2:?}");

        // Wait across multiple retry intervals and confirm Move #2's status stayed intact.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        assert!(
            matches!(
                app.lock()
                    .await
                    .agents()
                    .get_agent(child.id())
                    .unwrap()
                    .agent_move()
                    .map(|status| &status.stage),
                Some(crate::agent_move::AgentMoveStage::WaitingForTurn)
            ),
            "stale Move #1 clear retry must never overwrite Move #2's active WaitingForTurn status"
        );
        // Clean up Move #2 so the background task exits cleanly.
        router
            .runtime_state
            .abort_agent_move(session.id(), child.agent_ref(), child.owner_user_id())
            .await
            .expect("abort Move #2 cleanly");
    });
}

#[test]
fn row275_fallback_abort_preserves_concurrent_replacement_wait_and_status() {
    run_large_stack_async_test("row275-abort-replace-race", || async {
        let env = TestMetaRuntimeEnv::new("row275-abort-replace-race");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // 1. Leave a stale WaitingForTurn status with no active wait by cancelling while fenced.
        let queued = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await
            .expect("Move #1 queued");
        assert!(queued.ok, "{queued:?}");
        app.lock()
            .await
            .durable_state_store()
            .set_writer_fatal_for_test(true);
        assert!(router
            .runtime_state
            .abort_agent_move(session.id(), child.agent_ref(), child.owner_user_id())
            .await
            .is_err());

        // 2. Hold the app lock, restore persistence, and launch a fallback Abort so it passes
        // both wait checks and blocks waiting for the app lock inside atomic stale-status clear.
        let held_app = app.lock().await;
        held_app
            .durable_state_store()
            .set_writer_fatal_for_test(false);
        let abort_state = router.runtime_state.clone();
        let abort_session = session.id().to_string();
        let abort_ref = child.agent_ref().to_string();
        let abort_owner = child.owner_user_id().to_string();
        let abort_task = tokio::spawn(async move {
            abort_state
                .abort_agent_move(&abort_session, &abort_ref, &abort_owner)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // 3. Register a replacement deferred Move while fallback Abort is blocked on the app lock.
        let replace_bound = bound.clone();
        let replace_auth = auth.clone();
        let replace_task = tokio::spawn(async move {
            replace_bound
                .dispatch_meta_run_command(
                    &replace_auth,
                    serde_json::json!({"command": "agent move busy-child --local"}),
                )
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Release app lock so both tasks run to completion.
        drop(held_app);

        let replaced = replace_task
            .await
            .unwrap()
            .expect("replacement deferred move succeeds");
        assert!(replaced.ok, "{replaced:?}");
        let abort_outcome = abort_task.await.unwrap();
        assert!(
            abort_outcome.is_err(),
            "fallback abort must refuse to erase a concurrently registered replacement Move: {abort_outcome:?}"
        );
        assert!(
            router
                .runtime_state
                .agent_move_dispatch_fenced(session.id(), child.id()),
            "replacement deferred Move must remain fenced"
        );
        assert!(
            matches!(
                app.lock()
                    .await
                    .agents()
                    .get_agent(child.id())
                    .unwrap()
                    .agent_move()
                    .map(|status| &status.stage),
                Some(crate::agent_move::AgentMoveStage::WaitingForTurn)
            ),
            "replacement deferred Move must keep its visible WaitingForTurn status"
        );
        router
            .runtime_state
            .abort_agent_move(session.id(), child.agent_ref(), child.owner_user_id())
            .await
            .expect("abort replacement cleanly");
    });
}

#[test]
fn row275_deferred_handoff_cancelled_and_replaced_before_moving_preserves_replacement_move() {
    run_large_stack_async_test("row275-handoff-replace-race", || async {
        let env = TestMetaRuntimeEnv::new("row275-handoff-replace-race");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // 1. Accept deferred Move #1 while child's turn is busy.
        let queued_1 = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await
            .expect("Move #1 queued");
        assert!(queued_1.ok, "{queued_1:?}");

        // 2. Hold app lock and end child's turn so Move #1's deferred task exits the poll loop,
        // passes the pre-handoff wait.cancelled() check, and blocks on app.lock() trying to
        // transition WaitingForTurn -> Moving.
        let mut held_app = app.lock().await;
        held_app
            .prompt_owner_complete_active_prompt_only(session.id(), child.id())
            .expect("complete child turn");
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;

        // 3. Cancel Move #1 first (removing its wait fence while Move #1's deferred task is still
        // blocked on app.lock() trying to publish Moving), then re-busy the child turn and submit
        // replacement Move #2 so wait_2 is registered before app.lock() is released.
        let abort_state = router.runtime_state.clone();
        let abort_session = session.id().to_string();
        let abort_ref = child.agent_ref().to_string();
        let abort_owner = child.owner_user_id().to_string();
        let abort_task = tokio::spawn(async move {
            abort_state
                .abort_agent_move(&abort_session, &abort_ref, &abort_owner)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        crate::test_support::admit_room_test_turn(&mut held_app, session.id(), child.id());

        let replace_bound = bound.clone();
        let replace_auth = auth.clone();
        let replace_task = tokio::spawn(async move {
            replace_bound
                .dispatch_meta_run_command(
                    &replace_auth,
                    serde_json::json!({"command": "agent move busy-child --local"}),
                )
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Release app lock: Move #1 must detect cancellation/generation mismatch and exit without
        // publishing Moving or clearing Move #2's WaitingForTurn status.
        drop(held_app);

        let _ = abort_task.await.unwrap();
        let replaced = replace_task
            .await
            .unwrap()
            .expect("replacement Move #2 succeeds");
        assert!(replaced.ok, "{replaced:?}");

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            router
                .runtime_state
                .agent_move_dispatch_fenced(session.id(), child.id()),
            "replacement Move #2 must stay fenced"
        );
        assert!(
            matches!(
                app.lock()
                    .await
                    .agents()
                    .get_agent(child.id())
                    .unwrap()
                    .agent_move()
                    .map(|status| &status.stage),
                Some(crate::agent_move::AgentMoveStage::WaitingForTurn)
            ),
            "cancelled Move #1 handoff must never overwrite or clear replacement Move #2's WaitingForTurn status"
        );
        router
            .runtime_state
            .abort_agent_move(session.id(), child.agent_ref(), child.owner_user_id())
            .await
            .expect("abort replacement Move #2 cleanly");
    });
}

#[test]
fn row275_immediate_move_while_deferred_wait_is_active_preserves_wait_and_promotes_queued_prompt() {
    run_large_stack_async_test("row275-immediate-vs-wait", || async {
        let env = TestMetaRuntimeEnv::new("row275-immediate-vs-wait");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("busy-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_attach = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                format!("metaagent:{}:commands", controller.id()),
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
            ))
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();
        let prompt = crate::session::PromptQueueItem::new(
            "row275-queued-behind-wait",
            controller_attach.id(),
            child.id(),
            "follow-up turn",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, true)
            .expect("enqueue prompt behind waiting Move");

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // 1. Accept deferred Move #1 while child's turn is busy (with follow-up prompt queued behind).
        let queued = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --machine missing-worker"}),
            )
            .await
            .expect("deferred move #1 accepted");
        assert!(queued.ok, "{queued:?}");

        // 2. End child's active turn while holding app.lock() so the idle path is open before the
        // deferred task wakes. A second Move (`--local`) takes the idle path and must be rejected
        // rather than overwriting Move #1's generation or dropping its wait without queue promotion.
        let mut held_app = app.lock().await;
        held_app
            .prompt_owner_complete_active_prompt_only(session.id(), child.id())
            .expect("complete child turn");
        let competing = bound
            .dispatch_meta_run_command(
                &auth,
                serde_json::json!({"command": "agent move busy-child --local"}),
            )
            .await;
        assert!(
            !competing.as_ref().is_ok_and(|r| r.ok),
            "idle-path Move must reject while an accepted deferred Move wait is still active: {competing:?}"
        );
        let competing_text = format!("{competing:?}");
        assert!(
            competing_text.contains("already has a Move waiting"),
            "expected existing-wait rejection, got: {competing_text}"
        );

        assert_eq!(
            held_app
                .prompt_owner_queued_prompt_count_for_agent(session.id(), child.id())
                .unwrap(),
            1,
            "queued prompt must remain queued while Move #1 still holds the wait fence"
        );

        // 3. Release app.lock(): Move #1 executes to settlement (Failed on missing-worker),
        // releases its fence, and promotes the queued prompt cleanly (activating or completing it).
        drop(held_app);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let (stage_failed, prompt_promoted) = {
                let mut app_guard = app.lock().await;
                let failed = matches!(
                    app_guard
                        .agents()
                        .get_agent(child.id())
                        .unwrap()
                        .agent_move()
                        .map(|status| &status.stage),
                    Some(crate::agent_move::AgentMoveStage::Failed { .. })
                );
                let active_id = app_guard
                    .prompt_owner_active_prompt_for_agent(session.id(), child.id())
                    .unwrap()
                    .map(|p| p.id().to_string());
                let queued_count = app_guard
                    .prompt_owner_queued_prompt_count_for_agent(session.id(), child.id())
                    .unwrap();
                (
                    failed,
                    active_id.as_deref() == Some("row275-queued-behind-wait") || queued_count == 0,
                )
            };
            if stage_failed && prompt_promoted {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Move #1 must settle and promote queued prompt (stage_failed={stage_failed}, prompt_promoted={prompt_promoted})"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
}

#[test]
fn row275_fallback_abort_cannot_clear_live_immediate_move_that_still_proceeds() {
    run_large_stack_async_test("row275-abort-vs-immediate", || async {
        let env = TestMetaRuntimeEnv::new("row275-abort-vs-immediate");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("idle-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        // Make child idle so Move takes the immediate path.
        app.prompt_owner_complete_active_prompt_only(session.id(), child.id())
            .expect("make child idle");
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // Hold app.lock() and start an immediate Move so it acquires the operation lock and
        // waits on app.lock() to publish Moving; then start Abort concurrently.
        let held_app = app.lock().await;
        let move_bound = bound.clone();
        let move_auth = auth.clone();
        let move_task = tokio::spawn(async move {
            move_bound
                .dispatch_meta_run_command(
                    &move_auth,
                    serde_json::json!({"command": "agent move idle-child --local"}),
                )
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let abort_state = router.runtime_state.clone();
        let abort_session = session.id().to_string();
        let abort_ref = child.agent_ref().to_string();
        let abort_owner = child.owner_user_id().to_string();
        let abort_task = tokio::spawn(async move {
            abort_state
                .abort_agent_move(&abort_session, &abort_ref, &abort_owner)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        drop(held_app);

        let _ = move_task.await.unwrap();
        let abort_result = abort_task.await.unwrap();
        assert!(
            abort_result.is_err(),
            "Abort serialized behind a live immediate Move must not falsely report that it aborted the Move: {abort_result:?}"
        );
        assert!(
            app.lock()
                .await
                .agents()
                .get_agent(child.id())
                .unwrap()
                .agent_move()
                .is_none(),
            "settled immediate Move leaves no stale status behind"
        );
    });
}

#[test]
fn row275_shared_claim_serializes_immediate_and_deferred_move_admission_in_both_orders() {
    run_large_stack_async_test("row275-shared-move-claim", || async {
        let env = TestMetaRuntimeEnv::new("row275-shared-move-claim");
        let workspace = env.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, controller) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let child = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("race-child"),
            )
            .unwrap();
        app.agents()
            .set_parent_agent(
                child.id(),
                Some(crate::agent::AgentRef::local(controller.id())),
            )
            .unwrap();
        let controller_run = launch_test_provider(
            &mut app,
            session.id(),
            controller.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _child_run = launch_test_provider(
            &mut app,
            session.id(),
            child.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        app.prompt_owner_complete_active_prompt_only(session.id(), child.id())
            .expect("make child idle");
        let auth = controller_run
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();

        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let mut bound = router.clone();
        bound.runtime_state = router
            .runtime_state
            .with_room_provider_origin(Some(controller.id()), Some(controller_run.id()));

        // Order A: Immediate Return claims the agent while idle and blocks on app.lock() before
        // publishing Moving; a new turn starts and deferred remote Move tries to register —
        // shared claim MUST reject the deferred Move with an in-progress conflict rather than
        // accepting and silently losing it.
        {
            let mut held_app = app.lock().await;
            let imm_bound = bound.clone();
            let imm_auth = auth.clone();
            let imm_task = tokio::spawn(async move {
                imm_bound
                    .dispatch_meta_run_command(
                        &imm_auth,
                        serde_json::json!({"command": "agent move race-child --local"}),
                    )
                    .await
            });
            let claim_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while router
                .runtime_state
                .active_agent_move_claim_kind_for_test(session.id(), child.id())
                != Some(crate::agent_move::MoveClaimKind::Immediate)
            {
                assert!(
                    std::time::Instant::now() < claim_deadline,
                    "immediate Move must acquire its shared claim before competing deferred admission"
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }

            crate::test_support::admit_room_test_turn(&mut held_app, session.id(), child.id());
            let deferred_while_immediate = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                bound.dispatch_meta_run_command(
                    &auth,
                    serde_json::json!({"command": "agent move race-child --machine missing-worker"}),
                ),
            )
            .await
            .expect("competing deferred Move must be rejected immediately without hanging on app lock");
            assert!(
                !deferred_while_immediate.as_ref().is_ok_and(|r| r.ok),
                "deferred Move must be rejected while an immediate Move holds the shared claim: {deferred_while_immediate:?}"
            );
            let deferred_text = format!("{deferred_while_immediate:?}");
            assert!(
                deferred_text.contains("already has a Move in progress")
                    && deferred_text.contains("Wait for it to settle"),
                "expected in-progress Move conflict wording for immediate claim: {deferred_text}"
            );

            drop(held_app);
            let _ = imm_task.await.unwrap();
        }

        // Order B: Deferred remote Move claims the agent while busy (blocking on app.lock() before
        // publishing WaitingForTurn), then the turn completes so immediate Return enters the idle
        // path — shared claim MUST reject immediate Return with deferred-wait conflict guidance
        // and preserve the deferred remote Move.
        {
            let mut held_app = app.lock().await;
            let def_bound = bound.clone();
            let def_auth = auth.clone();
            let def_task = tokio::spawn(async move {
                def_bound
                    .dispatch_meta_run_command(
                        &def_auth,
                        serde_json::json!({"command": "agent move race-child --machine missing-worker"}),
                    )
                    .await
            });
            let claim_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while router
                .runtime_state
                .active_agent_move_claim_kind_for_test(session.id(), child.id())
                != Some(crate::agent_move::MoveClaimKind::Deferred)
            {
                assert!(
                    std::time::Instant::now() < claim_deadline,
                    "deferred Move must acquire its shared claim before competing immediate admission"
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }

            held_app
                .prompt_owner_complete_active_prompt_only(session.id(), child.id())
                .expect("complete child turn while deferred Move holds claim");
            let immediate_while_deferred = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                bound.dispatch_meta_run_command(
                    &auth,
                    serde_json::json!({"command": "agent move race-child --local"}),
                ),
            )
            .await
            .expect("competing immediate Move must be rejected immediately without hanging on app lock");
            assert!(
                !immediate_while_deferred.as_ref().is_ok_and(|r| r.ok),
                "immediate Move must be rejected when deferred admission won the shared claim: {immediate_while_deferred:?}"
            );
            let immediate_text = format!("{immediate_while_deferred:?}");
            assert!(
                immediate_text.contains("already has a Move waiting for its turn to end")
                    && immediate_text.contains("Cancel it"),
                "expected deferred-wait Move conflict wording: {immediate_text}"
            );

            drop(held_app);
            let def_res = def_task
                .await
                .unwrap()
                .expect("accepted deferred Move succeeds");
            assert!(def_res.ok, "{def_res:?}");

            // Deferred Move runs to settlement (Failed on missing-worker) rather than being silently discarded.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let settled_failed = matches!(
                    app.lock()
                        .await
                        .agents()
                        .get_agent(child.id())
                        .unwrap()
                        .agent_move()
                        .map(|status| &status.stage),
                    Some(crate::agent_move::AgentMoveStage::Failed { .. })
                );
                if settled_failed {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "deferred Move must execute and report its outcome rather than being silently discarded"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    });
}
