// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A prompt steered into a running turn has no turn of its own: its task settles with the turn it
//! was steered into, and its answer is that turn's reply after the steer. Left Working, the
//! supervision sweep found it without an executor and blocked it as interrupted (live: an urgent
//! message absorbed into a running task raised "Interrupted before it finished" right after that
//! task finished).
use super::child_finished::{child_finished, family_with_history_root, team_with};
use crate::durable_state::agent_lifecycle::ExecutionState;
use crate::provider::{
    ProviderAssistantCompletion, ProviderPromptChunk, ProviderPromptSignalBatch,
};
use crate::terminal::TerminalOutputKind;

#[tokio::test]
async fn a_prompt_steered_into_a_turn_finishes_with_that_turn_and_its_reply() {
    let team = team_with("steered-prompt-settles", None, false).await;
    let runtime = &team.runtime;
    let queued = crate::session::PromptQueueItem::new(
        runtime.owned.session_store.reserve_prompt_id(),
        team.child_prompt.source_attachment_id(),
        &team.child,
        "Report your status",
        crate::session::PromptStatus::Queued,
    );
    runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: team.room.clone(),
                prompt: queued,
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let session = runtime.owned.session_store.get_session(&team.room).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &team.child);
    let steered = queued[0].id().to_string();
    runtime
        .owned
        .steer_queued_prompt(
            &team.room,
            &team.child,
            team.child_prompt.source_attachment_id(),
            &steered,
        )
        .unwrap();
    let steered_task = || {
        runtime
            .owned
            .durable_state_store
            .agent_turn_task(&team.room, &team.child, &steered)
            .unwrap()
            .expect("the steered prompt has a task")
    };
    assert_eq!(steered_task().state, ExecutionState::Working);

    runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            ProviderPromptSignalBatch {
                chunks: vec![ProviderPromptChunk {
                    kind: TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"status: the work is done".to_vec(),
                }],
                completions: vec![ProviderAssistantCompletion {
                    message_id: "claude:steered:1".into(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    runtime
        .settle_owned_provider_prompt(&team.room, &team.child_run, false, false, false)
        .await
        .unwrap();
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .agent_task(&team.task.task_id)
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Done,
        "the turn it was steered into finished"
    );
    assert_eq!(
        steered_task().state,
        ExecutionState::Done,
        "the steered prompt finishes with that turn: {}",
        steered_task().reason
    );
    let finished = child_finished(&team);
    let excerpt = finished
        .iter()
        .find(|event| event.payload["child_task_id"] == steered_task().task_id)
        .and_then(|event| event.payload["public_answer"]["excerpt"].as_str())
        .unwrap_or_default()
        .to_string();
    assert!(
        excerpt.contains("status: the work is done"),
        "its answer is the reply after the steer: {excerpt:?} in {finished:?}"
    );
    runtime
        .sweep_agent_lifecycle_at_for_test(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    assert_eq!(steered_task().state, ExecutionState::Done);
}

#[tokio::test]
async fn row3007_steered_prompt_into_failed_turn_keeps_failure_reason_not_stopped_by_you() {
    let history_dir = crate::test_support::TestTempDir::new("row3007-failed-turn-steer-history");
    let mut family = family_with_history_root(
        "row3007-failed-turn-steer",
        1,
        None,
        false,
        Some(history_dir.path().to_path_buf()),
    )
    .await;
    let kid = family.kids.remove(0);
    let runtime = &family.runtime;
    let room = &family.room;
    let queued = crate::session::PromptQueueItem::new(
        runtime.owned.session_store.reserve_prompt_id(),
        kid.child_prompt.source_attachment_id(),
        &kid.child,
        "Steer follow-up during failing turn",
        crate::session::PromptStatus::Queued,
    );
    runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: room.clone(),
                prompt: queued,
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let session = runtime.owned.session_store.get_session(room).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &kid.child);
    let steered = queued[0].id().to_string();
    runtime
        .owned
        .steer_queued_prompt(
            room,
            &kid.child,
            kid.child_prompt.source_attachment_id(),
            &steered,
        )
        .unwrap();

    runtime
        .fail_owned_provider_prompt(
            room,
            &kid.child_run,
            "Upstream check failed with 502.",
            true,
        )
        .await
        .unwrap();

    let target_task = runtime
        .owned
        .durable_state_store
        .agent_task(&kid.task.task_id)
        .unwrap()
        .expect("target task exists");
    let steered_task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(room, &kid.child, &steered)
        .unwrap()
        .expect("steered task exists");
    assert_eq!(target_task.state, ExecutionState::Cancelled);
    assert!(
        target_task
            .reason
            .contains("Upstream check failed with 502."),
        "target task should keep the 502 error: {}",
        target_task.reason
    );
    assert!(!target_task.stopped_by_owner());
    assert!(!target_task.cancelled_on_purpose());

    assert_eq!(steered_task.state, ExecutionState::Cancelled);
    assert!(
        steered_task
            .reason
            .contains("Upstream check failed with 502."),
        "steered task must keep the real failure instead of Stopped by you: {}",
        steered_task.reason
    );
    assert_ne!(steered_task.reason, "Stopped by you");
    assert!(!steered_task.stopped_by_owner());
    assert!(!steered_task.cancelled_on_purpose());

    let snapshot = runtime.owned.session_snapshot(room).unwrap();
    let agent = snapshot
        .agents()
        .iter()
        .find(|agent| agent.id() == kid.child)
        .expect("agent in snapshot");
    let stripes = crate::runtime::pane_feed_stripes::stripes(&snapshot, agent, &[]);
    assert!(
        stripes
            .iter()
            .any(|stripe| stripe.text.contains("Upstream check failed with 502.")),
        "pane stripe should display the real error: {stripes:?}"
    );
    assert!(
        stripes
            .iter()
            .all(|stripe| !stripe.text.contains("Stopped by you")),
        "pane stripe must not show Stopped by you: {stripes:?}"
    );

    let inbox = runtime
        .owned
        .durable_state_store
        .agent_inbox(room, &kid.child, 0)
        .unwrap();
    assert!(
        inbox.iter().all(|event| event.kind != "work_cancelled"),
        "failed turn steer must not emit fake owner work_cancelled inbox event: {inbox:?}"
    );

    let (_, remaining_queue) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&snapshot, &kid.child);
    assert!(
        remaining_queue.is_empty(),
        "steered message must not be re-queued or doubled: {remaining_queue:?}"
    );
    let history = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(room, Some(&kid.child))
        .unwrap();
    let steer_entries = history
        .iter()
        .filter(|entry| {
            entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                && entry.text.trim() == "Steer follow-up during failing turn"
        })
        .count();
    assert_eq!(
        steer_entries, 1,
        "waiting message must appear once in history, neither lost nor doubled"
    );
}

#[tokio::test]
async fn row3007_late_unconfirmed_steer_and_usage_limit_keep_stop_distinct_from_failure() {
    let history_dir = crate::test_support::TestTempDir::new("row3007-late-steer-history");
    let mut family = family_with_history_root(
        "row3007-late-unconfirmed-steer",
        1,
        None,
        false,
        Some(history_dir.path().to_path_buf()),
    )
    .await;
    let kid = family.kids.remove(0);
    let runtime = &family.runtime;
    let room = &family.room;
    let queued = crate::session::PromptQueueItem::new(
        runtime.owned.session_store.reserve_prompt_id(),
        kid.child_prompt.source_attachment_id(),
        &kid.child,
        "Follow-up during usage-limit turn",
        crate::session::PromptStatus::Queued,
    );
    runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: room.clone(),
                prompt: queued,
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let session = runtime.owned.session_store.get_session(room).unwrap();
    let (_, queued_prompts) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &kid.child);
    let steered_id = queued_prompts[0].id().to_string();

    // Prepare the steer before the active turn fails, then commit its unconfirmed handoff
    // after the active turn has already settled (late-steer race order).
    let prepared = runtime
        .owned
        .prepare_local_queued_prompt_steer(
            room,
            &kid.child,
            kid.child_prompt.source_attachment_id(),
            &steered_id,
        )
        .unwrap();
    runtime
        .fail_owned_provider_prompt(
            room,
            &kid.child_run,
            "You've hit your usage limit · resets 17:30 UTC",
            true,
        )
        .await
        .unwrap();

    runtime
        .owned
        .finish_sent_queued_prompt_steer(&prepared)
        .unwrap();
    runtime
        .owned
        .note_unconfirmed_queued_prompt_steer(&prepared);
    drop(prepared);
    runtime
        .end_task_of_late_steer(room, &kid.child, &steered_id)
        .await;

    let target_task = runtime
        .owned
        .durable_state_store
        .agent_task(&kid.task.task_id)
        .unwrap()
        .expect("target task exists");
    let steered_task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(room, &kid.child, &steered_id)
        .unwrap()
        .expect("steered task exists");
    assert_eq!(steered_task.state, ExecutionState::Cancelled);
    assert_ne!(steered_task.reason, "Stopped by you");
    assert!(
        !steered_task.stopped_by_owner() && !steered_task.cancelled_on_purpose(),
        "unconfirmed late steer after failed turn must not become an owner stop: {steered_task:?}"
    );
    assert!(
        !target_task.cancelled_on_purpose(),
        "usage-limit failure stays resumable until an explicit owner stop"
    );

    // Waiting message is recorded once with its unconfirmed notice and not left queued.
    let snapshot = runtime.owned.session_snapshot(room).unwrap();
    let (_, remaining_queue) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&snapshot, &kid.child);
    assert!(remaining_queue.is_empty());
    let history = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(room, Some(&kid.child))
        .unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|entry| {
                entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                    && entry.text.trim() == "Follow-up during usage-limit turn"
            })
            .count(),
        1
    );
    assert!(
        history.iter().any(|entry| {
            entry.notice_reason
                == Some(crate::history::SessionHistoryNoticeReason::SteerUnconfirmed)
        }),
        "unconfirmed steer notice should be recorded"
    );

    // Explicit owner cancellation of the failed task still marks it cancelled_on_purpose so
    // usage-limit resume distinguishes a real owner stop from a failure.
    let owner = snapshot.owner_user_id().to_string();
    let crate::durable_state::agent_lifecycle::Outcome::Task(stopped) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CancelTask {
                task: target_task.task_id.clone(),
                owner,
                revision: target_task.revision,
            },
        )
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(stopped.reason, "Stopped by you");
    assert!(stopped.stopped_by_owner());
    assert!(stopped.cancelled_on_purpose());
}

