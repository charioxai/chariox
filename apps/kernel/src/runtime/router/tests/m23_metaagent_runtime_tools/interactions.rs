// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn metaagent_lists_interaction_events_but_cannot_resolve_them() {
    run_large_stack_async_test(
        "metaagent-lists-interaction-events-but-cannot-resolve-them",
        metaagent_lists_interaction_events_but_cannot_resolve_them_inner,
    );
}

async fn metaagent_lists_interaction_events_but_cannot_resolve_them_inner() {
    let env = TestMetaRuntimeEnv::new("interaction");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let worker = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("worker"))
        .expect("worker should spawn");
    let metaagent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("meta"))
        .expect("metaagent should spawn");
    let metaagent = activate_test_agent_meta_mode(&mut app, metaagent);
    mark_test_agent_controlled_by_metaagent(&mut app, worker.id(), metaagent.id());
    let meta_run = launch_test_provider(
        &mut app,
        session.id(),
        metaagent.id(),
        "dev-stub",
        "dev-stub",
        "meta-model",
    );
    let _worker_run = launch_test_provider(
        &mut app,
        session.id(),
        worker.id(),
        "dev-stub",
        "dev-stub",
        "worker-model",
    );
    let meta_auth_token = meta_run
        .runtime_mcp_auth_token()
        .expect("meta run should expose runtime MCP auth token")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let attach = attach_request(session.id(), "client-meta-busy");
    let attachment_id = match router
        .dispatch(
            KernelCommand::from_local_request("attach-meta-busy", None, None, &attach),
            attach,
        )
        .await
        .expect("client should attach")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment.id().to_string(),
        other => panic!("unexpected attach response: {other:?}"),
    };
    let meta_prompt = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        notify: None,
        session_id: session.id().to_string(),
        attachment_id,
        target_agent_id: Some(metaagent.id().to_string()),
        prompt: "stay busy while a worker asks for permission".to_string(),
        attachments: Vec::new(),
    });
    router
        .dispatch(
            KernelCommand::from_local_request("submit-meta-busy", None, None, &meta_prompt),
            meta_prompt,
        )
        .await
        .expect("metaagent prompt should start");
    let worker_interaction = RuntimeInteraction::new(
        "interaction-worker",
        worker.id(),
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some("Allow command?".to_string()),
        "Allow command?",
        vec![
            RuntimeInteractionChoice::new(
                "allow_once",
                "Allow once",
                "allow",
                Some(RuntimeInteractionChoiceStyle::Primary),
            ),
            RuntimeInteractionChoice::new(
                "deny",
                "Deny",
                "deny",
                Some(RuntimeInteractionChoiceStyle::Danger),
            ),
        ],
        None,
        None,
        None,
    );
    let worker_resolution = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            session.id(),
            worker_interaction,
        )
        .await
        .expect("worker interaction should register");
    let meta_queued_prompts = app
        .lock()
        .await
        .sessions()
        .get_session(session.id())
        .expect("session should load")
        .queued_prompts_for_agent(metaagent.id())
        .map(|queued| queued.len())
        .unwrap_or_default();
    assert_eq!(
        meta_queued_prompts, 0,
        "runtime interaction event prompts should steer an active metaagent instead of queueing"
    );
    let listed_events = router
        .dispatch_authenticated_runtime_tool_call(
            &meta_auth_token,
            crate::transport::runtime_tools::META_LIST_EVENTS_TOOL,
            serde_json::json!({ "kind": "runtime.interaction" }),
        )
        .await
        .expect("required interaction event should be listed");
    assert!(listed_events.ok);
    let events = listed_events
        .payload
        .get("events")
        .and_then(serde_json::Value::as_array)
        .expect("interaction events should be returned");
    assert_eq!(events.len(), 1);
    assert_eq!(
        events
            .first()
            .and_then(|event| event.get("source_agent_id"))
            .and_then(serde_json::Value::as_str),
        Some(worker.id())
    );

    // MP-08 / MP-10 / MP-11 A04: approvals belong to the user. The legacy
    // resolver is gone under every alias; the interaction stays pending.
    for name in [
        "chariox.meta.resolve_runtime_interaction",
        "chariox_meta_resolve_runtime_interaction",
        "mcp__chariox__meta_resolve_runtime_interaction",
    ] {
        let refused = router
            .dispatch_authenticated_runtime_tool_call(
                &meta_auth_token,
                name,
                serde_json::json!({"interaction_id": "interaction-worker", "choice_id": "allow_once"}),
            )
            .await;
        assert!(
            refused.is_err() || refused.is_ok_and(|result| !result.ok),
            "{name}"
        );
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), worker_resolution)
            .await
            .is_err(),
        "no agent may answer the worker's approval"
    );
}

