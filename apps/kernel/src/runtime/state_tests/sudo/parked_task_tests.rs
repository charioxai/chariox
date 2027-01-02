// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 G02: Stop uses the parked task ledger.
use super::goal_tests::blocked_task;
use super::tests::{fixture_with_options, Fixture};
use super::*;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, AgentWake, ExecutionState, Operation, Outcome,
};

fn waiting_task(f: &Fixture, prompt: &str) -> AgentTaskExecution {
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    f.state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    park_task(f, prompt)
}

/// Parks a begun task on a timer and settles its turn: the state a task is in while it waits.
pub(super) fn park_task(f: &Fixture, prompt: &str) -> AgentTaskExecution {
    let store = &f.state.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let wake_id = format!("timer-{prompt}");
    let registration_id = format!("completion-{wake_id}");
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": wake_id, "task_id": prompt, "room_id": room, "agent_id": agent,
        "registration_id": registration_id, "kind": "timer", "label": "wait for review",
        "state": "scheduled", "created_at_ms": now, "verified_at_ms": null,
        "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
        "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: prompt.into(),
            prompt: prompt.into(),
            wake,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: prompt.into(),
            prompt: prompt.into(),
            registrations: vec![registration_id],
            cursor: 0,
            deadline: Some(now + 3_600_000),
            reason: "Waiting for review".into(),
            now,
        })
        .unwrap();
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled task")
    };
    assert_eq!(task.state, ExecutionState::Waiting);
    task
}

#[tokio::test]
async fn targetless_owner_stop_cancels_waiting_task_and_timer_without_active_prompt() {
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "waiting-turn");
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: None,
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-waiting",
        None,
        None,
        &request,
    );
    let response = f.router.dispatch(command, request).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected task cancellation")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert_eq!(task.reason, "Stopped by you");
    assert!(task.wait.is_none());
    assert!(task.obligations.iter().all(|o| o.status == "cancelled"));
    let wake = f
        .state
        .owned
        .durable_state_store
        .agent_wake("timer-waiting-turn")
        .unwrap()
        .unwrap();
    assert_eq!(wake.state, "cancelled");
    f.state.sweep_agent_lifecycle().await.unwrap();
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    assert!(f
        .state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &original.agent_id)
        .is_none());
}

/// An orchestrator that wakes on events leaves one parked task per wait. Stopping it is one
/// request that ends them all, not an error that asks for the intended task.
#[tokio::test]
async fn stop_of_an_idle_agent_with_several_parked_tasks_cancels_them_all() {
    let f = fixture_with_options(None, true);
    let first = waiting_task(&f, "waiting-turn-1");
    let second = waiting_task(&f, "waiting-turn-2");
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: None,
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-several-waiting",
        None,
        None,
        &request,
    );
    let response = f.router.dispatch(command, request).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected task cancellation")
    };
    assert_eq!(task.state, ExecutionState::Cancelled);
    let store = &f.state.owned.durable_state_store;
    // Row 470: the second wait took the first task's timer over, so the first task had already
    // ended (adopted) before Stop; Stop cancels the task that holds both timers.
    assert_eq!(task.reason, "Stopped by you");
    assert_eq!(task.task_id, "waiting-turn-2");
    let folded = store.agent_task(&first.task_id).unwrap().unwrap();
    assert_eq!(folded.state, ExecutionState::Done);
    assert!(
        folded.reason == "adopted by work waiting-turn-2",
        "{}",
        folded.reason
    );
    for original in [first, second] {
        let stopped = store.agent_task(&original.task_id).unwrap().unwrap();
        if original.task_id != "waiting-turn-1" {
            assert_eq!(stopped.state, ExecutionState::Cancelled);
            assert_eq!(stopped.reason, "Stopped by you");
        }
        let wake = store
            .agent_wake(&format!("timer-{}", original.task_id))
            .unwrap()
            .unwrap();
        assert_eq!(wake.state, "cancelled", "{}", original.task_id);
    }
}

#[tokio::test]
async fn stop_cancels_parked_task_through_prompt_route() {
    let f = fixture_with_options(None, true);
    let original = blocked_task(&f, false);
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: f.request.target_agent_id.clone(),
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-parked",
        None,
        None,
        &request,
    );
    let result = f.router.dispatch(command, request).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = result else {
        panic!("expected task cancellation")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Cancelled);
    let store = &f.state.owned.durable_state_store;
    assert!(store
        .agent_delivery_front(&task.room_id, &task.agent_id)
        .unwrap()
        .is_none());
    assert!(!store
        .agent_pending_inbox_recipients()
        .unwrap()
        .contains(&(task.room_id.clone(), task.agent_id.clone())));
    let Outcome::Event(message) = store
        .agent_lifecycle(Operation::Occur({
            let mut event = crate::durable_state::agent_lifecycle::occurrence(
                &task.room_id,
                &task.agent_id,
                "peer",
                "after-stop",
                "message",
                serde_json::json!({"message":"New work for a later turn"}),
            );
            // Only an urgent message starts a turn of its idle recipient.
            event.urgent = true;
            event
        }))
        .unwrap()
    else {
        panic!("message occurrence")
    };
    assert_eq!(
        store
            .agent_delivery_front(&task.room_id, &task.agent_id)
            .unwrap()
            .unwrap()
            .sequence,
        message.sequence
    );
    let Outcome::Event(attempt) = store
        .agent_lifecycle(Operation::Attempt {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            sequence: message.sequence,
            prompt: "later-delivery".into(),
            target: None,
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: 0,
        })
        .unwrap()
    else {
        panic!("later delivery admission")
    };
    assert_eq!(attempt.state, "submitting");
    assert_eq!(
        store
            .agent_delivery_front(&task.room_id, &task.agent_id)
            .unwrap()
            .unwrap()
            .sequence,
        message.sequence
    );
}

#[tokio::test]
async fn prompt_specific_stop_does_not_cancel_parked_task() {
    let f = fixture_with_options(None, true);
    let original = blocked_task(&f, false);
    for target_agent_id in [None, f.request.target_agent_id.clone()] {
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: f.request.session_id.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: target_agent_id.clone(),
            expected_prompt_id: Some("stale-prompt".into()),
            expected_stop_ends: None,
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-stale",
            None,
            None,
            &request,
        );
        assert!(f.router.dispatch(command, request).await.is_err());
    }
    assert_eq!(
        f.state
            .owned
            .durable_state_store
            .agent_tasks(Some(&f.request.session_id), None)
            .unwrap()[0]
            .revision,
        original.revision
    );
}

#[tokio::test]
async fn owner_stop_keeps_existing_attachment_membership_authority() {
    let f = fixture_with_options(None, true);
    let original = blocked_task(&f, false);
    let attachment = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::for_user(
                &f.request.session_id,
                "member-terminal",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                "room-member",
            ))
            .unwrap()
    };
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: attachment.id().into(),
        target_agent_id: f.request.target_agent_id.clone(),
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    let agent = f.request.target_agent_id.as_deref().unwrap();
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            PromptQueueItem::new(
                "active-parity",
                attachment.id(),
                agent,
                "Current ordinary work",
                PromptStatus::Queued,
            ),
            false,
            false,
        )
        .unwrap();
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "owner-stop-active-member-terminal",
        None,
        None,
        &request,
    );
    assert!(matches!(
        f.router.dispatch(command, request.clone()).await.unwrap(),
        LocalDaemonResponse::PromptCancelled { .. }
    ));
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, agent);
    // The normal prompt route authorizes the caller against the agent owner;
    // membership of the attachment is checked separately in that same room.
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "owner-stop-member-terminal",
        None,
        None,
        &request,
    );
    let response = f.router.dispatch(command, request).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!()
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Cancelled);
}

async fn cancel_request(
    f: &Fixture,
    value: serde_json::Value,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "owner-cancel",
        None,
        None,
        &request,
    );
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    f.router.dispatch(command, request).await
}

#[tokio::test]
async fn exact_owner_task_cancellation_preserves_other_waits_and_active_prompt() {
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "first-wait");
    let other = waiting_task(&f, "second-wait");
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &original.agent_id,
            Some(PromptQueueItem::new(
                "unrelated-turn",
                &f.request.attachment_id,
                &original.agent_id,
                "Keep working",
                PromptStatus::Running,
            )),
        );
    // Row 470: the second wait took the first task's timer over and ended that task, so the
    // owner cancels the task that holds the timers; the ended one is refused with its state.
    let refused = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWork":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "work_id": original.task_id, "revision": original.revision,
        }}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("already finished"), "{refused}");
    let original = other;
    let response = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWork":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "work_id": original.task_id, "revision": original.revision,
        }}),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected task cancellation")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert_eq!(task.reason, "Stopped by you");
    let store = &f.state.owned.durable_state_store;
    for timer in ["timer-first-wait", "timer-second-wait"] {
        assert_eq!(store.agent_wake(timer).unwrap().unwrap().state, "cancelled");
    }
    assert_eq!(
        f.state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &original.agent_id)
            .unwrap()
            .id(),
        "unrelated-turn"
    );
    let notices = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();
    let notice = notices.iter().find(|e| e.kind == "work_cancelled").unwrap();
    assert_eq!(notice.state, "pending");
    assert_eq!(notice.payload["cancelled_work_id"], original.task_id);
    assert_eq!(notice.payload["reason"], "Stopped by you");
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: original.room_id.clone(),
            agent: original.agent_id.clone(),
            prompt: "unrelated-turn".into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let hint = f
        .state
        .owned
        .agent_task_context_hint(&original.room_id, &original.agent_id, "unrelated-turn")
        .unwrap()
        .unwrap();
    assert!(
        hint.contains("chariox-owner-cancellations") && hint.contains(&original.task_id),
        "{hint}"
    );
    f.router.dispatch_authenticated_runtime_tool_call("sudo-fixture-bearer", "chariox.events.ack", serde_json::json!({
        "work_id":"unrelated-turn", "origin_prompt_id":"unrelated-turn", "sequence":notice.sequence, "handled":true,
    })).await.unwrap();
    let hint = f
        .state
        .owned
        .agent_task_context_hint(&original.room_id, &original.agent_id, "unrelated-turn")
        .unwrap()
        .unwrap();
    assert!(
        !hint.contains("chariox-owner-cancellations"),
        "handled cancellations must not repeat: {hint}"
    );
}

#[tokio::test]
async fn owner_timer_cancellation_preserves_waiting_task_and_delivers_source_receipt_once() {
    let f = fixture_with_options(None, true);
    let original = {
        begin_task(&f, "timer-wait");
        let store = &f.state.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let room = &f.request.session_id;
        let agent = f.request.target_agent_id.as_deref().unwrap();
        let wake_id = "timer-timer-wait";
        let registration_id = format!("completion-{wake_id}");
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": wake_id, "task_id": "timer-wait", "room_id": room, "agent_id": agent,
            "registration_id": registration_id, "kind": "timer", "label": "wait for review",
            "state": "scheduled", "created_at_ms": now, "verified_at_ms": null,
            "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: "timer-wait".into(),
                prompt: "timer-wait".into(),
                wake,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Subscribe {
                task: "timer-wait".into(),
                prompt: "timer-wait".into(),
                registration: crate::durable_state::agent_lifecycle::Registration {
                    id: "follow-sibling-timer-wait".into(),
                    task_id: "timer-wait".into(),
                    source_id: "another-agent".into(),
                    obligation_id: None,
                    source_cursor: 0,
                    live: true,
                    peer: true,
                },
            })
            .unwrap();
        settle_on(
            &f,
            "timer-wait",
            vec![registration_id, "follow-sibling-timer-wait".into()],
        )
    };
    let request = serde_json::json!({"CancelAgentWake":{
        "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
        "wake_id": "timer-timer-wait",
    }});
    let response = cancel_request(&f, request.clone()).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected timer cancellation")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Waiting);
    assert_eq!(task.reason, original.reason);
    assert!(task.obligations.iter().all(|o| o.status == "cancelled"));
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store.agent_wake("timer-timer-wait").unwrap().unwrap().state,
        "cancelled"
    );
    let receipt = || {
        store
            .agent_inbox(&original.room_id, &original.agent_id, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "source_lost")
            .collect::<Vec<_>>()
    };
    let receipts = receipt();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].payload["public_answer"]["cancelled"], true);
    assert_eq!(receipts[0].payload["task_id"], original.task_id);
    assert_eq!(
        receipts[0].state, "handled",
        "row 3029: stopping one of several waits must not leave a pending source_lost"
    );
    assert!(
        !store
            .agent_has_unread_work(&original.room_id, &original.agent_id)
            .unwrap(),
        "row 3029: stopping one of several waits must not start a turn"
    );
    let notices_before: Vec<_> = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "work_cancelled" && e.source_id == "timer-timer-wait")
        .collect();
    assert_eq!(
        notices_before.len(),
        1,
        "next turn must learn of the cancelled timer once"
    );
    let inbox_before_repeat = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();
    cancel_request(&f, request).await.unwrap();
    assert_eq!(
        store
            .agent_inbox(&original.room_id, &original.agent_id, 0)
            .unwrap(),
        inbox_before_repeat,
        "repeated cancellation must not repeat the notice or wake receipt"
    );
    waiting_task(&f, "already-fired");
    store
        .agent_lifecycle(Operation::FireWakes {
            now: crate::session::unix_epoch_ms() + 3_600_001,
        })
        .unwrap();
    let error = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "timer-already-fired",
        }}),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("already ended as fired"),
        "{error}"
    );
    assert_eq!(
        store
            .agent_wake("timer-already-fired")
            .unwrap()
            .unwrap()
            .state,
        "fired"
    );
}

#[tokio::test]
async fn owner_cancelling_sole_timer_ends_wait_quietly_and_tells_next_turn_once() {
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "sole-timer-wait");
    f.state.owned.record_wait_started(&original);
    let request = serde_json::json!({"CancelAgentWake":{
        "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
        "wake_id": "timer-sole-timer-wait",
    }});
    let response = cancel_request(&f, request.clone()).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected sole timer cancellation")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    assert_eq!(
        task.reason,
        crate::durable_state::agent_lifecycle::CANCELLED_WAIT_REASON
    );
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store
            .agent_wake("timer-sole-timer-wait")
            .unwrap()
            .unwrap()
            .state,
        "cancelled"
    );
    let inbox = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();
    assert!(
        inbox
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "no pending source_lost may remain: {inbox:?}"
    );
    assert!(
        !store
            .agent_has_unread_work(&original.room_id, &original.agent_id)
            .unwrap(),
        "sole timer cancel must not start a turn"
    );
    let notices: Vec<_> = inbox
        .iter()
        .filter(|e| e.kind == "work_cancelled" && e.source_id == "timer-sole-timer-wait")
        .collect();
    assert_eq!(notices.len(), 1, "next turn gets one notice: {inbox:?}");
    let (_, _, row) = f
        .state
        .owned
        .latest_kernel_tool_row(
            &original.room_id,
            &original.agent_id,
            &format!("wait:{}:", original.task_id),
        )
        .expect("conversation wait row must be recorded");
    assert_eq!(row["status"], "completed");
    assert_eq!(row["woken_by"]["kind"], "cancelled");

    cancel_request(&f, request).await.unwrap();
    assert_eq!(
        store
            .agent_inbox(&original.room_id, &original.agent_id, 0)
            .unwrap(),
        inbox,
        "repeated cancellation must change nothing"
    );
}

/// Parks a begun task on a watched process that runs, as a task waiting on a build does.
fn park_task_on_process(f: &Fixture, prompt: &str) -> AgentTaskExecution {
    let store = &f.state.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": format!("process-{prompt}"), "task_id": prompt, "room_id": room, "agent_id": agent,
        "registration_id": format!("completion-process-{prompt}"), "kind": "process", "label": "cargo build",
        "state": "scheduled", "created_at_ms": now, "verified_at_ms": null,
        "next_due_ms": null, "interval_ms": null, "command": ["cargo", "build"],
        "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: prompt.into(),
            prompt: prompt.into(),
            wake,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::ProcessStarted {
            id: format!("process-{prompt}"),
            pid: 4_000_000,
            now,
        })
        .unwrap();
    settle_on(f, prompt, vec![format!("completion-process-{prompt}")])
}

