// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{DictationContext, DictationProvider, DictationRequest, LocalDaemonRequest};

// MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner dictates into its room made before
// enrollment under `local`; anyone else still cannot open a Vault prompt there.
#[test]
fn the_enrolled_owner_dictates_into_a_room_made_before_enrollment() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "kernel-owner".into(),
        realm_id: "test-realm".into(),
        ..Default::default()
    });
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
    let request = harness
        .fixture_session_request("dictation-enrolled-owner")
        .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
    let (session, agent) = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
    });
    let state = harness.runtime_state();
    harness
        .block_on_test_task(state.owned.dictation.handle(
            "kernel-owner",
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: None,
            },
        ))
        .unwrap();
    let command = DictationCommand::Transcribe {
        upload_id: "missing".into(),
        context: Some(DictationContext {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
        }),
    };
    let request = LocalDaemonRequest::Dictation(DictationRequest {
        command: command.clone(),
    });
    let caller = crate::runtime::command::KernelCommand::from_local_request(
        "dictation-enrolled-owner",
        None,
        None,
        &request,
    );
    let refused_context = |user: &str| {
        harness.block_on_test_task(async {
                // Past the Room check the request may wait for the Vault; that wait is admission.
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    state.dictation_request(&caller, user, command.clone(), false),
                )
                .await
                .is_ok_and(|reply| {
                    matches!(reply, Err(DaemonError::RelayTransport { code, .. }) if code == "dictation_context_invalid")
                })
            })
    };
    assert!(!refused_context("kernel-owner"));
    assert!(refused_context("guest"));
}

#[test]
fn dictation_service_change_during_vault_unlock_does_not_consume_the_recording() {
    let root = crate::test_support::TestWorktree::new("dictation-unlock-service");
    let path = root.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "synthetic-passphrase").unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::KernelInit;
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
    let request = harness
        .fixture_session_request("dictation-unlock-service")
        .with_owner_user_id("alice");
    let (session, agent) = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
    });
    let state = harness.runtime_state();
    harness
        .block_on_test_task(state.owned.dictation.handle(
            "alice",
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: None,
            },
        ))
        .unwrap();
    use base64::Engine as _;
    let chunk = base64::engine::general_purpose::STANDARD.encode(vec![1_u8; 16_000]);
    harness
        .block_on_test_task(state.owned.dictation.handle(
            "alice",
            DictationCommand::AppendAudio {
                upload_id: "pending".into(),
                offset: 0,
                pcm_base64: chunk,
            },
        ))
        .unwrap();
    let command = DictationCommand::Transcribe {
        upload_id: "pending".into(),
        context: Some(DictationContext {
            session_id: session.id().into(),
            agent_id: agent.id().into(),
        }),
    };
    let request = LocalDaemonRequest::Dictation(DictationRequest {
        command: command.clone(),
    });
    let caller = crate::runtime::command::KernelCommand::from_local_request(
        "dictation-wait",
        None,
        None,
        &request,
    );
    let reply = harness.block_on_test_task(async {
            let pending = state.dictation_request(&caller, "alice", command, false);
            tokio::pin!(pending);
            let interaction = tokio::select! {
                result = &mut pending => panic!("must wait for Vault: {result:?}"),
                result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    loop {
                        let current = state.owned.session_store.get_session(session.id()).unwrap();
                        if let Some(interaction) = current.active_interaction_for_agent(agent.id()) { break interaction.clone() }
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }) => result.expect("Vault interaction"),
            };
            state.owned.dictation.handle("alice", DictationCommand::SetService { service: DictationProvider::Local , origin: None }).await.unwrap();
            state.owned.resolve_runtime_interaction(session.id(), interaction.id(), "unlock_kernel", Some("synthetic-passphrase"), Some("alice"), false).unwrap();
            pending.await
        });
    assert!(
        matches!(reply, Err(DaemonError::RelayTransport { code, .. }) if code == "dictation_service_changed")
    );
    // Appending at the previous offset proves the pending request did not consume the upload.
    harness
        .block_on_test_task(state.owned.dictation.handle(
            "alice",
            DictationCommand::AppendAudio {
                upload_id: "pending".into(),
                offset: 16_000,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode([1_u8; 2]),
            },
        ))
        .unwrap();
}

