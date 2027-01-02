use super::*;

#[test]
fn terminal_output_drain_streams_parallel_agent_prompts_for_same_attachment() {
    let worktree = crate::test_support::TestWorktree::new("terminal-parallel-prompts");
    let harness = LocalRouterTestHarness::new();
    let (session, default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session should be created")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attachment should attach")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };
    let spawned = match harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("parallel".to_string()),
            provider: Some("dev-stub".to_string()),
            model: Some("claude-code".to_string()),
            effort: Some("default".to_string()),
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("spawn should succeed")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent,
        _ => panic!("unexpected local response"),
    };

    let (default_run_id, spawned_run_id) = harness.with_app_mut(|app| {
        (
            launch_parallel_structured_run(app, session.id(), default_agent.id()),
            launch_parallel_structured_run(app, session.id(), spawned.id()),
        )
    });

    let mut prompt_ids = std::collections::BTreeMap::new();
    for agent_id in [default_agent.id(), spawned.id()] {
        match harness
            .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                notify: None,
                session_id: session.id().to_string(),
                attachment_id: attachment.id().to_string(),
                target_agent_id: Some(agent_id.to_string()),
                prompt: format!("parallel prompt for {agent_id}\n"),
                attachments: Vec::new(),
            }))
            .expect("prompt should start")
        {
            LocalDaemonResponse::PromptSubmitted {
                outcome: PromptSubmissionOutcome::Started { prompt },
                ..
            } => {
                prompt_ids.insert(agent_id.to_string(), prompt.id().to_string());
            }
            _ => panic!("unexpected local response"),
        }
    }

    thread::sleep(Duration::from_millis(1_000));
    harness.with_app_mut(|app| {
        for (agent_id, provider_run_id) in [
            (default_agent.id(), default_run_id.as_str()),
            (spawned.id(), spawned_run_id.as_str()),
        ] {
            let prompt_id = prompt_ids
                .get(agent_id)
                .expect("submitted prompt id should be retained");
            app.mark_active_prompt_delivery(
                session.id(),
                agent_id,
                prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(provider_run_id.to_string()),
                None,
            )
            .expect("prompt fixture should be delivered");
            app.prompt_owner_mark_active_prompt_running(session.id(), agent_id)
                .expect("prompt fixture should be running");
            app.structured_output_record_store()
                .mark_poll_enqueued(provider_run_id, Some(prompt_id.clone()));
        }
    });

    harness.with_app_mut(|app| {
        for (provider_run_id, agent_id) in [
            (default_run_id.clone(), default_agent.id().to_string()),
            (spawned_run_id.clone(), spawned.id().to_string()),
        ] {
            app.providers_mut()
                .push_finished_structured_output_poll_for_test(
                    provider_run_id,
                    Ok(Some(ProviderPromptSignalBatch {
                        chunks: vec![ProviderPromptChunk {
                            kind: TerminalOutputKind::ProviderOutput,
                            merge_key: Some(format!("parallel-{agent_id}")),
                            bytes: format!("parallel output for {agent_id}\n").into_bytes(),
                        }],
                        ..ProviderPromptSignalBatch::default()
                    })),
                );
        }
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut seen_agents = std::collections::BTreeSet::new();
    while Instant::now() < deadline && seen_agents.len() < 2 {
        let records = harness.with_app_mut(|app| {
            let mut records = Vec::new();
            for (agent_id, provider_run_id) in [
                (default_agent.id(), default_run_id.as_str()),
                (spawned.id(), spawned_run_id.as_str()),
            ] {
                let mut pump = crate::app::provider_output::ProviderOutputPump::new(app);
                let pumped = pump
                    .pump_provider_output(crate::app::provider_output::ProviderOutputPumpRequest {
                        session_id: session.id(),
                        provider_run_id,
                        recipient_attachment_ids: vec![attachment.id().to_string()],
                        // The fixture injects finished structured polls directly; avoid
                        // reconciling the synthetic PTY liveness before consuming them.
                        initial_liveness_already_checked: true,
                    })
                    .unwrap_or_else(|error| panic!("structured terminal output should keep pumping for {agent_id}: {error}"));
                records.extend(pumped);
            }
            records
        });
        for record in records {
            if let Some(agent_id) = record.agent_id {
                seen_agents.insert(agent_id);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }

    assert!(
        seen_agents.contains(default_agent.id()) && seen_agents.contains(spawned.id()),
        "expected output from both active agent prompts, saw {seen_agents:?}"
    );
}

fn launch_parallel_structured_run(app: &mut DaemonApp, session_id: &str, agent_id: &str) -> String {
    let request = LaunchProviderRequest::new(
        session_id,
        "dev-stub",
        "slow-structured",
        "default",
        "default",
    )
    .with_agent_id(agent_id);
    let mut run = RuntimeProviderRun::new(
        format!("parallel-structured-{agent_id}"),
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "parallel-structured-test".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("parallel-structured-test".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions_mut()
        .set_active_provider_run(session_id, Some(run.id().to_string()))
        .expect("provider run should be active");
    app.update_provider_run_projection(run.clone());
    run.id().to_string()
}