/// Parks a begun task on the follow of another agent: a registration no obligation covers.
fn park_task_on_follow(f: &Fixture, prompt: &str, peer: bool) -> AgentTaskExecution {
    f.state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Subscribe {
            task: prompt.into(),
            prompt: prompt.into(),
            registration: crate::durable_state::agent_lifecycle::Registration {
                id: format!("follow-{prompt}"),
                task_id: prompt.into(),
                source_id: "another-agent".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer,
            },
        })
        .unwrap();
    settle_on(f, prompt, vec![format!("follow-{prompt}")])
}

fn settle_on(f: &Fixture, prompt: &str, registrations: Vec<String>) -> AgentTaskExecution {
    let store = &f.state.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Yield {
            task: prompt.into(),
            prompt: prompt.into(),
            registrations,
            cursor: 0,
            deadline: Some(now + 3_600_000),
            reason: "Waiting".into(),
            now,
        })
        .unwrap();
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: f.request.session_id.clone(),
            agent: f.request.target_agent_id.clone().unwrap(),
            prompt: prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled task")
    };
    assert_eq!(task.state, ExecutionState::Waiting);
    task
}

fn begin_task(f: &Fixture, prompt: &str) {
    f.state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.request.session_id.clone(),
            agent: f.request.target_agent_id.clone().unwrap(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
}

// needsui fix: the owner removes one event of a wait wherever the kernel can end it alone.
#[tokio::test]
async fn the_owner_stops_one_watched_process_of_a_wait_and_the_task_keeps_waiting() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "build-wait");
    let original = park_task_on_process(&f, "build-wait");
    let response = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "process-build-wait",
        }}),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected a task update")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_ne!(
        task.state,
        ExecutionState::Cancelled,
        "the task is not cancelled"
    );
    let wake = f
        .state
        .owned
        .durable_state_store
        .agent_wake("process-build-wait")
        .unwrap()
        .unwrap();
    assert_eq!(
        wake.state, "cancelling",
        "the process settles on its physical exit, as when its agent stops it"
    );
}

#[tokio::test]
async fn late_process_exit_after_earlier_wait_cancel_keeps_new_turns_unread_dot() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "late-exit-wait");
    let original = park_task_on_process(&f, "late-exit-wait");
    let started_at_ms = original.wait.as_ref().unwrap().started_at_ms;
    let store = &f.state.owned.durable_state_store;

    // 1) Owner stops the wait via CancelAgentWait: task closes immediately as Done/Wait cancelled,
    //    while the watched process stays in `cancelling` until its supervisor confirms exit.
    cancel_request(
        &f,
        serde_json::json!({"CancelAgentWait":{
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "work_id": original.task_id,
            "started_at_ms": started_at_ms,
        }}),
    )
    .await
    .unwrap();
    assert_eq!(
        store
            .agent_wake("process-late-exit-wait")
            .unwrap()
            .unwrap()
            .state,
        "cancelling"
    );

    // 2) Meanwhile the person sends a new prompt and the agent answers with unread output.
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&original.room_id, &original.agent_id, 42)
        .unwrap();
    assert!(
        f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "new turn's answer must show the unread dot before the late exit"
    );

    // 3) The late physical exit of the old process arrives: it did NOT close the wait, so it must
    //    NOT clear the unread dot of the newer turn's answer.
    let Outcome::Wakes(settled) = store
        .agent_lifecycle(Operation::ProcessExited {
            id: "process-late-exit-wait".into(),
            exit_code: Some(143),
            tail: String::new(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("expected Wakes from ProcessExited");
    };
    assert_eq!(settled.len(), 1);
    assert!(
        !crate::durable_state::agent_lifecycle::owner_wait_closed(&settled[0]),
        "late exit on an already-closed wait must not claim it closed the wait"
    );
    f.state.record_owner_cancelled_wait_if_closed(&settled[0]);
    assert!(
        f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "late exit of an old cancelled process must preserve the new turn's unread dot"
    );
}

#[tokio::test]
async fn the_owner_ends_one_follow_of_a_wait_and_the_agent_hears_it_is_gone() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "follow-wait");
    let store = &f.state.owned.durable_state_store;
    for (id, source_id) in [
        ("follow-follow-wait", "another-agent"),
        ("follow-sibling-follow-wait", "third-agent"),
    ] {
        store
            .agent_lifecycle(Operation::Subscribe {
                task: "follow-wait".into(),
                prompt: "follow-wait".into(),
                registration: crate::durable_state::agent_lifecycle::Registration {
                    id: id.into(),
                    task_id: "follow-wait".into(),
                    source_id: source_id.into(),
                    obligation_id: None,
                    source_cursor: 0,
                    live: true,
                    peer: true,
                },
            })
            .unwrap();
    }
    let original = settle_on(
        &f,
        "follow-wait",
        vec![
            "follow-follow-wait".into(),
            "follow-sibling-follow-wait".into(),
        ],
    );
    let response = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "follow-follow-wait",
        }}),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected a task update")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Waiting);
    assert!(
        !store
            .agent_registration("follow-follow-wait")
            .unwrap()
            .unwrap()
            .live
    );
    assert!(
        store
            .agent_registration("follow-sibling-follow-wait")
            .unwrap()
            .unwrap()
            .live,
        "sibling follow must remain live"
    );
    let inbox = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();
    assert!(
        inbox
            .iter()
            .all(|event| !(event.kind == "source_lost" && event.state == "pending")),
        "row 3029: stopping one follow of a multi-source wait must not emit pending source_lost: {inbox:?}"
    );
    assert!(
        !store
            .agent_has_unread_work(&original.room_id, &original.agent_id)
            .unwrap(),
        "row 3029: stopping one follow of a multi-source wait must not start a turn"
    );
    assert_eq!(
        inbox
            .iter()
            .filter(
                |event| event.kind == "work_cancelled" && event.source_id == "follow-follow-wait"
            )
            .count(),
        1,
        "next turn must learn of the cancelled follow once: {inbox:?}"
    );
    cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "follow-follow-wait",
        }}),
    )
    .await
    .unwrap();
    assert_eq!(
        store
            .agent_inbox(&original.room_id, &original.agent_id, 0)
            .unwrap(),
        inbox,
        "repeated partial follow stop must be a no-op"
    );
}

#[tokio::test]
async fn row_3029_partial_stop_keeps_wait_row_open_and_unread_dot_until_last_source_ends() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "two-follows");
    let store = &f.state.owned.durable_state_store;
    for (id, source_id) in [("follow-a", "peer-a"), ("follow-b", "peer-b")] {
        store
            .agent_lifecycle(Operation::Subscribe {
                task: "two-follows".into(),
                prompt: "two-follows".into(),
                registration: crate::durable_state::agent_lifecycle::Registration {
                    id: id.into(),
                    task_id: "two-follows".into(),
                    source_id: source_id.into(),
                    obligation_id: None,
                    source_cursor: 0,
                    live: true,
                    peer: true,
                },
            })
            .unwrap();
    }
    let original = settle_on(
        &f,
        "two-follows",
        vec!["follow-a".into(), "follow-b".into()],
    );
    f.state.owned.record_wait_started(&original);
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&original.room_id, &original.agent_id, 42)
        .unwrap();

    // 1) Stop first follow: wait stays open, wait row stays running, unread dot stays set, no turn.
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "follow-a",
        }}),
    )
    .await
    .unwrap() else {
        panic!("expected AgentTaskUpdated")
    };
    assert_eq!(task.state, ExecutionState::Waiting);
    assert!(!store
        .agent_has_unread_work(&original.room_id, &original.agent_id)
        .unwrap());
    let (_, _, row_after_first) = f
        .state
        .owned
        .latest_kernel_tool_row(
            &original.room_id,
            &original.agent_id,
            &format!("wait:{}:", original.task_id),
        )
        .expect("conversation wait row must stay present");
    assert_eq!(
        row_after_first["status"], "running",
        "partial stop must not close the wait row: {row_after_first:?}"
    );
    assert!(
        f.state
            .owned
            .session_store
            .get_session(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "partial stop must not clear stored unread output"
    );

    // 2) Stop second follow: wait closes quietly, wait row says cancelled, unread dot clears.
    let LocalDaemonResponse::AgentTaskUpdated {
        task: final_task, ..
    } = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "follow-b",
        }}),
    )
    .await
    .unwrap()
    else {
        panic!("expected AgentTaskUpdated")
    };
    assert_eq!(final_task.state, ExecutionState::Done);
    assert_eq!(
        final_task.reason,
        crate::durable_state::agent_lifecycle::CANCELLED_WAIT_REASON
    );
    assert!(!store
        .agent_has_unread_work(&original.room_id, &original.agent_id)
        .unwrap());
    let (_, _, row_after_second) = f
        .state
        .owned
        .latest_kernel_tool_row(
            &original.room_id,
            &original.agent_id,
            &format!("wait:{}:", original.task_id),
        )
        .expect("conversation wait row must be updated");
    assert_eq!(row_after_second["status"], "completed");
    assert_eq!(row_after_second["woken_by"]["kind"], "cancelled");
    assert!(
        !f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "closing the last source must clear the wait's unread dot"
    );
}

#[tokio::test]
async fn owner_ending_sole_follow_ends_wait_quietly_and_tells_next_turn_once() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "sole-follow-wait");
    let original = park_task_on_follow(&f, "sole-follow-wait", true);
    f.state.owned.record_wait_started(&original);
    let store = &f.state.owned.durable_state_store;
    let request = serde_json::json!({"CancelAgentWake":{
        "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
        "wake_id": "follow-sole-follow-wait",
    }});
    let response = cancel_request(&f, request.clone()).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected a task update")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    assert_eq!(
        task.reason,
        crate::durable_state::agent_lifecycle::CANCELLED_WAIT_REASON
    );
    assert!(
        !store
            .agent_registration("follow-sole-follow-wait")
            .unwrap()
            .unwrap()
            .live
    );
    let inbox = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();
    assert!(
        inbox
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "sole follow stop must leave no pending source_lost: {inbox:?}"
    );
    assert!(
        !store
            .agent_has_unread_work(&original.room_id, &original.agent_id)
            .unwrap(),
        "sole follow stop must not start a turn"
    );
    let notices: Vec<_> = inbox
        .iter()
        .filter(|e| e.kind == "work_cancelled" && e.source_id == "follow-sole-follow-wait")
        .collect();
    assert_eq!(notices.len(), 1, "next turn gets one notice: {inbox:?}");
    let (_, _, row) = f
        .state
        .owned
        .latest_kernel_tool_row(
            &original.room_id,
            &original.agent_id,
            &format!("wait:{}:", original.task_id),
        )
        .expect("conversation wait row must be recorded");
    assert_eq!(row["status"], "completed");
    assert_eq!(row["woken_by"]["kind"], "cancelled");

    cancel_request(&f, request).await.unwrap();
    assert_eq!(
        store
            .agent_inbox(&original.room_id, &original.agent_id, 0)
            .unwrap(),
        inbox,
        "repeated follow cancellation must change nothing"
    );
}

#[tokio::test]
async fn end_owner_follow_noop_after_earlier_wait_cancel_keeps_new_turns_unread_dot() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "follow-noop-unread");
    let original = park_task_on_follow(&f, "follow-noop-unread", true);
    let started_at_ms = original.wait.as_ref().unwrap().started_at_ms;
    let store = &f.state.owned.durable_state_store;

    // 1) Wait is already closed by CancelAgentWait (marking the registration dead and task Done).
    cancel_request(
        &f,
        serde_json::json!({"CancelAgentWait":{
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "work_id": original.task_id,
            "started_at_ms": started_at_ms,
        }}),
    )
    .await
    .unwrap();

    // 2) A newer turn finishes with unread output.
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&original.room_id, &original.agent_id, 55)
        .unwrap();
    assert!(f
        .state
        .owned
        .session_snapshot(&original.room_id)
        .unwrap()
        .agent_has_unread_output("local", &original.agent_id));
    let inbox_before = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();

    // 3) Stale/concurrent CancelAgentWake hits EndOwnerFollow as a no-op (closed == false):
    //    must NOT clear the newer turn's unread dot or write a duplicate notice.
    cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "wake_id": "follow-follow-noop-unread",
        }}),
    )
    .await
    .unwrap();
    assert!(
        f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "no-op EndOwnerFollow must preserve the newer turn's unread dot"
    );
    assert_eq!(
        store
            .agent_inbox(&original.room_id, &original.agent_id, 0)
            .unwrap(),
        inbox_before,
        "no-op EndOwnerFollow must not add a duplicate notice"
    );
}

#[tokio::test]
async fn a_source_no_owner_control_ends_alone_is_refused_and_stays_registered() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "sub-agent-wait");
    park_task_on_follow(&f, "sub-agent-wait", false);
    let error = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "wake_id": "follow-sub-agent-wait",
        }}),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("only a follow of another agent"),
        "{error}"
    );
    assert!(
        f.state
            .owned
            .durable_state_store
            .agent_registration("follow-sub-agent-wait")
            .unwrap()
            .unwrap()
            .live
    );
}

#[tokio::test]
async fn row_1256_owner_can_stop_waiting_on_sub_agent_without_stopping_it() {
    let f = fixture_with_options(None, true);
    begin_task(&f, "delegate-wait");
    let store = &f.state.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: f.request.session_id.clone(),
            agent: f.request.target_agent_id.clone().unwrap(),
            prompt: "delegate-wait".into(),
            run: Some(f.run.id().into()),
            id: "ob-sub-1".into(),
            kind: "delegate".into(),
            resource: Some("sub-reviewer-1".into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "ob-sub-1".into(),
            accepted: true,
            resource: Some("sub-reviewer-1".into()),
        })
        .unwrap();
    settle_on(&f, "delegate-wait", vec!["completion-ob-sub-1".into()]);
    let response = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWake":{
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "wake_id": "completion-ob-sub-1",
        }}),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected a task update")
    };
    assert_eq!(task.task_id, "delegate-wait");
    assert!(
        !store
            .agent_registration("completion-ob-sub-1")
            .unwrap()
            .unwrap()
            .live,
        "delegate registration must be ended so parent stops waiting on the sub-agent"
    );
    assert!(
        task.obligations
            .iter()
            .any(|o| o.id == "ob-sub-1" && o.status == "cancelled"),
        "delegate obligation on parent must be cancelled without stopping the sub-agent"
    );
}

#[tokio::test]
async fn row_1256_agent_cancel_wait_tool_cancels_detached_timer_on_completed_turn() {
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = f.request.session_id.clone();
    let agent = f.request.target_agent_id.clone().unwrap();
    let now = crate::session::unix_epoch_ms();
    begin_task(&f, "detached-turn");
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "detached-timer-1",
        "task_id": "detached-turn",
        "room_id": room,
        "agent_id": agent,
        "registration_id": "completion-detached-timer-1",
        "kind": "timer",
        "label": "post-turn check",
        "detail": { "declared": true },
        "state": "scheduled",
        "created_at_ms": now,
        "verified_at_ms": null,
        "next_due_ms": now + 3_600_000,
        "interval_ms": null,
        "command": [],
        "match_text": null,
        "matched_at_ms": null,
        "pid": null,
        "exit_code": null,
        "fire_count": 0,
        "missed_fires": 0,
        "last_fired_at_ms": null,
        "last_sequence": null,
        "last_delivery": null,
        "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null,
        "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: "detached-turn".into(),
            prompt: "detached-turn".into(),
            wake,
        })
        .unwrap();
    // Settle without Yield so the turn is Done with task.wait == None while the detached timer stays live.
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.clone(),
            prompt: "detached-turn".into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: now + 1,
        })
        .unwrap()
    else {
        panic!("expected settled task")
    };
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());

    begin_task(&f, "cancel-turn");
    let session = f.state.owned.session_store.get_session(&room).unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &agent,
            Some(PromptQueueItem::new(
                "cancel-turn",
                &f.request.attachment_id,
                &agent,
                "Cancel waits",
                PromptStatus::Running,
            )),
        );
    let result = f
        .state
        .dispatch_agent_event_tool(
            &f.run,
            "chariox.events.cancel_wait",
            serde_json::json!({
                "work_id": "cancel-turn",
                "origin_prompt_id": "cancel-turn",
            }),
        )
        .await
        .unwrap();
    assert!(
        result.ok,
        "chariox.events.cancel_wait failed: {:?}",
        result.payload
    );
    let cancelled_wakes = result.payload["cancelled_wakes"]
        .as_array()
        .expect("cancelled_wakes array");
    assert!(
        cancelled_wakes
            .iter()
            .any(|v| v.as_str() == Some("detached-timer-1")),
        "expected detached-timer-1 in cancelled_wakes, got {:?}",
        result.payload
    );
    assert_eq!(
        store.agent_wake("detached-timer-1").unwrap().unwrap().state,
        "cancelled"
    );
}