#[tokio::test]
async fn row3007_real_owner_stop_still_writes_stopped_by_you_on_steered_prompt() {
    let team = team_with("row3007-real-owner-stop", None, false).await;
    let runtime = &team.runtime;
    let queued = crate::session::PromptQueueItem::new(
        runtime.owned.session_store.reserve_prompt_id(),
        team.child_prompt.source_attachment_id(),
        &team.child,
        "Steer follow-up before owner stop",
        crate::session::PromptStatus::Queued,
    );
    runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: team.room.clone(),
                prompt: queued,
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let session = runtime.owned.session_store.get_session(&team.room).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &team.child);
    let steered = queued[0].id().to_string();
    runtime
        .owned
        .steer_queued_prompt(
            &team.room,
            &team.child,
            team.child_prompt.source_attachment_id(),
            &steered,
        )
        .unwrap();

    runtime
        .owned
        .cancel_local_prompt(
            &team.room,
            &team.child,
            team.child_prompt.source_attachment_id(),
        )
        .unwrap();
    runtime
        .settle_owned_provider_prompt(&team.room, &team.child_run, true, false, true)
        .await
        .unwrap();

    let target_task = runtime
        .owned
        .durable_state_store
        .agent_task(&team.task.task_id)
        .unwrap()
        .expect("target task exists");
    assert_eq!(target_task.state, ExecutionState::Cancelled);
    assert_eq!(target_task.reason, "Stopped by you");
    assert!(target_task.stopped_by_owner());

    // Owner stop settles downstream steered tasks on a spawned background task
    // (`spawn_stopped_task_settlement`), so wait briefly for it to complete.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let steered_task = loop {
        let current = runtime
            .owned
            .durable_state_store
            .agent_turn_task(&team.room, &team.child, &steered)
            .unwrap()
            .expect("steered task exists");
        if current.state != ExecutionState::Working || std::time::Instant::now() >= deadline {
            break current;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(steered_task.state, ExecutionState::Cancelled);
    assert_eq!(steered_task.reason, "Stopped by you");
    assert!(steered_task.stopped_by_owner());
}

