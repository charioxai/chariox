//! Row 1409: a turn spoken on the locked phone waits for the unlock where it has to, and then goes on by itself.
use super::agent_reply_tests::Fixture;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation, Outcome};
use crate::local::LockTalkState;
use std::time::Duration;

fn locked_with_spoken_turn() -> Fixture {
    let f = Fixture::with_child_provider("dev-stub");
    f.runtime.device_services().set_shell_lock_for_test(true);
    f.runtime
        .device_services()
        .spoken_turns()
        .add("parent-turn");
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
    assert!(!typed
        .runtime
        .turn_waits_for_unlock(&typed.room, &typed.parent));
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
    let sent = f
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Send {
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

#[tokio::test]
async fn row_1409_owner_voice_unlocked_turn_has_full_mail_sms_call_and_app_rights_while_locked() {
    use crate::durable_state::app_agent_rules::AgentSwitch;
    use crate::runtime::state::agent_texts::{self, SaidBefore, Text};
    use crate::runtime::state::call_texts::CallTexts;

    let f = Fixture::with_child_provider("dev-stub");
    let device = f.runtime.device_services();
    device.set_shell_lock_for_test(true);

    // Without owner-voice verification, a locked phone blocks SMS auto-send and call texts.
    agent_texts::set_for_test(&f.runtime, AgentSwitch::Allow);
    let target = crate::messages::OutboundTarget {
        peer: "+14155550100".into(),
        thread_id: "thread-1".into(),
        existing_thread: false,
    };
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(
        !f.runtime.turn_has_owner_voice_rights(&session, &f.parent),
        "unverified turn has no owner-voice rights"
    );
    assert_eq!(
        f.runtime
            .agent_text_for_turn(&target, SaidBefore::default(), false)
            .unwrap(),
        Text::Ask
    );
    assert_eq!(
        f.runtime.call_texts_for_agent(&session, &f.parent),
        CallTexts::Locked
    );

    // Once the active turn is marked owner-voice verified (as ask_spoken_for_owner does),
    // it is NOT held by locked_turn, SMS Allow sends without asking, and call texts are open.
    device.mark_voice_unlocked_turn("parent-turn");
    assert!(f.runtime.turn_has_owner_voice_rights(&session, &f.parent));
    assert!(!f.runtime.turn_waits_for_unlock(&f.room, &f.parent));
    assert_eq!(
        f.runtime
            .agent_text_for_turn(&target, SaidBefore::default(), true)
            .unwrap(),
        Text::Send
    );
    // Still requires person_asked for CallTexts::Open, never CallTexts::Locked.
    assert_ne!(
        f.runtime.call_texts_for_agent(&session, &f.parent),
        CallTexts::Locked
    );
}

#[tokio::test]
async fn row_1409_pin_right_wrong_and_closed_pad_behave_as_ordered() {
    use crate::local::{DeviceCommand, DevicePin, LockCommand};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // 1. Right PIN: held action runs ONCE and never repeats.
    let f = Fixture::with_child_provider("dev-stub");
    let device = f.runtime.device_services();
    device
        .handle(DeviceCommand::Lock(LockCommand::SetPin {
            current_pin: None,
            new_pin: DevicePin::new("2468"),
        }))
        .await
        .unwrap();
    device
        .handle(DeviceCommand::Lock(LockCommand::Lock))
        .await
        .unwrap();
    device.spoken_turns().add("parent-turn");

    let runs = Arc::new(AtomicUsize::new(0));
    let runs_ok = Arc::clone(&runs);
    let runtime = f.runtime.clone();
    let (room, parent) = (f.room.clone(), f.parent.clone());
    let held = tokio::spawn(async move {
        runtime.hold_until_unlocked(&room, &parent).await?;
        runs_ok.fetch_add(1, Ordering::SeqCst);
        Ok::<(), crate::error::DaemonError>(())
    });

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        device.talk().expect("pad shown").state,
        LockTalkState::WaitsForUnlock
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);

    // 2. Wrong PIN: fails with short error, stays locked, action still NOT run.
    let wrong = device
        .handle(DeviceCommand::Lock(LockCommand::Unlock {
            pin: DevicePin::new("0000"),
        }))
        .await
        .unwrap_err();
    assert!(wrong.to_string().contains("Incorrect PIN"), "{wrong}");
    assert!(device.is_locked());
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        runs.load(Ordering::SeqCst),
        0,
        "wrong PIN must not run action"
    );

    // Enter right PIN -> action runs exactly ONCE.
    device
        .handle(DeviceCommand::Lock(LockCommand::Unlock {
            pin: DevicePin::new("2468"),
        }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), held)
        .await
        .expect("unlocked action completes")
        .unwrap()
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1, "right PIN runs action once");

    // 3. Closed pad (Talk { on: false }): cancels immediately, nothing done, short message.
    device
        .handle(DeviceCommand::Lock(LockCommand::Lock))
        .await
        .unwrap();
    let cancelled_runs = Arc::new(AtomicUsize::new(0));
    let cancelled_runs_inner = Arc::clone(&cancelled_runs);
    let runtime2 = f.runtime.clone();
    let (room2, parent2) = (f.room.clone(), f.parent.clone());
    let held2 = tokio::spawn(async move {
        runtime2.hold_until_unlocked(&room2, &parent2).await?;
        cancelled_runs_inner.fetch_add(1, Ordering::SeqCst);
        Ok::<(), crate::error::DaemonError>(())
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        device.talk().expect("pad shown").state,
        LockTalkState::WaitsForUnlock
    );
    device
        .handle(DeviceCommand::Lock(LockCommand::Talk { on: false }))
        .await
        .unwrap();
    let err = tokio::time::timeout(Duration::from_secs(2), held2)
        .await
        .expect("closing pad cancels wait immediately")
        .unwrap()
        .expect_err("must return cancellation error");
    assert!(
        err.to_string().contains("nothing was done"),
        "expected short cancellation message, got: {err}"
    );
    assert_eq!(
        cancelled_runs.load(Ordering::SeqCst),
        0,
        "closed pad must not run action"
    );
}

#[test]
fn row_1409_spoken_pin_prompt_matches_conversation_language() {
    use crate::runtime::state::press_to_talk::spoken_pin_prompt_for_text;

    assert_eq!(
        spoken_pin_prompt_for_text("Send an email to Ana about tomorrow"),
        "Please enter your PIN to continue."
    );
    assert_eq!(
        spoken_pin_prompt_for_text("Envía un mensaje a Ana por favor"),
        "Introduce tu PIN para continuar."
    );
    assert_eq!(
        spoken_pin_prompt_for_text("¿Cuál fue mi último correo?"),
        "Introduce tu PIN para continuar."
    );
}
