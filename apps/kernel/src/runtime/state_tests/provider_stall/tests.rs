// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A stalled workflow step is recovered inside its run.
use super::actions::RecoveryAction;
use super::*;
use crate::runtime::state::provider_launch_owned_state::owned_runtime_state;
use std::sync::Arc;
use tokio::sync::Mutex;

#[test]
fn where_the_agent_must_stay_no_fresh_one_is_offered() {
    let ordinary = RecoveryAction::choices(false)
        .iter()
        .map(|choice| choice.id().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(ordinary, ["resume", "cancel", "start_fresh"]);
    let step = RecoveryAction::choices(true)
        .iter()
        .map(|choice| choice.id().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(step, ["resume", "cancel"]);
}

struct Step {
    runtime: KernelRuntimeState,
    room: String,
    agent: String,
    run: String,
    node: String,
    _worktree: crate::test_support::TestWorktree,
}

/// A workflow run whose only step is running as the agent's active turn.
async fn running_step(label: &str) -> Step {
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("stalled"),
        )
        .expect("agent");
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("stall-recovery".to_string()))
        .unwrap();
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .unwrap();
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .unwrap();
    let queued = app
        .sessions_mut()
        .enqueue_workflow_prompt_by_agent(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("do the step".into()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
            None,
            Some(agent.id()),
        )
        .unwrap();
    app.sessions_mut()
        .remove_queued_workflow_prompt(session.id(), queued.id())
        .unwrap();
    let run = app
        .sessions_mut()
        .invoke_queued_workflow_endpoint(session.id(), &queued)
        .unwrap();
    let node_run = run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            run.id(),
            &node_run,
            format!("workflow-ack:{node_run}"),
            "do the step".to_string(),
            None,
            None,
        )
        .unwrap();
    let (room, agent_id, run_id) = (
        session.id().to_string(),
        agent.id().to_string(),
        run.id().to_string(),
    );
    // Processes are kept by run, for the whole program: steps side by side need runs of their own.
    static STEPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    for _ in 0..STEPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
        app.providers_mut().next_run_id();
    }
    // The step runs as the agent's active turn on a real stub run, as an admitted turn does.
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &room,
                agent.provider(),
                agent.provider(),
                agent.provider_account_profile(),
                agent.model().unwrap_or("default"),
            )
            .with_agent_id(&agent_id),
        )
        .expect("the stub run launches");
    let provider_run = app
        .providers()
        .enable_workflow_tools(provider_run.id())
        .unwrap();
    app.update_provider_run_projection(provider_run);
    let prompt = crate::session::PromptQueueItem::new(
        format!("workflow-step:{run_id}:{node_run}"),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&run_id),
        &agent_id,
        "do the step",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(&run_id, &node_run);
    let crate::session::PromptSubmissionOutcome::Started { .. } = app
        .prompt_owner_submit_prepared_prompt(&room, prompt, false)
        .expect("the step starts")
    else {
        panic!("the step starts immediately");
    };
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    Step {
        runtime,
        room,
        agent: agent_id,
        run: run_id,
        node: node_run,
        _worktree: worktree,
    }
}

impl Step {
    /// The agent's prompts: the running one first, then the queued ones.
    fn prompts(&self) -> Vec<crate::session::PromptQueueItem> {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap();
        let (active, queued) = self
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &self.agent);
        active.into_iter().chain(queued).collect()
    }

    fn notice(&self, prompt: &crate::session::PromptQueueItem) -> StallNotice {
        StallNotice {
            room: self.room.clone(),
            agent: self.agent.clone(),
            prompt: prompt.id().to_owned(),
            run: None,
            quiet_since_ms: 1,
            still: None,
        }
    }
}