#[tokio::test]
async fn row_2274_agent_cancel_wait_closes_expired_wait_with_purged_watch() {
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = f.request.session_id.clone();
    let agent = f.request.target_agent_id.clone().unwrap();
    let now = crate::session::unix_epoch_ms();
    begin_task(&f, "stale-wait-turn");
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "purged-timer-1",
        "task_id": "stale-wait-turn",
        "room_id": room,
        "agent_id": agent,
        "registration_id": "completion-purged-timer-1",
        "kind": "timer",
        "label": "old timer",
        "detail": null,
        "state": "scheduled",
        "created_at_ms": now.saturating_sub(120_000),
        "verified_at_ms": null,
        "next_due_ms": now.saturating_sub(60_000),
        "interval_ms": null,
        "command": [],
        "match_text": null,
        "matched_at_ms": null,
        "pid": null,
        "exit_code": null,
        "fire_count": 0,
        "missed_fires": 0,
        "last_fired_at_ms": null,
        "last_sequence": null,
        "last_delivery": null,
        "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null,
        "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: "stale-wait-turn".into(),
            prompt: "stale-wait-turn".into(),
            wake,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: "stale-wait-turn".into(),
            prompt: "stale-wait-turn".into(),
            registrations: vec!["completion-purged-timer-1".into()],
            cursor: 0,
            deadline: Some(now.saturating_sub(30_000)),
            reason: "waiting on old timer".into(),
            now: now.saturating_sub(110_000),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.clone(),
            prompt: "stale-wait-turn".into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: now.saturating_sub(100_000),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::FireWakes {
            now: now.saturating_sub(50_000),
        })
        .unwrap();
    let seq = store.agent_inbox(&room, &agent, 0).unwrap()[0].sequence;
    store
        .agent_lifecycle(Operation::Ack {
            room: room.clone(),
            agent: agent.clone(),
            sequence: seq,
            handled: false,
            now: now.saturating_sub(45_000),
            reader: None,
        })
        .unwrap();
    store.agent_ledger_sql_for_test("DELETE FROM agent_wakes WHERE id='purged-timer-1'");
    assert!(
        f.state
            .owned
            .session_snapshot(&room)
            .unwrap()
            .agent_is_waiting(&agent),
        "stale wait must initially mark agent waiting"
    );

    begin_task(&f, "cancel-turn-2274");
    let session = f.state.owned.session_store.get_session(&room).unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &agent,
            Some(PromptQueueItem::new(
                "cancel-turn-2274",
                &f.request.attachment_id,
                &agent,
                "Cancel stale waits",
                PromptStatus::Running,
            )),
        );
    let result = f
        .state
        .dispatch_agent_event_tool(
            &f.run,
            "chariox.events.cancel_wait",
            serde_json::json!({
                "work_id": "cancel-turn-2274",
                "origin_prompt_id": "cancel-turn-2274",
            }),
        )
        .await
        .unwrap();
    assert!(
        result.ok,
        "chariox.events.cancel_wait must close expired wait with purged watch: {:?}",
        result.payload
    );
    let cancelled_waits = result.payload["cancelled_waits"]
        .as_array()
        .expect("cancelled_waits array");
    assert!(
        cancelled_waits
            .iter()
            .any(|v| v.as_str() == Some("stale-wait-turn")),
        "expected stale-wait-turn in cancelled_waits, got {:?}",
        result.payload
    );
    let closed = store.agent_task("stale-wait-turn").unwrap().unwrap();
    assert_eq!(closed.state, ExecutionState::Done);
    assert!(closed.wait.is_none());
    assert!(
        !f.state
            .owned
            .session_snapshot(&room)
            .unwrap()
            .agent_is_waiting(&agent),
        "agent must no longer show waiting after cancel_wait"
    );
}

#[tokio::test]
async fn row_2274_runtime_sweep_closes_expired_watch_gone_wait_and_clears_waiting() {
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = f.request.session_id.clone();
    let agent = f.request.target_agent_id.clone().unwrap();
    let now = crate::session::unix_epoch_ms();
    begin_task(&f, "expired-sweep-turn");
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "purged-timer-2",
        "task_id": "expired-sweep-turn",
        "room_id": room,
        "agent_id": agent,
        "registration_id": "completion-purged-timer-2",
        "kind": "timer",
        "label": "expired timer",
        "detail": null,
        "state": "scheduled",
        "created_at_ms": now.saturating_sub(120_000),
        "verified_at_ms": null,
        "next_due_ms": now.saturating_sub(60_000),
        "interval_ms": null,
        "command": [],
        "match_text": null,
        "matched_at_ms": null,
        "pid": null,
        "exit_code": null,
        "fire_count": 0,
        "missed_fires": 0,
        "last_fired_at_ms": null,
        "last_sequence": null,
        "last_delivery": null,
        "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null,
        "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: "expired-sweep-turn".into(),
            prompt: "expired-sweep-turn".into(),
            wake,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: "expired-sweep-turn".into(),
            prompt: "expired-sweep-turn".into(),
            registrations: vec!["completion-purged-timer-2".into()],
            cursor: 0,
            deadline: Some(now.saturating_sub(30_000)),
            reason: "waiting on expired timer".into(),
            now: now.saturating_sub(110_000),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.clone(),
            prompt: "expired-sweep-turn".into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: now.saturating_sub(100_000),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::FireWakes {
            now: now.saturating_sub(50_000),
        })
        .unwrap();
    let seq = store.agent_inbox(&room, &agent, 0).unwrap()[0].sequence;
    store
        .agent_lifecycle(Operation::Ack {
            room: room.clone(),
            agent: agent.clone(),
            sequence: seq,
            handled: false,
            now: now.saturating_sub(45_000),
            reader: None,
        })
        .unwrap();
    store.agent_ledger_sql_for_test("DELETE FROM agent_wakes WHERE id='purged-timer-2'");
    assert!(
        f.state
            .owned
            .session_snapshot(&room)
            .unwrap()
            .agent_is_waiting(&agent),
        "expired wait must initially mark agent waiting"
    );

    f.state.sweep_agent_lifecycle().await.unwrap();

    let closed = store.agent_task("expired-sweep-turn").unwrap().unwrap();
    assert_eq!(closed.state, ExecutionState::Done, "{closed:?}");
    assert!(closed.wait.is_none());
    assert!(!closed.reason.is_empty());
    let projected = f
        .state
        .owned
        .session_projection
        .get(&room)
        .expect("sweep must refresh session_projection after closing expired wait");
    assert!(
        !projected.agent_is_waiting(&agent),
        "projected Room must no longer show agent waiting after sweep closes expired wait"
    );
}

#[tokio::test]
async fn exact_owner_task_cancellation_rejects_stale_revision_and_foreign_owner() {
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "protected-wait");
    assert!(cancel_request(
        &f,
        serde_json::json!({"CancelAgentWork":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "work_id": original.task_id, "revision": original.revision - 1,
        }})
    )
    .await
    .is_err());
    let request = LocalDaemonRequest::CancelAgentTask(crate::local::CancelAgentTaskRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        task_id: original.task_id.clone(),
        revision: original.revision,
    });
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "foreign-owner-cancel",
        None,
        None,
        &request,
    );
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    command.caller.user_id = Some("another-owner".into());
    assert!(f.router.dispatch(command, request).await.is_err());
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store
            .agent_tasks(Some(&original.room_id), Some(&original.agent_id))
            .unwrap(),
        vec![original]
    );
    assert_eq!(
        store
            .agent_wake("timer-protected-wait")
            .unwrap()
            .unwrap()
            .state,
        "scheduled"
    );
}

#[tokio::test]
async fn owner_cancellation_rejects_foreign_room_and_attachment() {
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "room-bound-wait");
    let (other_room, other_attachment) = {
        let mut app = f.app.lock().await;
        let (room, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "other-workspace",
                "other-worktree",
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                room.id(),
                "other-terminal",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (room, attachment)
    };
    for (room, attachment) in [
        (original.room_id.as_str(), other_attachment.id()),
        (other_room.id(), other_attachment.id()),
    ] {
        assert!(cancel_request(
            &f,
            serde_json::json!({"CancelAgentWake":{
                "session_id": room, "attachment_id": attachment, "wake_id": "timer-room-bound-wait",
            }})
        )
        .await
        .is_err());
        assert!(cancel_request(
            &f,
            serde_json::json!({"CancelAgentWork":{
                "session_id": room, "attachment_id": attachment, "work_id": original.task_id,
                "revision": original.revision,
            }})
        )
        .await
        .is_err());
    }
    assert_eq!(
        f.state
            .owned
            .durable_state_store
            .agent_tasks(Some(&original.room_id), Some(&original.agent_id))
            .unwrap(),
        vec![original]
    );
    assert_eq!(
        f.state
            .owned
            .durable_state_store
            .agent_wake("timer-room-bound-wait")
            .unwrap()
            .unwrap()
            .state,
        "scheduled"
    );
}

#[tokio::test]
async fn owner_timer_cancellation_after_unsubscribe_reaches_next_turn_once_as_a_notice() {
    let f = fixture_with_options(None, true);
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let store = &f.state.owned.durable_state_store;
    let session = f.state.owned.session_store.get_session(room).unwrap();
    let original_prompt = "unsubscribed-timer-turn";
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            agent,
            Some(PromptQueueItem::new(
                original_prompt,
                &f.request.attachment_id,
                agent,
                "Start a timer and withdraw its subscription",
                PromptStatus::Running,
            )),
        );
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: original_prompt.into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let timer = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox.events.timer",
            serde_json::json!({
                "work_id":original_prompt, "origin_prompt_id":original_prompt,
                "label":"Unsubscribed review timer", "delay_ms":3_600_000,
            }),
        )
        .await
        .unwrap()
        .payload;
    let wake_id = timer["wake_id"].as_str().unwrap();
    f.router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox.events.unsubscribe",
            serde_json::json!({
                "work_id":original_prompt, "origin_prompt_id":original_prompt,
                "registration_id":timer["registration_id"],
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        store.agent_wake(wake_id).unwrap().unwrap().state,
        "scheduled"
    );
    assert!(!store.agent_registrations(original_prompt).unwrap()[0].live);
    let request = serde_json::json!({"CancelAgentWake":{
        "session_id":room, "attachment_id":f.request.attachment_id, "wake_id":wake_id,
    }});
    let response = cancel_request(&f, request.clone()).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected timer cancellation")
    };
    assert_eq!(task.task_id, original_prompt);
    assert_eq!(
        task.state,
        ExecutionState::Working,
        "timer cancellation preserves the task"
    );
    assert_eq!(
        store.agent_wake(wake_id).unwrap().unwrap().state,
        "cancelled"
    );
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.into(),
            prompt: original_prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let next_prompt = "after-unsubscribed-timer-cancellation";
    assert_eq!(
        f.state
            .owned
            .prompt_state_owner
            .complete_active_prompt_if_matches(&session, agent, Some(original_prompt))
            .unwrap()
            .id(),
        original_prompt
    );
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            PromptQueueItem::new(
                next_prompt,
                &f.request.attachment_id,
                agent,
                "Read the timer cancellation outcome",
                PromptStatus::Queued,
            ),
            false,
            false,
        )
        .unwrap();
    assert_eq!(
        f.state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .unwrap()
            .id(),
        next_prompt
    );
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: next_prompt.into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    for _ in 0..2 {
        let inbox = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox.events.inbox",
                serde_json::json!({
                    "work_id":next_prompt, "origin_prompt_id":next_prompt, "after":0,
                }),
            )
            .await
            .unwrap()
            .payload;
        // Row 868: the person's cancel of a wait whose turn ended starts no turn of its own; the
        // agent's next turn reads it once, as the kernel's notice, not as a pending receipt.
        let receipts = inbox["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["source"]["id"] == wake_id && event["kind"] == "source_lost")
            .count();
        assert_eq!(receipts, 0, "no cancellation receipt waits to start a turn");
        let told = f
            .state
            .owned
            .operational_history_store
            .load_session_history_entries(room, Some(agent))
            .unwrap()
            .into_iter()
            .filter(|entry| {
                entry.kind == crate::history::SessionHistoryEntryKind::Notice
                    && entry
                        .text
                        .contains("The person cancelled your wait on `Unsubscribed review timer`")
            })
            .count();
        assert_eq!(
            told, 1,
            "next turn must read exactly one cancellation notice"
        );
        let notices = inbox["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["source"]["id"] == wake_id)
            .collect::<Vec<_>>();
        assert_eq!(notices.len(), 1, "{inbox}");
        assert_eq!(notices[0]["kind"], "work_cancelled");
        assert_eq!(
            notices[0]["payload"]["wait_work_id"], original_prompt,
            "the notice belongs to the cancelled wait's task"
        );
        // The agent reads work as `work_id`, never as `task_id` (row 816).
        assert!(notices[0]["payload"].get("task_id").is_none(), "{inbox}");
        let next_turn = f
            .state
            .owned
            .agent_task_context_hint(room, agent, next_prompt)
            .unwrap()
            .unwrap();
        assert_eq!(
            next_turn
                .matches("The person cancelled your wait on `Unsubscribed review timer`")
                .count(),
            1,
            "the agent's next turn carries the cancel once: {next_turn}"
        );
        cancel_request(&f, request.clone()).await.unwrap();
    }
}

#[tokio::test]
async fn owner_wait_cancellation_ends_the_wait_without_waking_the_agent_and_the_row_says_cancelled()
{
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "wait-to-end");
    let wait = original.wait.clone().expect("the task waits");
    f.state.owned.record_wait_started(&original);
    let row = || {
        let event = f
            .state
            .owned
            .operational_history_store
            .latest_transcript_by_merge_key_prefix(
                &original.room_id,
                &original.agent_id,
                &format!("wait:{}:", original.task_id),
            )
            .unwrap()
            .expect("the wait has a row");
        serde_json::from_str::<serde_json::Value>(&event.to_session_history_entry().unwrap().text)
            .unwrap()
    };
    assert_eq!(row()["status"], "running");
    assert_eq!(row()["work_id"], original.task_id.as_str());
    let waiting = |f: &Fixture| {
        f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_is_waiting(&original.agent_id)
    };
    assert!(waiting(&f), "the agent is waiting before the owner ends it");
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&original.room_id, &original.agent_id, 41)
        .unwrap();
    let request = serde_json::json!({"CancelAgentWait":{
        "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
        "work_id": original.task_id, "started_at_ms": wait.started_at_ms,
    }});
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } =
        cancel_request(&f, request.clone()).await.unwrap()
    else {
        panic!("expected the task projection")
    };
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    let done = row();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["woken_by"]["kind"], "cancelled");
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store
            .agent_wake("timer-wait-to-end")
            .unwrap()
            .unwrap()
            .state,
        "cancelled"
    );
    let inbox = store
        .agent_inbox(&original.room_id, &original.agent_id, 0)
        .unwrap();
    // Nothing wakes the agent: the one row is the notice its next turn carries.
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert_eq!(inbox[0].kind, "work_cancelled");
    assert_eq!(inbox[0].payload["wait_work_id"], original.task_id.as_str());
    assert!(store
        .agent_work_delivery_front(&original.room_id, &original.agent_id, None)
        .unwrap()
        .is_none());
    assert!(!waiting(&f), "the agent no longer has armed waits");
    assert!(
        !f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "cancelling a wait does not turn the waiting turn into unread completion"
    );
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&original.room_id, &original.agent_id, 42)
        .unwrap();
    assert!(
        f.state
            .owned
            .session_snapshot(&original.room_id)
            .unwrap()
            .agent_has_unread_output("local", &original.agent_id),
        "a later turn's output can become unread"
    );
    let error = cancel_request(&f, request).await.unwrap_err();
    assert!(error.to_string().contains("already ended"), "{error}");
}