/// A Meta agent's `run_command` can wait on a person too: an App binding under
/// Ask. The router's runtime tool entry marks the calling run as waiting for
/// that whole time, so a Claude run's turn stall watchdog does not end it.
#[test]
fn a_meta_app_binding_approval_counts_as_a_runtime_tool_wait() {
    run_large_stack_async_test(
        "meta-app-binding-runtime-tool-wait",
        a_meta_app_binding_approval_counts_as_a_runtime_tool_wait_inner,
    );
}

async fn a_meta_app_binding_approval_counts_as_a_runtime_tool_wait_inner() {
    let env = TestMetaRuntimeEnv::new("app-binding-wait");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let metaagent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("meta")
                .with_permission_level_override(crate::provider::AgentPermissionLevel::Required),
        )
        .expect("metaagent should spawn");
    let metaagent = activate_test_agent_meta_mode(&mut app, metaagent);
    crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("worker")
                .with_parent_agent_id(metaagent.id()),
        )
        .expect("worker should spawn");
    // The wait registry is per process, so this run's id must be unique
    // among the tests running beside it.
    let meta_run_id = format!("provider-run-meta-app-wait-{:016x}", rand::random::<u64>());
    let token = format!("meta-app-wait-token-{:016x}", rand::random::<u64>());
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "meta-model",
    )
    .with_agent_id(metaagent.id())
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:1/mcp",
        token.clone(),
    ));
    let mut meta_run = crate::provider::RuntimeProviderRun::new(
        &meta_run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "dev-stub".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://dev-stub".to_string()),
        },
    );
    meta_run.mark_running();
    app.providers_mut().insert_run_for_test(meta_run);
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::clone(&app),
        4,
    ));
    assert!(!crate::provider::claude_runtime_tool_wait_pending(
        &meta_run_id
    ));

    let call_router = Arc::clone(&router);
    let call = tokio::spawn(async move {
        call_router
            .dispatch_authenticated_runtime_tool_call(
                &token,
                crate::transport::runtime_tools::META_RUN_COMMAND_TOOL,
                serde_json::json!({"command": "extension grant app worker installed"}),
            )
            .await
    });
    let interaction_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(id) = app
                .lock()
                .await
                .sessions()
                .get_session(session.id())
                .expect("session should exist")
                .active_interaction_for_agent(metaagent.id())
                .map(|interaction| interaction.id().to_string())
            {
                break id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the App binding approval should open");
    assert!(
        crate::provider::claude_runtime_tool_wait_pending(&meta_run_id),
        "the run waits on the approval, so its watchdog must see activity"
    );

    router
        .runtime_state()
        .resolve_runtime_interaction(session.id(), &interaction_id, "deny", None)
        .await
        .expect("approval should resolve");
    let _ = call.await.expect("run_command should join");
    assert!(!crate::provider::claude_runtime_tool_wait_pending(
        &meta_run_id
    ));
}

#[test]
fn row_2409_agent_file_request_card_validates_sanitizes_and_delivers_files() {
    run_large_stack_async_test(
        "row-2409-agent-file-request-card",
        row_2409_agent_file_request_card_validates_sanitizes_and_delivers_files_inner,
    );
}