#[tokio::test]
async fn resume_sends_a_stalled_workflow_step_again_inside_its_run() {
    let step = running_step("stall-workflow-resume").await;
    let original = step.prompts().remove(0);
    assert_eq!(original.workflow_run_id(), Some(step.run.as_str()));
    let agent = step
        .runtime
        .owned
        .agent_store
        .get_agent(&step.agent)
        .unwrap();

    step.runtime
        .recover_stalled_turn(
            &step.notice(&original),
            &agent,
            &original,
            RecoveryAction::Resume,
        )
        .await
        .expect("a stalled workflow step resumes");

    let after = step.prompts();
    assert!(
        after.len() == 1,
        "exactly one retry of the step runs: {:?}",
        step.runtime
            .owned
            .session_store
            .read()
            .resolve_workflow_run_ref(&step.room, &step.run)
            .unwrap()
    );
    assert!(
        after.iter().all(|prompt| prompt.id() != original.id()
            && prompt.workflow_run_id() == Some(step.run.as_str())
            && prompt.workflow_node_run_id() == Some(step.node.as_str())),
        "the retry is the same step of the same run, not an unbound prompt: {after:?}"
    );
}

#[tokio::test]
async fn start_fresh_is_refused_for_a_workflow_step_and_stops_nothing() {
    let step = running_step("stall-workflow-fresh").await;
    let original = step.prompts().remove(0);
    let agent = step
        .runtime
        .owned
        .agent_store
        .get_agent(&step.agent)
        .unwrap();
    let agents = step
        .runtime
        .owned
        .agent_store
        .get_session_agents(&step.room)
        .len();

    let error = step
        .runtime
        .recover_stalled_turn(
            &step.notice(&original),
            &agent,
            &original,
            RecoveryAction::StartFresh,
        )
        .await
        .expect_err("a workflow step has no fresh-agent recovery");

    assert!(error.to_string().contains("Resume or Cancel"), "{error}");
    assert_eq!(
        step.prompts().first().map(|p| p.id().to_owned()),
        Some(original.id().to_owned())
    );
    assert_eq!(
        step.runtime
            .owned
            .agent_store
            .get_session_agents(&step.room)
            .len(),
        agents
    );
}

#[tokio::test]
async fn row818_resume_does_not_cancel_turn_with_active_tool_or_runtime_tool_call() {
    let step = running_step("row818-resume-active-tool").await;
    let original = step.prompts().remove(0);
    let agent = step
        .runtime
        .owned
        .agent_store
        .get_agent(&step.agent)
        .unwrap();
    let run = step
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .expect("agent has a provider run");
    step.runtime.owned.note_prompt_started(run.id());
    step.runtime.owned.note_prompt_tool_output(
        run.id(),
        Some("toolu-long-bash"),
        br#"{"id":"toolu-long-bash","tool":"Bash","status":"running","input":{"command":"cargo test"}}"#,
    );
    let mut notice = step.notice(&original);
    notice.run = Some(run.id().to_owned());

    step.runtime
        .recover_stalled_turn(&notice, &agent, &original, RecoveryAction::Resume)
        .await
        .expect("Resume on an active tool call returns cleanly");

    let after = step.prompts();
    assert_eq!(
        after.first().map(|p| p.id().to_owned()),
        Some(original.id().to_owned()),
        "Resume must not cancel or restart a turn actively running a tool call: {after:?}"
    );

    // End the foreground tool, then verify an in-flight Chariox runtime MCP tool call also blocks Resume cancellation.
    step.runtime.owned.note_prompt_tool_output(
        run.id(),
        Some("toolu-long-bash"),
        br#"{"id":"toolu-long-bash","tool":"Bash","status":"completed"}"#,
    );
    let _mcp_guard = step
        .runtime
        .owned
        .runtime_tool_call_activity
        .hold_for_test(run.id());
    step.runtime
        .recover_stalled_turn(&notice, &agent, &original, RecoveryAction::Resume)
        .await
        .expect("Resume during an in-flight runtime MCP tool call returns cleanly");
    assert_eq!(
        step.prompts().first().map(|p| p.id().to_owned()),
        Some(original.id().to_owned()),
        "Resume must not cancel a turn during an in-flight runtime MCP tool call"
    );
}