#[tokio::test]
async fn row3007_steered_prompt_into_failed_blocked_turn_keeps_failure_reason() {
    let team = team_with("row3007-failed-blocked-turn", None, false).await;
    let runtime = &team.runtime;
    let owner = runtime
        .owned
        .session_snapshot(&team.room)
        .unwrap()
        .owner_user_id()
        .to_string();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                owner,
                room: team.room.clone(),
                agent: team.child.clone(),
                prompt: team.child_prompt.id().to_string(),
                run: Some(team.child_run.clone()),
                id: "ob-row3007".into(),
                kind: "delegate".into(),
                resource: None,
                now: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    let queued = crate::session::PromptQueueItem::new(
        runtime.owned.session_store.reserve_prompt_id(),
        team.child_prompt.source_attachment_id(),
        &team.child,
        "Steer follow-up during blocked-on-failure turn",
        crate::session::PromptStatus::Queued,
    );
    runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: team.room.clone(),
                prompt: queued,
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let session = runtime.owned.session_store.get_session(&team.room).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &team.child);
    let steered = queued[0].id().to_string();
    runtime
        .owned
        .steer_queued_prompt(
            &team.room,
            &team.child,
            team.child_prompt.source_attachment_id(),
            &steered,
        )
        .unwrap();

    runtime
        .fail_owned_provider_prompt(
            &team.room,
            &team.child_run,
            "Upstream check failed with 502.",
            true,
        )
        .await
        .unwrap();

    let target_task = runtime
        .owned
        .durable_state_store
        .agent_task(&team.task.task_id)
        .unwrap()
        .expect("target task exists");
    let steered_task = runtime
        .owned
        .durable_state_store
        .agent_turn_task(&team.room, &team.child, &steered)
        .unwrap()
        .expect("steered task exists");
    assert_eq!(target_task.state, ExecutionState::Blocked);
    assert_eq!(steered_task.state, ExecutionState::Cancelled);
    assert!(
        steered_task
            .reason
            .contains("Upstream check failed with 502."),
        "steered task into failed blocked turn must keep real failure reason: {}",
        steered_task.reason
    );
    assert_ne!(steered_task.reason, "Stopped by you");
    assert!(!steered_task.stopped_by_owner());
}