#[test]
fn row3142_dictation_request_stays_local_when_talk_key_is_saved() {
    let root = crate::test_support::TestWorktree::new("dictation-r3142-runtime");
    let path = root.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "synthetic-passphrase").unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::KernelInit;
    crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )
    .unwrap()
    .set_vault_secret(
        &crate::voice::vault_key("alice", crate::voice::VoiceProvider::Openai).unwrap(),
        "synthetic-openai-voice-key",
    )
    .unwrap();
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
    let state = harness.runtime_state();
    let command = DictationCommand::Status;
    let request = LocalDaemonRequest::Dictation(DictationRequest {
        command: command.clone(),
    });
    let caller = crate::runtime::command::KernelCommand::from_local_request(
        "dictation-r3142-status",
        None,
        None,
        &request,
    );
    let DictationResult::Status { status: alice } = harness
        .block_on_test_task(state.dictation_request(&caller, "alice", command.clone(), false))
        .unwrap()
    else {
        panic!("alice status")
    };
    assert_eq!(alice.service, DictationProvider::Local);
    assert!(!alice.configured);
    assert_eq!(
        alice.key_state,
        crate::local::DictationKeyState::NotRequired
    );
    let DictationResult::Status { status: bob } = harness
        .block_on_test_task(state.dictation_request(&caller, "bob", command, false))
        .unwrap()
    else {
        panic!("bob status")
    };
    assert_eq!(bob.service, DictationProvider::Local);
    let _ = crate::secret::lock_chariox_encrypted_vault(&path);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn dictation_refuses_muted_default_source_and_recovers_after_device_unmute() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;

    let temp = crate::test_temp_dir::TestTempDir::new("dictation-muted-source");
    let runtime_dir = temp.path().join("runtime");
    let bin_dir = temp.path().join("bin");
    let state_dir = temp.path().join("sound");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    let _pipewire = UnixListener::bind(runtime_dir.join("pipewire-0")).unwrap();
    std::fs::write(state_dir.join("muted-50"), "1\n").unwrap();
    std::fs::write(state_dir.join("volume-50"), "1.00\n").unwrap();

    let pw_dump = r#"#!/bin/sh
cat <<'EOF'
[
  {
    "id": 50,
    "type": "PipeWire:Interface:Node",
    "info": {
      "props": {
        "media.class": "Audio/Source",
        "node.name": "alsa_input.platform-sound.HiFi__Mic2__source",
        "node.description": "Bottom Microphone"
      }
    }
  },
  {
    "id": 39,
    "type": "PipeWire:Interface:Metadata",
    "props": { "metadata.name": "default" },
    "metadata": [
      { "subject": 0, "key": "default.audio.source", "type": "Spa:String:JSON", "value": { "name": "alsa_input.platform-sound.HiFi__Mic2__source" } }
    ]
  }
]
EOF
"#;
    let wpctl = format!(
        r#"#!/bin/sh
state='{}'
target="$2"
if [ "$target" = "@DEFAULT_AUDIO_SOURCE@" ]; then
  target="50"
fi
case "$1" in
  get-volume)
    vol=$(cat "$state/volume-$target") || exit 3
    if [ "$(cat "$state/muted-$target")" = "1" ]; then
      echo "Volume: $vol [MUTED]"
    else
      echo "Volume: $vol"
    fi
    ;;
  set-mute)
    printf '%s\n' "$3" > "$state/muted-$target"
    ;;
  *) exit 2 ;;