/// A real process under the agent's run, whose only command waits for an input nobody gives it.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn row1964_a_command_that_stands_still_is_told_and_only_it_is_ended() {
    use std::process::Stdio;
    let step = running_step("row1964-still-command").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .expect("agent has a provider run")
        .id()
        .to_owned();
    let folder = tempfile::tempdir().unwrap();
    let went_on = folder.path().join("went-on");
    let mut provider = crate::process_spawn::command("sh")
        .args([
            "-c",
            "sh -c 'cat; true'; echo yes > \"$0\"; exec tail -f /dev/null",
            went_on.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = crate::runtime::process_resources::PreparedDomain::for_tests()
        .start(provider.id())
        .unwrap();
    domain.bind_key(&run);
    owned.note_prompt_started(&run);
    owned.note_prompt_tool_output(
        &run,
        Some("toolu-search"),
        br#"{"id":"toolu-search","tool":"Bash","status":"running","input":{"command":"cat; true"}}"#,
    );
    let later = crate::session::unix_epoch_ms() + STALLED_AFTER_MS + 60_000;
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };

    // Within its first minutes a waiting command is nobody's business.
    step.runtime
        .reconcile_provider_stalls(crate::session::unix_epoch_ms() + 60_000)
        .await
        .unwrap();
    assert!(cards().is_empty());
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let raised = cards();
    assert_eq!(raised.len(), 1, "one decision: {raised:?}");
    assert_eq!(raised[0].title(), Some("Command stands still"));
    assert!(
        raised[0]
            .message()
            .contains("is waiting for a command started "),
        "{raised:?}"
    );
    assert!(
        raised[0]
            .message()
            .contains(" ago: cat. It has done nothing for "),
        "{raised:?}"
    );
    let answers = raised[0]
        .choices()
        .iter()
        .map(|choice| choice.id().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(answers, ["end_command", "keep_waiting"]);

    // Answered with Keep waiting it stays answered while the same command waits on.
    owned
        .timeout_runtime_interaction(&step.room, raised[0].id())
        .unwrap();
    step.runtime.reconcile_provider_stalls(later).await.unwrap();
    assert!(cards().is_empty(), "asked twice about one wait");
    let notice = owned.provider_stalls.lock().unwrap()[&step.agent]
        .notice
        .clone();
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::KeepWaiting, later)
        .await
        .unwrap();
    assert!(!went_on.exists());

    // A quiet run is looked at less and less often. Between two looks its list is too old to be
    // shown, and the command stands there as before: the answer comes in just then.
    let mut quiet = false;
    for _ in 0..50 {
        crate::runtime::process_resources::age_samples_for_test(&run);
        quiet = crate::runtime::process_resources::samples_for_key(&run).is_empty();
        if quiet {
            break;
        }
    }
    assert!(quiet, "the last look is too old to be shown");

    // The command ran for a moment after the question was asked: the answer still ends it.
    let mut asked_before = notice.clone();
    asked_before.quiet_since_ms -= 1;
    asked_before.still.as_mut().unwrap().since_ms -= 1;
    step.runtime
        .apply_stall_action_at(&asked_before, RecoveryAction::EndCommand, later)
        .await
        .unwrap();
    for _ in 0..100 {
        if went_on.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(went_on.exists(), "the program that waited for it goes on");
    assert!(provider.try_wait().unwrap().is_none());
    assert_eq!(
        step.prompts().len(),
        1,
        "the turn is neither stopped nor repeated"
    );
    domain.unbind_key(&run);
    drop(domain);
    let _ = provider.kill();
    let _ = provider.wait();
}

/// Row 2548: a hung command that still wakes periodically and uses a little processor time
/// without output raises "Command stands still" with its name, age, and last output line,
/// keeps the card stable across sweeps, and lets the parent end only that command.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn row2548_low_cpu_hung_command_reports_name_age_and_last_output_and_ends_only_it() {
    use crate::runtime::process_resources::QUIET_AFTER_MS;
    use std::process::Stdio;
    let step = running_step("row2548-low-cpu-still-command").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .expect("agent has a provider run")
        .id()
        .to_owned();
    let folder = tempfile::tempdir().unwrap();
    let went_on = folder.path().join("went-on");
    let mut provider = crate::process_spawn::command("sh")
        .args([
            "-c",
            "sh -c 'while :; do sleep 0.05; done; true'; echo yes > \"$0\"; exec tail -f /dev/null",
            went_on.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let domain = crate::runtime::process_resources::PreparedDomain::for_tests()
        .start(provider.id())
        .unwrap();
    domain.bind_key(&run);
    owned.note_prompt_started(&run);
    owned.note_prompt_tool_output(
        &run,
        Some("toolu-trial"),
        br#"{"id":"toolu-trial","tool":"Bash","status":"running","input":{"command":"while :; do sleep 0.05; done; true"},"output":"booting...\nVERDICT: PASS (trial-2548)\n"}"#,
    );
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };

    // At 11 min (past STALLED_AFTER_MS but before QUIET_AFTER_MS), a ticking low-CPU command
    // does not fire yet (protecting 12-minute silent remote builds, row 2252).
    let at_eleven = crate::session::unix_epoch_ms() + STALLED_AFTER_MS + 60_000;
    // Advancing just the sweep would make even a fresh sample look eleven minutes dead.
    let mut sampling = None;
    for _ in 0..10 {
        sampling =
            crate::runtime::process_resources::hold_ticking_command_at_for_test(&run, at_eleven);
        if sampling.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    let sampling = sampling.expect("the command must wake without doing sustained work");
    for _ in 0..10 {
        step.runtime
            .reconcile_provider_stalls(at_eleven)
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    assert!(
        cards().is_empty(),
        "ticking low-CPU command must not fire before QUIET_AFTER_MS"
    );

    // Past QUIET_AFTER_MS without new output, "Command stands still" fires with name, age, and last output line.
    let later = crate::session::unix_epoch_ms() + QUIET_AFTER_MS + 60_000;
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let raised = cards();
    assert_eq!(raised.len(), 1, "one decision: {raised:?}");
    assert_eq!(raised[0].title(), Some("Command stands still"));
    let message = raised[0].message();
    assert!(
        message.contains("started 16 minutes ago") || message.contains("started 15 minutes ago"),
        "card must include command age: {message}"
    );
    assert!(
        message.contains("It has printed nothing for"),
        "card must explain quiet without output: {message}"
    );
    assert!(
        message.contains("Last output: VERDICT: PASS (trial-2548)."),
        "card must include last output line: {message}"
    );
    let first_card_id = raised[0].id().to_owned();

    // Sweeping again later must keep the exact same decision without flickering or re-asking.
    step.runtime
        .reconcile_provider_stalls(later + 30_000)
        .await
        .unwrap();
    let still_raised = cards();
    assert_eq!(still_raised.len(), 1);
    assert_eq!(still_raised[0].id(), first_card_id);

    drop(sampling);
    // Ending the command terminates only the hung command while the provider and turn continue.
    let notice = owned.provider_stalls.lock().unwrap()[&step.agent]
        .notice
        .clone();
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::EndCommand, later)
        .await
        .unwrap();
    for _ in 0..100 {
        if went_on.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        went_on.exists(),
        "provider continues after hung command ends"
    );
    assert!(provider.try_wait().unwrap().is_none());
    assert_eq!(step.prompts().len(), 1, "turn stays intact");

    domain.unbind_key(&run);
    drop(domain);
    let _ = provider.kill();
    let _ = provider.wait();
}

/// Row 3125: two calls are open and one process runs. Which call it belongs to cannot be told: the
/// person hears that it stands still, once, and is not offered to end what may be the other's.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn row3125_a_command_whose_process_is_not_certain_is_told_without_an_end() {
    use std::process::Stdio;
    let step = running_step("row3125-uncertain").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .expect("agent has a provider run")
        .id()
        .to_owned();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "read go; cat -v; true"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = crate::runtime::process_resources::PreparedDomain::for_tests()
        .start(provider.id())
        .unwrap();
    domain.bind_provider_key(&run);
    owned.note_prompt_started(&run);
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    for (id, line) in [("one", "cat $FIRST"), ("two", "cat $SECOND")] {
        let call = serde_json::json!({
            "id": id, "tool": "Bash", "status": "running", "input": {"command": line}
        });
        owned.note_prompt_tool_output(&run, Some(id), call.to_string().as_bytes());
    }
    std::io::Write::write_all(provider.stdin.as_mut().unwrap(), b"go\n").unwrap();
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let later = crate::session::unix_epoch_ms() + STALLED_AFTER_MS + 60_000;
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let raised = cards();
    assert_eq!(raised.len(), 1, "one decision: {raised:?}");
    let message = raised[0].message();
    assert!(message.contains(" ago: cat $FIRST. "), "{message}");
    assert!(message.contains("cannot be ended here"), "{message}");
    let answers = raised[0]
        .choices()
        .iter()
        .map(|choice| choice.id().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(answers, ["keep_waiting"]);

    // An End that comes in all the same reaches nothing.
    let notice = owned.provider_stalls.lock().unwrap()[&step.agent]
        .notice
        .clone();
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::EndCommand, later)
        .await
        .unwrap();
    assert!(provider.try_wait().unwrap().is_none());

    // One answer is enough, though two calls may be meant.
    owned
        .timeout_runtime_interaction(&step.room, raised[0].id())
        .unwrap();
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::KeepWaiting, later)
        .await
        .unwrap();
    for _ in 0..5 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(cards().is_empty(), "asked twice about one process");
    drop(provider.stdin.take());
    provider.wait().unwrap();
    owned.clear_prompt_activity(&run);
    domain.unbind_key(&run);
}