async fn row_2409_agent_file_request_card_validates_sanitizes_and_delivers_files_inner() {
    use base64::Engine as _;

    let env = TestMetaRuntimeEnv::new("row2409-file-card");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("file-asker"))
        .expect("agent should spawn");
    let run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "test-model",
    );
    let token = run
        .runtime_mcp_auth_token()
        .expect("run should expose runtime MCP auth token")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::clone(&app),
        4,
    ));

    let call_router = Arc::clone(&router);
    let call_token = token.clone();
    let call = tokio::spawn(async move {
        call_router
            .dispatch_authenticated_runtime_tool_call(
                &call_token,
                crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
                serde_json::json!({
                    "title": "Upload report",
                    "message": "Please share the text report.",
                    "choices": [],
                    "file_request": {
                        "multiple": false,
                        "accept": [".txt"]
                    }
                }),
            )
            .await
    });

    let interaction = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(found) = app
                .lock()
                .await
                .sessions()
                .get_session(session.id())
                .expect("session should exist")
                .active_interactions()
                .iter()
                .find(|card| card.agent_id() == Some(agent.id()))
                .cloned()
            {
                break found;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("file-request Question card should appear");
    assert_eq!(interaction.card_type(), "Question");
    let file_req = interaction
        .file_request()
        .expect("card should carry file_request metadata");
    assert!(!file_req.multiple);
    assert_eq!(file_req.accept, vec![".txt".to_string()]);

    // Missing files on choice_id "files" must be rejected cleanly.
    let err = router
        .runtime_state
        .answer_terminal_runtime_interaction_with_files(
            session.id(),
            interaction.id(),
            "files",
            None,
            None,
            None,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .expect_err("files choice without files must fail");
    assert!(err.to_string().contains("Choose at least one file"));

    // Path traversal and wrong extension must be rejected without closing the card.
    let bad_name = vec![crate::local::InteractionFileReply {
        name: "../secret.txt".into(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(b"nope"),
        mime_type: Some("text/plain".into()),
    }];
    assert!(router
        .runtime_state
        .answer_terminal_runtime_interaction_with_files(
            session.id(),
            interaction.id(),
            "files",
            None,
            Some(&bad_name),
            None,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .is_err());

    let wrong_ext = vec![crate::local::InteractionFileReply {
        name: "script.sh".into(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(b"echo hi"),
        mime_type: None,
    }];
    assert!(router
        .runtime_state
        .answer_terminal_runtime_interaction_with_files(
            session.id(),
            interaction.id(),
            "files",
            None,
            Some(&wrong_ext),
            None,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .is_err());

    // Valid sanitized file succeeds and delivers private copy to the agent tool call.
    let good = vec![crate::local::InteractionFileReply {
        name: "report.txt".into(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(b"hello row 2409"),
        mime_type: Some("text/plain".into()),
    }];
    let outcome = router
        .runtime_state
        .answer_terminal_runtime_interaction_with_files(
            session.id(),
            interaction.id(),
            "files",
            None,
            Some(&good),
            None,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .expect("valid file reply should resolve card");
    assert_eq!(outcome, crate::local::InteractionOutcome::Answered);

    let tool_result = call
        .await
        .expect("request_popup task should join")
        .expect("request_popup should succeed");
    assert!(tool_result.ok);
    assert_eq!(tool_result.payload["status"], "answered");
    assert_eq!(tool_result.payload["choice_id"], "files");
    let files = tool_result.payload["files"]
        .as_array()
        .expect("tool result should carry delivered files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["name"], "report.txt");
    assert_eq!(files[0]["bytes"], 14);
    let saved_path = files[0]["path"].as_str().expect("delivered path");
    assert_eq!(
        std::fs::read_to_string(saved_path).expect("saved copy readable"),
        "hello row 2409"
    );
    let _ = std::fs::remove_file(saved_path);
    if let Some(dir) = std::path::Path::new(saved_path).parent() {
        let _ = std::fs::remove_dir(dir);
    }

    // Invalid accept filters (such as bare "pdf") must be rejected when the agent asks.
    let bad_accept = router
        .dispatch_authenticated_runtime_tool_call(
            &token,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "title": "Bad filter",
                "message": "Attach a pdf",
                "choices": [],
                "file_request": { "multiple": false, "accept": ["pdf"] }
            }),
        )
        .await
        .expect_err("bare extension without dot must be rejected at request_popup time");
    assert!(
        bad_accept.to_string().contains("\".txt\""),
        "unexpected error: {bad_accept}"
    );

    // Wildcard "*/*" must accept any file type.
    let any_router = Arc::clone(&router);
    let any_token = token.clone();
    let any_call = tokio::spawn(async move {
        any_router
            .dispatch_authenticated_runtime_tool_call(
                &any_token,
                crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
                serde_json::json!({
                    "title": "Any file",
                    "message": "Share any file",
                    "choices": [],
                    "file_request": { "multiple": false, "accept": ["*/*"] }
                }),
            )
            .await
    });
    let any_card = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(found) = app
                .lock()
                .await
                .sessions()
                .get_session(session.id())
                .expect("session should exist")
                .active_interactions()
                .iter()
                .find(|card| card.agent_id() == Some(agent.id()) && card.id() != interaction.id())
                .cloned()
            {
                break found;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("wildcard file_request card should appear");
    let any_reply = vec![crate::local::InteractionFileReply {
        name: "archive.bin".into(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(b"\x01\x02\x03"),
        mime_type: Some("application/octet-stream".into()),
    }];
    router
        .runtime_state
        .answer_terminal_runtime_interaction_with_files(
            session.id(),
            any_card.id(),
            "files",
            None,
            Some(&any_reply),
            None,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .expect("*/* must accept any file");
    let any_result = any_call
        .await
        .expect("wildcard call joins")
        .expect("wildcard call succeeds");
    let any_path = any_result.payload["files"][0]["path"].as_str().unwrap();
    assert_eq!(std::fs::read(any_path).unwrap(), b"\x01\x02\x03");
    let _ = std::fs::remove_file(any_path);
    if let Some(dir) = std::path::Path::new(any_path).parent() {
        let _ = std::fs::remove_dir(dir);
    }

    // Forwarded/leased file_request carries file bytes over ProviderNativeInteractionResolution
    // and materializes a private copy on the worker kernel.
    let forwarded_card = crate::session::RuntimeInteraction::new(
        "forwarded-file-2409",
        agent.id(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Leased upload".into()),
        "Upload a text file for the leased worker.",
        vec![
            RuntimeInteractionChoice::new(
                "files",
                "Choose file",
                "files",
                Some(RuntimeInteractionChoiceStyle::Primary),
            ),
            RuntimeInteractionChoice::new(
                "cancel",
                "Cancel",
                "cancel",
                Some(RuntimeInteractionChoiceStyle::Secondary),
            ),
        ],
        Some(crate::session::RuntimeInteractionCustomChoice::new(
            "reply",
            "",
            None,
            Some(1),
            None,
        )),
        None,
        None,
    )
    .with_card_type("Question")
    .with_file_request(crate::session::RuntimeInteractionFileRequest {
        multiple: false,
        accept: vec![".txt".into()],
    });
    let forwarding_ctx = crate::transport::relay_peer::RemoteNativeInteractionContext {
        home_session_id: session.id().to_string(),
        home_agent_id: agent.id().to_string(),
        leased_agent_id: agent.id().to_string(),
        worker_provider_run_id: run.id().to_string(),
        home_prompt_id: None,
    };
    let home_state = router.runtime_state.clone();
    let home_session = session.id().to_string();
    let home_task = tokio::spawn(async move {
        crate::runtime::native_interaction_bridge::request_runtime_interaction_holding(
            &home_state,
            &home_session,
            forwarded_card,
            "test_forwarded_file_request",
            Some(&forwarding_ctx),
            None,
            std::time::Duration::from_secs(5),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if app
                .lock()
                .await
                .sessions()
                .get_session(session.id())
                .expect("session exists")
                .active_interactions()
                .iter()
                .any(|card| card.id() == "forwarded-file-2409")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("forwarded file card should appear on home");
    let leased_reply = vec![crate::local::InteractionFileReply {
        name: "leased.txt".into(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(b"leased-worker-bytes"),
        mime_type: Some("text/plain".into()),
    }];
    router
        .runtime_state
        .answer_terminal_runtime_interaction_with_files(
            session.id(),
            "forwarded-file-2409",
            "files",
            None,
            Some(&leased_reply),
            None,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .expect("home answers forwarded file card");
    let wire_res = home_task
        .await
        .expect("home task joins")
        .expect("forwarded resolution succeeds");
    assert_eq!(wire_res.status, "answered");
    assert_eq!(wire_res.choice_id.as_deref(), Some("files"));
    assert_eq!(wire_res.files.len(), 1);
    assert_eq!(wire_res.files[0].name, "leased.txt");
    let worker_delivered = router
        .runtime_state
        .materialize_validated_interaction_files(
            session.id(),
            agent.id(),
            &crate::session::RuntimeInteractionFileRequest {
                multiple: false,
                accept: vec![".txt".into()],
            },
            &wire_res.files,
        )
        .expect("worker materializes received peer files");
    assert_eq!(worker_delivered.len(), 1);
    assert_eq!(
        std::fs::read_to_string(&worker_delivered[0].path).unwrap(),
        "leased-worker-bytes"
    );
    let _ = std::fs::remove_file(&worker_delivered[0].path);
    if let Some(dir) = std::path::Path::new(&worker_delivered[0].path).parent() {
        let _ = std::fs::remove_dir(dir);
    }
}
