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
