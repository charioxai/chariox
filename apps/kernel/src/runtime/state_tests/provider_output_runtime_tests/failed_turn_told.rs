//! Row 1272: a turn the kernel ended in failure without a final answer is told at once, with its
//! reason: to the parent through `child_finished`, else to the agents whose messages started the
//! turn, else to the owner's Inbox. The Room always reads why it stopped. A person's Stop and a
//! turn that answered tell nobody.
use super::child_finished::{family, team_with, Family, Team};
use super::*;
use crate::durable_state::agent_lifecycle::InboxEvent;

/// What the Antigravity stall watchdog (`settle_stalled_antigravity_turn`) ends a silent turn with.
const STALL_REASON: &str = "Antigravity stopped emitting runtime events for 120 s without completing the active turn; the turn was settled so queued messages can continue";

fn stall() -> crate::provider::TurnOutcome {
    crate::provider::TurnOutcome::new(crate::provider::TurnOutcomeKind::Other, true, STALL_REASON)
}

/// Ends the running turn `prompt` of `agent` on its run the way a provider batch's terminal
/// failure does.
async fn fail_turn(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
    prompt: &str,
    outcome: crate::provider::TurnOutcome,
) {
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(room, agent)
        .expect("the agent has a run");
    let ended = runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            room,
            run.id(),
            &outcome.reason.clone(),
            false,
            Some(prompt),
            None,
            Some(outcome),
        )
        .await
        .unwrap();
    assert!(ended, "the turn {prompt} was the agent's running turn");
}

/// The lead agent (the team's parent, which has no parent of its own) is parked; the working
/// child messages it through the real tool, and the message starts the lead's turn.
async fn lead_turn_started_by_a_message(team: &Team) -> String {
    let token = team
        .runtime
        .owned
        .provider_store
        .get_run(&team.child_run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let sent = team
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.send_agent_message",
            serde_json::json!({
                "agent": team.parent,
                "origin_prompt_id": team.child_prompt.id(),
                "message": "Please review the parser change.",
                "urgent": true,
            }),
        )
        .await
        .unwrap();
    assert!(sent.ok, "{:?}", sent.payload);
    let message = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "message" && event.source_id == team.child)
        .expect("the message reached the lead");
    let prompt = message.prompt_id.expect("the message started a turn");
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert_eq!(
        team.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &team.parent)
            .map(|prompt| prompt.id().to_owned())
            .as_deref(),
        Some(prompt.as_str()),
        "the message's turn runs"
    );
    prompt
}

fn told(team: &Team, agent: &str) -> Vec<InboxEvent> {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "message_turn_failed")
        .collect()
}

fn owner_notices(
    runtime: &KernelRuntimeState,
    room: &str,
) -> Vec<crate::durable_state::StoredNotice> {
    let owner = runtime
        .owned
        .session_store
        .get_session(room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    runtime
        .owned
        .durable_state_store
        .person_inbox_state(&owner, crate::session::unix_epoch_ms())
        .unwrap()
        .notices
        .into_iter()
        .filter(|notice| notice.card_id.starts_with("turn_failed_"))
        .collect()
}

#[tokio::test]
async fn row1272_a_the_sender_of_a_stalled_turns_message_is_told_once_with_the_reason() {
    let team = team_with("row1272-sender-told", None, false).await;
    let prompt = lead_turn_started_by_a_message(&team).await;

    fail_turn(&team.runtime, &team.room, &team.parent, &prompt, stall()).await;

    let events = told(&team, &team.child);
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert!(event.urgent, "the sender is woken, not left to find it");
    assert_eq!(event.source_id, team.parent);
    assert_eq!(event.payload["agent_id"], team.parent.as_str());
    assert_eq!(event.payload["room_id"], team.room.as_str());
    assert_eq!(event.payload["prompt_id"], prompt.as_str());
    assert_eq!(event.payload["outcome"]["kind"], "other");
    let reason = event.payload["reason"].as_str().unwrap_or_default();
    assert!(reason.contains(STALL_REASON), "{reason}");
    assert!(
        event.attempted_at_ms.is_some(),
        "the sender's working turn is steered at once, not on a later sweep: {event:?}"
    );
    let notices = team.runtime.session_notices_for_test(&team.room);
    let line = format!(
        "{} stopped: {STALL_REASON}",
        team.runtime.agent_notice_name(&team.parent)
    );
    assert!(
        notices.iter().any(|notice| notice.starts_with(&line)),
        "the Room reads why it stopped: {notices:?}"
    );
    assert!(
        owner_notices(&team.runtime, &team.room).is_empty(),
        "an agent was told, so the owner's Inbox is not"
    );

    // A settlement that runs again tells nobody twice.
    let task = team
        .runtime
        .owned
        .durable_state_store
        .agent_turn_task(&team.room, &team.parent, &prompt)
        .unwrap()
        .unwrap();
    let source = crate::session::PromptQueueItem::new(
        &prompt,
        "row1272-client",
        &team.parent,
        "",
        crate::session::PromptStatus::Running,
    );
    Box::pin(team.runtime.finish_failed_agent_task_settlement(
        Some((task, false)),
        &source,
        Some(&stall()),
    ))
    .await
    .unwrap();
    assert_eq!(told(&team, &team.child).len(), 1);
}

#[tokio::test]
async fn row1272_b_a_childs_stalled_turn_reaches_its_parent_as_a_failure_with_the_reason() {
    let team = team_with("row1272-child-stalled", None, true).await;

    fail_turn(
        &team.runtime,
        &team.room,
        &team.child,
        team.child_prompt.id(),
        stall(),
    )
    .await;

    let events = super::child_finished::child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    let payload = &events[0].payload;
    assert_eq!(
        payload["success"], false,
        "a kernel-ended turn is a failure"
    );
    assert_eq!(payload["outcome"]["kind"], "other", "not a person's cancel");
    assert_eq!(payload["outcome"]["reason"], STALL_REASON);
    assert!(
        told(&team, &team.parent).is_empty() && owner_notices(&team.runtime, &team.room).is_empty(),
        "a child's parent hears it once, through child_finished"
    );
    let notices = team.runtime.session_notices_for_test(&team.room);
    assert!(
        notices
            .iter()
            .any(|notice| notice.starts_with(&format!("child stopped: {STALL_REASON}"))),
        "{notices:?}"
    );
}

#[tokio::test]
async fn row1272_c_a_persons_stop_and_an_answered_turn_tell_nobody() {
    let team = team_with("row1272-stop", None, false).await;
    let prompt = lead_turn_started_by_a_message(&team).await;
    // The person's Stop from Health ends the turn cancelled, through the same failure entry.
    fail_turn(
        &team.runtime,
        &team.room,
        &team.parent,
        &prompt,
        crate::provider::TurnOutcome::cancelled(),
    )
    .await;
    assert!(told(&team, &team.child).is_empty());
    assert!(owner_notices(&team.runtime, &team.room).is_empty());
    let notices = team.runtime.session_notices_for_test(&team.room);
    assert!(
        notices.iter().all(|notice| !notice.contains(" stopped: ")),
        "a Stop keeps its plain line: {notices:?}"
    );

    let team = team_with("row1272-answered", None, false).await;
    lead_turn_started_by_a_message(&team).await;
    team.runtime
        .end_agent_turn_for_tests(&team.room, &team.parent, false)
        .await
        .unwrap();
    assert!(told(&team, &team.child).is_empty());
    assert!(owner_notices(&team.runtime, &team.room).is_empty());
}

#[tokio::test]
async fn row1272_d_a_persons_turn_that_stalls_reaches_the_owners_inbox() {
    // A lone lead runs the turn the person started; no agent sent it anything.
    let team = family("row1272-person-turn", 0, None, true).await;
    let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
    let session = runtime.owned.session_store.get_session(room).unwrap();
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, lead)
        .expect("the lead's turn runs")
        .id()
        .to_owned();

    fail_turn(runtime, room, lead, &prompt, stall()).await;

    let notices = owner_notices(runtime, room);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0].title,
        format!("{} stopped", runtime.agent_notice_name(lead))
    );
    assert!(notices[0]
        .body
        .as_deref()
        .is_some_and(|body| body.contains(STALL_REASON)));
    assert_eq!(notices[0].agent_id, lead);
    assert!(runtime
        .session_notices_for_test(room)
        .iter()
        .any(|notice| notice.contains(&format!("stopped: {STALL_REASON}"))));
}

