// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::durable_state::agent_lifecycle::Registration;

pub(super) fn follow(f: &Fixture) {
    f.store()
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: "coordinator".into(),
            agent: "watcher".into(),
            prompt: "watch".into(),
            run: None,
            now: 1,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Subscribe {
            task: "watch".into(),
            prompt: "watch".into(),
            registration: Registration {
                id: "follow-lane".into(),
                task_id: "watch".into(),
                source_id: f.agent.clone(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            },
        })
        .unwrap();
}

fn assert_one_event(f: &Fixture, expected: &str) {
    let events = f.store().agent_inbox("coordinator", "watcher", 0).unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "peer_event");
    assert_eq!(events[0].payload["event"], expected);
    assert!(
        f.store()
            .agent_registration("follow-lane")
            .unwrap()
            .unwrap()
            .live
    );
}

#[tokio::test]
async fn a_followed_turn_ends_when_the_agent_yields() {
    let f = fixture("follow-yield", true).await;
    follow(&f);
    let (_, settlement, prompt) = f.settle_a_yield().await;
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();
    assert_eq!(f.task(&f.prompt_id).state, ExecutionState::Waiting);
    assert_one_event(&f, "turn_ended");
}

#[tokio::test]
async fn cancellation_reaches_followers_once_while_a_source_is_stopping() {
    let f = fixture("follow-cancellation", true).await;
    follow(&f);
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let prompt = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .unwrap();
    let task = f.begin(&f.prompt_id);
    f.driver.cancel_pending.store(true, Ordering::Release);
    f.arm(&task, "wake-stopping").unwrap();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settlement = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, true)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();
    let task = f.task(&f.prompt_id);
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert!(f
        .runtime
        .owned
        .agent_task_resources_unsettled(&task)
        .unwrap());
    assert_eq!(f.wake_state("wake-stopping"), "cancelling");
    assert_one_event(&f, "turn_failed");

    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence("wake-stopping", "stopped", Some(WakeEnd::Failed)))
        .unwrap();
    assert!(!f
        .runtime
        .owned
        .agent_task_resources_unsettled(&task)
        .unwrap());
    let answer =
        serde_json::json!({"agent_id":f.agent, "prompt_id":f.prompt_id, "outcome":"cancelled"});
    assert!(f
        .runtime
        .publish_agent_task_completion(&task, None, Some(answer))
        .await
        .unwrap());
    assert_one_event(&f, "turn_failed");
}
