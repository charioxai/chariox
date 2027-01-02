// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use base64::Engine as _;

use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    DictationCommand, DictationRequest, DictationResult, LocalDaemonRequest, LocalDaemonResponse,
};

fn dictation(
    harness: &LocalRouterTestHarness,
    user: &str,
    command: DictationCommand,
) -> DictationResult {
    let response = harness
        .dispatch_as_user(
            user,
            LocalDaemonRequest::Dictation(DictationRequest { command }),
        )
        .expect("dictation request should be served");
    let LocalDaemonResponse::Dictation { result } = response else {
        panic!("unexpected dictation response");
    };
    result
}

fn append(upload_id: &str, offset: u64, bytes: usize) -> DictationCommand {
    DictationCommand::AppendAudio {
        upload_id: upload_id.to_string(),
        offset,
        pcm_base64: base64::engine::general_purpose::STANDARD.encode(vec![1_u8; bytes]),
    }
}

#[test]
fn one_terminal_user_cannot_touch_the_recording_or_language_of_another() {
    let harness = LocalRouterTestHarness::new();
    let DictationResult::AudioAccepted { received_bytes, .. } =
        dictation(&harness, "alice", append("rec-1", 0, 1000))
    else {
        panic!("alice's chunk")
    };
    assert_eq!(received_bytes, 1000);

    // bob's chunk with the same id starts his own recording instead of extending alice's
    let DictationResult::AudioAccepted { received_bytes, .. } =
        dictation(&harness, "bob", append("rec-1", 0, 400))
    else {
        panic!("bob's chunk")
    };
    assert_eq!(received_bytes, 400);
    let DictationResult::AudioAccepted { received_bytes, .. } =
        dictation(&harness, "alice", append("rec-1", 1000, 1000))
    else {
        panic!("alice's second chunk")
    };
    assert_eq!(
        received_bytes, 2000,
        "alice's recording was not modified by bob"
    );

    let DictationResult::Status { status: bob_before } =
        dictation(&harness, "bob", DictationCommand::Status)
    else {
        panic!("bob's initial status")
    };
    dictation(
        &harness,
        "alice",
        DictationCommand::SetLanguages {
            languages: vec!["es".to_string(), "fr".to_string()],
            auto_detect: false,
        },
    );
    let DictationResult::Status { status } = dictation(&harness, "bob", DictationCommand::Status)
    else {
        panic!("bob's status")
    };
    assert!(!status.languages_chosen, "alice's languages are not bob's");
    assert_eq!(
        status.languages, bob_before.languages,
        "bob keeps his own effective language list after alice updates hers"
    );
    assert_ne!(
        status.languages,
        vec!["es".to_string(), "fr".to_string()],
        "alice's language list must not leak to bob"
    );
    assert_eq!(
        status.auto_detect, bob_before.auto_detect,
        "alice's auto_detect setting must not leak to bob"
    );
    assert!(
        status.auto_detect,
        "unselected user defaults to auto_detect (row 2446)"
    );
}