/// Row 1477 (Miguel 19:02Z): when a provider stops responding (`TurnOutcomeKind::StreamEnded`),
/// the kernel retries the same request with backoff BEFORE showing a `"stopped, send again"` notice.
#[tokio::test]
async fn row1477_unresponsive_provider_retries_same_request_with_backoff_before_stopped_notice() {
    let team = family("row1477-unresponsive-retry", 0, None, true).await;
    let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
    runtime
        .owned
        .goal_continuation_retry_base_ms
        .store(40, std::sync::atomic::Ordering::Relaxed);
    let session = runtime.owned.session_store.get_session(room).unwrap();
    let initial = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, lead)
        .expect("the lead's turn runs");
    let original_id = initial.id().to_owned();
    let original_text = initial.prompt().to_owned();

    let unresponsive = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::StreamEnded,
        true,
        "Antigravity stopped responding, so this request was stopped.",
    );
    fail_turn(runtime, room, lead, &original_id, unresponsive).await;

    assert!(
        owner_notices(runtime, room).is_empty(),
        "must not emit a person 'stopped' notice before automatic retry backoff runs"
    );
    assert!(
        runtime
            .session_notices_for_test(room)
            .iter()
            .all(|notice| !notice.contains("send it again")),
        "must not emit a 'send it again' notice before automatic retry backoff runs"
    );
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(room), Some(lead))
        .unwrap();
    assert!(
        tasks
            .iter()
            .all(|task| !format!("{task:?}").contains("Send the request again")),
        "the agent's own line must not ask for a message the kernel is about to send: {tasks:?}"
    );

    // Wait for the bounded backoff retry to re-submit the exact same request.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut retried = None;
    while std::time::Instant::now() < deadline {
        let current_session = runtime.owned.session_store.get_session(room).unwrap();
        if let Some(active) = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&current_session, lead)
        {
            if active.id() != original_id {
                retried = Some(active.prompt().to_owned());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        retried.as_deref(),
        Some(original_text.as_str()),
        "kernel must automatically retry the exact same request after provider stops responding"
    );
}

/// Row 1960: the repeat waits in the stored queue, so the kernel that restarts before it is due
/// sends it. A message that already waits goes on instead, and the person reads why the first one
/// stopped.
#[tokio::test]
async fn the_repeat_of_an_unanswered_turn_survives_a_restart_and_yields_to_a_waiting_message() {
    for message_waits in [false, true] {
        let team = family("unanswered-repeat-stored", 0, None, true).await;
        let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
        // Never due while this test runs: only the restart may start it.
        runtime
            .owned
            .goal_continuation_retry_base_ms
            .store(3_600_000, std::sync::atomic::Ordering::Relaxed);
        let state = || {
            let session = runtime.owned.session_store.get_session(room).unwrap();
            runtime.owned.prompt_state_owner.state_parts(&session, lead)
        };
        let first = state().0.expect("the lead's turn runs");
        if message_waits {
            let next = crate::session::PromptQueueItem::new(
                "next-message",
                first.source_attachment_id(),
                lead,
                "the next message",
                crate::session::PromptStatus::Queued,
            );
            runtime
                .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                    session_id: room.into(),
                    prompt: next,
                    force_queue: false,
                    refresh_projection: true,
                })
                .await
                .unwrap();
        }

        let unanswered = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::StreamEnded,
            true,
            STALL_REASON,
        );
        fail_turn(runtime, room, lead, first.id(), unanswered).await;

        let repeat_id = format!("repeat:{}", first.id());
        let (active, queued) = state();
        let waiting: Vec<_> = queued.iter().map(|prompt| prompt.id()).collect();
        assert_eq!(
            owner_notices(runtime, room).len(),
            usize::from(message_waits),
            "the person reads that a turn stopped only when nothing repeats it"
        );
        if message_waits {
            assert!(
                active
                    .iter()
                    .chain(&queued)
                    .all(|prompt| prompt.id() != repeat_id),
                "active {active:?}, waiting {waiting:?}"
            );
            continue;
        }
        assert!(active.is_none(), "the repeat is not due yet: {active:?}");
        assert_eq!(waiting, [repeat_id.as_str()]);
        let stored = runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .unwrap()
            .iter()
            .any(|event| event.payload.to_string().contains(&repeat_id));
        assert!(stored, "a kernel that stops now must find the repeat again");

        let mut recovery = runtime.spawn_durable_restart_recovery();
        recovery.wait().await;
        let repeated = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(prompt) = state().0 {
                    return prompt;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the restarted kernel sends the request again");
        assert_eq!(repeated.id(), repeat_id);
        assert_eq!(repeated.prompt(), first.prompt());
        assert!(state().1.is_empty(), "it is sent once");
    }
}

/// Row 1960: when the repeat cannot be written down, nothing sends the request again. The turn then
/// ends as stopped and the person reads it, instead of the request getting lost without a word.
#[tokio::test]
async fn an_unanswered_turn_whose_repeat_cannot_be_stored_is_told_as_stopped() {
    let team = family("unanswered-repeat-refused", 0, None, true).await;
    let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
    runtime
        .owned
        .goal_continuation_retry_base_ms
        .store(10, std::sync::atomic::Ordering::Relaxed);
    let state = || {
        let session = runtime.owned.session_store.get_session(room).unwrap();
        runtime.owned.prompt_state_owner.state_parts(&session, lead)
    };
    let first = state().0.expect("the lead's turn runs");
    let repeat_id = format!("repeat:{}", first.id());
    let fault = rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
    fault
        .execute_batch(&format!(
            "CREATE TRIGGER refuse_the_repeat BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = '{}' AND instr(NEW.payload_json, '{repeat_id}') > 0
             BEGIN SELECT RAISE(FAIL, 'injected repeat write failure'); END;",
            crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
        ))
        .unwrap();

    let unanswered = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::StreamEnded,
        true,
        STALL_REASON,
    );
    fail_turn(runtime, room, lead, first.id(), unanswered).await;

    let notices = owner_notices(runtime, room);
    assert_eq!(notices.len(), 1, "the person reads it once: {notices:?}");
    assert!(notices[0]
        .body
        .as_deref()
        .is_some_and(|body| body.contains(STALL_REASON)));
    // Also after the write works again: the person was told, so nothing sends it by itself.
    fault
        .execute_batch("DROP TRIGGER refuse_the_repeat;")
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (active, queued) = state();
    assert!(active.is_none(), "{active:?}");
    assert!(queued.is_empty(), "{queued:?}");
    let repeat_task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(room, lead, &repeat_id)
        .unwrap();
    assert!(repeat_task.is_none(), "{repeat_task:?}");
}

/// Row 1601: when the Antigravity process crashes mid-turn (`TurnOutcomeKind::ProviderCrashed`),
/// the agent must continue by itself ONCE without re-sending the already-executed original step
/// verbatim into the resumed session; if the continuation also crashes, it must stop retrying
/// and surface a clear failure message.
#[tokio::test]
async fn row1601_dead_antigravity_provider_crash_continues_once_without_resending_executed_step_and_reports_if_second_fails(
) {
    let team = family("row1601-crash-continue-once", 0, None, true).await;
    let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
    runtime
        .owned
        .goal_continuation_retry_base_ms
        .store(40, std::sync::atomic::Ordering::Relaxed);
    // Preserve the Antigravity session id just as `preserve_antigravity_resume_state` does
    // before settling a mid-turn process exit: the resumed conversation already holds the
    // original prompt and any step executed before the crash.
    runtime
        .owned
        .agent_store
        .set_agent_provider_resume_state(
            lead,
            crate::provider::ProviderResumeState::from_antigravity_session_id(
                "ag-r1601-resumed-session",
            ),
        )
        .unwrap();

    let session = runtime.owned.session_store.get_session(room).unwrap();
    let initial = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, lead)
        .expect("the lead's turn runs");
    let original_id = initial.id().to_owned();
    let original_text = initial.prompt().to_owned();

    let crash_reason = "Antigravity stopped unexpectedly before finishing the reply.";
    let crash = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::ProviderCrashed,
        true,
        crash_reason,
    );
    fail_turn(runtime, room, lead, &original_id, crash.clone()).await;

    assert!(
        owner_notices(runtime, room).is_empty(),
        "first mid-turn provider crash must retry automatically instead of surfacing a stopped notice"
    );

    // Wait for the single automatic continuation prompt to start.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut continued: Option<(String, String)> = None;
    while std::time::Instant::now() < deadline {
        let current_session = runtime.owned.session_store.get_session(room).unwrap();
        if let Some(active) = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&current_session, lead)
        {
            if active.id() != original_id {
                continued = Some((active.id().to_owned(), active.prompt().to_owned()));
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let (retry_id, retry_text) = continued
        .expect("agent must continue by itself once after a mid-turn provider process crash");
    assert_ne!(
        retry_text, original_text,
        "resumed crash continuation must not re-send the original already-executed request verbatim"
    );
    assert!(
        retry_text.to_ascii_lowercase().contains("do not repeat"),
        "resumed crash continuation must explicitly instruct not to repeat executed steps: {retry_text:?}"
    );

    // If the continuation also crashes, it must NOT retry a second time and must surface a clear message.
    fail_turn(runtime, room, lead, &retry_id, crash).await;

    let notices = owner_notices(runtime, room);
    assert_eq!(
        notices.len(),
        1,
        "second crash must surface a clear failure notice: {notices:?}"
    );
    assert!(
        notices[0]
            .body
            .as_deref()
            .is_some_and(|body| body.contains(crash_reason)),
        "failure notice must carry the clear crash reason: {notices:?}"
    );
    assert!(
        runtime
            .session_notices_for_test(room)
            .iter()
            .any(|notice| notice.contains(crash_reason)),
        "room notice must carry the clear crash reason"
    );

    // Confirm no second retry is started after the backoff window.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let final_session = runtime.owned.session_store.get_session(room).unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&final_session, lead)
            .is_none(),
        "provider crash must only auto-continue once, not loop on repeated crashes"
    );
}