#[tokio::test]
async fn waiting_projection_never_marks_a_waiting_turn_unread() {
    let f = fixture_with_options(None, true);
    let task = waiting_task(&f, "waiting-unread");
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&task.room_id, &task.agent_id, 41)
        .unwrap();
    let session = f.state.owned.session_snapshot(&task.room_id).unwrap();
    let agent = session
        .agents()
        .iter()
        .find(|a| a.id() == task.agent_id)
        .unwrap();
    let activity = crate::runtime::room_list_activity::room_list_agent_activity_summary(
        &session, agent, "local",
    );
    assert!(activity.waiting);
    assert!(
        !activity.unread_idle_output,
        "waiting replaces unread completion in the kernel"
    );
    let room =
        crate::runtime::room_list_activity::room_list_session_activity_summary(&session, "local");
    assert_eq!(room.unread_idle_agent_count, 0);
    assert!(!session.agent_has_unread_output("local", &task.agent_id));
}

// MP-08 / MP-09 / MP-10 / MP-11: repeated unconditional Stop is idempotent.
#[tokio::test]
async fn unconditional_stop_of_an_idle_agent_succeeds_with_or_without_room_tools() {
    for room_tools in [false, true] {
        let f = fixture_with_options(None, room_tools);
        for target in [None, f.request.target_agent_id.clone()] {
            for _ in 0..2 {
                let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
                    session_id: f.request.session_id.clone(),
                    attachment_id: f.request.attachment_id.clone(),
                    target_agent_id: target.clone(),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                });
                let command = crate::runtime::command::KernelCommand::from_local_request(
                    "stop-idle",
                    None,
                    None,
                    &request,
                );
                let response = f
                    .router
                    .dispatch(command, request)
                    .await
                    .expect("unconditional Stop of an idle agent must succeed");
                assert_eq!(
                    serde_json::to_value(response).unwrap(),
                    serde_json::json!({
                        "NothingToStop": {
                            "session_id": f.request.session_id,
                            "agent_id": f.request.target_agent_id,
                        }
                    })
                );
            }
        }
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: f.request.session_id.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: f.request.target_agent_id.clone(),
            expected_prompt_id: Some("already-finished-prompt".into()),
            expected_stop_ends: None,
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-exact-idle",
            None,
            None,
            &request,
        );
        assert!(matches!(
            f.router.dispatch(command, request).await,
            Err(DaemonError::NoActivePrompt { .. })
        ));
    }
}

#[tokio::test]
async fn idle_stop_still_rejects_an_invalid_attachment() {
    let f = fixture_with_options(None, true);
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: "missing-terminal".into(),
        target_agent_id: f.request.target_agent_id.clone(),
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-idle-invalid-attachment",
        None,
        None,
        &request,
    );
    assert!(f.router.dispatch(command, request).await.is_err());
}

// MP-08 / MP-09 / MP-10 / MP-11: idle success still requires the right Room.
#[tokio::test]
async fn idle_stop_rejects_an_agent_from_another_room() {
    let f = fixture_with_options(None, true);
    let worktree = crate::test_support::TestWorktree::new("stop-other-room");
    let (_, other_agent) = crate::app::KernelSessionService::new(&mut *f.app.lock().await)
        .create_session(worktree.session_request())
        .unwrap();
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: Some(other_agent.id().into()),
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-idle-wrong-room",
        None,
        None,
        &request,
    );
    assert!(matches!(f.router.dispatch(command, request).await,
        Err(DaemonError::AgentNotInSession { session_id, agent_id })
            if session_id == f.request.session_id && agent_id == other_agent.id()));
}

/// Parks a begun task on a delegate that is not a timer or watched process: a wait the fold of
/// row 470 leaves with its task.
fn delegate_waiting_task(f: &Fixture, prompt: &str) -> AgentTaskExecution {
    let store = &f.state.owned.durable_state_store;
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            id: format!("delegate-{prompt}"),
            kind: "delegate".into(),
            resource: Some(format!("child-{prompt}")),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Subscribe {
            task: prompt.into(),
            prompt: prompt.into(),
            registration: crate::durable_state::agent_lifecycle::Registration {
                id: format!("reg-{prompt}"),
                task_id: prompt.into(),
                source_id: format!("child-{prompt}"),
                obligation_id: Some(format!("delegate-{prompt}")),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: prompt.into(),
            prompt: prompt.into(),
            registrations: vec![format!("reg-{prompt}")],
            cursor: 0,
            deadline: Some(now + 3_600_000),
            reason: "Waiting for a helper".into(),
            now,
        })
        .unwrap();
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled task")
    };
    assert_eq!(task.state, ExecutionState::Waiting);
    task
}

/// The old premise of the exact-cancel test with a wait the fold does not touch: cancelling one
/// task cancels it and its timer only, and the other wait and the active prompt stay.
#[tokio::test]
async fn exact_owner_task_cancellation_preserves_a_wait_the_fold_leaves_alone() {
    let f = fixture_with_options(None, true);
    let other = delegate_waiting_task(&f, "helper-wait");
    let original = waiting_task(&f, "timer-wait");
    let store = &f.state.owned.durable_state_store;
    assert_eq!(
        store.agent_task(&other.task_id).unwrap().unwrap().state,
        ExecutionState::Waiting,
        "a delegate wait is not folded"
    );
    let response = cancel_request(
        &f,
        serde_json::json!({"CancelAgentWork":{
            "session_id": f.request.session_id, "attachment_id": f.request.attachment_id,
            "work_id": original.task_id, "revision": original.revision,
        }}),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected task cancellation")
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert_eq!(task.reason, "Stopped by you");
    assert_eq!(
        store.agent_wake("timer-timer-wait").unwrap().unwrap().state,
        "cancelled"
    );
    assert_eq!(store.agent_task(&other.task_id).unwrap().unwrap(), other);
}

/// Stop of an idle agent still ends every parked task when the waits do not fold: a timer wait
/// and a delegate wait are independent tasks, and one Stop cancels both and the timer.
#[tokio::test]
async fn stop_of_an_idle_agent_cancels_independent_parked_tasks_the_fold_leaves_alone() {
    let f = fixture_with_options(None, true);
    let helper = delegate_waiting_task(&f, "helper-wait-stop");
    let timer = waiting_task(&f, "timer-wait-stop");
    let store = &f.state.owned.durable_state_store;
    for task in [&helper, &timer] {
        assert_eq!(
            store.agent_task(&task.task_id).unwrap().unwrap().state,
            ExecutionState::Waiting,
            "{} is still its own wait",
            task.task_id
        );
    }
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: f.request.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: None,
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-independent-waiting",
        None,
        None,
        &request,
    );
    let response = f.router.dispatch(command, request).await.unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("expected task cancellation")
    };
    assert_eq!(task.state, ExecutionState::Cancelled);
    for original in [&helper, &timer] {
        let stopped = store.agent_task(&original.task_id).unwrap().unwrap();
        assert_eq!(
            stopped.state,
            ExecutionState::Cancelled,
            "{}",
            original.task_id
        );
        assert_eq!(stopped.reason, "Stopped by you", "{}", original.task_id);
    }
    assert_eq!(
        store
            .agent_wake("timer-timer-wait-stop")
            .unwrap()
            .unwrap()
            .state,
        "cancelled"
    );
}

/// An orchestrator that delegated work to a lane and ended its turn, retaining that work; with
/// `waiting`, it waits on the lane instead. The lane's task runs, and a successor stands ready.
/// With `other_room`, the lane was spawned into another Room (`agent spawn --room`) and keeps
/// the orchestrator as its parent there; it moves to that Room's root instead.
struct DelegatedLane {
    f: Fixture,
    _other_worktree: Option<crate::test_support::TestWorktree>,
    orchestrator: String,
    lane: String,
    lane_room: String,
    successor: Option<String>,
    orchestrator_task: AgentTaskExecution,
    lane_task: AgentTaskExecution,
}

async fn delegated_lane(waiting: bool, other_room: bool) -> DelegatedLane {
    let f = super::tests::fixture_with_run_profile(None, true, "claude", "claude");
    let room = f.request.session_id.clone();
    let orchestrator = f.request.target_agent_id.clone().unwrap();
    let owner = f
        .state
        .owned
        .session_store
        .get_session(&room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let other_worktree =
        other_room.then(|| crate::test_support::TestWorktree::new("delegated-lane-room"));
    let (lane, lane_room, successor, turn) = {
        let mut app = f.app.lock().await;
        let successor = (!other_room).then(|| {
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(&room, "dev-stub"))
                .unwrap()
                .id()
                .to_owned()
        });
        let lane_room = match &other_worktree {
            Some(worktree) => crate::app::KernelSessionService::new(&mut app)
                .create_session(worktree.session_request())
                .unwrap()
                .0
                .id()
                .to_owned(),
            None => room.clone(),
        };
        crate::test_support::admit_room_test_turn(&mut app, &room, &orchestrator);
        let turn = app
            .sessions()
            .get_session(&room)
            .unwrap()
            .active_prompt_for_agent(&orchestrator)
            .unwrap()
            .id()
            .to_owned();
        let request = crate::agent::CreateAgentRequest::new(&lane_room, "dev-stub")
            .with_parent_agent_id(&orchestrator);
        let lane = if other_room {
            drop(app);
            f.state.owned.spawn_agent(request).unwrap()
        } else {
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(request)
                .unwrap()
        };
        (lane.id().to_owned(), lane_room, successor, turn)
    };
    let store = &f.state.owned.durable_state_store;
    let delegated = store
        .agent_tasks(Some(&room), Some(&orchestrator))
        .unwrap()
        .into_iter()
        .find(|t| t.prompt_id == turn)
        .expect("spawning registered the delegate on the orchestrator's turn");
    let Outcome::Task(lane_task) = store
        .agent_lifecycle(Operation::Begin {
            owner,
            room: lane_room.clone(),
            agent: lane.clone(),
            prompt: "lane-work".into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("lane task missing")
    };
    let (parent_task, child_task) = (delegated.task_id.clone(), lane_task.task_id.clone());
    store
        .agent_lifecycle(if other_room {
            Operation::BindCrossRoomDelegate {
                parent_task,
                child_task,
            }
        } else {
            Operation::BindDelegate {
                parent_task,
                child_task,
            }
        })
        .unwrap();
    if waiting {
        let now = crate::session::unix_epoch_ms();
        let obligation = delegated
            .obligations
            .iter()
            .find(|o| o.kind == "delegate" && o.resource_id.as_deref() == Some(lane.as_str()))
            .unwrap()
            .id
            .clone();
        store
            .agent_lifecycle(Operation::Subscribe {
                task: delegated.task_id.clone(),
                prompt: turn.clone(),
                registration: crate::durable_state::agent_lifecycle::Registration {
                    id: "reg-lane".into(),
                    task_id: delegated.task_id.clone(),
                    source_id: lane_task.task_id.clone(),
                    obligation_id: Some(obligation),
                    source_cursor: 0,
                    live: true,
                    peer: false,
                },
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Yield {
                task: delegated.task_id.clone(),
                prompt: turn.clone(),
                registrations: vec!["reg-lane".into()],
                cursor: 0,
                deadline: Some(now + 3_600_000),
                reason: "Waiting for the lane".into(),
                now,
            })
            .unwrap();
    }
    f.state
        .owned
        .complete_local_prompt_without_advance(&room, &orchestrator, Some(f.run.id()))
        .unwrap();
    let Outcome::Settled {
        task: orchestrator_task,
        ..
    } = store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: orchestrator.clone(),
            prompt: turn,
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("orchestrator settle missing")
    };
    assert_eq!(
        orchestrator_task.state,
        if waiting {
            ExecutionState::Waiting
        } else {
            ExecutionState::Done
        }
    );
    assert!(
        orchestrator_task
            .obligations
            .iter()
            .any(|o| o.kind == "delegate" && o.status == "open"),
        "the orchestrator holds its lane's work: {:?}",
        orchestrator_task.obligations
    );
    DelegatedLane {
        f,
        _other_worktree: other_worktree,
        orchestrator,
        lane,
        lane_room,
        successor,
        orchestrator_task,
        lane_task,
    }
}

impl DelegatedLane {
    /// The owner moves the lane under the successor, as when an orchestrator retires, or to the
    /// root of the lane's Room when it was spawned into another Room.
    async fn move_lane(&self) {
        self.f
            .state
            .set_agent_parent(
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                crate::local::SetAgentParentRequest {
                    session_id: self.lane_room.clone(),
                    agent_id: self.lane.clone(),
                    parent_agent_id: self.successor.clone(),
                },
            )
            .await
            .unwrap();
    }

    fn assert_lane_untouched(&self) {
        let store = &self.f.state.owned.durable_state_store;
        let lane_after = store.agent_task(&self.lane_task.task_id).unwrap().unwrap();
        assert_eq!(
            lane_after.state, self.lane_task.state,
            "the moved lane's work belongs to its new parent and keeps running"
        );
        assert_eq!(
            self.f
                .state
                .owned
                .agent_store
                .get_agent(&self.lane)
                .unwrap()
                .parent_agent_id(),
            self.successor.as_deref()
        );
    }
}

/// Row 816: the owner moves an orchestrator's lane under its successor. The old orchestrator's
/// claim on the lane ends with the move, so it keeps nothing open for an agent it no longer
/// controls, and a wait on the lane ends then too.
#[tokio::test]
async fn moving_a_delegate_ends_its_old_parents_claim_on_it() {
    for (waiting, other_room) in [(false, false), (true, false), (false, true)] {
        let t = delegated_lane(waiting, other_room).await;
        t.move_lane().await;
        let store = &t.f.state.owned.durable_state_store;
        let after = store
            .agent_task(&t.orchestrator_task.task_id)
            .unwrap()
            .unwrap();
        assert!(
            after.obligations.iter().all(|o| o.status != "open"),
            "waiting={waiting} other_room={other_room}: the old parent keeps no claim on the moved lane: {:?}",
            after.obligations
        );
        assert!(
            !t.f.state
                .owned
                .agent_task_resources_unsettled(&after)
                .unwrap(),
            "waiting={waiting} other_room={other_room}: nothing keeps the old parent from being idle"
        );
        if waiting {
            assert!(!store.agent_registration("reg-lane").unwrap().unwrap().live);
            assert!(
                store
                    .agent_inbox(&after.room_id, &t.orchestrator, 0)
                    .unwrap()
                    .iter()
                    .any(|event| event.kind == "source_lost"),
                "the wait on the moved lane ends with the move"
            );
        }
        t.assert_lane_untouched();
    }
}

/// Row 816: the owner moved an orchestrator's lane under its successor and then stopped the
/// retired orchestrator. Stop ends the orchestrator's task, and the lane keeps its work under its
/// new parent.
#[tokio::test]
async fn stop_ends_the_task_of_an_agent_whose_delegate_moved_to_another_parent() {
    let t = delegated_lane(false, false).await;
    t.move_lane().await;
    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: t.f.request.session_id.clone(),
        attachment_id: t.f.request.attachment_id.clone(),
        target_agent_id: Some(t.orchestrator.clone()),
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-retired-orchestrator",
        None,
        None,
        &request,
    );
    let response = t.f.router.dispatch(command, request).await;
    assert!(
        matches!(
            response,
            Ok(LocalDaemonResponse::AgentTaskUpdated { .. })
                | Ok(LocalDaemonResponse::NothingToStop { .. })
        ),
        "the owner's Stop of the retired orchestrator must succeed: {response:?}"
    );
    let stopped =
        t.f.state
            .owned
            .durable_state_store
            .agent_task(&t.orchestrator_task.task_id)
            .unwrap()
            .unwrap();
    assert!(
        stopped.obligations.iter().all(|o| o.status != "open"),
        "no claim on the moved lane remains: {:?}",
        stopped.obligations
    );
    t.assert_lane_untouched();
}

