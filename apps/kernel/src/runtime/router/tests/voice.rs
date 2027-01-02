// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use base64::Engine as _;
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;

use crate::history::{HistoryEventKind, HistoryEventTurnContext};
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    DictationCommand, DictationProvider, DictationRequest, DictationResult, LocalDaemonRequest,
    LocalDaemonResponse, VoiceCommand, VoiceRequest, VoiceResult,
};
use crate::voice::VoiceProvider;

fn voice(harness: &LocalRouterTestHarness, user: &str, command: VoiceCommand) -> VoiceResult {
    let response = harness
        .dispatch_as_user(user, LocalDaemonRequest::Voice(VoiceRequest { command }))
        .expect("voice request should succeed");
    let LocalDaemonResponse::Voice { result } = response else {
        panic!("unexpected voice response");
    };
    result
}

#[test]
fn voice_settings_owner_isolation_and_capabilities_work_through_router() {
    let harness = LocalRouterTestHarness::new();

    let VoiceResult::Status { status: initial } = voice(&harness, "alice", VoiceCommand::Status)
    else {
        panic!("expected voice status");
    };
    assert_eq!(initial.service, VoiceProvider::Local);
    assert_eq!(initial.language, None);

    voice(
        &harness,
        "alice",
        VoiceCommand::SetLanguage {
            language: Some("es".into()),
        },
    );
    voice(
        &harness,
        "alice",
        VoiceCommand::SetVoice {
            voice: Some("es_ES-carlfm-x_low".into()),
        },
    );

    let VoiceResult::Status { status: bob } = voice(&harness, "bob", VoiceCommand::Status) else {
        panic!("expected bob status");
    };
    assert_eq!(bob.language, None, "alice language must not leak to bob");
    assert_eq!(bob.voice, None, "alice voice must not leak to bob");

    // Cloud service selection gives owner-scoped Vault handles.
    voice(
        &harness,
        "alice",
        VoiceCommand::SetService {
            service: VoiceProvider::Openai,
        },
    );
    let VoiceResult::Status { status: alice_oa } = voice(&harness, "alice", VoiceCommand::Status)
    else {
        panic!("expected alice openai status");
    };
    let VoiceResult::Status { status: bob_oa } = voice(&harness, "bob", VoiceCommand::Status)
    else {
        panic!("expected bob openai status");
    };
    assert_eq!(bob_oa.service, VoiceProvider::Openai);
    assert_ne!(alice_oa.vault_key, bob_oa.vault_key);

    // P3 capabilities endpoint lists listen, speak, and duplex providers.
    let VoiceResult::Capabilities { providers } =
        voice(&harness, "alice", VoiceCommand::Capabilities)
    else {
        panic!("expected capabilities");
    };
    assert!(providers.iter().any(|p| p.id == "local-piper" && p.local));
    assert!(providers.iter().any(|p| {
        p.id == "openai"
            && p.capabilities
                .contains(&chariox_app_package::VoiceCapability::Duplex)
    }));
}

