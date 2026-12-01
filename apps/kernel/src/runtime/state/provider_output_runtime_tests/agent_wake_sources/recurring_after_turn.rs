//! Row 619: an agent that arms "every N" has made a schedule on itself. After the turn that armed
//! it ends, each fire wakes the agent and the schedule stays armed for the next one.
use super::super::child_finished::team_with;
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recurring_timer_fire_after_the_turn_wakes_the_agent_and_stays_scheduled() {
    let team = team_with("recurring-after-turn", None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        "heartbeat".into(),
        now,
    );
    wake.state = "scheduled".into();
    wake.next_due_ms = Some(now + 60_000);
    wake.interval_ms = Some(60_000);
    team.runtime.arm_wake_source(&team.task, &wake).unwrap();
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"Armed a check-in every minute.".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    team.runtime
        .flush_provider_history(&team.child_run)
        .await
        .unwrap();
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
        .unwrap();
    team.runtime
        .owned
        .settle_agent_task(
            &team.room,
            &team.child,
            &team.child_prompt,
            &team.child_run,
            false,
        )
        .expect("the turn end is accepted");

    store
        .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
        .unwrap();
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();

    let woke = || {
        store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap()
            .iter()
            .any(|e| e.source_id == wake.id && e.prompt_id.is_some())
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !woke() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let events = store.agent_inbox(&team.room, &team.child, 0).unwrap();
    assert!(
        woke(),
        "the fire after the turn starts the agent's turn: tasks {:?}; events {:?}",
        store
            .agent_tasks(Some(&team.room), Some(&team.child))
            .unwrap()
            .iter()
            .map(|t| (t.task_id.clone(), t.state.clone()))
            .collect::<Vec<_>>(),
        events
            .iter()
            .map(|e| (
                e.kind.clone(),
                e.state.clone(),
                e.prompt_id.clone(),
                e.payload.clone()
            ))
            .collect::<Vec<_>>()
    );
    let armed = store.agent_wake(&wake.id).unwrap().unwrap();
    assert_eq!(
        (armed.state.as_str(), armed.next_due_ms),
        ("scheduled", Some(now + 120_000)),
        "the schedule stays armed for its next fire: {armed:?}"
    );
}