/// Row 816: the owner moves a lane after the kernel published it and before the spawn receipt
/// named it, in the order a spawn and a concurrent move can interleave. The move found no claim
/// to end yet; the receipt finds the move's record and ends the old parent's claim itself. With
/// `back`, the owner moves the lane away and back to its parent first: that ended the spawn's
/// delegation too. With `failed_write`, the receipt's write fails: Stop on the old parent then
/// finds no accepted claim on the moved lane and succeeds.
async fn spawn_receipt_after_moves(back: bool, failed_write: bool) {
    let f = super::tests::fixture_with_run_profile(None, true, "claude", "claude");
    let room = f.request.session_id.clone();
    let orchestrator = f.request.target_agent_id.clone().unwrap();
    let successor = {
        let mut app = f.app.lock().await;
        let successor = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(&room, "dev-stub"))
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, &room, &orchestrator);
        successor.id().to_owned()
    };
    // The spawn's steps up to publication: its intent names no agent yet.
    let obligation = f
        .state
        .owned
        .register_room_dispatch_obligation(&orchestrator, "delegate", None)
        .unwrap();
    assert!(obligation.is_some());
    let lane = {
        let mut sessions = f.state.owned.session_store.write();
        f.state
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&room, "dev-stub")
                    .with_parent_agent_id(&orchestrator),
                &mut sessions,
            )
            .unwrap()
    };
    // The owner moves the published lane before its receipt.
    let mut parents = vec![successor.clone()];
    if back {
        parents.push(orchestrator.clone());
    }
    for parent in parents {
        f.state
            .set_agent_parent(
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                crate::local::SetAgentParentRequest {
                    session_id: room.clone(),
                    agent_id: lane.id().to_owned(),
                    parent_agent_id: Some(parent),
                },
            )
            .await
            .unwrap();
    }
    // The spawn's receipt.
    let store = &f.state.owned.durable_state_store;
    if failed_write {
        store.agent_ledger_sql_for_test(
            "CREATE TRIGGER fail_spawn_release BEFORE UPDATE ON agent_registrations
             BEGIN SELECT RAISE(FAIL, 'injected receipt failure'); END;",
        );
    }
    let received = crate::runtime::room_dispatch_registration::spawn_receipt(
        store,
        obligation.as_deref(),
        &lane,
    );
    if failed_write {
        assert!(received.is_err(), "the injected failure reaches the spawn");
        store.agent_ledger_sql_for_test("DROP TRIGGER fail_spawn_release;");
        let task = store
            .agent_tasks(Some(&room), Some(&orchestrator))
            .unwrap()
            .into_iter()
            .find(|t| {
                t.obligations
                    .iter()
                    .any(|o| Some(&o.id) == obligation.as_ref())
            })
            .unwrap();
        let accepted: Vec<_> = task
            .obligations
            .iter()
            .filter(|o| o.status == "open" && o.dispatch_state == "accepted")
            .collect();
        assert!(
            accepted.is_empty(),
            "back={back}: no accepted claim on the moved lane outlives the failed receipt: {accepted:?}"
        );
        // Stop on the old parent: its task ends with the resources it claims.
        let Outcome::Task(cancelled) = store
            .agent_lifecycle(Operation::CancelTask {
                task: task.task_id.clone(),
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                revision: task.revision,
            })
            .unwrap()
        else {
            panic!("cancelled")
        };
        let stopped = f.state.cancel_agent_task_resources(&cancelled).await;
        assert!(
            stopped.is_ok(),
            "back={back}: Stop on the old parent succeeds after the failed receipt: {stopped:?}"
        );
    } else {
        received.unwrap();
    }
    let open: Vec<_> = f
        .state
        .owned
        .durable_state_store
        .agent_tasks(Some(&room), Some(&orchestrator))
        .unwrap()
        .into_iter()
        .flat_map(|t| t.obligations)
        .filter(|o| {
            o.kind == "delegate"
                && o.status == "open"
                && o.resource_id.as_deref() == Some(lane.id())
        })
        .collect();
    assert!(
        open.is_empty(),
        "back={back}: the old parent keeps no claim on the lane moved before its receipt: {open:?}"
    );
}

#[tokio::test]
async fn spawn_receipt_after_moves_cases() {
    {
        eprintln!("case: a_spawn_receipt_after_the_lane_moved_ends_the_old_parents_claim");
        spawn_receipt_after_moves(false, false).await;
        // Review P2 on #1870: a lane moved away and back before its spawn receipt.
    }
    {
        eprintln!("case: a_spawn_receipt_after_the_lane_moved_away_and_back_ends_the_spawn_claim");
        spawn_receipt_after_moves(true, false).await;
        // Review P1 on #1870: the receipt accepts and ends the moved lane's claim in one write, so a
        // failed write leaves no accepted claim behind for Stop on the old parent to trip over.
    }
    {
        eprintln!(
            "case: a_failed_spawn_receipt_after_the_lane_moved_leaves_stop_no_accepted_claim"
        );
        spawn_receipt_after_moves(false, true).await;
    }
}

// Review P1 on #1870: the old parent's claim survives a move whose release write failed; the
// owner's retry of the same move ends it and the wait on the lane.
#[tokio::test]
async fn a_move_retried_after_its_release_failed_ends_the_old_parents_claim() {
    let t = delegated_lane(true, false).await;
    let store = &t.f.state.owned.durable_state_store;
    store.agent_ledger_sql_for_test(
        "CREATE TRIGGER fail_move_release BEFORE UPDATE ON agent_registrations
         BEGIN SELECT RAISE(FAIL, 'injected release failure'); END;",
    );
    let failed =
        t.f.state
            .set_agent_parent(
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                crate::local::SetAgentParentRequest {
                    session_id: t.lane_room.clone(),
                    agent_id: t.lane.clone(),
                    parent_agent_id: t.successor.clone(),
                },
            )
            .await;
    assert!(failed.is_err(), "the release write fails once");
    store.agent_ledger_sql_for_test("DROP TRIGGER fail_move_release;");
    t.move_lane().await;
    let after = store
        .agent_task(&t.orchestrator_task.task_id)
        .unwrap()
        .unwrap();
    assert!(
        after.obligations.iter().all(|o| o.status != "open"),
        "the retried move ends the old parent's claim: {:?}",
        after.obligations
    );
    assert!(!store.agent_registration("reg-lane").unwrap().unwrap().live);
    assert!(
        store
            .agent_inbox(&after.room_id, &t.orchestrator, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "source_lost"),
        "the wait on the moved lane ends with the retried move"
    );
    t.assert_lane_untouched();
}

/// Row 868: a Stop carries what the person approved it to end. A list that changed since, or a
/// turn that started when the person stopped only waits, cancels nothing and answers with the
/// current list; the list as it is now stops the agent.
#[tokio::test]
async fn a_stop_past_its_approved_scope_cancels_nothing_and_names_the_current_list() {
    use crate::runtime::projection::{AgentStopTarget, AgentStopTargetKind};
    let f = fixture_with_options(None, true);
    let original = waiting_task(&f, "scoped-wait");
    let stop = |expected_stop_ends: Vec<AgentStopTarget>| {
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: f.request.session_id.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: Some(original.agent_id.clone()),
            expected_prompt_id: None,
            expected_stop_ends: Some(expected_stop_ends),
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-scoped",
            None,
            None,
            &request,
        );
        f.router.dispatch(command, request)
    };
    let wake_state = || {
        f.state
            .owned
            .durable_state_store
            .agent_wake("timer-scoped-wait")
            .unwrap()
            .unwrap()
            .state
    };

    let stale = vec![AgentStopTarget {
        kind: AgentStopTargetKind::Timer,
        label: "an earlier wait".into(),
    }];
    let LocalDaemonResponse::StopScopeChanged {
        stop_ends,
        active_prompt_id,
        ..
    } = stop(stale).await.unwrap()
    else {
        panic!("a changed list is refused")
    };
    assert!(
        stop_ends.contains(&AgentStopTarget {
            kind: AgentStopTargetKind::Timer,
            label: "wait for review".into(),
        }),
        "{stop_ends:?}"
    );
    assert_eq!(active_prompt_id, None);
    assert_eq!(
        wake_state(),
        "scheduled",
        "the refused Stop cancelled nothing"
    );

    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &original.agent_id,
            Some(PromptQueueItem::new(
                "a-new-turn",
                &f.request.attachment_id,
                &original.agent_id,
                "Keep working",
                PromptStatus::Running,
            )),
        );
    let LocalDaemonResponse::StopScopeChanged {
        active_prompt_id, ..
    } = stop(stop_ends.clone()).await.unwrap()
    else {
        panic!("a turn that started after a waits-only approval is refused")
    };
    assert_eq!(active_prompt_id.as_deref(), Some("a-new-turn"));
    assert_eq!(
        wake_state(),
        "scheduled",
        "the refused Stop cancelled nothing"
    );
    f.state
        .owned
        .prompt_state_owner
        .complete_active_prompt_if_matches(&session, &original.agent_id, Some("a-new-turn"))
        .expect("the new turn ends");

    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = stop(stop_ends).await.unwrap() else {
        panic!("the approved list as it is now stops the agent")
    };
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert_eq!(wake_state(), "cancelled");
}

/// Row 868: a Stop is checked against the list its requester is shown. A requester who may not see
/// one of the agent's sub-agents approves the items it sees; a refusal lists those alone. The
/// owner's own Stop still compares against everything the owner sees.
#[tokio::test]
async fn a_stop_is_checked_against_and_refused_with_the_list_its_requester_sees() {
    use crate::runtime::projection::{AgentStopTarget, AgentStopTargetKind};
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let prompt = "delegate-and-timer";
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            now,
        })
        .unwrap();
    // A sub-agent the store no longer holds: only its owner reads it as the agent's work.
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            id: "delegate-hidden".into(),
            kind: "delegate".into(),
            resource: Some("hidden-child".into()),
            now,
        })
        .unwrap();
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "timer-review", "task_id": prompt, "room_id": room, "agent_id": agent,
        "registration_id": "completion-timer-review", "kind": "timer", "label": "review",
        "state": "scheduled", "created_at_ms": now, "verified_at_ms": null,
        "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
        "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: prompt.into(),
            prompt: prompt.into(),
            wake,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: prompt.into(),
            prompt: prompt.into(),
            registrations: vec!["completion-timer-review".into()],
            cursor: 0,
            deadline: Some(now + 3_600_000),
            reason: "Waiting for the review".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    let timer = AgentStopTarget {
        kind: AgentStopTargetKind::Timer,
        label: "review".into(),
    };
    let hidden = AgentStopTarget {
        kind: AgentStopTargetKind::SubAgent,
        label: "task hidden-child".into(),
    };
    let check = |requester: &str, expected: Vec<AgentStopTarget>| {
        let request = CancelActivePromptRequest {
            session_id: room.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: Some(agent.into()),
            expected_prompt_id: None,
            expected_stop_ends: Some(expected),
        };
        f.state
            .changed_stop_scope(&request, agent, requester)
            .unwrap()
    };

    assert!(
        check("collaborator", vec![timer.clone()]).is_none(),
        "the items the requester sees are what its Stop approved"
    );
    let Some(LocalDaemonResponse::StopScopeChanged { stop_ends, .. }) =
        check("collaborator", Vec::new())
    else {
        panic!("a list missing an item the requester sees is refused")
    };
    assert_eq!(
        stop_ends,
        vec![timer.clone()],
        "the refusal names nothing the requester may not see"
    );
    let Some(LocalDaemonResponse::StopScopeChanged { stop_ends, .. }) =
        check("local", vec![timer.clone()])
    else {
        panic!("the owner's Stop still counts the sub-agent the owner sees")
    };
    assert_eq!(stop_ends.len(), 2);
    assert!(stop_ends.contains(&hidden) && stop_ends.contains(&timer));
}

/// Row 868: the Stop list's order moves as the agent's tasks progress, so a Stop carrying the same
/// items in another order stops the agent; one missing an item that is now there cancels nothing.
#[tokio::test]
async fn a_stop_with_the_approved_items_in_another_order_stops_the_agent() {
    use crate::runtime::projection::{AgentStopTarget, AgentStopTargetKind};
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let prompt = "two-waits";
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(f.run.id().into()),
            now,
        })
        .unwrap();
    let mut registrations = Vec::new();
    for (at, label) in [(now, "first wait"), (now + 1, "second wait")] {
        let id = format!("timer-{}", label.replace(' ', "-"));
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": id, "task_id": prompt, "room_id": room, "agent_id": agent,
            "registration_id": format!("completion-{id}"), "kind": "timer", "label": label,
            "state": "scheduled", "created_at_ms": at, "verified_at_ms": null,
            "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: prompt.into(),
                prompt: prompt.into(),
                wake,
            })
            .unwrap();
        registrations.push(format!("completion-{id}"));
    }
    store
        .agent_lifecycle(Operation::Yield {
            task: prompt.into(),
            prompt: prompt.into(),
            registrations,
            cursor: 0,
            deadline: Some(now + 3_600_000),
            reason: "Waiting for both".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    let stop = |expected_stop_ends: Vec<AgentStopTarget>| {
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: room.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: Some(agent.into()),
            expected_prompt_id: None,
            expected_stop_ends: Some(expected_stop_ends),
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-reordered",
            None,
            None,
            &request,
        );
        f.router.dispatch(command, request)
    };
    let timer = |label: &str| AgentStopTarget {
        kind: AgentStopTargetKind::Timer,
        label: label.into(),
    };
    let live = |id: &str| store.agent_wake(id).unwrap().unwrap().state == "scheduled";

    let LocalDaemonResponse::StopScopeChanged { stop_ends, .. } =
        stop(vec![timer("second wait")]).await.unwrap()
    else {
        panic!("a list missing an item the Stop now ends is refused")
    };
    assert_eq!(stop_ends, vec![timer("first wait"), timer("second wait")]);
    assert!(live("timer-first-wait") && live("timer-second-wait"));
    let LocalDaemonResponse::StopScopeChanged { .. } = stop(vec![
        timer("second wait"),
        timer("first wait"),
        timer("first wait"),
    ])
    .await
    .unwrap() else {
        panic!("a list with an item the Stop no longer ends is refused")
    };
    assert!(live("timer-first-wait") && live("timer-second-wait"));

    let response = stop(vec![timer("second wait"), timer("first wait")])
        .await
        .unwrap();
    let LocalDaemonResponse::AgentTaskUpdated { task, .. } = response else {
        panic!("the approved items in another order stop the agent: {response:?}")
    };
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert!(!live("timer-first-wait") && !live("timer-second-wait"));
}

