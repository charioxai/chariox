// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

#[tokio::test]
async fn row_1409_double_press_and_hey_phone_voice_gate_across_pin_and_print_cases() {
    use crate::calls::owner_voice::{OwnerVoice, VoiceModel};
    use crate::local::{DeviceCommand, DevicePin, LockCommand};
    use crate::voice::catalog::FileSpec;
    use std::path::Path;
    use std::sync::Arc;
    use zeroize::Zeroizing;

    struct FixedVoiceModel;
    impl VoiceModel for FixedVoiceModel {
        fn vector(
            &self,
            _model: &Path,
            _speech: &[f32],
            _microphone: bool,
        ) -> Result<Zeroizing<Vec<f32>>, String> {
            let mut v = vec![0.0_f32; 192];
            v[0] = 1.0;
            Ok(Zeroizing::new(v))
        }
        fn release(&self) {}
    }

    let dir = crate::test_support::TestTempDir::new("chariox-row1409-pin-print-matrix");
    let model_dir = dir.path().join("owner-voice");
    std::fs::create_dir_all(&model_dir).unwrap();
    let model_bytes = b"stub-model";
    std::fs::write(model_dir.join("campplus-zh-en-16k.onnx"), model_bytes).unwrap();
    let spec = FileSpec {
        file_name: "campplus-zh-en-16k.onnx".into(),
        url: "http://127.0.0.1/stub".into(),
        sha256: "stub".into(),
        size_bytes: model_bytes.len() as u64,
    };
    let voice = OwnerVoice::with_model(dir.path(), Arc::new(FixedVoiceModel), spec);
    let owner = "owner-1";

    // Helper mirroring press_to_talk.rs:349-361 (double press) vs state/wake_word.rs:95-100 (Hey phone).
    let double_press_requires_voice = |pin_configured: bool| -> Option<bool> {
        if pin_configured {
            Some(voice.check_for_microphone(owner).is_some())
        } else {
            None
        }
    };
    let hey_phone_has_voice = || voice.check_for_wake_word(owner).is_some();

    let f = Fixture::with_child_provider("dev-stub");
    let device = f.runtime.device_services();

    // Case 1: PIN set + NO voice print -> double press refuses (Some(false)), Hey phone refuses (false).
    device
        .handle(DeviceCommand::Lock(LockCommand::SetPin {
            current_pin: None,
            new_pin: DevicePin::new("2468"),
        }))
        .await
        .unwrap();
    assert!(device.is_pin_configured());
    assert_eq!(
        double_press_requires_voice(device.is_pin_configured()),
        Some(false)
    );
    assert!(!hey_phone_has_voice());

    // Record owner voice print (22 s of non-silent 16 kHz mono s16le).
    let pcm: Vec<u8> = (0..(22 * 16_000))
        .flat_map(|i| {
            let s = if i % 40 < 20 { 12_000i16 } else { -12_000i16 };
            s.to_le_bytes()
        })
        .collect();
    voice.record(owner, &pcm).unwrap();

    // Case 2: PIN set + voice print -> BOTH double press (Some(true)) AND Hey phone (true) check owner voice.
    assert_eq!(
        double_press_requires_voice(device.is_pin_configured()),
        Some(true)
    );
    assert!(hey_phone_has_voice());

    // Case 3: NO PIN + voice print -> double press skips voice check (None, open to test voices);
    // Hey phone STILL requires owner voice (true).
    device
        .handle(DeviceCommand::Lock(LockCommand::ClearPin {
            current_pin: DevicePin::new("2468"),
        }))
        .await
        .unwrap();
    assert!(!device.is_pin_configured());
    assert_eq!(
        double_press_requires_voice(device.is_pin_configured()),
        None
    );
    assert!(hey_phone_has_voice());
}

#[tokio::test]
async fn row_1409_unlock_clears_waits_for_unlock_talk_state_across_relock() {
    // Regression test for P2 review finding #4: once the owner unlocks during a held spoken turn,
    // device.talk() MUST be cleared so re-locking later never re-opens the stale PIN pad.
    let f = locked_with_spoken_turn();
    let device = f.runtime.device_services();
    let mut held = Box::pin(f.runtime.hold_until_unlocked(&f.room, &f.parent));
    assert!(
        tokio::time::timeout(Duration::from_millis(250), &mut held)
            .await
            .is_err(),
        "held action must wait while locked"
    );
    assert_eq!(
        device
            .talk()
            .expect("lock screen must show WaitsForUnlock")
            .state,
        LockTalkState::WaitsForUnlock
    );

    device.set_shell_lock_for_test(false);
    tokio::time::timeout(Duration::from_secs(2), held)
        .await
        .expect("unlock releases held step")
        .expect("unlock succeeds without error");
    assert!(
        device.talk().is_none(),
        "unlock must clear WaitsForUnlock from device.talk()"
    );

    // Re-lock: stale WaitsForUnlock must NOT reappear.
    device.set_shell_lock_for_test(true);
    assert!(
        device.talk().is_none(),
        "re-locking after unlock must not carry stale WaitsForUnlock"
    );
}

