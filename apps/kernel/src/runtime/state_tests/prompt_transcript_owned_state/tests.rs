use super::*;

fn provider_tool_entry(status: &str, output: &str) -> SessionHistoryEntry {
    SessionHistoryEntry::provider_output(
        "runtime-bounded-history-session",
        "runtime-bounded-history-run",
        Some("runtime-bounded-history-agent"),
        crate::terminal::TerminalOutputKind::ProviderTool,
        Some("runtime-bounded-history-tool".to_string()),
        serde_json::json!({
            "id": "runtime-bounded-history-tool",
            "status": status,
            "output": output,
        })
        .to_string(),
    )
}

// A worker in the middle of a long turn is alive: each recorded agent
// event moves its liveness, and a burst of events moves it only once.
#[tokio::test]
async fn recorded_agent_events_move_liveness_without_a_write_per_event() {
    let workspace = crate::test_support::TestWorktree::new("agent-event-liveness");
    let mut app =
        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let liveness = || {
        state
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .last_activity_at_ms()
    };
    let tool = |status: &str| {
        SessionHistoryEntry::provider_output(
            session.id(),
            "liveness-run",
            Some(agent.id()),
            crate::terminal::TerminalOutputKind::ProviderTool,
            Some(format!("liveness-tool-{status}")),
            serde_json::json!({"id": format!("liveness-tool-{status}"), "status": status})
                .to_string(),
        )
    };
    let created = liveness();
    tokio::time::sleep(std::time::Duration::from_millis(3_100)).await;
    state
        .owned
        .append_operational_history_entry(&tool("running"), None, None, None);
    let moved = liveness();
    assert!(moved >= created + 3_000, "{moved} vs {created}");
    state
        .owned
        .append_operational_history_entry(&tool("completed"), None, None, None);
    assert_eq!(liveness(), moved, "a burst of events is one stamp");
}

#[test]
fn runtime_history_bounds_and_deduplicates_cumulative_tool_updates() {
    let first = bounded_history_entry(provider_tool_entry("running", &"x".repeat(1024 * 1024)))
        .expect("first running tool state should persist");
    assert!(
        first.text.len()
            <= crate::provider_output_policy::output_bounds::MAX_PROVIDER_OUTPUT_RECORD_BYTES
    );
    assert!(first.text.contains("\"chariox_truncated\":true"));

    assert!(
        bounded_history_entry(provider_tool_entry("running", &"y".repeat(2 * 1024 * 1024)))
            .is_none(),
        "same-status cumulative updates should not multiply history"
    );

    assert!(
        bounded_history_entry(provider_tool_entry("completed", "done")).is_some(),
        "terminal status transition should persist"
    );
}