/// Row 868 (LC6): an earlier turn parked a watched command and ended; a later turn is working.
/// The person stops that turn and confirms the list "These will stop too" naming the command:
/// the turn and the command's parked task both end. A Stop of the turn alone ends only the turn.
#[tokio::test]
async fn a_turn_stop_with_the_approved_list_ends_the_earlier_parked_waits_too() {
    use crate::runtime::projection::{AgentStopTarget, AgentStopTargetKind};
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.clone().unwrap();
    begin_task(&f, "turn-1");
    let parked = park_task_on_process(&f, "turn-1");
    let session = f.state.owned.session_store.get_session(room).unwrap();
    let start_turn = |prompt: &str| {
        begin_task(&f, prompt);
        f.state
            .owned
            .prompt_state_owner
            .submit_prepared_prompt_with_queue_policy(
                &session,
                PromptQueueItem::new(
                    prompt,
                    &f.request.attachment_id,
                    &agent,
                    "Keep working",
                    PromptStatus::Queued,
                ),
                false,
                false,
            )
            .unwrap();
    };
    let stop = |prompt: &str, expected_stop_ends: Option<Vec<AgentStopTarget>>| {
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: room.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: Some(agent.clone()),
            expected_prompt_id: Some(prompt.into()),
            expected_stop_ends,
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-turn",
            None,
            None,
            &request,
        );
        f.router.dispatch(command, request)
    };
    let command_live = || {
        matches!(
            store
                .agent_wake("process-turn-1")
                .unwrap()
                .unwrap()
                .state
                .as_str(),
            "scheduled" | "starting" | "running"
        )
    };
    let stop_ends = || {
        crate::runtime::projection::stop_ends(
            &agent,
            &crate::runtime::projection::YieldedSources::of_room(
                store,
                room,
                &f.state.owned.agent_store.get_session_sub_agents(room),
            ),
            &crate::runtime::projection::SourceLabels::of_session(&session),
            |_| true,
        )
    };
    let build = AgentStopTarget {
        kind: AgentStopTargetKind::Command,
        label: "cargo build".into(),
    };
    assert!(command_live());
    assert_eq!(stop_ends(), vec![build.clone()]);

    start_turn("turn-2");
    let response = stop("turn-2", None).await.unwrap();
    assert!(
        matches!(response, LocalDaemonResponse::PromptCancelled { .. }),
        "{response:?}"
    );
    assert!(
        command_live(),
        "a Stop of the turn alone ends only the turn"
    );
    assert_eq!(
        store.agent_task(&parked.task_id).unwrap().unwrap().state,
        ExecutionState::Waiting
    );
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &agent);

    start_turn("turn-3");
    // Row 3040: hold the provider run's lane permit so the background prompt abort cannot settle
    // `turn-3` before we verify that ending the approved parked list left `turn-3` Working.
    let abort_hold = f
        .state
        .provider_runtime_lanes_for_test()
        .acquire(f.run.id())
        .await;
    let response = stop("turn-3", Some(vec![build])).await.unwrap();
    assert!(
        matches!(response, LocalDaemonResponse::PromptCancelled { .. }),
        "{response:?}"
    );
    assert!(!command_live(), "the approved command ends with the turn");
    assert_eq!(
        store.agent_task(&parked.task_id).unwrap().unwrap().state,
        ExecutionState::Cancelled
    );
    // The turn's own task is the turn's abort to settle, never cancelled beside it.
    assert_eq!(
        store
            .agent_turn_task(room, &agent, "turn-3")
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Working
    );
    assert!(stop_ends().is_empty(), "{:?}", stop_ends());

    // Release the abort lane and wait for turn-3's own background stop to settle cleanly.
    drop(abort_hold);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let prompt_cleared = f
            .state
            .owned
            .session_store
            .get_session(room)
            .unwrap()
            .active_prompt_for_agent(&agent)
            .is_none();
        let turn_settled = store
            .agent_turn_task(room, &agent, "turn-3")
            .unwrap()
            .unwrap()
            .state
            == ExecutionState::Cancelled;
        if prompt_cleared && turn_settled {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "turn-3 stop did not finish in time (prompt_cleared={prompt_cleared}, state={:?})",
            store.agent_turn_task(room, &agent, "turn-3").unwrap()
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        f.state
            .owned
            .session_store
            .get_session(room)
            .unwrap()
            .active_prompt_for_agent(&agent)
            .is_none(),
        "turn-3 active prompt must be cleared once its stop finishes"
    );
    assert_eq!(
        store
            .agent_turn_task(room, &agent, "turn-3")
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Cancelled,
        "turn-3 task must settle Cancelled when its abort completes"
    );
}

/// Row 868 (LC6): the person stops a turn with the list "These will stop too", and one listed
/// task's work cannot be ended (its watched process is gone). The provider still gets the turn's
/// abort, the other listed work still ends, and the Stop's answer says what is still running.
#[tokio::test]
async fn a_turn_stop_whose_listed_work_fails_to_end_still_aborts_the_turn() {
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.clone().unwrap();
    let run = f.run.id().to_string();
    begin_task(&f, "turn-0");
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.clone(),
            prompt: "turn-0".into(),
            run: Some(run.clone()),
            id: "process-gone".into(),
            kind: "process".into(),
            resource: Some("process-gone".into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    begin_task(&f, "turn-1");
    let parked = park_task_on_process(&f, "turn-1");
    let session = f.state.owned.session_store.get_session(room).unwrap();
    begin_task(&f, "turn-2");
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            PromptQueueItem::new(
                "turn-2",
                &f.request.attachment_id,
                &agent,
                "Keep working",
                PromptStatus::Queued,
            ),
            false,
            false,
        )
        .unwrap();
    let listed = crate::runtime::projection::stop_ends(
        &agent,
        &crate::runtime::projection::YieldedSources::of_room(
            store,
            room,
            &f.state.owned.agent_store.get_session_sub_agents(room),
        ),
        &crate::runtime::projection::SourceLabels::of_session(&session),
        |_| true,
    );
    assert!(!listed.is_empty());
    let aborts = || {
        f.state
            .owned
            .terminal_stream
            .input_records()
            .iter()
            .filter(|record| record.provider_run_id == run)
            .count()
    };
    let before = aborts();

    let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
        session_id: room.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: Some(agent.clone()),
        expected_prompt_id: Some("turn-2".into()),
        expected_stop_ends: Some(listed),
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "stop-turn",
        None,
        None,
        &request,
    );
    let answer = f.router.dispatch(command, request).await;

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while aborts() == before {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the provider gets the turn's abort");
    let answer = answer
        .expect_err("the Stop says what it could not end")
        .to_string();
    assert!(
        answer.contains("The turn stopped, but some of the work listed with it is still running"),
        "{answer}"
    );
    assert!(
        !matches!(
            store
                .agent_wake("process-turn-1")
                .unwrap()
                .unwrap()
                .state
                .as_str(),
            "scheduled" | "starting" | "running"
        ),
        "the other listed work still ends"
    );
    assert_eq!(
        store.agent_task(&parked.task_id).unwrap().unwrap().state,
        ExecutionState::Cancelled
    );
}

#[tokio::test]
async fn row3046_cancel_owner_agent_wait_stops_three_waits_quietly_with_one_notice() {
    let f = fixture_with_options(None, true);
    let prompt = "row3046-three-waits";
    begin_task(&f, prompt);
    let store = &f.state.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let specs = [
        ("timer-row3046-1", "check deploy"),
        ("timer-row3046-2", "check logs"),
        ("timer-row3046-3", "check metrics"),
    ];
    let mut reg_ids = Vec::new();
    for (i, (id, label)) in specs.iter().enumerate() {
        let reg_id = format!("completion-{id}");
        reg_ids.push(reg_id.clone());
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": id, "task_id": prompt, "room_id": room, "agent_id": agent,
            "registration_id": reg_id, "kind": "timer", "label": label,
            "state": "scheduled", "created_at_ms": now, "verified_at_ms": now,
            "next_due_ms": now + (i as u64 + 1) * 60_000, "interval_ms": null, "command": [],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "summary": "", "detail": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::ArmWake {
                task: prompt.into(),
                prompt: prompt.into(),
                wake: Box::new(wake),
            })
            .unwrap();
    }
    let parked = settle_on(&f, prompt, reg_ids);
    let started_at_ms = parked.wait.as_ref().unwrap().started_at_ms;

    cancel_request(
        &f,
        serde_json::json!({"CancelAgentWait":{
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "work_id": parked.task_id,
            "started_at_ms": started_at_ms,
        }}),
    )
    .await
    .unwrap();

    let after = store.agent_task(&parked.task_id).unwrap().unwrap();
    assert_eq!(after.state, ExecutionState::Done);
    assert!(after.wait.is_none());
    for (id, _) in specs {
        assert_eq!(
            store.agent_wake(id).unwrap().unwrap().state,
            "cancelled",
            "each of the 3 wakes must be cancelled"
        );
    }
    let inbox = store.agent_inbox(room, agent, 0).unwrap();
    assert!(
        inbox
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "must not leave pending source_lost receipts that would start a paid wake turn: {inbox:?}"
    );
    let cancelled_notices: Vec<_> = inbox
        .iter()
        .filter(|e| e.kind == "work_cancelled")
        .collect();
    assert_eq!(
        cancelled_notices.len(),
        1,
        "stopping 3 waits in one click must deliver ONE combined notice, not 3: {cancelled_notices:?}"
    );
    let msg = cancelled_notices[0]
        .payload
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    for (_, label) in specs {
        assert!(
            msg.contains(label),
            "combined cancel notice must mention `{label}`: {msg}"
        );
    }
}

#[tokio::test]
async fn row3046_mcp_cancel_wait_keeps_goal_wait_stops_normal_timers_with_one_combined_notice() {
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = f.request.session_id.clone();
    let agent = f.request.target_agent_id.clone().unwrap();
    let now = crate::session::unix_epoch_ms();

    let arm_timer = |task: &str, id: &str, label: &str, delay_ms: u64| {
        let reg_id = format!("completion-{id}");
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": id, "task_id": task, "room_id": room, "agent_id": agent,
            "registration_id": reg_id, "kind": "timer", "label": label,
            "state": "scheduled", "created_at_ms": now, "verified_at_ms": now,
            "next_due_ms": now + delay_ms, "interval_ms": null, "command": [],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "summary": "", "detail": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::ArmWake {
                task: task.into(),
                prompt: task.into(),
                wake: Box::new(wake),
            })
            .unwrap();
        reg_id
    };

    // 1) Waiting goal task with 1 goal timer.
    let goal_prompt = "row3046-goal-turn";
    begin_task(&f, goal_prompt);
    store
        .agent_lifecycle(Operation::StartGoal {
            task: goal_prompt.into(),
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            objective: "Keep goal wait running".into(),
            minutes: 10,
            now,
        })
        .unwrap();
    let goal_reg = arm_timer(
        goal_prompt,
        "goal-timer-row3046",
        "Goal checkpoint timer",
        120_000,
    );
    store
        .agent_lifecycle(Operation::Yield {
            task: goal_prompt.into(),
            prompt: goal_prompt.into(),
            registrations: vec![goal_reg.clone()],
            cursor: 0,
            deadline: Some(now + 120_000),
            reason: "Waiting on goal timer".into(),
            now,
        })
        .unwrap();
    let Outcome::Settled {
        task: goal_settled, ..
    } = store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.clone(),
            prompt: goal_prompt.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled goal task");
    };
    let check = goal_settled
        .pending_prompt_id
        .expect("goal completion check");
    begin_task(&f, &check);
    store
        .agent_lifecycle(Operation::EvaluateGoal {
            task: goal_prompt.into(),
            prompt: check,
            result: serde_json::json!({
                "status": "waiting",
                "reason": "Waiting on goal timer",
                "registration_ids": [goal_reg],
                "deadline_ms": now + 120_000,
            })
            .to_string(),
            now: now + 1,
        })
        .unwrap();
    assert_eq!(
        store.agent_task(goal_prompt).unwrap().unwrap().state,
        ExecutionState::Waiting
    );

    // 2) Waiting normal task with 2 normal timers.
    let normal_prompt = "row3046-normal-turn";
    begin_task(&f, normal_prompt);
    let r1 = arm_timer(normal_prompt, "mcp-mix-a", "Mcp mix A", 600_000);
    let r2 = arm_timer(normal_prompt, "mcp-mix-b", "Mcp mix B", 600_000);
    let _ = settle_on(&f, normal_prompt, vec![r1, r2]);

    // 3) Mid-turn agent calls `chariox.events.cancel_wait`.
    let cancel_turn = "row3046-cancel-turn";
    begin_task(&f, cancel_turn);
    let session = f.state.owned.session_store.get_session(&room).unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &agent,
            Some(PromptQueueItem::new(
                cancel_turn,
                &f.request.attachment_id,
                &agent,
                "Cancel normal waits",
                PromptStatus::Running,
            )),
        );
    let result = f
        .state
        .dispatch_agent_event_tool(
            &f.run,
            "chariox.events.cancel_wait",
            serde_json::json!({
                "work_id": cancel_turn,
                "origin_prompt_id": cancel_turn,
            }),
        )
        .await
        .unwrap();
    assert!(
        result.ok,
        "chariox.events.cancel_wait must keep goal waits and stop normal timers instead of refusing everything: {:?}",
        result.payload
    );
    assert_eq!(
        store.agent_wake("mcp-mix-a").unwrap().unwrap().state,
        "cancelled"
    );
    assert_eq!(
        store.agent_wake("mcp-mix-b").unwrap().unwrap().state,
        "cancelled"
    );
    assert_eq!(
        store
            .agent_wake("goal-timer-row3046")
            .unwrap()
            .unwrap()
            .state,
        "scheduled"
    );
    assert_eq!(
        store.agent_task(goal_prompt).unwrap().unwrap().state,
        ExecutionState::Waiting
    );
    let skipped_goals = result.payload["skipped_goal_waits"]
        .as_array()
        .expect("skipped_goal_waits array in tool answer");
    assert!(
        skipped_goals
            .iter()
            .any(|v| v.as_str() == Some(goal_prompt)),
        "tool answer must name the kept goal wait: {:?}",
        result.payload
    );
    let inbox = store.agent_inbox(&room, &agent, 0).unwrap();
    let cancel_notices: Vec<_> = inbox
        .iter()
        .filter(|e| e.kind == "work_cancelled")
        .collect();
    assert_eq!(
        cancel_notices.len(),
        1,
        "must emit ONE combined inbox notice, not one per timer: {cancel_notices:?}"
    );
    let msg = cancel_notices[0]
        .payload
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(
        msg.contains("Mcp mix A") && msg.contains("Mcp mix B"),
        "{msg}"
    );
    let history = f
        .state
        .owned
        .operational_history_store
        .load_session_history_entries(&room, Some(&agent))
        .unwrap();
    let hist_notices: Vec<_> = history
        .iter()
        .filter(|entry| {
            entry.kind == crate::history::SessionHistoryEntryKind::Notice
                && entry.text.contains("cancelled your wait")
        })
        .collect();
    assert_eq!(
        hist_notices.len(),
        1,
        "must emit ONE combined history notice, not one per timer: {hist_notices:?}"
    );
}