fn mid_turn_crash() -> crate::provider::TurnOutcome {
    crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::ProviderCrashed,
        true,
        "Antigravity stopped unexpectedly before finishing the reply.",
    )
}

/// The lead's running turn, on a conversation that Antigravity can resume.
fn resumable_lead_turn(team: &Family, retry_base_ms: u64) -> crate::session::PromptQueueItem {
    let owned = &team.runtime.owned;
    owned
        .goal_continuation_retry_base_ms
        .store(retry_base_ms, std::sync::atomic::Ordering::Relaxed);
    owned
        .agent_store
        .set_agent_provider_resume_state(
            &team.parent,
            crate::provider::ProviderResumeState::from_antigravity_session_id("ag-r1601-session"),
        )
        .unwrap();
    let session = owned.session_store.get_session(&team.room).unwrap();
    owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &team.parent)
        .expect("the lead's turn runs")
}

/// Waits up to 3 s for `find` to see the prompt a crash retry sent.
async fn retried_prompt(
    find: impl Fn() -> Option<crate::session::PromptQueueItem>,
) -> crate::session::PromptQueueItem {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if let Some(prompt) = find() {
            return prompt;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the interrupted request must not be lost"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Row 1601: a message that starts a turn before the retry must not swallow the interrupted
/// request; its continuation waits in the queue and names the request.
#[tokio::test]
async fn row1601_crash_continuation_waits_behind_a_message_that_came_first() {
    let team = family("row1601-crash-then-message", 0, None, true).await;
    let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
    let interrupted = resumable_lead_turn(&team, 400);
    fail_turn(runtime, room, lead, interrupted.id(), mid_turn_crash()).await;

    let agent = runtime.owned.agent_store.get_agent(lead).unwrap();
    let attachment = runtime
        .ensure_agent_message_attachment(room, &agent)
        .unwrap();
    let mut message = crate::app::KernelPreparedPromptSubmission {
        session_id: room.into(),
        prompt: crate::session::PromptQueueItem::new(
            runtime.owned.session_store.reserve_prompt_id(),
            attachment,
            lead,
            "a message that came first",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    message
        .prepare_task_prompt_identity(|| runtime.owned.session_store.reserve_prompt_id())
        .unwrap();
    runtime.submit_prepared_prompt(message).await.unwrap();

    let queued = retried_prompt(|| {
        let session = runtime.owned.session_store.get_session(room).unwrap();
        runtime
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, lead)
    })
    .await;
    assert!(
        queued.prompt().contains("Do not repeat"),
        "{:?}",
        queued.prompt()
    );
    assert!(
        queued
            .hidden_system_context()
            .contains(interrupted.prompt()),
        "after another turn the continuation must say which request was interrupted"
    );
}

/// Row 1601: when the program ends before it received the request, the resumed conversation
/// does not hold it, so the whole request is sent again.
#[tokio::test]
async fn row1601_crash_before_delivery_sends_the_whole_request_again() {
    let team = family("row1601-crash-before-delivery", 0, None, true).await;
    let (runtime, room, lead) = (&team.runtime, team.room.as_str(), team.parent.as_str());
    let undelivered = resumable_lead_turn(&team, 40);
    let session = runtime.owned.session_store.get_session(room).unwrap();
    runtime
        .owned
        .prompt_state_owner
        .set_active_prompt_status_for_test(
            &session,
            lead,
            crate::session::PromptStatus::Dispatching,
        );
    fail_turn(runtime, room, lead, undelivered.id(), mid_turn_crash()).await;

    let resent = retried_prompt(|| {
        let session = runtime.owned.session_store.get_session(room).unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, lead)
            .filter(|prompt| prompt.id() != undelivered.id())
    })
    .await;
    assert_eq!(resent.prompt(), undelivered.prompt());
}

/// Row 1477 (Miguel 19:02Z): failure/stopped notices go to the agent's parent/coordinator FIRST,
/// and escalate to the person's Inbox ONLY if nobody acts within the grace window.
#[tokio::test]
async fn row1477_parent_coordinator_first_notice_escalates_to_person_only_if_nobody_acts() {
    // Sub-case A: parent is notified first; nobody acts -> escalates to person Inbox after grace.
    let team_escalate = team_with("row1477-parent-escalate", None, true).await;
    team_escalate
        .runtime
        .owned
        .parent_failure_escalation_grace_ms
        .store(80, std::sync::atomic::Ordering::Relaxed);
    fail_turn(
        &team_escalate.runtime,
        &team_escalate.room,
        &team_escalate.child,
        team_escalate.child_prompt.id(),
        stall(),
    )
    .await;
    assert_eq!(
        super::child_finished::child_finished(&team_escalate).len(),
        1,
        "parent receives child_finished immediately"
    );
    assert!(
        owner_notices(&team_escalate.runtime, &team_escalate.room).is_empty(),
        "person Inbox stays quiet immediately while parent has the grace window to act"
    );
    tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    let escalated = owner_notices(&team_escalate.runtime, &team_escalate.room);
    assert_eq!(
        escalated.len(),
        1,
        "person Inbox receives escalated notice once nobody acts within the grace window: {escalated:?}"
    );

    // Sub-case B: parent is notified first and acts (acknowledges receipt) -> person Inbox stays empty.
    let team_handled = team_with("row1477-parent-handles", None, true).await;
    team_handled
        .runtime
        .owned
        .parent_failure_escalation_grace_ms
        .store(120, std::sync::atomic::Ordering::Relaxed);
    fail_turn(
        &team_handled.runtime,
        &team_handled.room,
        &team_handled.child,
        team_handled.child_prompt.id(),
        stall(),
    )
    .await;
    let finished = super::child_finished::child_finished(&team_handled);
    assert_eq!(finished.len(), 1);
    team_handled
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Ack {
            room: team_handled.room.clone(),
            agent: team_handled.parent.clone(),
            sequence: finished[0].sequence,
            handled: true,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        owner_notices(&team_handled.runtime, &team_handled.room).is_empty(),
        "person Inbox must NOT be notified when the parent already handled the failure"
    );
}

#[tokio::test]
async fn row1477_parent_ack_handled_false_suppresses_person_escalation() {
    let team = team_with("row1477-parent-ack-false", None, true).await;
    team.runtime
        .owned
        .parent_failure_escalation_grace_ms
        .store(120, std::sync::atomic::Ordering::Relaxed);
    fail_turn(
        &team.runtime,
        &team.room,
        &team.child,
        team.child_prompt.id(),
        stall(),
    )
    .await;
    let finished = super::child_finished::child_finished(&team);
    assert_eq!(finished.len(), 1);
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Ack {
            room: team.room.clone(),
            agent: team.parent.clone(),
            sequence: finished[0].sequence,
            handled: false,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();
    let stored = super::child_finished::child_finished(&team);
    assert_eq!(stored[0].state, "acknowledged");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        owner_notices(&team.runtime, &team.room).is_empty(),
        "person Inbox must NOT be notified when the parent acknowledged the failure receipt with handled: false"
    );
}

#[tokio::test]
async fn row1477_prior_handled_child_task_does_not_suppress_subsequent_failure_escalation() {
    let team = team_with("row1477-reused-child-two-tasks", None, true).await;
    team.runtime
        .owned
        .parent_failure_escalation_grace_ms
        .store(120, std::sync::atomic::Ordering::Relaxed);
    let store = &team.runtime.owned.durable_state_store;

    // Task 1 finishes on this child earlier and the parent handles its child_finished receipt.
    let earlier_prompt = "row1477-reused-child-task-1";
    let crate::durable_state::agent_lifecycle::Outcome::Task(_) = store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: earlier_prompt.into(),
            run: None,
            now: 3,
        })
        .unwrap()
    else {
        panic!("begun earlier task")
    };
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: earlier_task, ..
    } = store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: earlier_prompt.into(),
            run: team.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 4,
        })
        .unwrap()
    else {
        panic!("settled earlier task")
    };
    assert_ne!(earlier_task.task_id, team.task.task_id);
    team.runtime
        .finish_agent_task_settlement(Some((earlier_task, false)), &team.child_prompt)
        .await
        .unwrap();
    let first_finished = super::child_finished::child_finished(&team);
    assert_eq!(first_finished.len(), 1);
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Ack {
            room: team.room.clone(),
            agent: team.parent.clone(),
            sequence: first_finished[0].sequence,
            handled: true,
            now: 5,
            reader: None,
        })
        .unwrap();

    // Task 2 on the SAME reused child fails, and the parent ignores its child_finished receipt.
    fail_turn(
        &team.runtime,
        &team.room,
        &team.child,
        team.child_prompt.id(),
        stall(),
    )
    .await;
    let all_finished = super::child_finished::child_finished(&team);
    assert_eq!(
        all_finished.len(),
        2,
        "second child failure must emit its own child_finished receipt"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let escalated = owner_notices(&team.runtime, &team.room);
    assert_eq!(
        escalated.len(),
        1,
        "unhandled second failure on a reused child must escalate even though an earlier task from that child was handled: {escalated:?}"
    );
}