#[test]
fn remote_dictation_uses_owner_scoped_vault_handles_and_refuses_foreign_unlock_context() {
    let harness = LocalRouterTestHarness::new();
    let request = harness
        .fixture_session_request("dictation-vault-context")
        .with_owner_user_id("alice");
    let session = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
            .0
    });
    dictation(
        &harness,
        "alice",
        DictationCommand::SetService {
            service: crate::local::DictationProvider::Openai,
            origin: None,
        },
    );
    let DictationResult::Status { status: alice } =
        dictation(&harness, "alice", DictationCommand::Status)
    else {
        panic!("alice's status")
    };
    let DictationResult::Status { status: bob } =
        dictation(&harness, "bob", DictationCommand::Status)
    else {
        panic!("bob's status")
    };
    assert_eq!(
        bob.service,
        crate::local::DictationProvider::Openai,
        "the choice belongs to the kernel"
    );
    assert_ne!(
        alice.vault_key, bob.vault_key,
        "the keys belong to their authenticated users"
    );
    let error = harness
        .dispatch_as_user(
            "bob",
            LocalDaemonRequest::Dictation(DictationRequest {
                command: DictationCommand::Transcribe {
                    upload_id: "rec-1".into(),
                    context: Some(crate::local::DictationContext {
                        session_id: session.id().into(),
                        agent_id: "foreign".into(),
                    }),
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(error, crate::error::DaemonError::RelayTransport { code, .. } if code == "dictation_context_invalid")
    );
}

#[test]
fn locking_device_screen_discards_device_screen_dictation_uploads_but_keeps_remote_uploads() {
    let harness = LocalRouterTestHarness::new();
    let phone_thumbprint = "phone-screen-dictation-thumbprint";
    harness
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint(phone_thumbprint);
    let mut phone_caller = crate::runtime::command::KernelCaller::default()
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    phone_caller.public_key_thumbprint = Some(phone_thumbprint.into());

    harness
        .dispatch(LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new("2580"),
            }),
        }))
        .unwrap();

    // Buffer an in-progress dictation upload from the device screen and one from a remote laptop.
    let LocalDaemonResponse::Dictation {
        result: DictationResult::AudioAccepted { received_bytes, .. },
    } = harness
        .dispatch_with_caller(
            LocalDaemonRequest::Dictation(DictationRequest {
                command: append("phone-rec", 0, 1000),
            }),
            phone_caller.clone(),
        )
        .unwrap()
    else {
        panic!("expected phone chunk accepted");
    };
    assert_eq!(received_bytes, 1000);

    let LocalDaemonResponse::Dictation {
        result: DictationResult::AudioAccepted { received_bytes, .. },
    } = harness
        .dispatch_from_another_machine(LocalDaemonRequest::Dictation(DictationRequest {
            command: append("laptop-rec", 0, 600),
        }))
        .unwrap()
    else {
        panic!("expected laptop chunk accepted");
    };
    assert_eq!(received_bytes, 600);

    // Lock the device screen.
    harness
        .dispatch(LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
        }))
        .unwrap();

    // While locked, device screen dictation requests are refused with device_locked.
    let locked_err = harness
        .dispatch_with_caller(
            LocalDaemonRequest::Dictation(DictationRequest {
                command: append("phone-rec", 1000, 200),
            }),
            phone_caller.clone(),
        )
        .unwrap_err();
    assert!(
        matches!(
            locked_err,
            crate::error::DaemonError::MachineRequest { ref code, .. } if code == "device_locked"
        ),
        "expected device_locked while locked, got {locked_err:?}"
    );

    // Remote laptop's upload survives lock and accepts the next chunk at offset 600.
    let LocalDaemonResponse::Dictation {
        result: DictationResult::AudioAccepted { received_bytes, .. },
    } = harness
        .dispatch_from_another_machine(LocalDaemonRequest::Dictation(DictationRequest {
            command: append("laptop-rec", 600, 400),
        }))
        .unwrap()
    else {
        panic!("expected remote laptop upload to survive phone screen lock");
    };
    assert_eq!(received_bytes, 1000);

    // Unlock the device screen: the pre-lock device-screen upload must have been discarded.
    harness
        .dispatch(LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Unlock {
                pin: crate::local::DevicePin::new("2580"),
            }),
        }))
        .unwrap();
    let stale_append = harness
        .dispatch_with_caller(
            LocalDaemonRequest::Dictation(DictationRequest {
                command: append("phone-rec", 1000, 200),
            }),
            phone_caller,
        )
        .unwrap_err();
    assert!(
        matches!(
            stale_append,
            crate::error::DaemonError::RelayTransport { ref code, .. }
                if code == "dictation_audio_out_of_order"
        ),
        "pre-lock device-screen dictation upload must be discarded on lock, got {stale_append:?}"
    );
}
