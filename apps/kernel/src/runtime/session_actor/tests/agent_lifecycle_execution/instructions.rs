//! Row 1710: one agent's lasting instructions, from the request to the stored field.
use super::max_context::{release, runtime_for_new_room_with_config};
use super::*;
use crate::agent::{AgentInstance, AgentInstructions, AgentInstructionsAuthor};

async fn dispatch(
    runtime: &SessionRuntime,
    request: serde_json::Value,
    caller_agent_id: Option<&str>,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request: LocalDaemonRequest = serde_json::from_value(request).expect("request parses");
    let mut command = KernelCommand::from_local_request("row-1710", None, None, &request);
    if let Some(agent_id) = caller_agent_id {
        // As the runtime tools send an agent's own command.
        command.caller.caller_kind = crate::runtime::command::KernelCallerKind::Metaagent;
        command.caller.metaagent_id = Some(agent_id.to_string());
    }
    runtime.dispatch_session_command(command, request).await
}

async fn spawn(
    runtime: &SessionRuntime,
    worktree: &crate::test_support::TestWorktree,
    session_id: &str,
    alias: &str,
    instructions: Option<&str>,
    parent: Option<&str>,
) -> Result<AgentInstance, DaemonError> {
    let request = serde_json::json!({"SpawnAgent": {
        "session_id": session_id, "alias": alias, "provider": "claude", "model": "default",
        "effort": null, "instructions": instructions, "kernel_ref": null,
        "worktree_id": worktree.path().display().to_string(),
    }});
    match dispatch(runtime, request, parent).await? {
        LocalDaemonResponse::AgentSpawned { agent, .. } => Ok(agent),
        other => panic!("unexpected response {other:?}"),
    }
}

async fn instruct(
    runtime: &SessionRuntime,
    session_id: &str,
    agent_id: &str,
    text: &str,
    caller_agent_id: Option<&str>,
) -> Result<(), DaemonError> {
    let request = serde_json::json!({"UpdateAgentConfig": {
        "session_id": session_id, "agent_id": agent_id, "instructions": text,
    }});
    dispatch(runtime, request, caller_agent_id)
        .await
        .map(|_| ())
}

async fn stored(app: &Arc<Mutex<DaemonApp>>, agent_id: &str) -> Option<AgentInstructions> {
    app.lock()
        .await
        .durable_state_store()
        .agent_instructions(agent_id)
        .expect("instructions should read")
}

/// What an agent starts belongs to its running turn, so it needs one.
async fn begin_turn(app: &Arc<Mutex<DaemonApp>>, session_id: &str, agent_id: &str) {
    let mut app = app.lock().await;
    let run = launch_dev_stub_provider(&mut app, session_id, agent_id, "default");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session_id,
            "client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("the person's client should attach");
    let PromptSubmissionOutcome::Started { prompt } = crate::app::KernelAgentService::new(&mut app)
        .submit_prompt(
            session_id,
            attachment.id(),
            Some(agent_id),
            "work",
            Vec::new(),
        )
        .expect("the turn should start")
    else {
        panic!("expected a running turn");
    };
    let store = app.durable_state_store();
    let owner = app
        .agents()
        .get_agent(agent_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner,
            room: session_id.into(),
            agent: agent_id.into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the turn should be tracked");
}

#[tokio::test]
async fn row_1710_person_and_agents_change_the_field_and_it_says_who() {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (worktree, app, runtime, session_id) =
        runtime_for_new_room_with_config("row-1710-change", config).await;
    let agent = spawn(
        &runtime,
        &worktree,
        &session_id,
        "lane",
        Some(" Say Kestrel. "),
        None,
    )
    .await
    .expect("an agent may start with instructions");
    let first = stored(&app, agent.id())
        .await
        .expect("the text should be kept");
    assert_eq!(first.text, "Say Kestrel.");
    assert_eq!(first.changed_by, AgentInstructionsAuthor::Person);

    begin_turn(&app, &session_id, agent.id()).await;
    let child = spawn(
        &runtime,
        &worktree,
        &session_id,
        "helper",
        None,
        Some(agent.id()),
    )
    .await
    .expect("a sub-agent should start");
    assert_eq!(
        stored(&app, child.id()).await,
        None,
        "a sub-agent inherited the text"
    );

    instruct(
        &runtime,
        &session_id,
        child.id(),
        "Say Heron.",
        Some(agent.id()),
    )
    .await
    .expect("the agent above may set them");
    let by_agent = stored(&app, child.id()).await.unwrap();
    assert_eq!(by_agent.text, "Say Heron.");
    assert_eq!(
        by_agent.changed_by,
        AgentInstructionsAuthor::Agent {
            agent_id: agent.id().into(),
            name: "lane".into()
        }
    );

    let too_long = "x".repeat(crate::agent::MAX_AGENT_INSTRUCTIONS_BYTES + 5);
    let refused = instruct(&runtime, &session_id, child.id(), &too_long, None)
        .await
        .expect_err("a text over the limit is refused");
    assert!(refused.to_string().contains("8197"), "{refused}");
    assert_eq!(stored(&app, child.id()).await, Some(by_agent));

    instruct(&runtime, &session_id, child.id(), "", None)
        .await
        .expect("an empty text removes them");
    let removed = stored(&app, child.id()).await.unwrap();
    assert_eq!(
        (removed.text.as_str(), removed.changed_by),
        ("", AgentInstructionsAuthor::Person)
    );
}

#[tokio::test]
async fn row_1710_instructions_survive_a_restart_and_a_change_of_provider_and_go_with_the_agent() {
    let config = DaemonConfig::for_tests();
    let (worktree, app, runtime, session_id) =
        runtime_for_new_room_with_config("row-1710-restart", config.clone()).await;
    let agent = spawn(
        &runtime,
        &worktree,
        &session_id,
        "lane",
        Some("Say Kestrel."),
        None,
    )
    .await
    .expect("agent should start");
    let kept = stored(&app, agent.id()).await;
    dispatch(
        &runtime,
        serde_json::json!({"UpdateAgentProfile": {
            "session_id": session_id, "agent_id": agent.id(), "provider": "opencode",
        }}),
        None,
    )
    .await
    .expect("the provider should change");
    assert_eq!(stored(&app, agent.id()).await, kept);

    release(runtime, app).await;
    let restored = DaemonApp::bootstrap(config).expect("kernel should restore");
    let store = restored.durable_state_store();
    assert_eq!(store.agent_instructions(agent.id()).unwrap(), kept);

    store
        .append_event(
            "agent.deleted",
            Some(agent.id().to_string()),
            serde_json::json!({}),
        )
        .unwrap();
    assert_eq!(store.agent_instructions(agent.id()).unwrap(), None);
}