#[tokio::test]
async fn row_3029_stop_all_waits_on_two_waits_leaves_no_unread_dot_and_starts_no_turn() {
    let f = fixture_with_options(None, true);
    let store = &f.state.owned.durable_state_store;
    let room = f.request.session_id.clone();
    let agent = f.request.target_agent_id.clone().unwrap();
    let now = crate::session::unix_epoch_ms();

    let arm_timer = |task: &str, id: &str, label: &str, delay_ms: u64| {
        let reg_id = format!("completion-{id}");
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": id, "task_id": task, "room_id": room, "agent_id": agent,
            "registration_id": reg_id, "kind": "timer", "label": label,
            "state": "scheduled", "created_at_ms": now, "verified_at_ms": now,
            "next_due_ms": now + delay_ms, "interval_ms": null, "command": [],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "summary": "", "detail": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::ArmWake {
                task: task.into(),
                prompt: task.into(),
                wake: Box::new(wake),
            })
            .unwrap();
        reg_id
    };

    // 1) "Stop all waits" via `chariox.events.cancel_wait` on an agent with two waits
    //    (two waiting tasks with timers, plus unread output recorded before the stop).
    let wait_a = "row3029-stop-all-a";
    begin_task(&f, wait_a);
    let reg_a = arm_timer(wait_a, "stop-all-timer-a", "Stop all timer A", 600_000);
    let parked_a = settle_on(&f, wait_a, vec![reg_a]);
    f.state.owned.record_wait_started(&parked_a);

    let wait_b = "row3029-stop-all-b";
    begin_task(&f, wait_b);
    let reg_b = arm_timer(wait_b, "stop-all-timer-b", "Stop all timer B", 600_000);
    let parked_b = settle_on(&f, wait_b, vec![reg_b]);
    f.state.owned.record_wait_started(&parked_b);

    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&room, &agent, 42)
        .unwrap();

    let cancel_turn = "row3029-stop-all-turn";
    begin_task(&f, cancel_turn);
    let session = f.state.owned.session_store.get_session(&room).unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &agent,
            Some(PromptQueueItem::new(
                cancel_turn,
                &f.request.attachment_id,
                &agent,
                "Stop all waits",
                PromptStatus::Running,
            )),
        );
    let result = f
        .state
        .dispatch_agent_event_tool(
            &f.run,
            "chariox.events.cancel_wait",
            serde_json::json!({
                "work_id": cancel_turn,
                "origin_prompt_id": cancel_turn,
            }),
        )
        .await
        .unwrap();
    assert!(
        result.ok,
        "Stop all waits must succeed: {:?}",
        result.payload
    );
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(&session, &agent, None);
    assert_eq!(
        store.agent_task(wait_a).unwrap().unwrap().state,
        ExecutionState::Done
    );
    assert_eq!(
        store.agent_task(wait_b).unwrap().unwrap().state,
        ExecutionState::Done
    );
    assert_eq!(
        store.agent_wake("stop-all-timer-a").unwrap().unwrap().state,
        "cancelled"
    );
    assert_eq!(
        store.agent_wake("stop-all-timer-b").unwrap().unwrap().state,
        "cancelled"
    );
    assert!(
        !store.agent_has_unread_work(&room, &agent).unwrap(),
        "Stop all waits must not start a turn"
    );
    let inbox = store.agent_inbox(&room, &agent, 0).unwrap();
    assert!(
        inbox
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "Stop all waits must not leave pending source_lost receipts: {inbox:?}"
    );
    let notices: Vec<_> = inbox
        .iter()
        .filter(|e| e.kind == "work_cancelled")
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "Stop all waits must emit one combined work_cancelled notice: {notices:?}"
    );
    assert!(
        !f.state
            .owned
            .session_store
            .get_session(&room)
            .unwrap()
            .agent_has_unread_output("local", &agent),
        "Stop all waits must clear stored unread output after telling the agent"
    );
    assert!(
        !f.state
            .owned
            .session_snapshot(&room)
            .unwrap()
            .agent_has_unread_output("local", &agent),
        "Stop all waits must leave no unread dot in session snapshot"
    );

    // 2) "Stop all waits" via `CancelAgentWait` on one waiting task with two timers also
    //    tells the agent before clearing the unread dot and starts no turn.
    let wait_c = "row3029-stop-all-c";
    begin_task(&f, wait_c);
    let reg_c1 = arm_timer(wait_c, "stop-all-timer-c1", "Stop all timer C1", 600_000);
    let reg_c2 = arm_timer(wait_c, "stop-all-timer-c2", "Stop all timer C2", 600_000);
    let parked_c = settle_on(&f, wait_c, vec![reg_c1, reg_c2]);
    let started_at_ms = parked_c.wait.as_ref().unwrap().started_at_ms;
    f.state.owned.record_wait_started(&parked_c);
    f.state
        .owned
        .session_store
        .note_agent_output_sequence(&room, &agent, 84)
        .unwrap();

    cancel_request(
        &f,
        serde_json::json!({"CancelAgentWait":{
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "work_id": parked_c.task_id,
            "started_at_ms": started_at_ms,
        }}),
    )
    .await
    .unwrap();
    assert_eq!(
        store.agent_task(wait_c).unwrap().unwrap().state,
        ExecutionState::Done
    );
    assert!(
        !store.agent_has_unread_work(&room, &agent).unwrap(),
        "CancelAgentWait on two waits must not start a turn"
    );
    assert!(
        !f.state
            .owned
            .session_store
            .get_session(&room)
            .unwrap()
            .agent_has_unread_output("local", &agent),
        "CancelAgentWait on two waits must clear stored unread output after telling the agent"
    );
    assert!(
        !f.state
            .owned
            .session_snapshot(&room)
            .unwrap()
            .agent_has_unread_output("local", &agent),
        "CancelAgentWait on two waits must leave no unread dot in session snapshot"
    );
}

#[tokio::test]
async fn row2807_seventy_first_message_after_seventy_stopped_turns_fits_claude_hidden_context() {
    let f = fixture_with_options(None, true);
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let store = &f.state.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();

    for i in 1..=70 {
        let prompt_id = format!("plain-stop-{i:03}");
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room.clone(),
                agent: agent.into(),
                prompt: prompt_id.clone(),
                run: Some(f.run.id().into()),
                now: now + i as u64,
            })
            .unwrap();
        let task = store.agent_task(&prompt_id).unwrap().unwrap();
        store
            .agent_lifecycle(Operation::CancelTask {
                task: task.task_id,
                owner: "local".into(),
                revision: task.revision,
            })
            .unwrap();
    }

    assert_eq!(
        store
            .agent_task_cancellation_notices(room, agent)
            .unwrap()
            .len(),
        70,
        "plain stops must keep emitting work_cancelled notices for the next turn"
    );

    let follow_up = "turn-71-after-plain-stops";
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: follow_up.into(),
            run: Some(f.run.id().into()),
            now: now + 100,
        })
        .unwrap();
    let hint = f
        .state
        .owned
        .agent_task_context_hint(room, agent, follow_up)
        .unwrap()
        .unwrap();
    let block_start = hint
        .find("<chariox-owner-cancellations>")
        .expect("71st turn must carry bounded owner-cancellation block");
    let block_end = hint[block_start..]
        .find("</chariox-owner-cancellations>")
        .expect("closing tag")
        + "</chariox-owner-cancellations>".len();
    let block = &hint[block_start..block_start + block_end];
    assert!(
        block.len() <= crate::durable_state::agent_lifecycle::MAX_CANCELLATION_CONTEXT_BYTES,
        "owner-cancellation block must stay <= 2,048 bytes, got {} bytes: {block}",
        block.len()
    );
    assert!(block.contains("plain-stop-070"), "{block}");
    assert!(
        block.contains("Plus 67 older cancelled work/wait notices."),
        "{block}"
    );
    // Include realistic mandatory prompt overhead (~12 KiB: system instructions, skills, origin).
    let combined = format!("{}\n{hint}", "s".repeat(12_000));
    assert!(
        crate::provider::fit_claude_native_hidden_context(f.run.id(), combined).is_ok(),
        "the 71st message must fit Claude's 48 KiB hidden-context budget (hint {} bytes)",
        hint.len()
    );
    // Once delivered and settled, all 70 notices clear so the 72nd turn starts clean.
    store
        .agent_lifecycle(Operation::MarkCancellationNoticeTurnDelivered {
            room: room.clone(),
            agent: agent.into(),
            prompt: follow_up.into(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: agent.into(),
            prompt: follow_up.into(),
            run: f.run.id().into(),
            has_answer: true,
            cancelled: false,
            now: now + 200,
        })
        .unwrap();
    assert!(
        store
            .agent_task_cancellation_notices(room, agent)
            .unwrap()
            .is_empty(),
        "all 70 plain-stop notices must settle after the delivered 71st turn ends"
    );
}

#[tokio::test]
async fn row2807_already_stuck_agent_with_128_legacy_notices_recovers_on_first_delivered_turn() {
    let f = fixture_with_options(None, true);
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let store = &f.state.owned.durable_state_store;
    for i in 1..=128 {
        store
            .agent_lifecycle(Operation::Occur(
                crate::durable_state::agent_lifecycle::occurrence(
                    room,
                    agent,
                    &format!("legacy-stop-{i}"),
                    "owner-cancelled",
                    "work_cancelled",
                    serde_json::json!({
                        "cancelled_work_id": format!("legacy-stop-{i}"),
                        "reason": "Stopped by you",
                        "message": "The owner cancelled this work and everything it kept open. Keep it cancelled unless the owner starts new work.",
                    }),
                ),
            ))
            .unwrap();
    }

    let session = f.state.owned.session_store.get_session(room).unwrap();
    let first = PromptQueueItem::new(
        "first-after-update",
        &f.request.attachment_id,
        agent,
        "Hello after update",
        PromptStatus::Running,
    );
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(&session, agent, Some(first.clone()));
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: first.id().into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    let hint = f
        .state
        .owned
        .agent_task_context_hint(room, agent, first.id())
        .unwrap()
        .unwrap();
    assert!(hint.contains("<chariox-owner-cancellations>"), "{hint}");
    assert!(
        hint.contains("Plus 125 older cancelled work/wait notices."),
        "{hint}"
    );
    assert!(hint.contains("legacy-stop-128"), "{hint}");
    assert!(
        crate::provider::fit_claude_native_hidden_context(f.run.id(), hint.clone()).is_ok(),
        "already-stuck agent's first message must fit Claude native hidden context: {} bytes",
        hint.len()
    );

    f.state
        .owned
        .mark_active_prompt_delivery(
            room,
            agent,
            first.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(f.run.id().into()),
            None,
        )
        .unwrap();
    f.state
        .owned
        .settle_agent_task(room, agent, &first, f.run.id(), false)
        .unwrap();

    let second = "second-after-update";
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: second.into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let next_hint = f
        .state
        .owned
        .agent_task_context_hint(room, agent, second)
        .unwrap()
        .unwrap();
    assert!(
        !next_hint.contains("<chariox-owner-cancellations>"),
        "settled notices must not repeat on the second turn: {next_hint}"
    );
}

#[tokio::test]
async fn row2807_undelivered_turn_preserves_cancellation_notice_until_delivered_turn_ends() {
    let f = fixture_with_options(None, true);
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let store = &f.state.owned.durable_state_store;
    let original = waiting_task(&f, "wait-for-cancel");
    let request = serde_json::json!({"CancelAgentWork":{
        "session_id": room,
        "attachment_id": f.request.attachment_id,
        "work_id": original.task_id,
        "revision": original.revision,
    }});
    cancel_request(&f, request).await.unwrap();

    let undelivered = PromptQueueItem::new(
        "undelivered-turn",
        &f.request.attachment_id,
        agent,
        "First try",
        PromptStatus::Dispatching,
    );
    let session = f.state.owned.session_store.get_session(room).unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(&session, agent, Some(undelivered.clone()));
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: undelivered.id().into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let hint_1 = f
        .state
        .owned
        .agent_task_context_hint(room, agent, undelivered.id())
        .unwrap()
        .unwrap();
    assert!(hint_1.contains(&original.task_id), "{hint_1}");
    f.state
        .owned
        .end_failed_agent_task_with_reason(
            room,
            agent,
            &undelivered,
            f.run.id(),
            "provider failed before prompt delivery",
        )
        .unwrap();
    f.state
        .owned
        .complete_local_prompt_without_advance(room, agent, Some(f.run.id()))
        .unwrap();

    let delivered = PromptQueueItem::new(
        "delivered-turn",
        &f.request.attachment_id,
        agent,
        "Second try",
        PromptStatus::Running,
    );
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(&session, agent, Some(delivered.clone()));
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: delivered.id().into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let hint_2 = f
        .state
        .owned
        .agent_task_context_hint(room, agent, delivered.id())
        .unwrap()
        .unwrap();
    assert!(
        hint_2.contains(&original.task_id),
        "notice must survive undelivered turn: {hint_2}"
    );
    f.state
        .owned
        .mark_active_prompt_delivery(
            room,
            agent,
            delivered.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(f.run.id().into()),
            None,
        )
        .unwrap();
    f.state
        .owned
        .settle_agent_task(room, agent, &delivered, f.run.id(), false)
        .unwrap();

    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: "third-turn".into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let hint_3 = f
        .state
        .owned
        .agent_task_context_hint(room, agent, "third-turn")
        .unwrap()
        .unwrap();
    assert!(
        !hint_3.contains("<chariox-owner-cancellations>"),
        "notice must be told once: {hint_3}"
    );
}