/// Row 2548: when a running command produces fresh tool output, any "Command stands still" card
/// clears automatically instead of lingering over active work.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn row2548_fresh_tool_output_clears_quiet_command_card() {
    use crate::runtime::process_resources::QUIET_AFTER_MS;
    use std::process::Stdio;
    let step = running_step("row2548-output-clears").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .expect("agent has a provider run")
        .id()
        .to_owned();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "sh -c 'while :; do sleep 0.05; done'"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let domain = crate::runtime::process_resources::PreparedDomain::for_tests()
        .start(provider.id())
        .unwrap();
    domain.bind_key(&run);
    owned.note_prompt_started(&run);
    owned.note_prompt_tool_output(
        &run,
        Some("toolu-stream"),
        br#"{"id":"toolu-stream","tool":"Bash","status":"running","input":{"command":"while :; do sleep 0.05; done"},"output":"line 1"}"#,
    );
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };
    let later = crate::session::unix_epoch_ms() + QUIET_AFTER_MS + 60_000;
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(cards().len(), 1);

    // Fresh output arrives at real wall-clock now; sweeping at real now + 60s sees recent output
    // and clears the card.
    owned.note_prompt_tool_output(
        &run,
        Some("toolu-stream"),
        br#"{"id":"toolu-stream","tool":"Bash","status":"running","output":"line 1\nline 2"}"#,
    );
    let after_output = crate::session::unix_epoch_ms() + 60_000;
    step.runtime
        .reconcile_provider_stalls(after_output)
        .await
        .unwrap();
    assert!(
        cards().is_empty(),
        "fresh tool output must clear the quiet-command decision"
    );

    domain.unbind_key(&run);
    drop(domain);
    let _ = provider.kill();
    let _ = provider.wait();
}

