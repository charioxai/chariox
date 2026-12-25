use super::*;
use crate::runtime::state::provider_mcp_continuation_runtime::provider_tool_entry_is_catalog_loader;

fn tool_entry(
    session: &str,
    run: &str,
    agent: &str,
    id: &str,
    tool: &str,
    input: serde_json::Value,
) -> crate::history::SessionHistoryEntry {
    crate::history::SessionHistoryEntry::provider_output(
        session,
        run,
        Some(agent),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some(id.to_owned()),
        serde_json::json!({
            "id": id,
            "tool": tool,
            "status": "completed",
            "input": input,
            "output": "{}"
        })
        .to_string(),
    )
}

/// Every form in which a provider records `chariox.tools.find` with these arguments.
fn recorded_forms(arguments: &serde_json::Value) -> Vec<(&'static str, serde_json::Value)> {
    let lazy = |key: &str, arguments: serde_json::Value| {
        let mut input =
            serde_json::json!({"ServerName": "chariox", "ToolName": "chariox_tools_find"});
        input[key] = arguments;
        input
    };
    vec![
        ("chariox_chariox_tools_find", arguments.clone()),
        ("mcp__chariox__chariox_tools_find", arguments.clone()),
        ("mcp_chariox_chariox_tools_find", arguments.clone()),
        ("chariox.tools.find", arguments.clone()),
        ("call_mcp_tool", lazy("Arguments", arguments.clone())),
        (
            "call_mcp_tool",
            lazy("Arguments", arguments.to_string().into()),
        ),
        ("call_mcp_tool", lazy("arguments", arguments.clone())),
        (
            "call_mcp_tool",
            lazy("arguments", arguments.to_string().into()),
        ),
    ]
}

fn assert_recorded_forms(arguments: serde_json::Value, is_loader: bool) {
    for (tool, input) in recorded_forms(&arguments) {
        let entry = tool_entry("room", "run", "agent", "call-1", tool, input.clone());
        assert_eq!(
            provider_tool_entry_is_catalog_loader(&entry),
            is_loader,
            "{tool} {input}"
        );
    }
}

// Row 1521: a loader run through `chariox.tools.find` is the reload handoff itself, not work
// done after it.
#[test]
fn row1521_a_loader_called_through_tools_find_counts_as_a_loader() {
    for name in [
        "chariox.load_kernel_browser",
        "chariox_load_kernel_browser",
        "load_kernel_browser",
        "mcp__chariox__chariox_load_kernel_browser",
        "mcp_chariox_chariox_load_kernel_browser",
        " chariox.load_kernel_browser ",
        "chariox.request_extension",
    ] {
        assert_recorded_forms(
            serde_json::json!({"call": {"name": name, "arguments": {}}}),
            true,
        );
    }
    assert_recorded_forms(serde_json::json!({"query": "browser"}), true);
    assert_recorded_forms(serde_json::json!({"query": "browser", "call": null}), true);
}

// Row 1426: every other tool run through `chariox.tools.find` is work, so its prompt never
// runs twice.
#[test]
fn row1521_another_tool_called_through_tools_find_counts_as_work() {
    for call in [
        serde_json::json!({"name": "chariox.vault.generate", "arguments": {}}),
        serde_json::json!({"name": "chariox.kernel_browser", "arguments": {}}),
        serde_json::json!({"name": "chariox.vault.generate", "arguments": {"name": "chariox.load_kernel_browser"}}),
        serde_json::json!({"arguments": {}}),
        serde_json::json!({"name": 1}),
        serde_json::json!("chariox.load_kernel_browser"),
    ] {
        assert_recorded_forms(serde_json::json!({ "call": call }), false);
    }
}

fn set_provider(app: &mut DaemonApp, agent: &str, provider: &str) {
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent,
            provider,
            None,
            None,
            None,
            Default::default(),
        )
        .unwrap();
}

/// Runs a turn that loads the browser tools, records `nested_tools` as calls through
/// `chariox.tools.find` and ends with the handoff sentence.
async fn loader_turn_with_nested_calls(nested_tools: &[&str], continues: bool) {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row1521-nested-loader");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    let auth_token = run
        .runtime_mcp_auth_token()
        .expect("provider run should carry a runtime MCP auth token")
        .to_string();
    let source = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1521-owner",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            source.id(),
            Some(agent.id()),
            "open example.com in my browser",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("the loader turn must start");
    };
    // OpenCode reloads its tool catalog; the fixture run is inert.
    set_provider(&mut app, agent.id(), "opencode");
    let continuation_id = format!("task-catalog:{}", prompt.id());
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    runtime.owned.pending_mcp_continuations = PendingMcpContinuationStore::default();

    let loaded = runtime
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("load_kernel_browser should succeed");
    assert_eq!(loaded.payload["effective"], "after_provider_reload");

    let mut entries = nested_tools
        .iter()
        .enumerate()
        .map(|(n, name)| {
            tool_entry(
                session.id(),
                run.id(),
                agent.id(),
                &format!("call-{n}"),
                "chariox_chariox_tools_find",
                serde_json::json!({"call": {"name": name, "arguments": {}}}),
            )
        })
        .collect::<Vec<_>>();
    entries.push(crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "I'll continue the request shortly.",
    ));
    for (sequence, entry) in (1..).zip(&entries) {
        runtime
            .owned
            .operational_history_store
            .append(&crate::history::HistoryEvent::transcript(
                sequence,
                entry,
                crate::history::HistoryEventTurnContext {
                    prompt_id: Some(prompt.id().to_string()),
                    ..Default::default()
                },
            ))
            .unwrap();
    }

    let active_prompt = || {
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .map(|prompt| prompt.id().to_string())
    };
    if !continues {
        let _hold_reload_poller = runtime
            .owned
            .pending_provider_reloads
            .pollers
            .claim(agent.id());
        runtime
            .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
            .await
            .unwrap();
        runtime
            .run_pending_mcp_continuation_after_completion(session.id(), agent.id())
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!runtime
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id()));
        assert!(runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()));
        assert_eq!(active_prompt(), None, "a prompt with work must not replay");
        return;
    }

    let mut locked = app.lock().await;
    set_provider(&mut locked, agent.id(), "dev-stub");
    drop(locked);
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let sequence = runtime
                .owned
                .session_projection
                .session_change_sequence(session.id());
            if active_prompt().as_deref() == Some(continuation_id.as_str()) {
                break;
            }
            runtime
                .owned
                .session_projection
                .wait_for_session_change_after(session.id(), sequence)
                .await;
        }
    })
    .await
    .expect("the promised continuation must start after a loader called through tools.find");
}

#[tokio::test]
async fn row1521_loader_called_through_tools_find_continues_in_turn_two() {
    loader_turn_with_nested_calls(&["chariox.load_kernel_browser"], true).await;
}

#[tokio::test]
async fn row1521_work_called_through_tools_find_after_the_loader_never_replays() {
    loader_turn_with_nested_calls(
        &["chariox.load_kernel_browser", "chariox.vault.generate"],
        false,
    )
    .await;
}