#[tokio::test]
async fn row2807_tight_context_dropping_owner_cancellations_keeps_notice_pending_for_next_turn() {
    let f = fixture_with_options(None, true);
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let store = &f.state.owned.durable_state_store;
    let original = waiting_task(&f, "wait-for-tight-drop");
    let request = serde_json::json!({"CancelAgentWork":{
        "session_id": room,
        "attachment_id": f.request.attachment_id,
        "work_id": original.task_id,
        "revision": original.revision,
    }});
    cancel_request(&f, request).await.unwrap();

    // Turn 2 builds the hint (recording agent_cancel_notice_turns), but Claude native fitting
    // drops <chariox-owner-cancellations> because mandatory hidden context leaves almost no room.
    let tight_turn = PromptQueueItem::new(
        "tight-turn",
        &f.request.attachment_id,
        agent,
        "Busy prompt with huge mandatory context",
        PromptStatus::Running,
    );
    let session = f.state.owned.session_store.get_session(room).unwrap();
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(&session, agent, Some(tight_turn.clone()));
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: tight_turn.id().into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let hint_tight = f
        .state
        .owned
        .agent_task_context_hint(room, agent, tight_turn.id())
        .unwrap()
        .unwrap();
    assert!(hint_tight.contains(&original.task_id), "{hint_tight}");

    let without_cancellations_len = hint_tight
        .find(crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN)
        .expect("cancellations block present");
    let huge_base = "m".repeat(47_980usize.saturating_sub(without_cancellations_len + 1));
    let combined = format!("{huge_base}\n{hint_tight}");
    let fitted = crate::provider::fit_claude_native_hidden_context(f.run.id(), combined).unwrap();
    assert!(
        !crate::provider::claude_hidden_context_carries_owner_cancellations(&fitted),
        "block must have been dropped under tight context: {fitted}"
    );
    f.state
        .owned
        .clear_cancellation_notice_turn(room, agent, tight_turn.id());

    // Turn 2 is delivered and ends: because the block was dropped before delivery, the notice
    // MUST remain pending and appear in Turn 3.
    f.state
        .owned
        .mark_active_prompt_delivery(
            room,
            agent,
            tight_turn.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(f.run.id().into()),
            None,
        )
        .unwrap();
    f.state
        .owned
        .settle_agent_task(room, agent, &tight_turn, f.run.id(), false)
        .unwrap();
    f.state
        .owned
        .complete_local_prompt_without_advance(room, agent, Some(f.run.id()))
        .unwrap();

    let next_turn = PromptQueueItem::new(
        "after-tight-turn",
        &f.request.attachment_id,
        agent,
        "Normal prompt",
        PromptStatus::Running,
    );
    f.state
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(&session, agent, Some(next_turn.clone()));
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.clone(),
            agent: agent.into(),
            prompt: next_turn.id().into(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let hint_next = f
        .state
        .owned
        .agent_task_context_hint(room, agent, next_turn.id())
        .unwrap()
        .unwrap();
    assert!(
        hint_next.contains(&original.task_id),
        "dropped notice must stay pending and appear on the next turn: {hint_next}"
    );

    // Turn 3 carries the notice in full, is delivered, and settles it.
    f.state
        .owned
        .mark_active_prompt_delivery(
            room,
            agent,
            next_turn.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(f.run.id().into()),
            None,
        )
        .unwrap();
    f.state
        .owned
        .settle_agent_task(room, agent, &next_turn, f.run.id(), false)
        .unwrap();
    assert_eq!(
        store
            .agent_cancellation_notice_summary(room, agent, 3)
            .unwrap()
            .total,
        0
    );
}

#[tokio::test]
async fn row2807_leased_claude_compacted_cancellation_notice_survives_ack_and_settles_on_fitting_turn(
) {
    use crate::app::remote_lease::PreparedLeasedProviderRun;
    use crate::app::{DaemonApp, KernelPreparedPromptSubmission, RemoteLeaseRuntime};
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderClientInterface, ProviderLaunchResult,
        RuntimeProviderRun,
    };
    use crate::runtime::relay_peer_authority::test_projection_authority;
    use crate::terminal::TerminalOutputKind;
    use crate::transport::relay_peer::{
        RelayPeerEvent, RemoteGitTurnContext, RELAY_PEER_PROTOCOL_VERSION,
    };
    use chariox_kernel_base::app::provider_output_claude_native::permission::{
        write_claude_headless_submit_retry, write_claude_native_marker,
    };
    use chariox_kernel_base::app::provider_output_claude_native::ProviderOutputClaudeNativeBridge;
    use chariox_kernel_base::test_temp_dir::TestTempDir;

    const WORKER_KERNEL_ID: &str = "worker-kernel-row2807";

    // Separate home and worker DurableKernelStateStores.
    let f = fixture_with_options(None, true);
    let room = &f.request.session_id;
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let home_store = &f.state.owned.durable_state_store;
    let original = waiting_task(&f, "wait-for-leased-claude");
    let request = serde_json::json!({"CancelAgentWork":{
        "session_id": room,
        "attachment_id": f.request.attachment_id,
        "work_id": original.task_id,
        "revision": original.revision,
    }});
    cancel_request(&f, request).await.unwrap();
    assert_eq!(
        home_store
            .agent_cancellation_notice_summary(room, agent, 3)
            .unwrap()
            .total,
        1
    );

    let mut worker_config = crate::config::DaemonConfig::for_tests();
    worker_config.accept_remote_leases = true;
    let mut worker_app = DaemonApp::bootstrap(worker_config).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut worker_app)
        .create_execution_lease("home-kernel", room, agent, false, "user-home")
        .unwrap();
    let leased_agent = RemoteLeaseRuntime::new(&mut worker_app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("default".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let mut binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: WORKER_KERNEL_ID.into(),
        worker_machine_id: "worker-machine-row2807".into(),
        execution_lease_id: lease.id.clone(),
        leased_agent_id: leased_agent.id.clone(),
        active_worker_provider_run_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
        worker_worktree_id: None,
    };
    f.state
        .owned
        .agent_store
        .bind_remote_execution(agent, binding.clone())
        .unwrap();

    // Helper: submit one home prompt, assemble its hidden context (recording through_sequence on
    // home), and admit it on the worker (recording the worker's local tracking row).
    let submit_leased_turn =
        |home_prompt_id: &str,
         prompt_text: &str,
         worker_app: &mut DaemonApp,
         binding: &mut crate::agent::RemoteAgentBinding| {
            let prepared = KernelPreparedPromptSubmission {
                session_id: room.clone(),
                prompt: PromptQueueItem::new(
                    home_prompt_id,
                    &f.request.attachment_id,
                    agent,
                    prompt_text,
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            };
            let submission = f
                .state
                .owned
                .submit_remote_prepared_prompt(&prepared)
                .unwrap()
                .unwrap();
            let crate::session::PromptSubmissionOutcome::Started {
                prompt: home_prompt,
            } = submission.outcome
            else {
                panic!("leased home prompt should start");
            };
            home_store
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: room.clone(),
                    agent: agent.into(),
                    prompt: home_prompt.id().into(),
                    run: None,
                    now: crate::session::unix_epoch_ms(),
                })
                .unwrap();
            let hidden_context = f
                .state
                .owned
                .agent_task_context_hint(room, agent, home_prompt.id())
                .unwrap()
                .unwrap();
            assert!(
                hidden_context.contains(&original.task_id),
                "home must include pending work_cancelled notice in SubmitLeasedPrompt: {hidden_context}"
            );

            let git_context = RemoteGitTurnContext {
                home_session_id: room.clone(),
                home_agent_id: agent.to_string(),
                home_prompt_id: home_prompt.id().to_string(),
                home_turn_id: home_prompt.id().to_string(),
                source_attachment_id: Some(f.request.attachment_id.clone()),
                workspace_live_sync_mode: None,
                prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: prompt_text.to_string(),
            };
            RemoteLeaseRuntime::new(worker_app)
                .begin_leased_prompt_receipt(&leased_agent.id, home_prompt.id())
                .unwrap();
            let prepared_worker = RemoteLeaseRuntime::new(worker_app)
                .prepare_leased_prompt_submission(
                    &leased_agent.id,
                    prompt_text,
                    &hidden_context,
                    Vec::new(),
                    None,
                    Some(git_context),
                    Vec::new(),
                    crate::extension::RemoteExtensionManifest::default(),
                    Default::default(),
                )
                .unwrap();
            let worker_run_id = match &prepared_worker.provider_run {
                PreparedLeasedProviderRun::Ready(run_id) => run_id.clone(),
                PreparedLeasedProviderRun::LaunchRequired(req) => worker_app
                    .launch_leased_provider(req.clone())
                    .unwrap()
                    .id()
                    .to_string(),
            };
            let (worker_run_id, worker_outcome, _) = RemoteLeaseRuntime::new(worker_app)
                .finish_prepared_leased_prompt_submission_holding_dispatch(
                    prepared_worker,
                    worker_run_id,
                )
                .unwrap();
            let crate::session::PromptSubmissionOutcome::Started {
                prompt: backing_prompt,
            } = worker_outcome
            else {
                panic!("worker backing prompt should start");
            };
            binding.active_worker_provider_run_id = Some(worker_run_id.clone());
            f.state
                .owned
                .agent_store
                .bind_remote_execution(agent, binding.clone())
                .unwrap();
            let projected_run =
                crate::provider::projected_leased_provider_run_id(&leased_agent.id, &worker_run_id);
            f.state
                .owned
                .bind_agent_task_run(room, agent, home_prompt.id(), &projected_run)
                .unwrap();
            (home_prompt, hidden_context, backing_prompt, worker_run_id)
        };

    let hook_dir = TestTempDir::new("row2807-leased-claude-receipt-hook");
    let context_file = hook_dir.path().join("context.txt");
    let events_file = hook_dir.path().join("events.jsonl");
    let context_path = context_file.to_string_lossy().to_string();
    let make_hook_run = |run_id: &str| {
        let req = LaunchProviderRequest::new(
            &leased_agent.backing_session_id,
            "claude",
            "claude",
            "default",
            "haiku",
        )
        .with_agent_id(&leased_agent.backing_agent_id)
        .with_client_interface(ProviderClientInterface::NativeTui);
        let mut run = RuntimeProviderRun::new(
            run_id,
            &req,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "row2807-hook-test".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::from([
                    ("CHARIOX_CLAUDE_NATIVE_CONTEXT".into(), context_path.clone()),
                    (
                        "CHARIOX_CLAUDE_NATIVE_EVENTS".into(),
                        events_file.to_string_lossy().to_string(),
                    ),
                    ("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS".into(), "1".into()),
                ]),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        run
    };

    // Turn 1: worker marks delivery, then the real Claude receipt hook runs with compacted
    // context that omits specific cancellation details. First verify a transient store failure
    // on DELETE propagates before writing the hook response and never confirms delivery; then
    // verify the real hook clears the already-marked row once the store succeeds.
    let (home_prompt_1, hidden_1, backing_prompt_1, worker_run_id) = submit_leased_turn(
        "leased-tight-turn-1",
        "Busy prompt whose worker context compacts cancellation details",
        &mut worker_app,
        &mut binding,
    );
    assert!(worker_app
        .durable_state_store()
        .has_cancellation_notice_turn(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_1.id(),
        )
        .unwrap());
    let without_cancellations_len = hidden_1
        .find(crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN)
        .expect("cancellations block present");
    let huge_base = "m".repeat(47_980usize.saturating_sub(without_cancellations_len + 1));
    let fitted_1 = crate::provider::fit_claude_native_hidden_context(
        &worker_run_id,
        format!("{huge_base}\n{hidden_1}"),
    )
    .unwrap();
    assert!(
        !crate::provider::claude_hidden_context_carries_owner_cancellations(&fitted_1),
        "tight worker context must drop or compact specific cancellation details: {fitted_1}"
    );
    // Mark delivery BEFORE the late receipt hook runs so a regression to an undelivered-only
    // guard in provider_output_claude_native would leave the row behind.
    worker_app
        .mark_active_prompt_delivery(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_1.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker_run_id.clone()),
            None,
        )
        .unwrap();
    assert!(worker_app
        .durable_state_store()
        .has_delivered_cancellation_notice_turn(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_1.id(),
        )
        .unwrap());

    let hook_run_1 = make_hook_run(&worker_run_id);
    std::fs::write(&context_file, &fitted_1).unwrap();
    write_claude_native_marker(
        &context_path,
        &format!("injected:{}", backing_prompt_1.id()),
    );
    write_claude_headless_submit_retry(
        &context_path,
        backing_prompt_1.id(),
        0,
        crate::session::unix_epoch_ms(),
        backing_prompt_1.prompt(),
    );
    let compact_hook_event = serde_json::json!({
        "hook_event_name": "UserPromptSubmit",
        "prompt": backing_prompt_1.prompt(),
        "hook_context_request_id": "leased-compact-1",
    })
    .to_string();
    let hook_response_1 = hook_dir
        .path()
        .join("hook-context-responses/leased-compact-1.txt");

    // Inject a transient DELETE failure on agent_cancel_notice_turns.
    let fault_conn = rusqlite::Connection::open(worker_app.durable_state_store().path()).unwrap();
    fault_conn
        .execute_batch(
            "CREATE TRIGGER fail_cancel_notice_delete \
             BEFORE DELETE ON agent_cancel_notice_turns \
             BEGIN SELECT RAISE(ABORT, 'injected cancel notice delete failure'); END;",
        )
        .unwrap();
    std::fs::write(&events_file, &compact_hook_event).unwrap();
    let failed_hook = ProviderOutputClaudeNativeBridge::new(&mut worker_app).process(
        &leased_agent.backing_session_id,
        &worker_run_id,
        &hook_run_1,
        None,
    );
    assert!(
        failed_hook.is_err(),
        "receipt hook must propagate store failure instead of sending omitted context"
    );
    assert!(
        !hook_response_1.exists(),
        "failed clear must abort before writing the hook context response"
    );
    assert!(
        !RemoteLeaseRuntime::new(&mut worker_app)
            .leased_prompt_owner_cancellations_delivered(&leased_agent.id, backing_prompt_1.id())
            .unwrap(),
        "failed clear must never confirm owner_cancellations_delivered even with stale delivered=1"
    );

    // Drop the transient fault and re-drive the real receipt hook: it must clear the already-marked row.
    fault_conn
        .execute_batch("DROP TRIGGER fail_cancel_notice_delete;")
        .unwrap();
    drop(fault_conn);
    std::fs::write(&events_file, &compact_hook_event).unwrap();
    ProviderOutputClaudeNativeBridge::new(&mut worker_app)
        .process(
            &leased_agent.backing_session_id,
            &worker_run_id,
            &hook_run_1,
            None,
        )
        .unwrap();
    assert!(
        hook_response_1.exists(),
        "receipt hook must write response once clear succeeds"
    );
    assert!(!worker_app
        .durable_state_store()
        .has_cancellation_notice_turn(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_1.id(),
        )
        .unwrap());
    assert!(!worker_app
        .durable_state_store()
        .has_delivered_cancellation_notice_turn(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_1.id(),
        )
        .unwrap());

    // Home receives a successful worker ACK (e.g. recovered_dispatch -> mark_active_prompt_delivery).
    // Home must NOT mark its own cancellation notice turn delivered on ACK alone.
    f.state
        .owned
        .mark_active_prompt_delivery(
            room,
            agent,
            home_prompt_1.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker_run_id.clone()),
            None,
        )
        .unwrap();
    assert!(
        !home_store
            .has_delivered_cancellation_notice_turn(room, agent, home_prompt_1.id())
            .unwrap(),
        "worker ACK alone must not mark home cancellation notice turn delivered"
    );

    let completed_at_1 = RemoteLeaseRuntime::new(&mut worker_app)
        .leased_agent_snapshot_for_test(&leased_agent.id)
        .and_then(|a| a.active_home_prompt_started_at_ms)
        .unwrap()
        .saturating_add(1);
    worker_app.terminal_mut().fan_out_output(
        &leased_agent.backing_session_id,
        &worker_run_id,
        Some(&leased_agent.backing_agent_id),
        TerminalOutputKind::ProviderOutput,
        None,
        vec![leased_agent.backing_attachment_id.clone()],
        b"turn 1 answer",
    );
    worker_app
        .terminal_mut()
        .record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &worker_run_id,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "worker-complete-1",
            completed_at_1,
        );
    let (_, event_1) = RemoteLeaseRuntime::new(&mut worker_app)
        .drain_leased_runtime_projection(&leased_agent.id, &worker_run_id, false)
        .unwrap()
        .expect("worker drain must emit turn 1 completion");
    let RelayPeerEvent::LeasedRuntimeProjection {
        completions: ref c1,
        ..
    } = event_1;
    assert_eq!(c1.len(), 1);
    assert!(
        !c1[0].owner_cancellations_delivered,
        "worker must not confirm owner_cancellations_delivered when details were compacted/dropped"
    );
    let mut auth_1 = test_projection_authority(WORKER_KERNEL_ID);
    auth_1.expected_binding = Some(binding.clone());
    auth_1.expected_prompt_id = Some(home_prompt_1.id().to_string());
    f.state
        .project_remote_runtime_projection_event(auth_1, event_1)
        .await
        .unwrap();
    assert_eq!(
        home_store
            .agent_cancellation_notice_summary(room, agent, 3)
            .unwrap()
            .total,
        1,
        "home must preserve pending work_cancelled notice when worker omitted details"
    );

    // Turn 2: specific <chariox-owner-cancellations> details fit on the worker through the
    // real receipt hook and are delivered.
    let (home_prompt_2, hidden_2, backing_prompt_2, worker_run_id_2) = submit_leased_turn(
        "leased-fitting-turn-2",
        "Normal prompt whose worker context keeps cancellation details",
        &mut worker_app,
        &mut binding,
    );
    let fitted_2 =
        crate::provider::fit_claude_native_hidden_context(&worker_run_id_2, hidden_2).unwrap();
    assert!(
        crate::provider::claude_hidden_context_carries_owner_cancellations(&fitted_2),
        "fitting worker context must keep specific cancellation details: {fitted_2}"
    );
    worker_app
        .mark_active_prompt_delivery(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_2.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker_run_id_2.clone()),
            None,
        )
        .unwrap();
    let hook_run_2 = make_hook_run(&worker_run_id_2);
    std::fs::write(&context_file, &fitted_2).unwrap();
    write_claude_native_marker(
        &context_path,
        &format!("injected:{}", backing_prompt_2.id()),
    );
    write_claude_headless_submit_retry(
        &context_path,
        backing_prompt_2.id(),
        0,
        crate::session::unix_epoch_ms(),
        backing_prompt_2.prompt(),
    );
    std::fs::write(
        &events_file,
        serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": backing_prompt_2.prompt(),
            "hook_context_request_id": "leased-fit-2",
        })
        .to_string(),
    )
    .unwrap();
    ProviderOutputClaudeNativeBridge::new(&mut worker_app)
        .process(
            &leased_agent.backing_session_id,
            &worker_run_id_2,
            &hook_run_2,
            None,
        )
        .unwrap();
    assert!(
        hook_dir
            .path()
            .join("hook-context-responses/leased-fit-2.txt")
            .exists(),
        "fitting receipt hook must write its hook context response"
    );
    assert!(worker_app
        .durable_state_store()
        .has_delivered_cancellation_notice_turn(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            backing_prompt_2.id(),
        )
        .unwrap());
    f.state
        .owned
        .mark_active_prompt_delivery(
            room,
            agent,
            home_prompt_2.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker_run_id_2.clone()),
            None,
        )
        .unwrap();

    let completed_at_2 = RemoteLeaseRuntime::new(&mut worker_app)
        .leased_agent_snapshot_for_test(&leased_agent.id)
        .and_then(|a| a.active_home_prompt_started_at_ms)
        .unwrap()
        .saturating_add(1);
    worker_app.terminal_mut().fan_out_output(
        &leased_agent.backing_session_id,
        &worker_run_id_2,
        Some(&leased_agent.backing_agent_id),
        TerminalOutputKind::ProviderOutput,
        None,
        vec![leased_agent.backing_attachment_id.clone()],
        b"turn 2 answer",
    );
    worker_app
        .terminal_mut()
        .record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &worker_run_id_2,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "worker-complete-2",
            completed_at_2,
        );
    let (_, event_2) = RemoteLeaseRuntime::new(&mut worker_app)
        .drain_leased_runtime_projection(&leased_agent.id, &worker_run_id_2, false)
        .unwrap()
        .expect("worker drain must emit turn 2 completion");
    let RelayPeerEvent::LeasedRuntimeProjection {
        completions: ref c2,
        ..
    } = event_2;
    assert_eq!(c2.len(), 1);
    assert!(
        c2[0].owner_cancellations_delivered,
        "worker must confirm owner_cancellations_delivered when details survived fitting"
    );
    let mut auth_2 = test_projection_authority(WORKER_KERNEL_ID);
    auth_2.expected_binding = Some(binding.clone());
    auth_2.expected_prompt_id = Some(home_prompt_2.id().to_string());
    f.state
        .project_remote_runtime_projection_event(auth_2, event_2)
        .await
        .unwrap();
    assert_eq!(
        home_store
            .agent_cancellation_notice_summary(room, agent, 3)
            .unwrap()
            .total,
        0,
        "home must settle work_cancelled notice once worker confirms specific details survived"
    );
}