#[tokio::test]
async fn a_visitors_stalled_agent_is_not_replaced_by_one_without_its_walls() {
    use crate::runtime::state::agent_trigger_visitors::tests::Desk;
    let desk = Desk::open(crate::session::AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    let owned = &desk.runtime.owned;
    let agent = owned
        .agent_store
        .get_agent(&desk.agent_of(&request))
        .unwrap();
    let running = || {
        let session = owned.session_store.get_session(&desk.session).unwrap();
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
            .map(|prompt| prompt.id().to_owned())
    };
    assert_eq!(running(), Some(request.clone()));
    let agents = owned.agent_store.get_session_agents(&desk.session).len();
    let notice = StallNotice {
        room: desk.session.clone(),
        agent: agent.id().to_owned(),
        prompt: request.clone(),
        run: None,
        quiet_since_ms: 1,
        still: None,
    };
    desk.runtime
        .raise_provider_stall(&notice, 600_001)
        .await
        .unwrap();
    let room = owned.session_store.get_session(&desk.session).unwrap();
    let card = room
        .active_interactions()
        .iter()
        .find(|card| card.id() == notice.id())
        .expect("the owner is told");
    assert!(card.choice("resume").is_some() && card.choice("cancel").is_some());
    assert!(card.choice("start_fresh").is_none());

    let session = owned.session_store.get_session(&desk.session).unwrap();
    let prompt = owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, agent.id())
        .unwrap();
    let refused = desk
        .runtime
        .recover_stalled_turn(&notice, &agent, &prompt, RecoveryAction::StartFresh)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("answers a visitor"),
        "{refused}"
    );
    assert_eq!(running(), Some(request), "its turn was not stopped");
    assert_eq!(
        owned.agent_store.get_session_agents(&desk.session).len(),
        agents
    );
}