#[test]
fn speak_agent_answer_resolves_hidden_agent_output_and_refuses_foreign_room() {
    let harness = LocalRouterTestHarness::new();
    let request = harness
        .fixture_session_request("voice-hidden-answer")
        .with_owner_user_id("alice");
    let (session, agent) = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
    });

    // Foreign user is refused before touching history or voice engine.
    let err = harness
        .dispatch_as_user(
            "bob",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::SpeakAgentAnswer {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    prompt_id: None,
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(err, crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_context_invalid")
    );

    // No output yet returns voice_answer_missing cleanly.
    let err = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::SpeakAgentAnswer {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    prompt_id: None,
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(err, crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_answer_missing")
    );

    // Output alone is not a completed answer.
    let runtime = harness.runtime_state();
    let history = runtime.operational_history_store();
    let append_output = |id: &str, content: &str| {
        history
            .append_operational_event(
                HistoryEventKind::ProviderOutput,
                None,
                Some(content.to_string()),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some(session.id().to_string()),
                    agent_id: Some(agent.id().to_string()),
                    prompt_id: Some(id.to_string()),
                    turn_id: Some(id.to_string()),
                    provider_run_id: Some("run-1".into()),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let output = |id: Option<&str>| {
        history
            .completed_prompt_output(session.id(), agent.id(), id)
            .unwrap()
    };
    let settle = |id: &str, status: &str| {
        history
            .append_prompt_settlement(false, session.id(), agent.id(), id, None, 42, status, None)
            .unwrap();
    };
    let event = append_output("prompt-1", "All tests passed cleanly.");
    assert!(output(None).is_empty());
    settle("prompt-1", "completed");

    append_output("prompt-2", "Unfinished commentary");
    for cancelled in [false, true] {
        if cancelled {
            settle("prompt-2", "cancelled");
        }
        let latest = output(None);
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].content, event.content);
        let err = harness
            .dispatch_as_user(
                "alice",
                LocalDaemonRequest::Voice(VoiceRequest {
                    command: VoiceCommand::SpeakAgentAnswer {
                        session_id: session.id().to_string(),
                        agent_id: agent.id().to_string(),
                        prompt_id: Some("prompt-2".into()),
                    },
                }),
            )
            .unwrap_err();
        assert!(
            matches!(err, crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_answer_missing")
        );
    }

    let final_answer = append_output("prompt-3", "A newer completed answer");
    settle("prompt-3", "completed");
    assert_eq!(output(None)[0].content, final_answer.content);
    assert_eq!(output(Some("prompt-1"))[0].content, event.content);

    // Now the answer is found; without a downloaded local model, synthesis returns voice_model_missing
    // (proving SpeakAgentAnswer resolved the answer and reached VoiceService).
    let err = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::SpeakAgentAnswer {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    prompt_id: Some("prompt-1".into()),
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(err, crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_model_missing")
    );
}

#[test]
fn dictation_partial_work_through_router() {
    let harness = LocalRouterTestHarness::new();

    // Remote dictation refuses TranscribePartial without consuming the upload.
    harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Dictation(DictationRequest {
                command: DictationCommand::SetService {
                    service: DictationProvider::Openai,
                    origin: None,
                },
            }),
        )
        .unwrap();
    let chunk = base64::engine::general_purpose::STANDARD.encode(vec![1_u8; 16_000]);
    let LocalDaemonResponse::Dictation {
        result: DictationResult::AudioAccepted { received_bytes, .. },
    } = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Dictation(DictationRequest {
                command: DictationCommand::AppendAudio {
                    upload_id: "stream-1".into(),
                    offset: 0,
                    pcm_base64: chunk,
                },
            }),
        )
        .unwrap()
    else {
        panic!("expected AudioAccepted");
    };
    assert_eq!(received_bytes, 16_000);
    let err = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Dictation(DictationRequest {
                command: DictationCommand::TranscribePartial {
                    upload_id: "stream-1".into(),
                    context: None,
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(err, crate::error::DaemonError::RelayTransport { code, .. } if code == "dictation_partial_unsupported")
    );
}

#[test]
fn voice_capabilities_configured_and_bind_app_provider_are_owner_scoped_without_mutating_tts() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-router-bind-app");
    let vault_path = temp.path().join("vault.json");
    let vault_cfg = crate::config::UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
        service: "voice-router-bind-app".into(),
        path: vault_path.display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "synthetic-passphrase")
        .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_cfg.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault = vault_cfg.clone();
    let harness = LocalRouterTestHarness::with_config(config);

    // Initially no cloud Vault keys or local models are present -> all providers unconfigured.
    let VoiceResult::Capabilities { providers } =
        voice(&harness, "alice", VoiceCommand::Capabilities)
    else {
        panic!("expected capabilities");
    };
    let openai = providers.iter().find(|p| p.id == "openai").expect("openai");
    assert!(!openai.configured);

    // Binding an unknown, invalid, or unconfigured provider is refused cleanly.
    let unknown_err = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::BindAppProvider {
                    installation_id: "app-1".into(),
                    provider_id: "nonexistent".into(),
                },
            }),
        )
        .unwrap_err();
    assert!(matches!(
        unknown_err,
        crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_provider_unknown"
    ));

    let unconfigured_err = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::BindAppProvider {
                    installation_id: "app-1".into(),
                    provider_id: "openai".into(),
                },
            }),
        )
        .unwrap_err();
    assert!(matches!(
        unconfigured_err,
        crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_provider_unconfigured"
    ));

    // Store Alice's OpenAI voice API key in the unlocked kernel Vault.
    let key = crate::voice_capabilities::duplex_vault_key("alice", "openai");
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault_cfg)
        .unwrap()
        .set_vault_secret(&key, "sk-test-alice-openai-voice-key")
        .unwrap();

    // Capabilities now reports openai configured for alice, still unconfigured for bob.
    let VoiceResult::Capabilities { providers } =
        voice(&harness, "alice", VoiceCommand::Capabilities)
    else {
        panic!("expected capabilities");
    };
    assert!(
        providers
            .iter()
            .find(|p| p.id == "openai")
            .unwrap()
            .configured
    );

    let VoiceResult::Capabilities {
        providers: bob_providers,
    } = voice(&harness, "bob", VoiceCommand::Capabilities)
    else {
        panic!("expected bob capabilities");
    };
    assert!(
        !bob_providers
            .iter()
            .find(|p| p.id == "openai")
            .unwrap()
            .configured
    );

    // A configured provider alone cannot authorize an arbitrary installation id.
    let missing = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::BindAppProvider {
                    installation_id: "app-1".into(),
                    provider_id: "openai".into(),
                },
            }),
        )
        .unwrap_err();
    assert!(matches!(
        missing,
        crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_installation_unavailable"
    ));
    assert_eq!(
        harness.with_app(|app| app.voice().app_bindings().get("alice", "app-1")),
        None
    );
    assert_eq!(
        harness.with_app(|app| app.voice().app_bindings().get("bob", "app-1")),
        None
    );
    assert_eq!(
        harness.with_app(|app| app.voice().selected_service()),
        VoiceProvider::Local
    );
}