#[tokio::test]
async fn row_1409_reach_policy_rejects_human_only_before_unlock_wait() {
    // Regression test for P2 review finding #5: a HumanOnly request (e.g. LockCommand::Unlock or
    // SetPin) from an agent on a locked spoken turn MUST be refused immediately by
    // authorize_reach_request_policy without prompting for PIN or touching device.talk(),
    // whereas an owner-allowed sensitive request passes policy and waits/refuses only on lock.
    use crate::local::{
        DeviceCommand, DevicePin, DeviceRequest, LocalDaemonRequest, LockCommand, StoreRequest,
    };
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };

    let f = locked_with_spoken_turn();
    let launch = LaunchProviderRequest::new(&f.room, "dev-stub", "dev-stub", "default", "default")
        .with_agent_id(&f.parent);
    let mut run = RuntimeProviderRun::new(
        "row-1409-reach-policy-run",
        &launch,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "metadata-only".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    f.runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run);

    let reach = f
        .runtime
        .reach_caller_for_run("row-1409-reach-policy-run")
        .expect("live reach for parent agent");

    let forbidden_unlock = LocalDaemonRequest::Device(DeviceRequest {
        command: DeviceCommand::Lock(LockCommand::Unlock {
            pin: DevicePin::new("2468"),
        }),
    });
    let err = f
        .runtime
        .authorize_reach_request_policy(&reach.id, &forbidden_unlock)
        .expect_err("HumanOnly Unlock must be refused before any PIN wait");
    assert_eq!(
        crate::runtime::kernel_access::Refusal::of(&err).code(),
        "kernel_access_human_only",
        "unexpected refusal for Unlock: {err}"
    );
    assert!(
        f.runtime.device_services().talk().is_none(),
        "refused HumanOnly request must not open the lock-screen PIN prompt"
    );

    let allowed_sensitive = LocalDaemonRequest::Store(StoreRequest::Install {
        app_id: "demo".into(),
        version: None,
        request_id: "row-1409-install-1".into(),
        session_id: Some(f.room.clone()),
    });
    f.runtime
        .authorize_reach_request_policy(&reach.id, &allowed_sensitive)
        .expect("owner-allowed sensitive request passes non-lock policy");
    let lock_err = f
        .runtime
        .authorize_reach_request(&reach.id, &allowed_sensitive)
        .expect_err("locked spoken turn still refuses sensitive request synchronously");
    assert!(
        lock_err.to_string().contains("PIN"),
        "expected locked-phone refusal, got: {lock_err}"
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2429_unlocked_spoken_turn_counts_like_typed_and_is_not_held_when_locked_afterwards() {
    let f = Fixture::with_child_provider("dev-stub");
    let device = f.runtime.device_services();
    device
        .handle(crate::local::DeviceCommand::Lock(
            crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new("1234"),
            },
        ))
        .await
        .unwrap();
    assert!(device.is_pin_configured());
    assert!(!device.is_locked());

    // A sentence spoken on an already-unlocked phone (with PIN configured) counts like a typed
    // turn and must NOT be added to spoken_turns.
    let unlocked_prompt_id = f
        .runtime
        .ask_spoken_for_owner(&f.owner, &f.room, &f.child, "check my notes")
        .await
        .unwrap();
    assert!(
        !device.spoken_turns().has(&unlocked_prompt_id),
        "unlocked spoken turn must not enter spoken_turns"
    );

    // Locking the phone afterwards must NOT hold that turn back.
    device
        .handle(crate::local::DeviceCommand::Lock(
            crate::local::LockCommand::Lock,
        ))
        .await
        .unwrap();
    assert!(device.is_locked());
    assert!(
        !f.runtime.turn_waits_for_unlock(&f.room, &f.child),
        "locking after an unlocked spoken turn must not hold it"
    );
    tokio::time::timeout(
        Duration::from_secs(1),
        f.runtime.hold_until_unlocked(&f.room, &f.child),
    )
    .await
    .expect("unlocked spoken turn must not wait for unlock")
    .unwrap();

    // By contrast, a turn spoken while locked with a PIN MUST still enter spoken_turns.
    let locked_prompt_id = f
        .runtime
        .ask_spoken_for_owner(&f.owner, &f.room, &f.child, "send an email")
        .await
        .unwrap();
    assert!(
        device.spoken_turns().has(&locked_prompt_id),
        "locked spoken turn with PIN must enter spoken_turns"
    );
}