#[tokio::test]
async fn row1438_failed_turn_without_answer_surfaces_reason_across_room_agents_listing_status_and_history(
) {
    let team = team_with("row1438-surfaces", None, false).await;
    let prompt = lead_turn_started_by_a_message(&team).await;

    fail_turn(&team.runtime, &team.room, &team.parent, &prompt, stall()).await;

    // 1. `room agents <room-id>` (`owner_room_agents`) must expose the EndFailedTurn reason
    //    both on the agent row (`failure_reason` / `failure`) and on `work.reason`.
    let listed = team
        .runtime
        .owner_room_agents(&team.child, &team.room)
        .expect("owner_room_agents succeeds");
    let lead_row = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == team.parent)
        .expect("lead agent is listed in room agents");
    assert_eq!(lead_row["state"], "Error", "{lead_row}");
    assert!(
        lead_row["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "room agents must include failure_reason: {lead_row}"
    );
    assert!(
        lead_row["failure"]["outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "room agents must include failure.outcome.reason: {lead_row}"
    );
    assert_eq!(lead_row["work"]["state"], "cancelled", "{lead_row}");
    assert!(
        lead_row["work"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "room agents work must include EndFailedTurn reason: {lead_row}"
    );

    // 2. `chariox.list_session_agents` must preserve `failure_reason` on the compact row.
    let child_token = team
        .runtime
        .owned
        .provider_store
        .get_run(&team.child_run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let list_result = team
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &child_token,
            "chariox.list_session_agents",
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert!(list_result.ok, "{:?}", list_result.payload);
    let listed_lead = list_result.payload["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == team.parent)
        .expect("lead in list_session_agents");
    assert_eq!(listed_lead["state"], "error", "{listed_lead}");
    assert!(
        listed_lead["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "list_session_agents must include failure_reason: {listed_lead}"
    );

    // 3. `chariox.get_session_agent` must still return `failure_reason` even when in-memory
    //    `completed_git_turn_snapshots` has no entry (e.g. missing git snapshot or post-restart).
    team.runtime
        .owned
        .completed_git_turn_snapshots
        .clear_for_test();
    let get_result = team
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &child_token,
            "chariox.get_session_agent",
            serde_json::json!({"agent": team.parent}),
        )
        .await
        .unwrap();
    assert!(get_result.ok, "{:?}", get_result.payload);
    let agent = &get_result.payload["agent"];
    assert_eq!(agent["state"], "error", "{agent}");
    assert!(
        agent["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "get_session_agent must keep failure_reason without in-memory git snapshot: {agent}"
    );
    assert!(
        agent["failure"]["outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "get_session_agent must keep failure.outcome.reason: {agent}"
    );

    // 4. `chariox.history.turn` on the failed turn with zero assistant output must return
    //    `ok: true` with `outcome` and `failure_reason`.
    let turn_result = team
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &child_token,
            "chariox.history.turn",
            serde_json::json!({
                "agent_ref": team.parent,
                "turn_ref": prompt,
            }),
        )
        .await
        .unwrap();
    assert!(
        turn_result.ok,
        "history.turn on a failed turn with no final message must succeed: {:?}",
        turn_result.payload
    );
    assert!(
        turn_result.payload["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "history.turn must include failure_reason: {}",
        turn_result.payload
    );
    assert!(
        turn_result.payload["outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(STALL_REASON)),
        "history.turn must include outcome.reason: {}",
        turn_result.payload
    );
}

#[tokio::test]
async fn row1438_failed_turn_reason_redacts_registered_room_secrets_across_surfaces() {
    let team = team_with("row1438-redaction", None, false).await;
    let prompt = lead_turn_started_by_a_message(&team).await;
    let secret = "row1438-synthetic-vault-secret-token";
    team.runtime
        .owned
        .room_secret_observations
        .register(&team.room, secret)
        .unwrap();

    let reason = format!("{STALL_REASON} ({secret})");
    let outcome =
        crate::provider::TurnOutcome::new(crate::provider::TurnOutcomeKind::Other, true, &reason);
    fail_turn(&team.runtime, &team.room, &team.parent, &prompt, outcome).await;

    let listed = team
        .runtime
        .owner_room_agents(&team.child, &team.room)
        .expect("owner_room_agents succeeds");
    assert!(!listed.to_string().contains(secret), "{listed}");

    let child_token = team
        .runtime
        .owned
        .provider_store
        .get_run(&team.child_run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    for (tool, args) in [
        ("chariox.list_session_agents", serde_json::json!({})),
        (
            "chariox.get_session_agent",
            serde_json::json!({"agent": team.parent}),
        ),
        (
            "chariox.history.turn",
            serde_json::json!({"agent_ref": team.parent, "turn_ref": prompt}),
        ),
    ] {
        let result = team
            .runtime
            .dispatch_authenticated_runtime_tool_call(&child_token, tool, args)
            .await
            .unwrap();
        assert!(result.ok, "{tool}: {:?}", result.payload);
        assert!(
            !result.payload.to_string().contains(secret),
            "{tool} leaked secret: {}",
            result.payload
        );
    }
}

#[tokio::test]
async fn row1438_failed_inbox_turn_counts_between_visible_turns() {
    let team = team_with("row1438-offset", None, false).await;
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let append_visible = |id: &str| {
        team.runtime
            .owned
            .operational_history_store
            .append_operational_event(
                crate::history::HistoryEventKind::ProviderOutput,
                Some(crate::history::HistoryEventRole::Assistant),
                Some(format!("Visible answer {id}")),
                Default::default(),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(team.room.clone()),
                    agent_id: Some(team.parent.clone()),
                    prompt_id: Some(id.into()),
                    turn_id: Some(format!("native-{id}")),
                    public_history_owner_user_id: Some(room.owner_user_id().into()),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    append_visible("turn-a");
    let prompt = lead_turn_started_by_a_message(&team).await;
    fail_turn(&team.runtime, &team.room, &team.parent, &prompt, stall()).await;
    let token = team
        .runtime
        .owned
        .provider_store
        .get_run(&team.child_run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    for later in [false, true] {
        if later {
            append_visible("turn-c");
        }
        let offset = usize::from(later);
        for (reference, back, expected) in [
            (None, 0, later.then_some("turn-c")),
            (None, offset, None),
            (Some(prompt.as_str()), 0, None),
            (None, offset + 1, Some("turn-a")),
            (Some("native-turn-a"), 0, Some("turn-a")),
        ] {
            let result = team
                .runtime
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox.history.turn",
                    serde_json::json!({
                        "agent_ref":team.parent, "turn_ref":reference, "turns_back":back,
                    }),
                )
                .await
                .unwrap();
            let payload = result.payload;
            assert!(result.ok, "{payload}");
            if let Some(id) = expected {
                assert_eq!(payload["events"][0]["turn_id"], id, "{payload}");
                assert!(payload.get("failure_reason").is_none(), "{payload}");
            } else {
                assert_eq!(payload["events"], serde_json::json!([]), "{payload}");
                assert!(
                    payload["failure_reason"]
                        .as_str()
                        .is_some_and(|s| s.contains(STALL_REASON)),
                    "{payload}"
                );
            }
        }
    }
}

/// Row 1509: a built-in stand-in provider (`unresponsive-structured`) accepts a prompt and then
/// stops answering structured output polls. Chariox settles the turn with a plain-language
/// `StreamEnded` notice + next step, fails any in-progress tool call, and clears running state at
/// once — for every provider.
#[tokio::test]
async fn row1509_unresponsive_standin_tells_the_conversation_and_clears_running_state() {
    let worktree = crate::test_support::TestWorktree::new("row1509-unresponsive-standin");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row1509",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "unresponsive-structured",
        "default",
        "unresponsive-structured",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-row1509-unresponsive",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "unresponsive-structured".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-unresponsive-structured".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "Check build status\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let prompt_id = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("prompt state should load")
        .expect("prompt should be active")
        .id()
        .to_string();
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        None,
    )
    .expect("structured prompt dispatch should be durable");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let tool_bytes = serde_json::to_vec(&serde_json::json!({
        "id": "tool-call-1",
        "tool": "run_command",
        "status": "running",
        "input": {"command": "pnpm test"}
    }))
    .unwrap();
    runtime
        .owned
        .prompt_activity
        .write()
        .entry(run.id().to_string())
        .or_default()
        .observe_provider_tool(Some("tool-call-1"), &tool_bytes);
    assert!(
        runtime
            .owned
            .prompt_activity
            .read()
            .get(run.id())
            .is_some_and(|state| state.has_active_provider_tools()),
        "running tool must be active before provider stops responding"
    );

    // Drive the real structured output pump through the built-in `unresponsive-structured`
    // stand-in until repeated unresponsive poll failures settle the turn.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut settled_error = None;
    while tokio::time::Instant::now() < deadline {
        runtime
            .owned
            .structured_output_records
            .mark_output_ready(run.id().to_string());
        match runtime
            .pump_owned_structured_provider_output(
                session.id(),
                run.id(),
                vec![attachment.id().to_string()],
            )
            .await
        {
            Ok(_) => tokio::time::sleep(std::time::Duration::from_millis(15)).await,
            Err(error) => {
                settled_error = Some(error);
                break;
            }
        }
    }
    let settled_error =
        settled_error.expect("unresponsive-structured stand-in must settle after repeated polls");
    assert!(
        crate::provider::is_unresponsive_provider_error(&settled_error),
        "built-in stand-in error must classify as unresponsive: {settled_error:?}"
    );

    // 1. Running state is cleared immediately.
    assert!(
        runtime
            .owned
            .session_snapshot(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "active prompt must clear immediately when Chariox ends an unresponsive turn"
    );

    // 2. Agent activity records StreamEnded with plain-language notice + next step.
    let session_state = runtime.owned.session_snapshot(session.id()).unwrap();
    let activity = runtime.agent_activity_for_session(&session_state);
    let completed = activity
        .get(agent.id())
        .and_then(|entry| entry.last_completed_turn.as_ref())
        .expect("settled turn must appear in agent activity");
    assert_eq!(
        completed.settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Failed
    );
    let failure = completed
        .provider_termination
        .as_ref()
        .and_then(|termination| termination.failure.as_ref())
        .expect("unresponsive turn must record TurnOutcome");
    assert_eq!(
        (failure.kind, failure.retryable),
        (crate::provider::TurnOutcomeKind::StreamEnded, true)
    );
    assert!(
        failure.notice().ends_with(
            " stopped responding, so Chariox stopped this reply. Send the request again."
        ),
        "expected plain-language notice + next step, got {:?}",
        failure.reason
    );

    // 3. Pending tool call is settled and no longer left running.
    assert!(
        !runtime
            .owned
            .prompt_activity
            .read()
            .get(run.id())
            .is_some_and(|state| state.has_active_provider_tools()),
        "in-progress tool calls must be settled when an unresponsive turn ends"
    );
}

fn row3003_local_caller() -> crate::runtime::command::KernelCaller {
    let mut caller = crate::runtime::command::KernelCaller::for_source(
        &crate::runtime::command::KernelCommandSource::LocalCli,
    )
    .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.caller_id = "owner-client".into();
    caller.client_id = Some("owner-client".into());
    caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
    caller
}

fn row3003_inbox_card_ids(runtime: &KernelRuntimeState) -> Vec<String> {
    let response = crate::runtime::person_inbox::execute_person_inbox_request(
        runtime,
        &row3003_local_caller(),
    )
    .expect("GetPersonInbox must succeed");
    let crate::local::LocalDaemonResponse::PersonInbox { cards, .. } = response else {
        panic!("expected PersonInbox response, got {response:?}");
    };
    cards.into_iter().map(|card| card.card_id).collect()
}

struct Row3003RunningTurn<'a> {
    room: &'a str,
    agent_id: &'a str,
    run_id: &'a str,
    provider: &'a str,
    account_profile: &'a str,
    model: &'a str,
    prompt_text: &'a str,
}

fn row3003_attach_running_turn(app: &mut DaemonApp, turn: Row3003RunningTurn<'_>) -> String {
    let Row3003RunningTurn {
        room,
        agent_id,
        run_id,
        provider,
        account_profile,
        model,
        prompt_text,
    } = turn;
    let request = crate::provider::LaunchProviderRequest::new(
        room,
        "dev-stub",
        provider,
        account_profile,
        model,
    )
    .with_agent_id(agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-row3003".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(format!("test-row3003-{run_id}")),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run);
    let attachment = crate::app::KernelSessionService::new(app)
        .attach(crate::attachment::AttachRequest::new(
            room,
            format!("client-{run_id}"),
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent_id,
        prompt_text,
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(room, prompt, false)
        .expect("prompt should start");
    app.prompt_owner_active_prompt_for_agent_snapshot(room, agent_id)
        .expect("prompt state should load")
        .expect("prompt should be active")
        .id()
        .to_string()
}

/// Row 3003 / 2979: when a usage limit resumes by itself (Automatic / Armed), no owner Inbox
/// notice slides in and nothing is added to the Inbox (not even on blocked turns or parent
/// escalation); when the person has to choose (Ask / Asking), one plain-word notice is emitted
/// once without any clock/UTC time or raw provider sentence.
#[tokio::test]
async fn row3003_usage_limit_owner_notice_uses_plain_words_without_time_while_agent_and_room_keep_reason(
) {
    let raw_limit =
        "Claude StopFailure [rate_limit]: You've hit your usage limit · resets 5:30pm (UTC)";
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    for (resume_policy, expected_body, expect_room_resumes) in [
        (crate::config::UsageLimitResume::Automatic, None, true),
        (
            crate::config::UsageLimitResume::Ask,
            Some("Usage is over on Work."),
            false,
        ),
    ] {
        let worktree =
            crate::test_support::TestWorktree::new(&format!("row3003-usage-{resume_policy:?}"));
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        config.user_config.agents.usage_limit_resume = Some(resume_policy);
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(owner, "claude", "Work")
            .expect("Work profile should be created");
        app.provider_account_profile_registry()
            .set_default(owner, "claude", &profile.profile_id)
            .expect("Work profile should become default");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-haiku-5-5".to_string()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("agent profile should update");
        let prompt_id = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: agent.id(),
                run_id: "run-row3003-usage",
                provider: "claude",
                account_profile: &profile.profile_id,
                model: "claude-haiku-5-5",
                prompt_text: "Check usage notice wording\n",
            },
        );
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::UsageLimit,
            true,
            raw_limit,
        );
        fail_turn(&runtime, session.id(), agent.id(), &prompt_id, outcome).await;

        let notices = owner_notices(&runtime, session.id());
        if let Some(expected_body) = expected_body {
            assert_eq!(notices.len(), 1, "{resume_policy:?}: {notices:?}");
            assert_eq!(
                notices[0].title,
                format!("{} stopped", runtime.agent_notice_name(agent.id()))
            );
            let body = notices[0].body.as_deref().unwrap_or_default();
            assert_eq!(
                body, expected_body,
                "{resume_policy:?}: owner notice must use plain words without time or raw provider text"
            );
            assert!(
                !body.contains("UTC")
                    && !body.contains("5:30")
                    && !body.contains("Resumes automatically")
                    && !body.contains("It goes on by itself"),
                "{resume_policy:?}: owner notice must not carry a clock or raw provider text: {body:?}"
            );
        } else {
            assert!(
                notices.is_empty(),
                "{resume_policy:?}: armed usage-limit stop that goes on by itself must emit no owner Inbox notice: {notices:?}"
            );
        }

        let room_notices = runtime.session_notices_for_test(session.id());
        if expect_room_resumes {
            assert!(
                !room_notices.is_empty(),
                "Room notice recorded for automatic resume: {room_notices:?}"
            );
        } else {
            assert!(
                room_notices
                    .iter()
                    .any(|line| line.contains("resets 5:30pm (UTC)")),
                "Room notice keeps raw usage limit reason: {room_notices:?}"
            );
        }
        let session_state = runtime.owned.session_snapshot(session.id()).unwrap();
        let activity = runtime.agent_activity_for_session(&session_state);
        let recorded_reason = activity
            .get(agent.id())
            .and_then(|entry| entry.last_completed_turn.as_ref())
            .and_then(|turn| turn.outcome.as_ref())
            .map(|outcome| outcome.reason.as_str())
            .unwrap_or_default();
        assert!(
            recorded_reason.contains("resets 5:30pm (UTC)"),
            "CLI/activity failure reason stays unchanged: {recorded_reason:?}"
        );
    }

    // Delayed escalation after a parent fails to act also uses the plain-word owner body,
    // while the parent's `child_finished` event keeps the full provider reason.
    let worktree = crate::test_support::TestWorktree::new("row3003-usage-escalate");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.user_config.agents.usage_limit_resume = Some(crate::config::UsageLimitResume::Automatic);
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let profile = app
        .provider_account_profile_registry()
        .create_managed(owner, "claude", "Work")
        .expect("Work profile should be created");
    app.provider_account_profile_registry()
        .set_default(owner, "claude", &profile.profile_id)
        .expect("Work profile should become default");
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "claude")
                .with_alias("worker")
                .with_parent_agent_id(parent.id()),
        )
        .expect("child should spawn");
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            child.id(),
            "claude",
            Some("claude-haiku-5-5".to_string()),
            None,
            Some(profile.profile_id.clone()),
            crate::provider::ProviderResumeState::default(),
        )
        .expect("child profile should update");
    let child_prompt = row3003_attach_running_turn(
        &mut app,
        Row3003RunningTurn {
            room: session.id(),
            agent_id: child.id(),
            run_id: "run-row3003-child-usage",
            provider: "claude",
            account_profile: &profile.profile_id,
            model: "claude-haiku-5-5",
            prompt_text: "Check escalated usage notice\n",
        },
    );
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .parent_failure_escalation_grace_ms
        .store(60, std::sync::atomic::Ordering::Relaxed);
    let outcome = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::UsageLimit,
        true,
        raw_limit,
    );
    fail_turn(&runtime, session.id(), child.id(), &child_prompt, outcome).await;

    let parent_events: Vec<_> = runtime
        .owned
        .durable_state_store
        .agent_inbox(session.id(), parent.id(), 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_finished")
        .collect();
    assert_eq!(parent_events.len(), 1, "{parent_events:?}");
    assert!(
        parent_events[0].payload["outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("resets 5:30pm (UTC)")),
        "parent keeps full provider reason: {}",
        parent_events[0].payload
    );

    tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    let escalated = owner_notices(&runtime, session.id());
    assert!(
        escalated.is_empty(),
        "armed auto-resuming child must not escalate a 'stopped' notice to owner Inbox: {escalated:?}"
    );

    // Non-plain tasks (with an open obligation -> `ExecutionState::Blocked` on failure):
    // a matching Asking usage-limit stop suppresses the blocked-task card, so both immediate and
    // delayed parent-escalation owner notices fire once, while an ordinary Blocked non-usage
    // failure stays excluded (its blocked-task card stands for it).
    {
        let worktree = crate::test_support::TestWorktree::new("row3003-usage-blocked-immediate");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        config.user_config.agents.usage_limit_resume = Some(crate::config::UsageLimitResume::Ask);
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(owner, "claude", "Work")
            .expect("Work profile should be created");
        app.provider_account_profile_registry()
            .set_default(owner, "claude", &profile.profile_id)
            .expect("Work profile should become default");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-haiku-5-5".to_string()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("agent profile should update");
        let prompt_id = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: agent.id(),
                run_id: "run-row3003-blocked-usage",
                provider: "claude",
                account_profile: &profile.profile_id,
                model: "claude-haiku-5-5",
                prompt_text: "Check blocked usage notice\n",
            },
        );
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt_id.clone(),
                run: Some("run-row3003-blocked-usage".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                    owner: owner.into(),
                    room: session.id().into(),
                    agent: agent.id().into(),
                    prompt: prompt_id.clone(),
                    run: None,
                    id: "owed-work".into(),
                    kind: "message".into(),
                    resource: None,
                    now: crate::session::unix_epoch_ms(),
                },
            )
            .unwrap();
        let outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::UsageLimit,
            true,
            raw_limit,
        );
        fail_turn(&runtime, session.id(), agent.id(), &prompt_id, outcome).await;

        let task = runtime
            .owned
            .durable_state_store
            .agent_turn_task(session.id(), agent.id(), &prompt_id)
            .unwrap()
            .expect("blocked task exists");
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
            "non-plain task settles Blocked on failure"
        );
        assert!(
            !runtime.owned.blocked_task_is_open(&task).unwrap(),
            "matching usage stop suppresses blocked-task owner card"
        );
        let notices = owner_notices(&runtime, session.id());
        assert_eq!(
            notices.len(),
            1,
            "blocked task with matching Asking usage stop must emit owner notice: {notices:?}"
        );
        assert_eq!(notices[0].body.as_deref(), Some("Usage is over on Work."));

        // Point 4 ("one notice, once"): a second Asking usage-limit hit while the first notice is
        // still open must not pile on a second Inbox notice, and moving the stop to Armed retracts
        // the open Asking notice immediately.
        let second_run_req = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude",
            &profile.profile_id,
            "claude-haiku-5-5",
        )
        .with_agent_id(agent.id());
        let mut second_run = crate::provider::RuntimeProviderRun::new(
            "run-row3003-blocked-usage-2",
            &second_run_req,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-row3003-2".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-row3003-run-2".to_string()),
            },
        );
        second_run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(second_run);
        let second_prompt = {
            let live_agent = runtime.owned.agent_store.get_agent(agent.id()).unwrap();
            let attachment = runtime
                .ensure_agent_message_attachment(session.id(), &live_agent)
                .unwrap();
            let pid = runtime.owned.session_store.reserve_prompt_id();
            let prompt = crate::session::PromptQueueItem::new(
                pid.clone(),
                attachment,
                agent.id(),
                "Second asking hit\n",
                crate::session::PromptStatus::Queued,
            );
            let live_session = runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap();
            runtime
                .owned
                .prompt_state_owner
                .submit_prepared_prompt(&live_session, prompt, false)
                .unwrap();
            pid
        };
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: second_prompt.clone(),
                run: Some("run-row3003-blocked-usage-2".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let second_outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::UsageLimit,
            true,
            raw_limit,
        );
        fail_turn(
            &runtime,
            session.id(),
            agent.id(),
            &second_prompt,
            second_outcome,
        )
        .await;
        let notices_after_second = owner_notices(&runtime, session.id());
        assert_eq!(
            notices_after_second.len(),
            1,
            "a second Asking usage-limit stop while one notice is already open must not add a duplicate notice: {notices_after_second:?}"
        );

        let held_stop = runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .usage_limit_stop()
            .cloned()
            .expect("asking stop exists");
        runtime
            .decide_usage_limit_stop(
                agent.id(),
                &crate::runtime::state::usage_limit_stop_transitions::StopEvent::Arm {
                    shown: &held_stop,
                    at_ms: crate::session::unix_epoch_ms() + 60_000,
                },
            )
            .await
            .expect("person clicking Resume arms the stop");
        assert!(
            owner_notices(&runtime, session.id()).is_empty(),
            "arming an Asking usage-limit stop must retract its open owner Inbox notice"
        );
    }

    // Non-plain child task with matching Asking usage stop: delayed escalation fires when parent ignores.
    {
        let worktree = crate::test_support::TestWorktree::new("row3003-usage-blocked-escalate");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        config.user_config.agents.usage_limit_resume = Some(crate::config::UsageLimitResume::Ask);
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(owner, "claude", "Work")
            .expect("Work profile should be created");
        app.provider_account_profile_registry()
            .set_default(owner, "claude", &profile.profile_id)
            .expect("Work profile should become default");
        let (session, parent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "claude")
                    .with_alias("blocked-worker")
                    .with_parent_agent_id(parent.id()),
            )
            .expect("child should spawn");
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                child.id(),
                "claude",
                Some("claude-haiku-5-5".to_string()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("child profile should update");
        let child_prompt = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: child.id(),
                run_id: "run-row3003-child-blocked-usage",
                provider: "claude",
                account_profile: &profile.profile_id,
                model: "claude-haiku-5-5",
                prompt_text: "Check blocked child usage escalation\n",
            },
        );
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .owned
            .parent_failure_escalation_grace_ms
            .store(60, std::sync::atomic::Ordering::Relaxed);
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: session.id().into(),
                agent: child.id().into(),
                prompt: child_prompt.clone(),
                run: Some("run-row3003-child-blocked-usage".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                    owner: owner.into(),
                    room: session.id().into(),
                    agent: child.id().into(),
                    prompt: child_prompt.clone(),
                    run: None,
                    id: "child-owed".into(),
                    kind: "message".into(),
                    resource: None,
                    now: crate::session::unix_epoch_ms(),
                },
            )
            .unwrap();
        let outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::UsageLimit,
            true,
            raw_limit,
        );
        fail_turn(&runtime, session.id(), child.id(), &child_prompt, outcome).await;
        let task = runtime
            .owned
            .durable_state_store
            .agent_turn_task(session.id(), child.id(), &child_prompt)
            .unwrap()
            .expect("blocked child task exists");
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked
        );
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
        let escalated = owner_notices(&runtime, session.id());
        assert_eq!(
            escalated.len(),
            1,
            "unhandled blocked child Asking usage stop must escalate to owner Inbox: {escalated:?}"
        );
        assert_eq!(escalated[0].body.as_deref(), Some("Usage is over on Work."));
    }

    // Control: ordinary non-usage Blocked task still stays excluded (blocked-task card owns it).
    {
        let worktree = crate::test_support::TestWorktree::new("row3003-ordinary-blocked");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let prompt_id = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: agent.id(),
                run_id: "run-row3003-ordinary-blocked",
                provider: "dev-stub",
                account_profile: "default",
                model: "room-model",
                prompt_text: "Check ordinary blocked task\n",
            },
        );
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt_id.clone(),
                run: Some("run-row3003-ordinary-blocked".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                    owner: owner.into(),
                    room: session.id().into(),
                    agent: agent.id().into(),
                    prompt: prompt_id.clone(),
                    run: None,
                    id: "ordinary-owed".into(),
                    kind: "message".into(),
                    resource: None,
                    now: crate::session::unix_epoch_ms(),
                },
            )
            .unwrap();
        fail_turn(&runtime, session.id(), agent.id(), &prompt_id, stall()).await;
        let task = runtime
            .owned
            .durable_state_store
            .agent_turn_task(session.id(), agent.id(), &prompt_id)
            .unwrap()
            .expect("ordinary blocked task exists");
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked
        );
        assert!(runtime.owned.blocked_task_is_open(&task).unwrap());
        assert!(
            owner_notices(&runtime, session.id()).is_empty(),
            "ordinary Blocked task keeps its owner card and must not duplicate turn_failed_*"
        );
    }

    // Unnamed / "default" account uses the provider display name ("Claude"), never "default".
    {
        let worktree = crate::test_support::TestWorktree::new("row3003-usage-default-label");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        config.user_config.agents.usage_limit_resume = Some(crate::config::UsageLimitResume::Ask);
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude",
                Some("claude-haiku-5-5".to_string()),
                None,
                Some("unlisted-default".to_string()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("agent profile should update");
        let prompt_id = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: agent.id(),
                run_id: "run-row3003-default-label",
                provider: "claude",
                account_profile: "unlisted-default",
                model: "claude-haiku-5-5",
                prompt_text: "Check default account label\n",
            },
        );
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::UsageLimit,
            true,
            raw_limit,
        );
        fail_turn(&runtime, session.id(), agent.id(), &prompt_id, outcome).await;

        let stop = runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .usage_limit_stop()
            .cloned()
            .expect("usage limit stop recorded");
        assert_eq!(
            stop.account_label, "Claude",
            "unnamed/default account must use provider display name, never 'default'"
        );
        let notices = owner_notices(&runtime, session.id());
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].body.as_deref(), Some("Usage is over on Claude."));
    }
}