#[test]
fn live_voice_choice_is_the_persons_and_only_names_live_voice_providers() {
    use crate::voice_capabilities::{LiveVoiceMode, LiveVoiceSettings};
    let harness = LocalRouterTestHarness::new();

    let VoiceResult::Status { status } = voice(&harness, "alice", VoiceCommand::Status) else {
        panic!("expected voice status");
    };
    assert_eq!(status.live_voice, LiveVoiceSettings::default());
    assert_eq!(status.live_voice.mode, LiveVoiceMode::Auto);

    let VoiceResult::Status { status } = voice(
        &harness,
        "alice",
        VoiceCommand::SetLiveVoice {
            live_voice: LiveVoiceSettings {
                mode: LiveVoiceMode::Auto,
                provider: Some(" OpenAI ".into()),
                voice: Some("marin".into()),
            },
        },
    ) else {
        panic!("expected voice status");
    };
    assert_eq!(status.live_voice.provider.as_deref(), Some("openai"));
    assert_eq!(status.live_voice.voice.as_deref(), Some("marin"));

    let VoiceResult::Status { status: bob } = voice(&harness, "bob", VoiceCommand::Status) else {
        panic!("expected bob status");
    };
    assert_eq!(
        bob.live_voice,
        LiveVoiceSettings::default(),
        "alice's live voice must not leak to bob"
    );

    let error = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::SetLiveVoice {
                    live_voice: LiveVoiceSettings {
                        mode: LiveVoiceMode::Auto,
                        provider: Some("elevenlabs".into()),
                        voice: None,
                    },
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(&error, crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_live_provider_invalid"),
        "{error:?}"
    );
    let VoiceResult::Status { status } = voice(&harness, "alice", VoiceCommand::Status) else {
        panic!("expected voice status");
    };
    assert_eq!(
        status.live_voice.provider.as_deref(),
        Some("openai"),
        "a refused choice leaves the saved one"
    );
}

#[test]
fn row_1409_a_person_records_and_deletes_how_they_sound_and_nobody_else_sees_it() {
    use crate::calls::owner_voice_fixture::{files_with_print, marks_of_print, put_model, speech};
    let config = crate::config::DaemonConfig::for_tests();
    let state = config.private_runtime_state_root();
    let harness = LocalRouterTestHarness::with_config(config);
    let recorded = |user: &str| {
        let VoiceResult::Status { status } = voice(&harness, user, VoiceCommand::Status) else {
            panic!("expected voice status");
        };
        status.owner_voice.expect("a test phone").recorded_at_ms
    };
    assert_eq!(recorded("alice"), None, "off by default");

    put_model(&state);
    let recording = speech(21, false);
    for (at, chunk) in recording.chunks(32_000).enumerate() {
        harness
            .dispatch_as_user(
                "alice",
                LocalDaemonRequest::Dictation(DictationRequest {
                    command: DictationCommand::AppendAudio {
                        upload_id: "my-voice".into(),
                        offset: (at * 32_000) as u64,
                        pcm_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                    },
                }),
            )
            .unwrap();
    }
    let record = VoiceCommand::RecordOwnerVoice {
        upload_id: "my-voice".into(),
    };
    let request = |user: &str, command: VoiceCommand| {
        harness.dispatch_as_user(user, LocalDaemonRequest::Voice(VoiceRequest { command }))
    };
    assert!(
        request("bob", record.clone()).is_err(),
        "not bob's recording"
    );
    let answer = request("alice", record.clone()).unwrap();
    assert!(recorded("alice").is_some());
    assert_eq!(recorded("bob"), None);
    assert!(request("alice", record).is_err(), "the recording is gone");
    let answer = serde_json::to_string(&answer).unwrap();
    assert!(answer.contains("recorded_at_ms") && !answer.contains("\"call\""));
    let marks = marks_of_print(&state);
    assert_eq!(files_with_print(&state, &marks).len(), 1);

    voice(&harness, "alice", VoiceCommand::DeleteOwnerVoice);
    assert_eq!(recorded("alice"), None);
    assert!(files_with_print(&state, &marks).is_empty());
}

#[test]
fn row_2518_calls_and_talk_live_voice_settings_are_independent_and_owner_isolated() {
    use crate::voice_capabilities::{LiveVoiceMode, LiveVoiceSettings};

    let harness = LocalRouterTestHarness::new();
    let VoiceResult::Status { status } = voice(&harness, "alice", VoiceCommand::Status) else {
        panic!("expected voice status");
    };
    assert_eq!(status.live_voice, LiveVoiceSettings::default());
    assert_eq!(status.talk_live_voice, LiveVoiceSettings::default());

    let VoiceResult::Status { status } = voice(
        &harness,
        "alice",
        VoiceCommand::SetLiveVoice {
            live_voice: LiveVoiceSettings {
                mode: LiveVoiceMode::Auto,
                provider: Some("openai".into()),
                voice: Some("marin".into()),
            },
        },
    ) else {
        panic!("expected voice status");
    };
    assert_eq!(status.live_voice.mode, LiveVoiceMode::Auto);
    assert_eq!(status.live_voice.provider.as_deref(), Some("openai"));
    assert_eq!(
        status.talk_live_voice,
        LiveVoiceSettings::default(),
        "setting call live voice must leave Talk live voice untouched"
    );

    let VoiceResult::Status { status } = voice(
        &harness,
        "alice",
        VoiceCommand::SetTalkLiveVoice {
            live_voice: LiveVoiceSettings {
                mode: LiveVoiceMode::Off,
                provider: None,
                voice: None,
            },
        },
    ) else {
        panic!("expected voice status");
    };
    assert_eq!(status.talk_live_voice.mode, LiveVoiceMode::Off);
    assert_eq!(
        status.live_voice.mode,
        LiveVoiceMode::Auto,
        "turning Talk live voice off must keep calls live voice on"
    );

    let VoiceResult::Status { status: bob } = voice(&harness, "bob", VoiceCommand::Status) else {
        panic!("expected bob status");
    };
    assert_eq!(
        bob.talk_live_voice,
        LiveVoiceSettings::default(),
        "alice's Talk live voice must not leak to bob"
    );

    let error = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::SetTalkLiveVoice {
                    live_voice: LiveVoiceSettings {
                        mode: LiveVoiceMode::Auto,
                        provider: Some("elevenlabs".into()),
                        voice: None,
                    },
                },
            }),
        )
        .unwrap_err();
    assert!(
        matches!(&error, crate::error::DaemonError::RelayTransport { code, .. } if code == "voice_live_provider_invalid"),
        "{error:?}"
    );
}
