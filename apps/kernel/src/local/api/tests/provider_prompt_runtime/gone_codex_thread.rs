//! Row 361: an agent whose saved Codex thread lost its rollout. Codex refuses the resume deferred
//! to the first prompt; settling that turn retires the thread, so the next prompt starts a new one
//! with the conversation instead of resuming the missing thread on every turn.
use super::unknown_codex_account::CodexPromptFixture;
use super::*;

const GONE_THREAD: &str = "gone-thread";
const FIRST_PROMPT: &str = "first request to the agent whose thread is gone";

fn requests(log: &std::path::Path) -> Vec<serde_json::Value> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn methods(log: &std::path::Path, method: &str) -> Vec<serde_json::Value> {
    requests(log)
        .into_iter()
        .filter(|request| request["method"] == method)
        .collect()
}

fn saved_thread(fixture: &CodexPromptFixture) -> Option<String> {
    fixture.harness.with_app(|app| {
        app.agents
            .get_agent(&fixture.agent_id)
            .unwrap()
            .provider_resume_state()
            .codex_thread_id()
            .map(str::to_string)
    })
}

/// Runs the kernel's periodic pump, which settles finished provider work, until `done`.
fn wait_for(fixture: &CodexPromptFixture, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        fixture.harness.pump_transport_runtime();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn a_codex_thread_without_its_rollout_is_retired_and_the_next_prompt_starts_a_new_one() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let log_dir = crate::test_support::TestWorktree::new("gone-codex-thread-requests");
    let log = log_dir.path().join("requests.ndjson");
    let fixture = CodexPromptFixture::with_server_env(
        "gone-codex-thread",
        false,
        &[
            ("UIQA_CODEX_GONE_THREAD", GONE_THREAD),
            ("UIQA_CODEX_REQUESTS", log.to_str().unwrap()),
        ],
    );
    fixture.harness.with_app(|app| {
        let agent = app.agents.get_agent(&fixture.agent_id).unwrap();
        app.agents
            .set_agent_runtime_profile_durably(
                &app.durable_state_store(),
                &fixture.agent_id,
                "codex",
                agent.model().map(str::to_string),
                agent.effort().map(str::to_string),
                agent.account_profile().map(str::to_string),
                crate::provider::ProviderResumeState::from_codex_thread_id(GONE_THREAD),
                None,
                Some("row 361 fixture: a thread saved before its rollout was lost"),
            )
            .unwrap();
    });

    assert!(matches!(
        fixture.submit_text(FIRST_PROMPT).unwrap(),
        LocalDaemonResponse::PromptSubmitted { .. }
    ));
    wait_for(
        &fixture,
        "the first prompt resumes the saved thread",
        || !methods(&log, "thread/resume").is_empty(),
    );
    wait_for(
        &fixture,
        "settling the refused resume retires the saved thread",
        || saved_thread(&fixture).is_none(),
    );
    wait_for(&fixture, "the refused turn settles", || {
        fixture.harness.with_app(|app| {
            app.prompt_owner_active_prompt_for_agent_snapshot(
                &fixture.session_id,
                &fixture.agent_id,
            )
            .unwrap()
            .is_none()
        })
    });
    let refused_turn = match fixture
        .harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: fixture.session_id.clone(),
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionState { agent_activity, .. } => agent_activity
            .get(&fixture.agent_id)
            .and_then(|activity| activity.last_completed_turn.clone())
            .expect("the refused turn is settled"),
        other => panic!("unexpected state response: {other:?}"),
    };
    assert_eq!(
        refused_turn.settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Failed,
        "the refused delivery ends as a failed turn, not a cancelled one: {refused_turn:?}"
    );
    let outcome = refused_turn.outcome.expect("a settled turn has an outcome");
    assert!(
        outcome.reason.contains("no rollout found"),
        "the turn outcome keeps the provider's refusal: {outcome:?}"
    );
    assert!(matches!(
        fixture.submit_text("reply briefly").unwrap(),
        LocalDaemonResponse::PromptSubmitted { .. }
    ));
    wait_for(&fixture, "the next prompt starts a turn", || {
        !methods(&log, "turn/start").is_empty()
    });
    let resumes = methods(&log, "thread/resume");
    assert_eq!(
        resumes.len(),
        1,
        "the missing thread is not resumed again: {resumes:?}"
    );
    assert_eq!(resumes[0]["params"]["threadId"], GONE_THREAD);
    assert_eq!(
        methods(&log, "thread/start").len(),
        1,
        "the next prompt starts a new thread"
    );
    let new_thread = format!(
        "{}{}",
        methods(&log, "thread/start")[0],
        methods(&log, "turn/start")[0]
    );
    assert!(
        new_thread.contains(FIRST_PROMPT),
        "the new thread receives the conversation as a handoff: {new_thread}"
    );
    fixture.end();
}
