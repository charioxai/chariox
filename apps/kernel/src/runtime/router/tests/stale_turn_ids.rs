//! Row 1274: a provider compaction can leave an agent holding an earlier turn's ids. Its own
//! runtime tool calls are still refused, and each refusal names the running turn's ids so the
//! agent can retry instead of ending its turn.
use super::*;

fn run_large_stack<F, Fut>(name: &'static str, test: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .expect("test runtime should build")
                .block_on(test());
        })
        .expect("test thread should spawn")
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

fn start_turn(
    app: &mut DaemonApp,
    session_id: &str,
    attachment_id: &str,
    agent_id: &str,
) -> String {
    let prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment_id,
        agent_id,
        "turn",
        PromptStatus::Queued,
    );
    let PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session_id, prompt, false)
        .expect("turn should start")
    else {
        panic!("turn must start");
    };
    prompt.id().to_string()
}

/// The agent's first turn ended and its second runs. Returns the router, the agent's runtime
/// token, the earlier turn's id, the running turn's id and another agent's running turn id.
fn agent_in_its_second_turn(name: &str) -> (CommandRouter, String, String, String, String) {
    // Room agent tools on, as for every Room agent (`chariox.agents.run` needs them).
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            name,
            std::env::temp_dir().to_string_lossy(),
        ))
        .expect("session should create");
    let other = spawn_test_agent(&mut app, session.id(), "other", "dev-stub");
    let run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "agent-model",
    );
    launch_test_provider(
        &mut app,
        session.id(),
        other.id(),
        "dev-stub",
        "dev-stub",
        "other-model",
    );
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            format!("{name}-client"),
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("client should attach");
    // A launch with Room agent tools admits a fixture turn; that is the agent's earlier turn.
    let running = |app: &DaemonApp, agent: &str| {
        app.sessions()
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent)
            .map(|prompt| prompt.id().to_string())
    };
    let earlier = match running(&app, agent.id()) {
        Some(id) => id,
        None => start_turn(&mut app, session.id(), attachment.id(), agent.id()),
    };
    app.prompt_owner_complete_active_prompt_only(session.id(), agent.id())
        .expect("earlier turn should finish");
    let current = start_turn(&mut app, session.id(), attachment.id(), agent.id());
    let others = match running(&app, other.id()) {
        Some(id) => id,
        None => start_turn(&mut app, session.id(), attachment.id(), other.id()),
    };
    assert_ne!(earlier, current);
    let token = run
        .runtime_mcp_auth_token()
        .expect("agent needs runtime MCP auth")
        .to_string();
    (
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4),
        token,
        earlier,
        current,
        others,
    )
}

async fn refusal(
    router: &CommandRouter,
    token: &str,
    tool: &str,
    args: serde_json::Value,
) -> String {
    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(token, tool, args)
        .await;
    match result {
        Ok(result) => {
            assert!(
                !result.ok,
                "{tool} with an earlier turn's id ran: {}",
                result.payload
            );
            result.payload["error"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| result.payload.to_string())
        }
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_skill_tool_called_with_an_earlier_turns_id_is_told_the_running_turns_id() {
    run_large_stack("stale-turn-ids-skill", || async {
        let (router, token, earlier, current, others) =
            agent_in_its_second_turn("stale-turn-ids-skill");
        let message = refusal(
            &router,
            &token,
            crate::transport::runtime_tools::LIST_SKILLS_TOOL,
            serde_json::json!({ "origin_prompt_id": earlier }),
        )
        .await;
        assert!(
            message.contains(&format!("origin_prompt_id `{current}`")) && message.contains("Retry"),
            "the refusal must name the running turn's id and say to retry: {message}"
        );
        assert!(
            !message.contains(&others),
            "another agent's turn was named: {message}"
        );
    });
}

#[test]
fn agents_run_called_with_an_earlier_turns_id_is_told_the_running_turns_id() {
    run_large_stack("stale-turn-ids-agents-run", || async {
        let (router, token, earlier, current, others) =
            agent_in_its_second_turn("stale-turn-ids-agents-run");
        // chariox.agents.run is served by the router, the same entry its runtime MCP tool uses.
        let message = match router
            .dispatch_agents_run(
                &token,
                serde_json::json!({
                    "origin_prompt_id": earlier,
                    "workers": [{ "name": "checker", "brief": "check one thing" }],
                }),
            )
            .await
        {
            Ok(result) => panic!(
                "agents.run with an earlier turn's id ran: {}",
                result.payload
            ),
            Err(error) => error.to_string(),
        };
        assert!(
            message.contains(&format!("origin_prompt_id `{current}`")) && message.contains("Retry"),
            "the refusal must name the running turn's id and say to retry: {message}"
        );
        assert!(
            !message.contains(&others),
            "another agent's turn was named: {message}"
        );
    });
}