#[cfg(target_os = "linux")]
mod command_identity;
#[cfg(target_os = "linux")]
mod every_wait;

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3221_opencode_timeout_keeps_the_command_under_watch() {
    use crate::runtime::process_resources::{samples_for_key, PreparedDomain};
    use std::process::Stdio;
    let step = running_step("row3221").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .unwrap();
    let dir = crate::test_support::TestWorktree::new("row3221-shell");
    let daemon = dir.path().join("opencode-pty");
    std::os::unix::fs::symlink("/bin/sh", &daemon).unwrap();
    let started = crate::session::unix_epoch_ms();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", r#""$0" -c 'cat; true' daemon; true"#])
        .arg(&daemon)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_key(run.id());
    let mut child = None;
    for _ in 0..100 {
        child = samples_for_key(run.id())
            .into_iter()
            .find(|p| p.command == "cat");
        if child.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let child = child.expect("the shell's child is in this provider's process tree");
    owned.note_prompt_started(run.id());
    let updates = crate::provider::opencode_shell_updates_for_test(&run, child.pid, started, false);
    assert_eq!(updates.len(), 2);
    for bytes in updates {
        owned.note_prompt_tool_output(run.id(), Some("shell-call"), &bytes);
    }
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };
    step.runtime
        .reconcile_provider_stalls(started + 60_000)
        .await
        .unwrap();
    assert!(cards().is_empty());
    let later = started + STALLED_AFTER_MS + 60_000;
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let raised = cards();
    assert_eq!(raised.len(), 1, "expected one command notice: {raised:?}");
    assert_eq!(raised[0].title(), Some("Command stands still"));
    assert!(raised[0].message().contains("cat"), "{raised:?}");
    let notice = owned.provider_stalls.lock().unwrap()[&step.agent]
        .notice
        .clone();
    assert_eq!(notice.still.as_ref().unwrap().process_id, child.process_id);
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::KeepWaiting, later)
        .await
        .unwrap();
    step.runtime
        .reconcile_provider_stalls(later + STALLED_AFTER_MS)
        .await
        .unwrap();
    assert!(cards().is_empty());
    assert!(provider.try_wait().unwrap().is_none());
    drop(provider.stdin.take());
    provider.wait().unwrap();
    domain.unbind_key(run.id());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3221_keep_waiting_before_opencode_timeout_does_not_reappear_after_turn_settles() {
    use crate::runtime::process_resources::{samples_for_key, PreparedDomain};
    use std::process::Stdio;
    let step = running_step("row3221-keep-waiting-before-timeout").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .unwrap();
    let dir = crate::test_support::TestWorktree::new("row3221-keep-waiting-shell");
    let daemon = dir.path().join("opencode-pty");
    std::os::unix::fs::symlink("/bin/sh", &daemon).unwrap();
    let started = crate::session::unix_epoch_ms();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", r#""$0" -c 'cat; true' daemon; true"#])
        .arg(&daemon)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_key(run.id());
    let mut child = None;
    for _ in 0..100 {
        child = samples_for_key(run.id())
            .into_iter()
            .find(|p| p.command == "cat");
        if child.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let child = child.expect("the shell's child is in this provider's process tree");
    owned.note_prompt_started(run.id());
    let running_update = serde_json::json!({
        "id": "shell-call",
        "tool": "bash",
        "status": "running",
        "input": { "command": "cat" }
    })
    .to_string();
    owned.note_prompt_tool_output(run.id(), Some("shell-call"), running_update.as_bytes());
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };
    let later = started + STALLED_AFTER_MS + 60_000;
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let raised = cards();
    assert_eq!(
        raised.len(),
        1,
        "expected foreground command notice: {raised:?}"
    );
    let notice = owned.provider_stalls.lock().unwrap()[&step.agent]
        .notice
        .clone();
    assert_eq!(notice.still.as_ref().unwrap().process_id, child.process_id);
    // Person clicks Keep waiting BEFORE OpenCode's foreground bash timeout fires.
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::KeepWaiting, later)
        .await
        .unwrap();
    // Now OpenCode's foreground bash call times out and hands the running shell to background.
    let updates = crate::provider::opencode_shell_updates_for_test(&run, child.pid, started, false);
    for bytes in updates {
        owned.note_prompt_tool_output(run.id(), Some("shell-call"), &bytes);
    }
    // Turn 1 settles.
    let session = owned.session_store.get_session(&step.room).unwrap();
    assert!(owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &step.agent)
        .is_some());
    let _ = owned.clear_prompt_activity(run.id());
    // Sweep 1 drops the stale per-prompt silence entry; Sweep 2 must NOT re-raise the card.
    step.runtime
        .reconcile_provider_stalls(later + 10_000)
        .await
        .unwrap();
    assert!(
        cards().is_empty(),
        "dismissed card must stay gone on sweep 1"
    );
    step.runtime
        .reconcile_provider_stalls(later + 20_000)
        .await
        .unwrap();
    assert!(
        cards().is_empty(),
        "dismissed card must stay gone on sweep 2"
    );
    drop(provider.stdin.take());
    provider.wait().unwrap();
    domain.unbind_key(run.id());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3221_previous_turn_background_shell_does_not_suppress_next_turn_agent_stalled() {
    use crate::runtime::process_resources::{samples_for_key, PreparedDomain};
    use std::process::Stdio;
    let step = running_step("row3221-next-turn-stalled").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .unwrap();
    let dir = crate::test_support::TestWorktree::new("row3221-next-turn-shell");
    let daemon = dir.path().join("opencode-pty");
    std::os::unix::fs::symlink("/bin/sh", &daemon).unwrap();
    let started = crate::session::unix_epoch_ms();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", r#""$0" -c 'cat; true' daemon; true"#])
        .arg(&daemon)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_key(run.id());
    let mut child = None;
    for _ in 0..100 {
        child = samples_for_key(run.id())
            .into_iter()
            .find(|p| p.command == "cat");
        if child.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let child = child.expect("the shell's child is in this provider's process tree");
    owned.note_prompt_started(run.id());
    let updates = crate::provider::opencode_shell_updates_for_test(&run, child.pid, started, false);
    for bytes in updates {
        owned.note_prompt_tool_output(run.id(), Some("shell-call"), &bytes);
    }
    let cards = || {
        owned
            .session_store
            .get_session(&step.room)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| is_provider_stall_decision(card))
            .cloned()
            .collect::<Vec<_>>()
    };
    let later = started + STALLED_AFTER_MS + 60_000;
    for _ in 0..100 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if !cards().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let notice = owned.provider_stalls.lock().unwrap()[&step.agent]
        .notice
        .clone();
    step.runtime
        .apply_stall_action_at(&notice, RecoveryAction::KeepWaiting, later)
        .await
        .unwrap();
    // Turn 1 settles while its timed-out shell keeps running in the background.
    let session = owned.session_store.get_session(&step.room).unwrap();
    assert!(owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &step.agent)
        .is_some());
    let _ = owned.clear_prompt_activity(run.id());
    step.runtime
        .reconcile_provider_stalls(later + 10_000)
        .await
        .unwrap();
    assert!(cards().is_empty());

    // Turn 2 starts on the same reused OpenCode run and hangs waiting on the provider.
    let session = owned.session_store.get_session(&step.room).unwrap();
    let prompt2 = crate::session::PromptQueueItem::new(
        "turn-2-after-background-shell",
        "attachment-turn-2",
        &step.agent,
        "follow up",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, prompt2, false)
        .expect("turn 2 starts")
    else {
        panic!("turn 2 should start immediately");
    };
    owned.note_prompt_started(run.id());
    let turn2_later = crate::session::unix_epoch_ms() + STALLED_AFTER_MS + 60_000;
    step.runtime
        .reconcile_provider_stalls(turn2_later)
        .await
        .unwrap();
    let raised = cards();
    assert_eq!(
        raised.len(),
        1,
        "turn 2 must still raise Agent stalled: {raised:?}"
    );
    assert_eq!(raised[0].title(), Some("Agent stalled"));
    drop(provider.stdin.take());
    provider.wait().unwrap();
    domain.unbind_key(run.id());
}
