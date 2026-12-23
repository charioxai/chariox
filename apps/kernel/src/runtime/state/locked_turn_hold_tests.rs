//! Row 1409: a turn spoken on the locked phone waits for the unlock where it has to, and then goes on by itself.
use super::agent_reply_tests::Fixture;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation, Outcome};
use crate::local::LockTalkState;
use std::time::Duration;

fn locked_with_spoken_turn() -> Fixture {
    let f = Fixture::with_child_provider("dev-stub");
    f.runtime.device_services().set_shell_lock_for_test(true);
    f.runtime.owned.spoken_turns.add("parent-turn");
    f
}

#[tokio::test]
async fn a_held_step_goes_on_by_itself_after_the_unlock() {
    let f = locked_with_spoken_turn();
    let device = f.runtime.device_services();
    let mut held = Box::pin(f.runtime.hold_until_unlocked(&f.room, &f.parent));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut held)
            .await
            .is_err(),
        "it went on while the phone was locked"
    );
    assert_eq!(
        device.talk().expect("the lock screen says why").state,
        LockTalkState::WaitsForUnlock
    );
    device.set_shell_lock_for_test(false);
    tokio::time::timeout(Duration::from_secs(2), held)
        .await
        .expect("the unlock lets it go on")
        .expect("without an error");
}

#[tokio::test]
async fn only_the_spoken_turn_waits_and_only_while_the_phone_is_locked() {
    let f = locked_with_spoken_turn();
    assert!(f.runtime.turn_waits_for_unlock(&f.room, &f.parent));
    f.runtime.device_services().set_shell_lock_for_test(false);
    assert!(!f.runtime.turn_waits_for_unlock(&f.room, &f.parent));

    // A turn that was typed goes on while the phone is locked.
    let typed = Fixture::with_child_provider("dev-stub");
    let device = typed.runtime.device_services();
    device.set_shell_lock_for_test(true);
    assert!(
        !typed
            .runtime
            .turn_waits_for_unlock(&typed.room, &typed.parent)
    );
    tokio::time::timeout(
        Duration::from_secs(1),
        typed
            .runtime
            .hold_until_unlocked(&typed.room, &typed.parent),
    )
    .await
    .expect("nothing holds it")
    .unwrap();
}

#[tokio::test]
async fn an_agent_told_by_a_spoken_turn_waits_as_well() {
    let f = locked_with_spoken_turn();
    let event = InboxEvent {
        sequence: 0,
        room_id: f.room.clone(),
        agent_id: f.child.clone(),
        source_id: f.parent.clone(),
        occurrence_id: "from-the-spoken-turn".into(),
        kind: "message".into(),
        payload: serde_json::json!({ "message": "email Anna", "sender_prompt_id": "parent-turn" }),
        urgent: true,
        reply_requested: false,
        state: "pending".into(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: None,
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    };
    let sent = f.runtime.owned.durable_state_store.agent_lifecycle(Operation::Send {
        task: "parent-turn".into(),
        prompt: "parent-turn".into(),
        event,
    });
    assert!(matches!(sent.unwrap(), Outcome::Event(_)));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert!(f.runtime.turn_waits_for_unlock(&f.room, &f.child));
}

#[test]
fn what_a_spoken_turn_hands_on_is_known_and_nothing_else() {
    let spoken = super::locked_turn::SpokenTurns::default();
    let from = |key: &str, id: &str| serde_json::json!({ key: id });
    assert!(!spoken.sent(&from("sender_prompt_id", "turn")));
    spoken.add("turn");
    for key in ["sender_prompt_id", "task_id", "work_id"] {
        assert!(spoken.sent(&from(key, "turn")), "{key}");
        assert!(!spoken.sent(&from(key, "another")), "{key}");
        assert!(spoken.sent(&serde_json::json!({ "public_answer": { key: "turn" } })));
    }
    // Words that only look like it are words.
    assert!(!spoken.sent(&from("message", "turn")));
    spoken.hand_on("turn", "next");
    spoken.hand_on("typed", "typed-next");
    assert!(spoken.has("next") && !spoken.has("typed-next"));
    spoken.clear();
    assert!(!spoken.has("turn") && !spoken.has("next"));
}
