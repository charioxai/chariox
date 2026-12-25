use super::*;

fn binding(leased_agent_id: &str, active_run: Option<&str>) -> crate::agent::RemoteAgentBinding {
    crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".to_string(),
        worker_machine_id: "worker-machine".to_string(),
        execution_lease_id: "lease".to_string(),
        leased_agent_id: leased_agent_id.to_string(),
        active_worker_provider_run_id: active_run.map(str::to_string),
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_remote_prompt_settles_when_its_workflow_start_fails() {
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace-1",
            "worktree-1",
        ))
        .expect("session should be created");
    app.agents
        .bind_remote_execution(agent.id(), binding("leased-agent-1", None))
        .expect("agent should bind to the worker");
    let workflow_prompt = crate::session::PromptQueueItem::new(
        "pending:workflow",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id("missing-run"),
        agent.id(),
        "workflow turn",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context("missing-run", "missing-node");
    app.prompt_owner_submit_prepared_prompt(session.id(), workflow_prompt, true)
        .expect("workflow prompt should queue");
    let (session_id, agent_id) = (session.id().to_string(), agent.id().to_string());
    let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::clone(&app),
        1,
    )
    .runtime_state();

    assert!(state
        .spawn_next_queued_remote_prompt(&session_id, &agent_id)
        .await
        .is_err());

    let mut app = app.lock().await;
    assert!(
        app.prompt_owner_active_prompt_for_agent(&session_id, &agent_id)
            .expect("prompt state should load")
            .is_none(),
        "a prompt that never reached the worker must not stay active"
    );
    assert_eq!(
        app.agents()
            .get_agent(&agent_id)
            .expect("agent should load")
            .state(),
        crate::agent::AgentState::Error
    );
}

#[test]
fn binding_cases() {
    {
        eprintln!("case: remote_completion_waits_when_binding_has_no_active_worker_run");
        let attempted = binding("leased-agent-old", None);

        assert!(remote_prompt_completion_should_wait_for_binding_repair(
            Some(&attempted),
            &attempted,
        ));
    }
    {
        eprintln!("case: remote_completion_waits_when_binding_already_changed");
        let attempted = binding("leased-agent-old", Some("worker-run-old"));
        let current = binding("leased-agent-new", Some("worker-run-new"));

        assert!(remote_prompt_completion_should_wait_for_binding_repair(
            Some(&current),
            &attempted,
        ));
    }
    {
        eprintln!("case: remote_completion_does_not_wait_when_submitted_binding_matches");
        let attempted = binding("leased-agent-old", Some("worker-run-old"));

        assert!(!remote_prompt_completion_should_wait_for_binding_repair(
            Some(&attempted),
            &attempted,
        ));
    }
}

// MP-08 / MP-09 / MP-10 / MP-11 A10/G03: a cancelled lost lease
// cannot release a success receipt, but its exact worker denial settles
// cancellation. A disconnected target never proves that.
#[test]
fn remote_cancellation_settles_exact_missing_lease_without_completing_it() {
    let missing = DaemonError::RelayTransport {
        operation: "read relay peer response",
        code: "leased_agent_not_found".to_string(),
        message: "leased agent `lost-lease` was not found".to_string(),
        retryable: false,
    };
    assert!(remote_prompt_cancellation_should_treat_as_settled(&missing));
    assert!(!remote_prompt_completion_should_treat_as_settled(&missing));
    for (operation, code, retryable) in [
        ("write relay peer request", "leased_agent_not_found", false),
        ("read relay peer response", "leased_agent_not_found", true),
        ("read relay peer response", "target_not_connected", true),
        ("read relay peer response", "unauthorized", false),
    ] {
        assert!(!remote_prompt_cancellation_should_treat_as_settled(
            &DaemonError::RelayTransport {
                operation,
                code: code.to_string(),
                message: "leased agent `lost-lease` was not found".to_string(),
                retryable,
            }
        ));
    }
}

#[test]
fn settled_remote_completion_accepts_only_exact_worker_no_active_prompt() {
    assert!(remote_prompt_completion_should_treat_as_settled(
        &DaemonError::NoActivePrompt {
            session_id: "worker-session".to_string(),
        }
    ));
    assert!(remote_prompt_completion_should_treat_as_settled(
        &DaemonError::RelayTransport {
            // map_relay_error falls back to relay_request_failed and the typed
            // NoActivePrompt display string for this worker response.
            operation: "read relay peer response",
            code: "relay_request_failed".to_string(),
            message: "session `worker-session` has no active prompt".to_string(),
            retryable: false,
        }
    ));
    assert!(remote_prompt_completion_should_treat_as_settled(
        &DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "no_active_prompt".to_string(),
            message: "worker reports no active prompt".to_string(),
            retryable: false,
        }
    ));
    // A completion naming a prompt the worker no longer runs: the home's prompt settled there.
    assert!(remote_prompt_completion_should_treat_as_settled(
        &DaemonError::RelayTransport {
            operation: "read temporary relay peer response",
            code: "leased_prompt_not_current".to_string(),
            message: "worker is running another prompt".to_string(),
            retryable: false,
        }
    ));
    assert!(!remote_prompt_completion_should_treat_as_settled(
        &DaemonError::RelayTransport {
            operation: "read temporary relay peer response",
            code: "leased_prompt_not_current".to_string(),
            message: "worker is running another prompt".to_string(),
            retryable: true,
        }
    ));
    // The same home prompt still runs on the worker, on another provider run: not settled.
    let run_changed = DaemonError::RelayTransport {
        operation: "read temporary relay peer response",
        code: "leased_prompt_run_changed".to_string(),
        message: "the prompt is still running on another provider run".to_string(),
        retryable: false,
    };
    assert!(run_changed.is_leased_prompt_run_changed());
    assert!(!run_changed.is_leased_prompt_not_current());
    assert!(!remote_prompt_completion_should_treat_as_settled(
        &run_changed
    ));
    assert!(!remote_prompt_cancellation_should_treat_as_settled(
        &run_changed
    ));
    for error in [
        DaemonError::LocalTransport {
            operation: "cancel remote prompt",
            message: "session `worker-session` has no active prompt".to_string(),
        },
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "relay_request_failed".to_string(),
            message: "worker said there is no active prompt while another error occurred"
                .to_string(),
            retryable: false,
        },
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "unauthorized".to_string(),
            message: "request denied: no_active_prompt was mentioned".to_string(),
            retryable: false,
        },
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "relay_request_failed".to_string(),
            message: "timed out waiting for worker: session `worker-session` has no active prompt"
                .to_string(),
            retryable: false,
        },
        DaemonError::RelayTransport {
            operation: "write relay peer request",
            code: "relay_request_failed".to_string(),
            message: "session `worker-session` has no active prompt".to_string(),
            retryable: false,
        },
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "relay_request_failed".to_string(),
            message: "session `worker-session` has no active prompt".to_string(),
            retryable: true,
        },
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "no_active_prompt".to_string(),
            message: "worker reports no active prompt".to_string(),
            retryable: true,
        },
    ] {
        assert!(
            !remote_prompt_completion_should_treat_as_settled(&error),
            "untyped remote errors must not prove the worker run settled: {error}"
        );
    }
}