esac
"#,
        state_dir.display()
    );
    for (name, body) in [("pw-dump", pw_dump), ("wpctl", wpctl.as_str())] {
        let path = bin_dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    let config = crate::config::DaemonConfig::for_tests();
    let mut app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let mut device_env =
        crate::device::DeviceEnvironment::without_buses(&config.private_runtime_state_root());
    device_env.runtime_dir = Some(runtime_dir);
    device_env.tool_path = Some(bin_dir.into_os_string());
    app.set_device_services(Arc::new(crate::device::DeviceServices::new(device_env)));
    let provider_lanes = app.provider_run_operation_lanes();
    let app = Arc::new(tokio::sync::Mutex::new(app));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity_and_provider_lanes(
            Arc::clone(&app),
            8,
            provider_lanes,
        );
    let state = router.runtime_state();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    use base64::Engine as _;
    let silent_pcm = base64::engine::general_purpose::STANDARD.encode(vec![0_u8; 16_000]);
    let speech_pcm = {
        let mut bytes = Vec::with_capacity(16_000);
        for i in 0..8_000 {
            let sample: i16 = if i % 2 == 0 { 12_000 } else { -12_000 };
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };

    // 1. Local caller (same_computer = true) is refused immediately at recording start while muted.
    let local_append = DictationCommand::AppendAudio {
        upload_id: "local-muted".into(),
        offset: 0,
        pcm_base64: silent_pcm.clone(),
    };
    let local_req = LocalDaemonRequest::Dictation(DictationRequest {
        command: local_append.clone(),
    });
    let mut local_caller = crate::runtime::command::KernelCommand::from_local_request(
        "dictation-local-muted",
        None,
        None,
        &local_req,
    );
    local_caller.same_computer = true;
    let err = rt
        .block_on(state.dictation_request(&local_caller, "local", local_append, false))
        .expect_err("local dictation must fail immediately when default mic is muted");
    assert!(
        matches!(&err, DaemonError::RelayTransport { code, message, .. } if code == "dictation_mic_muted" && message.contains("Microphone is muted")),
        "expected dictation_mic_muted, got: {err:?}"
    );

    // 2. Relay caller sending silent -96 dBFS PCM while kernel mic is muted gets dictation_mic_muted
    // on Transcribe instead of silently returning empty text.
    let relay_append = DictationCommand::AppendAudio {
        upload_id: "relay-silent".into(),
        offset: 0,
        pcm_base64: silent_pcm.clone(),
    };
    let relay_transcribe = DictationCommand::Transcribe {
        upload_id: "relay-silent".into(),
        context: None,
    };
    let relay_req = LocalDaemonRequest::Dictation(DictationRequest {
        command: relay_transcribe.clone(),
    });
    let mut relay_caller = crate::runtime::command::KernelCommand::from_local_request(
        "dictation-relay-silent",
        None,
        None,
        &relay_req,
    );
    relay_caller.source = crate::runtime::command::KernelCommandSource::RelayClient;
    rt.block_on(state.dictation_request(&relay_caller, "local", relay_append, false))
        .unwrap();
    let err = rt
        .block_on(state.dictation_request(&relay_caller, "local", relay_transcribe, false))
        .expect_err("silent relay dictation with muted kernel mic must not return empty text");
    assert!(
        matches!(&err, DaemonError::RelayTransport { code, message, .. } if code == "dictation_mic_muted" && message.contains("Microphone is muted")),
        "expected dictation_mic_muted, got: {err:?}"
    );

    // 3. Remote caller with real speech audio is NOT blocked by the phone's muted mic.
    let remote_speech_append = DictationCommand::AppendAudio {
        upload_id: "remote-speech".into(),
        offset: 0,
        pcm_base64: speech_pcm,
    };
    rt.block_on(state.dictation_request(&relay_caller, "local", remote_speech_append, false))
        .unwrap();
    let remote_speech_err = rt
        .block_on(state.dictation_request(
            &relay_caller,
            "local",
            DictationCommand::Transcribe {
                upload_id: "remote-speech".into(),
                context: None,
            },
            false,
        ))
        .expect_err("uninstalled test model errors on missing model, not mic muted");
    assert!(
        matches!(&remote_speech_err, DaemonError::RelayTransport { code, .. } if code == "dictation_model_missing"),
        "remote speech must bypass kernel mic mute check, got: {remote_speech_err:?}"
    );

    // 4. One-tap Unmute through existing Device.sound.set_muted(input, false) unblocks local dictation.
    let unmuted = rt
        .block_on(
            state
                .device_services()
                .handle(crate::local::DeviceCommand::Sound(
                    crate::local::SoundCommand::SetMuted {
                        target: crate::local::SoundTarget::Input,
                        muted: false,
                    },
                )),
        )
        .unwrap();
    match unmuted {
        crate::local::DeviceResult::Sound { sound } => {
            assert!(
                sound
                    .inputs
                    .iter()
                    .any(|input| input.default && !input.muted),
                "default input should now be unmuted: {sound:?}"
            );
        }
        other => panic!("unexpected device result: {other:?}"),
    }
    let accepted = rt
        .block_on(state.dictation_request(
            &local_caller,
            "local",
            DictationCommand::AppendAudio {
                upload_id: "local-unmuted".into(),
                offset: 0,
                pcm_base64: silent_pcm,
            },
            false,
        ))
        .expect("local dictation succeeds once default input is unmuted");
    assert!(matches!(
        accepted,
        DictationResult::AudioAccepted {
            received_bytes: 16_000,
            ..
        }
    ));
}

/// Row 1974: a machine that does not say how it reaches the internet does not spend the person's mobile data.
#[test]
fn the_better_model_is_not_fetched_unless_the_phone_is_on_wifi_or_the_person_agrees() {
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(
        crate::config::DaemonConfig::for_tests(),
    );
    let state = harness.runtime_state();
    let ask = |mobile_data| {
        let command = DictationCommand::DownloadBetterModel { mobile_data };
        let request = LocalDaemonRequest::Dictation(DictationRequest {
            command: command.clone(),
        });
        let caller = crate::runtime::command::KernelCommand::from_local_request(
            "dictation-better-model",
            None,
            None,
            &request,
        );
        harness.block_on_test_task(async {
            match state
                .dictation_request(&caller, "kernel-owner", command, false)
                .await
            {
                Err(DaemonError::RelayTransport { code, .. }) => code,
                other => panic!("{other:?}"),
            }
        })
    };
    assert_eq!(ask(false), "dictation_mobile_data");
    // Past the question about the network: this computer has one model.
    assert_eq!(ask(true), "dictation_no_better_model");
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_2439_dictation_name_hints_collects_chariox_and_contact_names_without_numbers_or_emails() {
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(
        crate::config::DaemonConfig::for_tests(),
    );
    let state = harness.runtime_state();
    let contacts = crate::person_contacts::ShownContacts::of_test_contacts(vec![
        (
            "c1",
            crate::local::ContactDetails {
                name: "Ana García".into(),
                phones: vec![crate::local::ContactPhone {
                    number: "+34 600 111 222".into(),
                    label: None,
                }],
                emails: vec![crate::local::ContactEmail {
                    address: "ana@example.com".into(),
                    label: None,
                }],
                ..Default::default()
            },
        ),
        (
            "c2",
            crate::local::ContactDetails {
                name: "bob@example.com".into(),
                ..Default::default()
            },
        ),
        (
            "c3",
            crate::local::ContactDetails {
                name: "+34 612 345 678".into(),
                ..Default::default()
            },
        ),
    ]);
    state.set_test_contacts(contacts);
    let hints = harness.block_on_test_task(state.dictation_name_hints("kernel-owner"));
    assert_eq!(hints[0], "Chariox");
    assert!(hints.iter().any(|name| name == "Ana García"), "{hints:?}");
    assert!(
        hints
            .iter()
            .all(|name| !name.contains('@') && !name.contains("600 111") && !name.contains("612")),
        "{hints:?}"
    );
}
