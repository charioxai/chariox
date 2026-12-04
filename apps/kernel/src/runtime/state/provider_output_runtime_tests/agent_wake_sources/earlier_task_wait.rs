use super::*;

/// Row 38 (L18): a later turn that names a watch its agent's earlier, still waiting task owns is
/// refused, because that wait already carries the source to the agent. The refusal says the wake
/// is armed so the agent ends the turn instead of retrying or reporting a lost wait.
#[tokio::test]
async fn naming_an_earlier_waiting_tasks_watch_says_its_wake_is_armed() {
    let f = fixture("earlier-task-wait-armed", true).await;
    let earlier = f.begin("earlier-turn");
    let child = f.arm(&earlier, "earlier-child").unwrap();
    f.wait_on(&earlier, &child.registration_id);
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;

    let refusal = call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({
            "registration_ids": [child.registration_id],
            "inbox_cursor": 0,
            "reason": "wait for the sub-agents"
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refusal.contains(&format!("`{}`", child.registration_id))
            && refusal.contains(&format!("`{}`", earlier.task_id))
            && refusal.contains("wake is already armed")
            && refusal.contains("wakes you in a new turn")
            && refusal.contains("finish this turn"),
        "{refusal}"
    );
    assert!(f.task(&task.task_id).wait.is_none());

    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence(&child.id, "done", Some(WakeEnd::Succeeded)))
        .unwrap();
    let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    let outcome = events
        .iter()
        .find(|e| e.source_id == child.id)
        .expect("the earlier task's wait receives the outcome");
    assert_eq!(outcome.payload["task_id"], earlier.task_id);
}

/// Row 38 review (r9): a watch the earlier task holds outside its wait is not woken by that wait;
/// the earlier task may finish before the watch ends. Naming it is refused without promising a turn.
#[tokio::test]
async fn naming_an_earlier_tasks_watch_outside_its_wait_promises_no_wake() {
    let f = fixture("earlier-task-wait-outside", true).await;
    let earlier = f.begin("earlier-turn");
    let waited = f.arm(&earlier, "earlier-waited").unwrap();
    let outside = f.arm(&earlier, "earlier-outside").unwrap();
    f.wait_on(&earlier, &waited.registration_id);
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;

    let refusal = call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({
            "registration_ids": [outside.registration_id],
            "inbox_cursor": 0,
            "reason": "wait for the workflow"
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refusal.contains(&format!("`{}`", outside.registration_id))
            && refusal.contains("not part of that task's wait")
            && !refusal.contains("wake is already armed")
            && !refusal.contains("wakes you in a new turn"),
        "{refusal}"
    );
    assert!(f.task(&task.task_id).wait.is_none());
}

/// Row 38 review: an earlier task that is blocked waits for the owner's Resume, so its source's end
/// does not wake the agent by itself; the refusal keeps the owner-action guidance and promises no turn.
#[tokio::test]
async fn naming_a_blocked_earlier_tasks_watch_keeps_the_owner_action_guidance() {
    let f = fixture("earlier-task-wait-blocked", true).await;
    let earlier = f.begin("earlier-turn");
    let child = f.arm(&earlier, "earlier-child").unwrap();
    f.wait_on(&earlier, &child.registration_id);
    // The source reports a line and stays live; its wake turn is admitted, but the start is
    // refused (a declined Vault unlock), so the task blocks with its wait for the owner's Resume.
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: child.id.clone(),
            occurrence: "line-1".into(),
            kind: "output_matched".into(),
            payload: serde_json::json!({"line": "ready"}),
            summary: Some("matched".into()),
            end: None,
            now,
        })
        .unwrap();
    let wake = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .remove(0);
    f.store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: wake.sequence,
            prompt: format!("agent-event-{}-{}", f.agent, wake.sequence),
            target: None,
            run: None,
            work: None,
            now,
            through: 0,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::BlockInterrupted {
            task: earlier.task_id.clone(),
            prompt: earlier.prompt_id.clone(),
            reason: "The Vault unlock was declined; unlock the Vault and Resume, or Cancel".into(),
        })
        .unwrap();
    // A declined unlock is final: the delivery returns to pending with a rejected receipt.
    f.store()
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: wake.sequence,
            state: "rejected".into(),
            now,
        })
        .unwrap();
    let held = f.task(&earlier.task_id);
    assert_eq!(held.state, ExecutionState::Blocked);
    assert!(held.wait.is_some(), "the blocked task keeps its wait");
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;

    let refusal = call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({
            "registration_ids": [child.registration_id],
            "inbox_cursor": 0,
            "reason": "wait for the sub-agents"
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refusal.contains(&format!("`{}`", child.registration_id))
            && refusal.contains("owner action pending")
            && !refusal.contains("new turn"),
        "{refusal}"
    );
}