/// Row 3003 point 2: when a later turn of the same agent ends well, the kernel takes back that
/// agent's open `turn_failed_*` notices from strictly earlier turns by their exact IDs across all
/// clients and across a kernel restart. Delayed settlement or replay of an older successful turn
/// (A before B) must NOT retract newer failure B; another agent's notice, kernel-written
/// non-`turn_failed_*` notices, and agent-written notices all stay.
#[tokio::test]
async fn row3003_successful_later_turn_retracts_same_agent_turn_failed_notices_across_restart_keeping_others(
) {
    let worktree = crate::test_support::TestWorktree::new("row3003-retract-restart");
    let state_db_path = worktree.path().join("state.db");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.user_config.state.path = Some(state_db_path.display().to_string());
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    // Phase 1: Turn A starts first on Agent A (held/unsettled); Turn B starts second on Agent A
    // and fails (`turn_failed_{pB}`); Agent B fails (`turn_failed_{p_other}`). Agent A also has
    // distinct non-`turn_failed_*` notices (agent-written, call summary, and kernel usage alert).
    // Late settlement + replay of older Turn A and a person's Stop must NOT retract B.
    let (
        room_id,
        agent_a_id,
        agent_a_failed_card,
        agent_b_failed_card,
        agent_written_card,
        call_notice_card,
        usage_alert_card,
    ) = {
        let mut app =
            DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
        let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent_b = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("peer-agent"),
            )
            .expect("second root agent should spawn");
        let prompt_a_failed = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: agent_a.id(),
                run_id: "run-row3003-a1",
                provider: "dev-stub",
                account_profile: "default",
                model: "room-model",
                prompt_text: "second turn B on A that fails\n",
            },
        );
        let prompt_b_failed = row3003_attach_running_turn(
            &mut app,
            Row3003RunningTurn {
                room: session.id(),
                agent_id: agent_b.id(),
                run_id: "run-row3003-b1",
                provider: "dev-stub",
                account_profile: "default",
                model: "room-model",
                prompt_text: "first turn on B\n",
            },
        );
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;

        // Seed older Turn A before Turn B fails (recording its `user_prompt` start time),
        // simulating a held turn whose settlement arrives late after Turn B fails.
        let prompt_a_earlier = "prompt-row3003-a-earlier".to_string();
        let earlier_real_source = crate::session::PromptQueueItem::new(
            prompt_a_earlier.clone(),
            "client-earlier",
            agent_a.id(),
            "earlier turn A\n",
            crate::session::PromptStatus::Completed,
        );
        runtime
            .owned
            .operational_history_store
            .append_operational_event(
                crate::history::HistoryEventKind::UserPrompt,
                Some(crate::history::HistoryEventRole::User),
                Some("earlier turn A\n".into()),
                Default::default(),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(session.id().into()),
                    agent_id: Some(agent_a.id().into()),
                    prompt_id: Some(prompt_a_earlier.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: session.id().into(),
                agent: agent_a.id().into(),
                prompt: prompt_a_earlier.clone(),
                run: Some("run-row3003-a1".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        // Also seed a withdrawn admission A_retry BEFORE Turn B fails, to prove retrying with
        // the same prompt ID AFTER Turn B fails still retracts Turn B when it succeeds.
        let prompt_a_withdrawn = "prompt-row3003-a-withdrawn-retry".to_string();
        let crate::durable_state::agent_lifecycle::Outcome::Task(withdrawn_task) = runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: session.id().into(),
                agent: agent_a.id().into(),
                prompt: prompt_a_withdrawn.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("begun withdrawn admission");
        };
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Withdraw {
                task: withdrawn_task.task_id,
            })
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;

        fail_turn(
            &runtime,
            session.id(),
            agent_a.id(),
            &prompt_a_failed,
            stall(),
        )
        .await;
        fail_turn(
            &runtime,
            session.id(),
            agent_b.id(),
            &prompt_b_failed,
            stall(),
        )
        .await;

        let live_session = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let agent_written_card = crate::runtime::person_inbox::notify_person(
            &runtime,
            &live_session,
            agent_a.id(),
            owner,
            crate::runtime::person_inbox::PersonNotice {
                title: "Report ready".into(),
                body: Some("Finished the audit.".into()),
                link: None,
                priority: crate::local::PersonInboxPriority::Normal,
            },
        )
        .expect("agent notice should record");
        let call_notice_card = crate::runtime::person_inbox::notify_person_of_call(
            &runtime,
            &live_session,
            agent_a.id(),
            owner,
            "call-row3003",
            crate::runtime::person_inbox::PersonNotice {
                title: "Call summary".into(),
                body: Some("Confirmed the appointment.".into()),
                link: None,
                priority: crate::local::PersonInboxPriority::Normal,
            },
        )
        .expect("call summary notice should record");
        let usage_alert_card = "usage_alert_row3003_agent_a".to_string();
        runtime
            .owned
            .durable_state_store
            .record_person_notice(crate::durable_state::StoredNotice {
                card_id: usage_alert_card.clone(),
                owner_user_id: owner.into(),
                session_id: session.id().into(),
                agent_id: agent_a.id().into(),
                title: "Usage threshold reached".into(),
                body: Some("80% of budget used.".into()),
                link: None,
                priority: crate::local::PersonInboxPriority::High,
                created_at_ms: crate::session::unix_epoch_ms(),
                read: false,
                seen_at_ms: None,
                folded: 0,
            })
            .expect("kernel usage alert notice should record");

        let agent_a_failed_card = format!("turn_failed_{prompt_a_failed}");
        let agent_b_failed_card = format!("turn_failed_{prompt_b_failed}");
        let before = row3003_inbox_card_ids(&runtime);
        for expected in [
            &agent_a_failed_card,
            &agent_b_failed_card,
            &agent_written_card,
            &call_notice_card,
            &usage_alert_card,
        ] {
            assert!(
                before.contains(expected),
                "expected {expected} in PersonInbox before recovery: {before:?}"
            );
        }

        // Reverse settlement order: older Turn A settles Done AFTER newer Turn B failed, and then
        // its settlement replays (unchanged retry). Neither may retract Turn B's failure notice.
        let crate::durable_state::agent_lifecycle::Outcome::Settled {
            task: earlier_task,
            correction,
        } = runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
                room: session.id().into(),
                agent: agent_a.id().into(),
                prompt: prompt_a_earlier.clone(),
                run: "run-row3003-a1".into(),
                has_answer: true,
                cancelled: false,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("earlier turn A settles Done");
        };
        assert!(!correction);
        let earlier_source = crate::session::PromptQueueItem::new(
            prompt_a_earlier,
            "kernel-supervisor",
            agent_a.id(),
            "",
            crate::session::PromptStatus::Completed,
        );
        runtime
            .finish_agent_task_settlement(Some((earlier_task.clone(), false)), &earlier_source)
            .await
            .unwrap();
        let after_late_a = row3003_inbox_card_ids(&runtime);
        assert!(
            after_late_a.contains(&agent_a_failed_card),
            "late supervisor settlement of older Turn A must NOT retract newer failed Turn B: {after_late_a:?}"
        );
        runtime
            .finish_agent_task_settlement(Some((earlier_task, false)), &earlier_real_source)
            .await
            .unwrap();
        let after_replay_a = row3003_inbox_card_ids(&runtime);
        assert!(
            after_replay_a.contains(&agent_a_failed_card),
            "replayed settlement of older Turn A must NOT retract newer failed Turn B: {after_replay_a:?}"
        );

        // A person's Stop does NOT count as a later turn ending well: keep `turn_failed_{pB}`.
        let stop_request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "dev-stub",
            "default",
            "room-model",
        )
        .with_agent_id(agent_a.id());
        let mut stop_run = crate::provider::RuntimeProviderRun::new(
            "run-row3003-a-stop",
            &stop_request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-row3003".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-row3003-run-row3003-a-stop".to_string()),
            },
        );
        stop_run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(stop_run);
        let prompt_a_stop = {
            let live_agent = runtime.owned.agent_store.get_agent(agent_a.id()).unwrap();
            let attachment = runtime
                .ensure_agent_message_attachment(session.id(), &live_agent)
                .unwrap();
            let prompt_id = runtime.owned.session_store.reserve_prompt_id();
            let prompt = crate::session::PromptQueueItem::new(
                prompt_id.clone(),
                attachment,
                agent_a.id(),
                "stopped turn on A\n",
                crate::session::PromptStatus::Queued,
            );
            let live_session = runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap();
            runtime
                .owned
                .prompt_state_owner
                .submit_prepared_prompt(&live_session, prompt, false)
                .unwrap();
            prompt_id
        };
        fail_turn(
            &runtime,
            session.id(),
            agent_a.id(),
            &prompt_a_stop,
            crate::provider::TurnOutcome::cancelled(),
        )
        .await;
        let after_stop = row3003_inbox_card_ids(&runtime);
        assert!(
            after_stop.contains(&agent_a_failed_card),
            "a person's Stop must not retract an earlier turn_failed_* notice: {after_stop:?}"
        );

        (
            session.id().to_string(),
            agent_a.id().to_string(),
            agent_a_failed_card,
            agent_b_failed_card,
            agent_written_card,
            call_notice_card,
            usage_alert_card,
        )
    };

    // Phase 2: Restart the kernel against the same durable state DB, then retry the withdrawn
    // prompt ID (starting strictly after Turn B failed) and finish it cleanly. Only Agent A's
    // earlier `turn_failed_*` notice leaves, clients are notified, and every other notice stays.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("restarted daemon bootstrap");
        let request = crate::provider::LaunchProviderRequest::new(
            &room_id,
            "dev-stub",
            "dev-stub",
            "default",
            "room-model",
        )
        .with_agent_id(&agent_a_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            "run-row3003-a2",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-row3003".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-row3003-run-row3003-a2".to_string()),
            },
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());
        app.update_provider_run_projection(run);
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &room_id,
                "client-run-row3003-a2",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let prompt_a_c = "prompt-row3003-a-withdrawn-retry".to_string();
        let prompt = crate::session::PromptQueueItem::new(
            prompt_a_c.clone(),
            attachment.id(),
            &agent_a_id,
            "retried turn after restart\n",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(&room_id, prompt, false)
            .expect("retried prompt should start");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;

        let after_restart = row3003_inbox_card_ids(&runtime);
        assert!(
            after_restart.contains(&agent_a_failed_card),
            "turn_failed_* notice must survive restart before recovery: {after_restart:?}"
        );

        let crate::durable_state::agent_lifecycle::Outcome::Task(_) = runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: owner.into(),
                room: room_id.clone(),
                agent: agent_a_id.clone(),
                prompt: prompt_a_c,
                run: Some("run-row3003-a2".into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("begun task for recovery turn C");
        };

        let seq_before = runtime.person_inbox_change_sequence();
        runtime
            .end_agent_turn_for_tests(&room_id, &agent_a_id, false)
            .await
            .expect("later turn C on Agent A should end well");

        assert!(
            runtime.person_inbox_change_sequence() > seq_before,
            "retracting open turn_failed_* notices must notify all clients via person_inbox_changes"
        );
        let after_success = row3003_inbox_card_ids(&runtime);
        assert!(
            !after_success.contains(&agent_a_failed_card),
            "Agent A's open turn_failed_* notice must be retracted after later turn C ends well: {after_success:?}"
        );
        for kept in [
            &agent_b_failed_card,
            &agent_written_card,
            &call_notice_card,
            &usage_alert_card,
        ] {
            assert!(
                after_success.contains(kept),
                "unrelated notice {kept} must stay after Agent A recovers: {after_success:?}"
            );
        }
    }

    // Phase 3: Reopen the durable state DB again to prove retraction stays durable after restart.
    let reopened = crate::durable_state::DurableKernelStateStore::open(state_db_path)
        .expect("reopening durable state must succeed");
    let persisted_ids: Vec<String> = reopened
        .person_inbox_state(owner, crate::session::unix_epoch_ms())
        .expect("reading persisted person inbox must succeed")
        .notices
        .into_iter()
        .map(|notice| notice.card_id)
        .collect();
    assert!(
        !persisted_ids.contains(&agent_a_failed_card),
        "retracted turn_failed_* notice must not return after a second restart: {persisted_ids:?}"
    );
    for kept in [
        &agent_b_failed_card,
        &agent_written_card,
        &call_notice_card,
        &usage_alert_card,
    ] {
        assert!(
            persisted_ids.contains(kept),
            "kept notice {kept} must still be present after restart: {persisted_ids:?}"
        );
    }
}
