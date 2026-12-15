//! Row 361 / Row 1091: an agent whose saved Codex thread lost its rollout. Codex refuses the
//! resume deferred to the first prompt; the kernel retires the missing thread and immediately
//! recovers that same turn in a fresh thread with the conversation handoff instead of failing the
//! turn or resuming the missing thread again.
use super::unknown_codex_account::CodexPromptFixture;
use super::*;

const GONE_THREAD: &str = "gone-thread";
const FIRST_PROMPT: &str = "first request to the agent whose thread is gone";

fn requests(log: &std::path::Path) -> Vec<serde_json::Value> {
    // The test polls while the fixture appends each request, possibly mid-UTF-8 character.
    let bytes = match fs::read(log) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!("cannot read Codex requests: {error}"),
    };
    bytes
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

#[test]
fn row1091_request_reader_waits_for_the_whole_record() {
    let dir = crate::test_support::TestWorktree::new("codex-request-reader");
    let log = dir.path().join("requests.ndjson");
    let data = "\"first\"\n\"café\"\n".as_bytes();
    for end in [data.len() - 3, data.len() - 1] {
        fs::write(&log, &data[..end]).unwrap();
        assert_eq!(requests(&log), [serde_json::json!("first")]);
    }
    fs::write(&log, data).unwrap();
    assert_eq!(
        requests(&log),
        [serde_json::json!("first"), serde_json::json!("café")]
    );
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
        "the first prompt tries the saved thread once",
        || !methods(&log, "thread/resume").is_empty(),
    );
    wait_for(
        &fixture,
        "the refused resume recovers the same turn on a fresh thread",
        || !methods(&log, "turn/start").is_empty(),
    );
    wait_for(
        &fixture,
        "the recovered thread is saved on the agent profile",
        || saved_thread(&fixture).as_deref() == Some("fixture-thread"),
    );
    let first_completed = match fixture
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
            .and_then(|activity| activity.last_completed_turn.clone()),
        other => panic!("unexpected state response: {other:?}"),
    };
    assert!(
        first_completed.as_ref().is_none_or(|turn| {
            turn.settlement_status != crate::git_observer::CompletedTurnSettlementStatus::Failed
        }),
        "the missing rollout recovers instead of failing the turn: {first_completed:?}"
    );
    let first_turn = format!(
        "{}{}",
        methods(&log, "thread/start")[0],
        methods(&log, "turn/start")[0]
    );
    assert!(
        first_turn.contains(FIRST_PROMPT),
        "the recovered thread receives the first prompt: {first_turn}"
    );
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
        "the missing thread is replaced by one fresh thread"
    );
    assert_eq!(saved_thread(&fixture).as_deref(), Some("fixture-thread"));
    fixture.end();
}

/// Row 1091: when Codex refuses a deferred `thread/resume` with `no rollout found for thread id`,
/// the kernel clears the stale thread, retires the failed run, and recovers the SAME turn from
/// Chariox history in a fresh Codex thread instead of failing the turn and dropping its wait.
#[test]
fn row1091_codex_missing_rollout_recovers_same_turn_from_history_without_failing() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let log_dir = crate::test_support::TestWorktree::new("row1091-codex-missing-rollout");
    let log = log_dir.path().join("requests.ndjson");
    let fixture = CodexPromptFixture::with_server_env(
        "row1091-codex-missing-rollout",
        false,
        &[
            ("UIQA_CODEX_GONE_THREAD", GONE_THREAD),
            ("UIQA_CODEX_REQUESTS", log.to_str().unwrap()),
        ],
    );
    // Record prior conversation history from before the restart, plus the stale saved thread.
    let prior_prompt =
        "Build started in background; keep watching build pid 4242 without repeating push";
    fixture.harness.with_app(|app| {
        app.operational_history_store()
            .append_transcript(
                &crate::history::SessionHistoryEntry::user_prompt(
                    &fixture.session_id,
                    "client-before-oom",
                    &fixture.agent_id,
                    prior_prompt,
                ),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(fixture.session_id.clone()),
                    agent_id: Some(fixture.agent_id.clone()),
                    provider_run_id: Some("run-before-oom".into()),
                    prompt_id: Some("prompt-before-oom".into()),
                    turn_id: Some("turn-before-oom".into()),
                    ..Default::default()
                },
            )
            .unwrap();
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
                Some("row 1091 fixture: saved Codex thread whose rollout was lost across restart"),
            )
            .unwrap();
    });

    assert!(matches!(
        fixture
            .submit_text("resume build watch after kernel restart")
            .unwrap(),
        LocalDaemonResponse::PromptSubmitted { .. }
    ));

    // The VERY SAME turn must recover from history: try thread/resume once, clear the gone thread,
    // start a fresh thread (thread/start), and deliver this turn (turn/start) with the prior history!
    wait_for(
        &fixture,
        "row 1091: missing rollout recovers the same turn with thread/start + turn/start",
        || !methods(&log, "turn/start").is_empty(),
    );

    let resumes = methods(&log, "thread/resume");
    assert_eq!(
        resumes.len(),
        1,
        "gone thread must be tried once and never resumed again: {resumes:?}"
    );
    assert_eq!(resumes[0]["params"]["threadId"], GONE_THREAD);
    assert_eq!(
        methods(&log, "thread/start").len(),
        1,
        "fresh Codex thread must be created for the same turn"
    );
    wait_for(
        &fixture,
        "row 1091: agent profile saves the recovered Codex thread id",
        || saved_thread(&fixture).as_deref() == Some("fixture-thread"),
    );
    assert_eq!(
        saved_thread(&fixture).as_deref(),
        Some("fixture-thread"),
        "agent profile must save the recovered Codex thread id"
    );
    let recovered_payload = format!(
        "{}{}",
        methods(&log, "thread/start")[0],
        methods(&log, "turn/start")[0]
    );
    assert!(
        recovered_payload.contains(prior_prompt),
        "recovered thread must receive prior conversation history as a handoff: {recovered_payload}"
    );
    assert!(
        recovered_payload.contains("resume build watch after kernel restart"),
        "recovered thread must deliver the active turn's prompt: {recovered_payload}"
    );
    // Verify no failed turn was recorded on the agent.
    let last_completed = match fixture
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
            .and_then(|activity| activity.last_completed_turn.clone()),
        other => panic!("unexpected state response: {other:?}"),
    };
    assert!(
        last_completed.as_ref().is_none_or(|turn| {
            turn.settlement_status != crate::git_observer::CompletedTurnSettlementStatus::Failed
        }),
        "turn must not fail when recovering from missing rollout: {last_completed:?}"
    );
    fixture.end();
}
