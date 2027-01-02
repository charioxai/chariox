// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1248: live voice conversations through the router: who may start one and what an unknown one answers.
use crate::error::DaemonError;
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    LocalDaemonRequest, LocalDaemonResponse, VoiceConversationCommand, VoiceConversationRequest,
    VoiceConversationResult, VoiceConversationTarget,
};

/// `None` is the kernel's owner on this computer; `Some(user)` is another signed-in person.
fn conversation(
    harness: &LocalRouterTestHarness,
    user: Option<&str>,
    command: VoiceConversationCommand,
) -> Result<VoiceConversationResult, DaemonError> {
    let request = LocalDaemonRequest::VoiceConversation(VoiceConversationRequest { command });
    let response = match user {
        Some(user) => harness.dispatch_as_user(user, request),
        None => harness.dispatch(request),
    }?;
    match response {
        LocalDaemonResponse::VoiceConversation { result } => Ok(result),
        _ => panic!("unexpected voice conversation response"),
    }
}

fn code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        other => panic!("expected a coded refusal, got {other:?}"),
    }
}

/// The owner's Room with one agent.
fn owners_room(harness: &LocalRouterTestHarness) -> (String, String) {
    owners_room_from(
        harness,
        harness.fixture_session_request("voice-conversation"),
    )
}

fn owners_room_from(
    harness: &LocalRouterTestHarness,
    request: crate::session::CreateSessionRequest,
) -> (String, String) {
    let session = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
            .0
    });
    let agent = harness.spawn_workflow_test_agent(session.id(), "ada");
    (session.id().to_owned(), agent.id().to_owned())
}

fn start(session_id: &str, agent_id: &str) -> VoiceConversationCommand {
    VoiceConversationCommand::Start {
        target: VoiceConversationTarget {
            session_id: session_id.to_owned(),
            agent_id: agent_id.to_owned(),
        },
    }
}

#[test]
fn only_the_room_owner_can_talk_with_its_agents() {
    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id) = owners_room(&harness);

    let error = conversation(&harness, Some("bob"), start(&session_id, &agent_id)).unwrap_err();
    assert_eq!(code(&error), "voice_conversation_not_yours");

    let error = conversation(&harness, None, start(&session_id, "no-such-agent")).unwrap_err();
    assert_eq!(code(&error), "voice_conversation_agent_missing");
}

/// A test config whose kernel Vault is set up and unlocked, so key lookups say what is there.
fn unlocked_vault_config(temp: &crate::test_temp_dir::TestTempDir) -> crate::config::DaemonConfig {
    let vault_path = temp.path().join("vault.json");
    let vault = crate::config::UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
        service: "voice-conversation".into(),
        path: vault_path.display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "synthetic-passphrase")
        .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault = vault;
    config
}

/// A harness whose kernel Vault is set up and unlocked, so key lookups say what is there.
fn unlocked_vault_harness(temp: &crate::test_temp_dir::TestTempDir) -> LocalRouterTestHarness {
    LocalRouterTestHarness::with_config(unlocked_vault_config(temp))
}

#[test]
fn without_a_live_voice_key_the_person_talks_on_the_step_by_step_voices_and_is_told_why() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-no-key");
    let harness = unlocked_vault_harness(&temp);
    let (session_id, agent_id) = owners_room(&harness);

    let VoiceConversationResult::Conversation { conversation: talk } =
        conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
    else {
        panic!("expected the started conversation");
    };
    let _device = watched(&harness, &talk.conversation_id);
    let crate::local::VoiceConversationEngine::StepByStep { reason } = &talk.engine else {
        panic!("expected the step-by-step voices, got {:?}", talk.engine);
    };
    assert!(reason.contains("Settings → Voice"), "{reason}");
    // Its microphone frames go to the endpointer, never to a live service.
    let VoiceConversationResult::AudioAccepted { .. } = conversation(
        &harness,
        None,
        VoiceConversationCommand::PushAudio {
            conversation_id: talk.conversation_id.clone(),
            seq: 1,
            pcm_base64: "AAAAAA==".into(),
        },
    )
    .unwrap() else {
        panic!("expected the frame to be taken");
    };
    conversation_ended(&harness, &talk.conversation_id);
}

#[test]
fn row_2518_talk_uses_step_by_step_when_talk_live_voice_is_off_even_if_calls_live_voice_is_auto() {
    use crate::local::{VoiceCommand, VoiceRequest};
    use crate::voice_capabilities::{LiveVoiceMode, LiveVoiceSettings};

    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-talk-off");
    let harness = unlocked_vault_harness(&temp);
    let vault = harness.runtime_state().credential_vault_config();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
        .unwrap()
        .set_vault_secret(
            &crate::voice_capabilities::duplex_vault_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "openai",
            ),
            "synthetic-live-voice-key",
        )
        .unwrap();
    let (session_id, agent_id) = owners_room(&harness);

    // Keep Calls live voice Auto (Live), while setting Talk live voice Off (Standard).
    harness
        .dispatch(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SetLiveVoice {
                live_voice: LiveVoiceSettings {
                    mode: LiveVoiceMode::Auto,
                    provider: Some("openai".into()),
                    voice: None,
                },
            },
        }))
        .unwrap();
    harness
        .dispatch(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SetTalkLiveVoice {
                live_voice: LiveVoiceSettings {
                    mode: LiveVoiceMode::Off,
                    provider: None,
                    voice: None,
                },
            },
        }))
        .unwrap();

    // Even with a locked or missing live key — and even if a key were saved — Talk respects
    // `talk_live_voice = off` and runs step-by-step with no missing-key fallback reason.
    let VoiceConversationResult::Conversation { conversation: talk } =
        conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
    else {
        panic!("expected the started conversation");
    };
    let _device = watched(&harness, &talk.conversation_id);
    let crate::local::VoiceConversationEngine::StepByStep { reason } = &talk.engine else {
        panic!(
            "expected step-by-step Talk when talk_live_voice is off, got {:?}",
            talk.engine
        );
    };
    assert!(
        reason.contains("Live voice is off"),
        "explicit Talk Standard (off) must report live voice is off, got: {reason}"
    );
    conversation_ended(&harness, &talk.conversation_id);
}

#[test]
fn a_locked_vault_asks_for_the_unlock_and_without_it_talks_step_by_step() {
    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id) = owners_room(&harness);

    let VoiceConversationResult::Conversation { conversation: talk } =
        conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
    else {
        panic!("expected the started conversation");
    };
    let _device = watched(&harness, &talk.conversation_id);
    let crate::local::VoiceConversationEngine::StepByStep { reason } = &talk.engine else {
        panic!("expected the step-by-step voices, got {:?}", talk.engine);
    };
    assert!(reason.contains("Unlock"), "{reason}");
    conversation_ended(&harness, &talk.conversation_id);
}

#[test]
fn an_ended_or_unknown_conversation_answers_clearly() {
    let harness = LocalRouterTestHarness::new();
    for command in [
        VoiceConversationCommand::PushAudio {
            conversation_id: "voice-gone".into(),
            seq: 1,
            pcm_base64: "AAAA".into(),
        },
        VoiceConversationCommand::SetSpeaker {
            conversation_id: "voice-gone".into(),
            speaker: false,
        },
        VoiceConversationCommand::End {
            conversation_id: "voice-gone".into(),
        },
    ] {
        let error = conversation(&harness, None, command).unwrap_err();
        assert_eq!(code(&error), "voice_conversation_unknown");
    }
}

/// What the stand-in live voice service saw from the kernel.
#[derive(Default)]
struct StandInLog {
    tool_output: Option<String>,
    response_requested: bool,
}

/// A live voice service stand-in on the OpenAI Realtime wire: after the session is set up it asks the agent once,
/// the way the live model passes the person's request on, and records the answer the kernel sends back.
fn spawn_stand_in(
    harness: &LocalRouterTestHarness,
    listener: std::net::TcpListener,
    request: &'static str,
) -> std::sync::Arc<std::sync::Mutex<StandInLog>> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let log = std::sync::Arc::new(std::sync::Mutex::new(StandInLog::default()));
    let seen = std::sync::Arc::clone(&log);
    harness.block_on(async move {
        listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut asked = false;
            while let Some(Ok(frame)) = ws.next().await {
                let Message::Text(text) = frame else { continue };
                let event: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                match event["type"].as_str() {
                    Some("session.update") if !asked => {
                        asked = true;
                        let call = serde_json::json!({
                            "type": "response.function_call_arguments.done",
                            "call_id": "call_1",
                            "name": "ask_chariox_agent",
                            "arguments": serde_json::json!({ "prompt": request }).to_string(),
                        });
                        ws.send(Message::Text(call.to_string().into()))
                            .await
                            .unwrap();
                    }
                    Some("conversation.item.create")
                        if event["item"]["type"] == "function_call_output" =>
                    {
                        seen.lock().unwrap().tool_output =
                            event["item"]["output"].as_str().map(str::to_owned);
                    }
                    Some("response.create") => seen.lock().unwrap().response_requested = true,
                    _ => {}
                }
            }
        });
    });
    log
}

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    for _ in 0..1500 {
        if let Some(found) = check() {
            return found;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{what}");
}

/// The owner talking with a Room agent on the stand-in live voice, the voice's request already in the agent's pane.
struct LiveTurn {
    harness: LocalRouterTestHarness,
    session_id: String,
    agent_id: String,
    conversation_id: String,
    provider_run_id: String,
    heard: std::sync::Arc<std::sync::Mutex<StandInLog>>,
    _device: crate::voice::conversation::ConversationWatch,
    _temp: crate::test_temp_dir::TestTempDir,
}

fn live_turn(label: &str, request: &'static str) -> LiveTurn {
    let temp = crate::test_temp_dir::TestTempDir::new(label);
    let stand_in = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = unlocked_vault_config(&temp);
    config.duplex_voice_endpoint_overrides_for_tests.insert(
        crate::voice_capabilities::DuplexFront::OpenAiRealtime,
        format!("ws://{}/v1/realtime", stand_in.local_addr().unwrap()),
    );
    let harness = LocalRouterTestHarness::with_config(config);
    let vault = harness.runtime_state().credential_vault_config();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
        .unwrap()
        .set_vault_secret(
            &crate::voice_capabilities::duplex_vault_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "openai",
            ),
            "synthetic-live-voice-key",
        )
        .unwrap();
    let (session_id, agent_id) = owners_room(&harness);
    let heard = spawn_stand_in(&harness, stand_in, request);

    let VoiceConversationResult::Conversation { conversation } =
        conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
    else {
        panic!("expected the started conversation");
    };
    assert_eq!(
        conversation.engine,
        crate::local::VoiceConversationEngine::Live {
            provider_id: "openai".into(),
            stand_in: true
        }
    );
    let device = watched(&harness, &conversation.conversation_id);
    // The person's words reach the agent as an ordinary prompt in its pane.
    let provider_run_id = wait_until("the request reaches the agent as a prompt", || {
        harness.with_app(|app| {
            let session = app.sessions().get_session(&session_id).ok()?;
            let prompt = session.active_prompt_for_agent(&agent_id)?;
            (prompt.prompt() == request)
                .then(|| prompt.durable_delivery_provider_run_id().map(str::to_owned))
                .flatten()
        })
    });
    LiveTurn {
        harness,
        session_id,
        agent_id,
        conversation_id: conversation.conversation_id,
        provider_run_id,
        heard,
        _device: device,
        _temp: temp,
    }
}

impl LiveTurn {
    fn agent_writes(&self, text: &str) {
        self.harness.with_app_mut(|app| {
            app.fan_out_output_for_agent(
                &self.session_id,
                &self.provider_run_id,
                Some(&self.agent_id),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                Vec::new(),
                text.as_bytes(),
            );
        });
    }

    fn voice_hears(&self) -> String {
        wait_until("the agent's answer reaches the live voice", || {
            self.heard.lock().unwrap().tool_output.clone()
        })
    }
}

#[test]
fn the_live_voice_passes_the_persons_request_to_the_agent_as_a_pane_turn_and_hears_its_answer() {
    let turn = live_turn("voice-conversation-turn", "Move the deploy to Thursday.");
    turn.agent_writes("Done: the deploy is on Thursday now.");
    turn.harness
        .dispatch(LocalDaemonRequest::FocusAgent(
            crate::local::FocusAgentRequest {
                session_id: turn.session_id.clone(),
                agent_id: turn.agent_id.clone(),
            },
        ))
        .unwrap();
    let LocalDaemonResponse::PromptCompleted { .. } = turn
        .harness
        .dispatch(LocalDaemonRequest::CompletePrompt(
            crate::local::CompletePromptRequest {
                session_id: turn.session_id.clone(),
            },
        ))
        .unwrap()
    else {
        panic!("the agent's turn completes");
    };

    // The agent's answer goes back to the live voice, which then answers the person.
    assert_eq!(turn.voice_hears(), "Done: the deploy is on Thursday now.");
    wait_until("the live voice is asked to answer", || {
        turn.heard.lock().unwrap().response_requested.then_some(())
    });
    conversation_ended(&turn.harness, &turn.conversation_id);
}

#[test]
fn a_turn_that_stops_early_tells_the_voice_what_the_agent_last_wrote() {
    let turn = live_turn("voice-conversation-stopped", "Summarize the release notes.");
    turn.agent_writes("You've hit your usage limit until 21:00.");
    let LocalDaemonResponse::SessionAttached { attachment } = turn
        .harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            crate::local::AttachToSessionRequest {
                session_id: turn.session_id.clone(),
                client_id: "person-terminal".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
            },
        ))
        .unwrap()
    else {
        panic!("the person's terminal attaches");
    };
    turn.harness
        .dispatch(LocalDaemonRequest::CancelActivePrompt(
            crate::local::CancelActivePromptRequest {
                session_id: turn.session_id.clone(),
                attachment_id: attachment.id().to_owned(),
                target_agent_id: Some(turn.agent_id.clone()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            },
        ))
        .unwrap();

    assert_eq!(
        turn.voice_hears(),
        "The agent stopped before answering: You've hit your usage limit until 21:00."
    );
    conversation_ended(&turn.harness, &turn.conversation_id);
}

#[test]
fn parallel_live_voice_kernels_each_reach_their_own_stand_in() {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
    let mut handles = Vec::new();
    for (label, request, answer) in [
        (
            "voice-conversation-parallel-a",
            "Request for kernel A.",
            "Answer from kernel A.",
        ),
        (
            "voice-conversation-parallel-b",
            "Request for kernel B.",
            "Answer from kernel B.",
        ),
    ] {
        let barrier = std::sync::Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let turn = live_turn(label, request);
            turn.agent_writes(answer);
            turn.harness
                .dispatch(LocalDaemonRequest::FocusAgent(
                    crate::local::FocusAgentRequest {
                        session_id: turn.session_id.clone(),
                        agent_id: turn.agent_id.clone(),
                    },
                ))
                .unwrap();
            let LocalDaemonResponse::PromptCompleted { .. } = turn
                .harness
                .dispatch(LocalDaemonRequest::CompletePrompt(
                    crate::local::CompletePromptRequest {
                        session_id: turn.session_id.clone(),
                    },
                ))
                .unwrap()
            else {
                panic!("the agent's turn completes");
            };
            assert_eq!(turn.voice_hears(), answer);
            conversation_ended(&turn.harness, &turn.conversation_id);
        }));
    }
    let env_noise = std::thread::spawn(move || {
        barrier.wait();
        for _ in 0..8 {
            let _ = crate::config::DaemonConfig::for_tests();
        }
    });
    for handle in handles {
        handle.join().unwrap();
    }
    env_noise.join().unwrap();
}

/// A device watching the conversation's feed, as a client holding Talk does; without one it ends after the grace.
fn watched(
    harness: &LocalRouterTestHarness,
    conversation_id: &str,
) -> crate::voice::conversation::ConversationWatch {
    harness
        .runtime_state()
        .voice_conversations()
        .watch(crate::session::DEFAULT_LOCAL_USER_ID, conversation_id)
        .unwrap()
}

fn conversation_ended(harness: &LocalRouterTestHarness, conversation_id: &str) {
    let VoiceConversationResult::Ended { .. } = conversation(
        harness,
        None,
        VoiceConversationCommand::End {
            conversation_id: conversation_id.to_owned(),
        },
    )
    .unwrap() else {
        panic!("expected the end");
    };
    let VoiceConversationResult::Conversations { conversations } =
        conversation(harness, None, VoiceConversationCommand::List).unwrap()
    else {
        panic!("expected the list");
    };
    assert!(conversations.is_empty());
}

#[test]
fn a_conversation_no_device_ever_watches_ends_after_the_grace() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-unwatched");
    let harness = unlocked_vault_harness(&temp);
    let (session_id, agent_id) = owners_room(&harness);
    let VoiceConversationResult::Conversation { conversation: talk } =
        conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
    else {
        panic!("expected the started conversation");
    };
    // The client went away after Start and never watched the feed.
    wait_until("the unwatched conversation ends", || {
        let VoiceConversationResult::Conversations { conversations } =
            conversation(&harness, None, VoiceConversationCommand::List).unwrap()
        else {
            panic!("expected the list");
        };
        conversations
            .iter()
            .all(|open| open.conversation_id != talk.conversation_id)
            .then_some(())
    });
}

#[test]
fn reading_aloud_follows_the_agents_reply_as_it_is_written() {
    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id) = owners_room(&harness);
    harness.launch_workflow_test_provider(&session_id, &agent_id);
    let VoiceConversationResult::Conversation {
        conversation: reading,
    } = conversation(
        &harness,
        None,
        VoiceConversationCommand::ReadAloud {
            target: VoiceConversationTarget {
                session_id: session_id.clone(),
                agent_id: agent_id.clone(),
            },
        },
    )
    .unwrap()
    else {
        panic!("expected the read-aloud");
    };
    let mut device = watched(&harness, &reading.conversation_id);
    let provider_run_id = harness.with_app(|app| {
        app.providers()
            .get_run_for_agent(&session_id, &agent_id)
            .unwrap()
            .id()
            .to_owned()
    });
    harness.with_app_mut(|app| {
        app.fan_out_output_for_agent(
            &session_id,
            &provider_run_id,
            Some(&agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            None,
            Vec::new(),
            b"The deploy moved to Thursday. The notes",
        );
    });
    // The finished sentence is shown at once; saying it needs a speech output service this test kernel lacks.
    let caption = harness.block_on(async {
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), device.events.recv())
                .await
                .expect("the read-aloud reacts to the reply")
                .unwrap()
            {
                crate::local::VoiceConversationFeedEvent::Caption { text, .. } => break text,
                _ => continue,
            }
        }
    });
    assert_eq!(caption, "The deploy moved to Thursday.");
}

#[test]
fn locking_device_screen_ends_device_screen_voice_conversation_and_read_aloud_but_keeps_remote_owners(
) {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-lock-cancel");
    let harness = unlocked_vault_harness(&temp);
    let (session_id, agent_id) = owners_room(&harness);

    let phone_thumbprint = "phone-screen-voice-cancel-thumbprint";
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

    // 1. Device-screen Talk (StepByStep) ends immediately when the device locks.
    let LocalDaemonResponse::VoiceConversation {
        result: VoiceConversationResult::Conversation { conversation: talk },
    } = harness
        .dispatch_with_caller(
            LocalDaemonRequest::VoiceConversation(VoiceConversationRequest {
                command: start(&session_id, &agent_id),
            }),
            phone_caller.clone(),
        )
        .unwrap()
    else {
        panic!("expected device-screen talk");
    };
    let _talk_watch = watched(&harness, &talk.conversation_id);
    harness
        .dispatch(LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
        }))
        .unwrap();
    assert!(
        harness
            .runtime_state()
            .voice_conversations()
            .list(crate::session::DEFAULT_LOCAL_USER_ID)
            .is_empty(),
        "device-screen voice conversation must end immediately on lock"
    );

    // Unlock and verify ReadAloud started from the device screen also ends on out-of-band lock
    // (shell/power/auto-lock via lock_changes, not only LockCommand::Lock).
    harness
        .dispatch(LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Unlock {
                pin: crate::local::DevicePin::new("2580"),
            }),
        }))
        .unwrap();
    let LocalDaemonResponse::VoiceConversation {
        result: VoiceConversationResult::Conversation {
            conversation: reading,
        },
    } = harness
        .dispatch_with_caller(
            LocalDaemonRequest::VoiceConversation(VoiceConversationRequest {
                command: VoiceConversationCommand::ReadAloud {
                    target: VoiceConversationTarget {
                        session_id: session_id.clone(),
                        agent_id: agent_id.clone(),
                    },
                },
            }),
            phone_caller,
        )
        .unwrap()
    else {
        panic!("expected device-screen read-aloud");
    };
    let _read_watch = watched(&harness, &reading.conversation_id);
    harness
        .runtime_state()
        .device_services()
        .set_shell_lock_for_test(true);
    wait_until(
        "device-screen read-aloud ends immediately on out-of-band lock",
        || {
            harness
                .runtime_state()
                .voice_conversations()
                .list(crate::session::DEFAULT_LOCAL_USER_ID)
                .is_empty()
                .then_some(())
        },
    );
    harness
        .runtime_state()
        .device_services()
        .set_shell_lock_for_test(false);

    // 2. A conversation started from a remote machine (laptop) is NOT ended when the phone locks.
    let LocalDaemonResponse::VoiceConversation {
        result:
            VoiceConversationResult::Conversation {
                conversation: remote_talk,
            },
    } = harness
        .dispatch_from_another_machine(LocalDaemonRequest::VoiceConversation(
            VoiceConversationRequest {
                command: start(&session_id, &agent_id),
            },
        ))
        .unwrap()
    else {
        panic!("expected remote talk");
    };
    let _remote_watch = watched(&harness, &remote_talk.conversation_id);
    harness
        .dispatch(LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
        }))
        .unwrap();
    let open = harness
        .runtime_state()
        .voice_conversations()
        .list(crate::session::DEFAULT_LOCAL_USER_ID);
    assert_eq!(
        open.iter()
            .map(|c| c.conversation_id.as_str())
            .collect::<Vec<_>>(),
        vec![remote_talk.conversation_id.as_str()],
        "remote owner's voice conversation must survive phone screen lock"
    );
    let _ = harness.dispatch_from_another_machine(LocalDaemonRequest::VoiceConversation(
        VoiceConversationRequest {
            command: VoiceConversationCommand::End {
                conversation_id: remote_talk.conversation_id,
            },
        },
    ));
}

#[test]
fn incoming_phone_call_ends_device_screen_voice_conversation_but_keeps_remote_owners() {
    use crate::calls::watcher::ModemSignal;

    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-call-cancel");
    let harness = unlocked_vault_harness(&temp);
    let (session_id, agent_id) = owners_room(&harness);

    let phone_thumbprint = "phone-screen-call-cancel-thumbprint";
    harness
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint(phone_thumbprint);
    let mut phone_caller = crate::runtime::command::KernelCaller::default()
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    phone_caller.public_key_thumbprint = Some(phone_thumbprint.into());

    let state = harness.runtime_state();
    let reconcile = |signal| {
        let state = state.clone();
        harness.block_on_test_task(async move { state.reconcile_calls(signal).await });
    };
    reconcile(ModemSignal::Modems);

    // 1. Device-screen Talk ends as soon as an incoming phone call rings.
    let LocalDaemonResponse::VoiceConversation {
        result: VoiceConversationResult::Conversation { conversation: talk },
    } = harness
        .dispatch_with_caller(
            LocalDaemonRequest::VoiceConversation(VoiceConversationRequest {
                command: start(&session_id, &agent_id),
            }),
            phone_caller,
        )
        .unwrap()
    else {
        panic!("expected device-screen talk");
    };
    let _talk_watch = watched(&harness, &talk.conversation_id);

    let (modem, _) = state.calls().test_parts();
    let call = modem.simulate_incoming_call("0", "+491705550199").unwrap();
    reconcile(ModemSignal::Calls);
    assert!(
        harness
            .runtime_state()
            .voice_conversations()
            .list(crate::session::DEFAULT_LOCAL_USER_ID)
            .is_empty(),
        "device-screen voice conversation must end when an incoming phone call rings"
    );
    modem.remote_hangup("0", &call.id).unwrap();
    reconcile(ModemSignal::Calls);

    // 2. Remote owner's Talk (e.g. desktop web viewer) survives a phone call on the device.
    let LocalDaemonResponse::VoiceConversation {
        result:
            VoiceConversationResult::Conversation {
                conversation: remote_talk,
            },
    } = harness
        .dispatch_from_another_machine(LocalDaemonRequest::VoiceConversation(
            VoiceConversationRequest {
                command: start(&session_id, &agent_id),
            },
        ))
        .unwrap()
    else {
        panic!("expected remote talk");
    };
    let _remote_watch = watched(&harness, &remote_talk.conversation_id);
    let call2 = modem.simulate_incoming_call("0", "+491705550198").unwrap();
    reconcile(ModemSignal::Calls);
    let open = harness
        .runtime_state()
        .voice_conversations()
        .list(crate::session::DEFAULT_LOCAL_USER_ID);
    assert_eq!(
        open.iter()
            .map(|c| c.conversation_id.as_str())
            .collect::<Vec<_>>(),
        vec![remote_talk.conversation_id.as_str()],
        "remote owner's voice conversation must survive a phone call on the device"
    );
    modem.remote_hangup("0", &call2.id).unwrap();
    reconcile(ModemSignal::Calls);
    let _ = harness.dispatch_from_another_machine(LocalDaemonRequest::VoiceConversation(
        VoiceConversationRequest {
            command: VoiceConversationCommand::End {
                conversation_id: remote_talk.conversation_id,
            },
        },
    ));
}

#[test]
fn live_voice_captions_mirror_into_agent_pane_and_settle_cleanly() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-pane-mirror");
    let harness = unlocked_vault_harness(&temp);
    let (session_id, agent_id) = owners_room(&harness);
    let state = harness.runtime_state();

    state.record_voice_conversation_caption(
        &session_id,
        &agent_id,
        "vc-mirror-1",
        "voice:vc-mirror-1:t1",
        1,
        crate::local::VoiceCaptionSpeaker::Person,
        "Check the test log and tell me if it passed.",
        "Check the test log and tell me if it passed.",
    );
    state.record_voice_conversation_caption(
        &session_id,
        &agent_id,
        "vc-mirror-1",
        "voice:vc-mirror-1:t1",
        2,
        crate::local::VoiceCaptionSpeaker::Voice,
        "All fourteen checks passed cleanly.",
        "All fourteen checks passed cleanly.",
    );
    state.settle_voice_conversation_turn(
        &session_id,
        &agent_id,
        "vc-mirror-1",
        "voice:vc-mirror-1:t1",
    );

    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session_id.clone(),
                after_sequence: None,
                include_prefetched_content: false,
                agent_ids: Some(vec![agent_id.clone()]),
                latest_prompt_count: Some(5),
                cursor: None,
            },
        ))
        .unwrap()
    else {
        panic!("expected SessionHistoryOutline");
    };
    let agent = agents
        .iter()
        .find(|entry| entry.agent_id == agent_id)
        .expect("agent outline entry");
    assert_eq!(
        agent.turns.len(),
        1,
        "spoken exchange must appear as one normal turn"
    );
    let turn = &agent.turns[0];
    assert_eq!(
        turn.lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Completed,
        "settled spoken turn must not linger in live writing state"
    );
    assert!(
        turn.user_prompt.entry.text.contains("Check the test log"),
        "spoken user caption must populate turn user_prompt"
    );
    assert!(
        turn.summary
            .as_ref()
            .is_some_and(|s| s.entry.text.contains("All fourteen checks passed")),
        "spoken agent caption must populate turn summary"
    );
}

const SILENT_PCM_B64: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

struct ScriptedTalkHarness {
    harness: LocalRouterTestHarness,
    session_id: String,
    agent_id: String,
    conversation_id: String,
    server_tx: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
    client_frames: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    device: crate::voice::conversation::ConversationWatch,
    _temp: crate::test_temp_dir::TestTempDir,
}

impl ScriptedTalkHarness {
    fn start(label: &str) -> Self {
        let temp = crate::test_temp_dir::TestTempDir::new(label);
        let config = Self::vault_config(&temp);
        Self::start_with_config(temp, config, owners_room)
    }

    fn vault_config(temp: &crate::test_temp_dir::TestTempDir) -> crate::config::DaemonConfig {
        let vault_path = temp.path().join("vault.json");
        let vault = crate::config::UserCredentialVaultConfig {
            backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
            service: "voice-conversation".into(),
            path: vault_path.display().to_string(),
            ..Default::default()
        };
        crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "synthetic-passphrase")
            .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            &vault.path,
            "synthetic-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.credential_vault = vault;
        config
    }

    fn start_with_config(
        temp: crate::test_temp_dir::TestTempDir,
        mut config: crate::config::DaemonConfig,
        create_room: impl FnOnce(&LocalRouterTestHarness) -> (String, String),
    ) -> Self {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let stand_in = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        config.duplex_voice_endpoint_overrides_for_tests.insert(
            crate::voice_capabilities::DuplexFront::OpenAiRealtime,
            format!("ws://{}/v1/realtime", stand_in.local_addr().unwrap()),
        );
        let harness = LocalRouterTestHarness::with_config(config);
        let vault = harness.runtime_state().credential_vault_config();
        crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
            .unwrap()
            .set_vault_secret(
                &crate::voice_capabilities::duplex_vault_key(
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    "openai",
                ),
                "synthetic-live-voice-key",
            )
            .unwrap();
        let (session_id, agent_id) = create_room(&harness);

        let (server_tx, mut server_rx) =
            tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
        let client_frames = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&client_frames);
        harness.block_on(async move {
            stand_in.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(stand_in).unwrap();
            tokio::spawn(async move {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                loop {
                    tokio::select! {
                        outbound = server_rx.recv() => {
                            let Some(frame) = outbound else { break };
                            if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        inbound = ws.next() => {
                            let Some(Ok(frame)) = inbound else { break };
                            if let Message::Text(text) = frame {
                                if let Ok(value) = serde_json::from_str::<serde_json::Value>(text.as_str()) {
                                    seen.lock().unwrap().push(value);
                                }
                            }
                        }
                    }
                }
            });
        });

        let VoiceConversationResult::Conversation { conversation: talk } =
            conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
        else {
            panic!("expected started live conversation");
        };
        assert_eq!(
            talk.engine,
            crate::local::VoiceConversationEngine::Live {
                provider_id: "openai".into(),
                stand_in: true,
            }
        );
        let device = watched(&harness, &talk.conversation_id);
        let h = Self {
            harness,
            session_id,
            agent_id,
            conversation_id: talk.conversation_id,
            server_tx,
            client_frames,
            device,
            _temp: temp,
        };
        h.wait_client_frame("initial session.update", |f| f["type"] == "session.update");
        h
    }

    fn send_openai(&self, frame: serde_json::Value) {
        self.server_tx.send(frame).unwrap();
    }

    fn client_frame_count(&self) -> usize {
        self.client_frames.lock().unwrap().len()
    }

    fn wait_client_frame(
        &self,
        what: &str,
        pred: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        self.wait_client_frame_since(0, what, pred)
    }

    fn wait_client_frame_since(
        &self,
        since: usize,
        what: &str,
        pred: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        wait_until(what, || {
            self.client_frames
                .lock()
                .unwrap()
                .iter()
                .skip(since)
                .find(|frame| pred(frame))
                .cloned()
        })
    }

    fn wait_active_prompt(&self, request: &str) -> String {
        wait_until("agent prompt becomes active", || {
            self.harness.with_app(|app| {
                let session = app.sessions().get_session(&self.session_id).ok()?;
                let prompt = session.active_prompt_for_agent(&self.agent_id)?;
                (prompt.prompt() == request)
                    .then(|| prompt.durable_delivery_provider_run_id().map(str::to_owned))
                    .flatten()
            })
        })
    }

    fn agent_writes(&self, provider_run_id: &str, text: &str) {
        self.harness.with_app_mut(|app| {
            app.fan_out_output_for_agent(
                &self.session_id,
                provider_run_id,
                Some(&self.agent_id),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                Vec::new(),
                text.as_bytes(),
            );
        });
    }

    fn agent_completes(&self) {
        self.harness
            .dispatch(LocalDaemonRequest::FocusAgent(
                crate::local::FocusAgentRequest {
                    session_id: self.session_id.clone(),
                    agent_id: self.agent_id.clone(),
                },
            ))
            .unwrap();
        let LocalDaemonResponse::PromptCompleted { .. } = self
            .harness
            .dispatch(LocalDaemonRequest::CompletePrompt(
                crate::local::CompletePromptRequest {
                    session_id: self.session_id.clone(),
                },
            ))
            .unwrap()
        else {
            panic!("expected PromptCompleted");
        };
    }

    fn agent_cancels_without_answer(&self) {
        let LocalDaemonResponse::SessionAttached { attachment } = self
            .harness
            .dispatch(LocalDaemonRequest::AttachToSession(
                crate::local::AttachToSessionRequest {
                    session_id: self.session_id.clone(),
                    client_id: "person-terminal".into(),
                    capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                },
            ))
            .unwrap()
        else {
            panic!("expected SessionAttached");
        };
        self.harness
            .dispatch(LocalDaemonRequest::CancelActivePrompt(
                crate::local::CancelActivePromptRequest {
                    session_id: self.session_id.clone(),
                    attachment_id: attachment.id().to_owned(),
                    target_agent_id: Some(self.agent_id.clone()),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                },
            ))
            .unwrap();
    }

    fn send_direct_exchange(&self, user_text: &str, voice_chunks: &[&str], voice_final: &str) {
        self.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_started" }));
        self.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_stopped" }));
        self.send_openai(serde_json::json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": user_text,
        }));
        self.send_voice_reply(voice_chunks, voice_final);
    }

    fn send_voice_reply(&self, voice_chunks: &[&str], voice_final: &str) {
        self.send_reply_with_conversation(
            serde_json::Value::String("conv_1".to_owned()),
            voice_chunks,
            voice_final,
        );
    }

    fn send_out_of_band_reply(&self, voice_chunks: &[&str], voice_final: &str) {
        self.send_reply_with_conversation(serde_json::Value::Null, voice_chunks, voice_final);
    }

    fn send_reply_with_conversation(
        &self,
        conversation_id: serde_json::Value,
        voice_chunks: &[&str],
        voice_final: &str,
    ) {
        self.send_openai(serde_json::json!({
            "type": "response.created",
            "response": { "conversation_id": conversation_id },
        }));
        self.send_openai(serde_json::json!({
            "type": "response.output_audio.delta",
            "delta": SILENT_PCM_B64,
        }));
        for chunk in voice_chunks {
            self.send_openai(serde_json::json!({
                "type": "response.output_audio_transcript.delta",
                "delta": chunk,
            }));
        }
        self.send_openai(serde_json::json!({
            "type": "response.output_audio_transcript.done",
            "transcript": voice_final,
        }));
        self.send_openai(serde_json::json!({ "type": "response.done" }));
    }

    /// Consumes the out-of-band handover acknowledgement Talk queues when the live voice calls
    /// `ask_chariox_agent` silently without speaking a handover line first.
    fn consume_silent_handover_ack(&self, since: usize) -> usize {
        self.wait_client_frame_since(since, "out-of-band handover ack response.create", |f| {
            f["type"] == "response.create" && f["response"]["conversation"] == "none"
        });
        let after = self.client_frame_count();
        self.send_out_of_band_reply(
            &["Got it, checking that now."],
            "Got it, checking that now.",
        );
        after
    }

    fn outline_turns(&self) -> Vec<crate::local::SessionHistoryOutlineTurn> {
        outline_turns_from(&self.harness, &self.session_id, &self.agent_id)
    }

    fn wait_for_text_in_outline(&self, needle: &str) {
        wait_until(needle, || {
            let turns = self.outline_turns();
            (count_text_in_outline(&turns, needle) >= 1).then_some(())
        });
    }

    fn drain_watch_captions(&mut self) -> Vec<(crate::local::VoiceCaptionSpeaker, String)> {
        let mut captions = Vec::new();
        while let Ok(event) = self.device.events.try_recv() {
            if let crate::local::VoiceConversationFeedEvent::Caption { speaker, text, .. } = event {
                captions.push((speaker, text));
            }
        }
        captions
    }

    fn end(&self) {
        conversation_ended(&self.harness, &self.conversation_id);
    }
}

fn outline_turns_from(
    harness: &LocalRouterTestHarness,
    session_id: &str,
    agent_id: &str,
) -> Vec<crate::local::SessionHistoryOutlineTurn> {
    outline_page(harness, session_id, agent_id, 20)
}

fn outline_page(
    harness: &LocalRouterTestHarness,
    session_id: &str,
    agent_id: &str,
    limit: usize,
) -> Vec<crate::local::SessionHistoryOutlineTurn> {
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session_id.to_owned(),
                after_sequence: None,
                include_prefetched_content: false,
                agent_ids: Some(vec![agent_id.to_owned()]),
                latest_prompt_count: Some(limit),
                cursor: None,
            },
        ))
        .unwrap()
    else {
        panic!("expected SessionHistoryOutline");
    };
    agents
        .into_iter()
        .find(|entry| entry.agent_id == agent_id)
        .map(|entry| entry.turns)
        .unwrap_or_default()
}

fn count_text_in_outline(turns: &[crate::local::SessionHistoryOutlineTurn], needle: &str) -> usize {
    let mut total = 0;
    for turn in turns {
        for entry in &turn.entries {
            total += entry.entry.text.matches(needle).count();
        }
        if let Some(summary) = &turn.summary {
            total += summary.entry.text.matches(needle).count();
        }
    }
    total
}

fn turn_assistant_texts(turn: &crate::local::SessionHistoryOutlineTurn) -> Vec<String> {
    let mut texts = Vec::new();
    for entry in &turn.entries {
        if entry.entry.kind == crate::history::SessionHistoryEntryKind::ProviderOutput {
            texts.push(entry.entry.text.clone());
        }
    }
    if let Some(summary) = &turn.summary {
        if summary.entry.kind == crate::history::SessionHistoryEntryKind::ProviderOutput {
            texts.push(summary.entry.text.clone());
        }
    }
    texts
}

#[test]
fn talk_direct_voice_answer_stands_once() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-direct-once");
    let answer = "Paris is the capital of France and sits on the Seine.";
    talk.send_direct_exchange(
        "What is the capital of France?",
        &[
            "Paris is the capital ",
            "of France and sits ",
            "on the Seine.",
        ],
        answer,
    );
    talk.wait_for_text_in_outline(answer);
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(turns.len(), 1, "direct voice exchange is one turn");
    assert_eq!(
        count_text_in_outline(&turns, answer),
        1,
        "direct voice answer must appear exactly once: {turns:?}"
    );
    assert_eq!(
        turn_assistant_texts(&turns[0]),
        vec![answer.to_owned()],
        "direct voice turn must have one assistant text"
    );
}

#[test]
fn talk_quick_agent_handover_keeps_agent_text_once_without_readback_or_paraphrase() {
    crate::test_support::isolated_env_test!();
    let mut talk = ScriptedTalkHarness::start("talk-quick-handover");

    // 1) Verbatim readback (the exact 08:55 phone case) with a handover sentence spoken first.
    let since = talk.client_frame_count();
    let handover_line = "I am asking the agent to check the deploy schedule.";
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check the deploy schedule.",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio.delta",
        "delta": SILENT_PCM_B64,
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.delta",
        "delta": handover_line,
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.done",
        "transcript": handover_line,
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_sched_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check the deploy schedule." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let run_id = talk.wait_active_prompt("Check the deploy schedule.");
    let verbatim = "The deploy is confirmed for Thursday at ten.";
    talk.agent_writes(&run_id, verbatim);
    talk.agent_completes();
    talk.wait_client_frame_since(since, "tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since, "response.create after tool output", |f| {
        f["type"] == "response.create"
    });
    talk.send_out_of_band_reply(
        &["The deploy is confirmed ", "for Thursday at ten."],
        verbatim,
    );

    // 2) Paraphrase readback (the 08:54 phone case: 404 bytes vs 293 bytes).
    let since2 = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check the test suite.",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_tests_2",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check the test suite." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let after_ack2 = talk.consume_silent_handover_ack(since2);
    let run_id2 = talk.wait_active_prompt("Check the test suite.");
    let agent_text2 = "All forty-two unit and integration checks passed on the branch.";
    let paraphrase2 = "Every check passed cleanly.";
    talk.agent_writes(&run_id2, agent_text2);
    talk.agent_completes();
    talk.wait_client_frame_since(after_ack2, "second tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(after_ack2, "second response.create", |f| {
        f["type"] == "response.create"
    });
    talk.send_out_of_band_reply(&[paraphrase2], paraphrase2);

    // Trailing direct turn synchronizes the mirror task without sleeps.
    talk.send_direct_exchange("Thanks.", &["Happy to help."], "Happy to help.");
    talk.wait_for_text_in_outline("Happy to help.");
    let captions = talk.drain_watch_captions();
    talk.end();

    // Live feed still receives the voice's spoken captions.
    assert!(
        captions
            .iter()
            .any(|(s, t)| *s == crate::local::VoiceCaptionSpeaker::Voice && t.contains(verbatim)),
        "live feed must still carry the spoken readback caption"
    );

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, handover_line),
        1,
        "handover sentence spoken by the voice itself must stand once as its own line: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, verbatim),
        1,
        "verbatim agent answer must appear exactly once, not doubled by voice readback: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, agent_text2),
        1,
        "second agent answer must appear exactly once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, paraphrase2),
        0,
        "paraphrased voice readback of an agent answer must not be written into pane history: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, "Happy to help."),
        1,
        "direct voice turn after handovers must still stand once: {turns:?}"
    );
}

#[test]
fn talk_slow_agent_with_direct_question_in_between_keeps_each_answer_once() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-slow-in-between");

    // Start slow agent work.
    let since = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Run the slow check.",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_slow_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Run the slow check." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));
    let after_ack = talk.consume_silent_handover_ack(since);
    let run_id = talk.wait_active_prompt("Run the slow check.");

    // While the slow agent is still working, person asks a simple question the voice answers directly.
    let direct_answer = "Two plus two is four.";
    talk.send_direct_exchange("What is two plus two?", &[direct_answer], direct_answer);
    talk.wait_for_text_in_outline(direct_answer);

    // Slow agent now finishes and voice reads back its answer.
    let slow_answer = "The slow check finished with zero warnings.";
    talk.agent_writes(&run_id, slow_answer);
    talk.agent_completes();
    talk.wait_client_frame_since(after_ack, "slow tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(after_ack, "response.create after slow tool", |f| {
        f["type"] == "response.create"
    });
    talk.send_out_of_band_reply(&[slow_answer], slow_answer);

    // Sync mirror task.
    talk.send_direct_exchange("All good?", &["All good here."], "All good here.");
    talk.wait_for_text_in_outline("All good here.");
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, direct_answer),
        1,
        "in-between direct voice answer must stand once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, slow_answer),
        1,
        "slow agent answer must stand once without duplicate readback: {turns:?}"
    );
    assert_eq!(count_text_in_outline(&turns, "All good here."), 1);
}

#[test]
fn talk_noise_does_not_cancel_readback_and_provider_cancellation_keeps_next_direct_reply() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-cancelled-readback");

    let since = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "When does my package arrive?",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_pkg_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "When does my package arrive?" }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let after_ack = talk.consume_silent_handover_ack(since);
    let run_id = talk.wait_active_prompt("When does my package arrive?");
    let agent_answer = "Your package arrives on Friday afternoon.";
    talk.agent_writes(&run_id, agent_answer);
    talk.agent_completes();
    talk.wait_client_frame_since(after_ack, "tool output sent", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    let before_readback = talk.client_frame_count();
    talk.wait_client_frame_since(after_ack, "response.create sent", |f| {
        f["type"] == "response.create"
    });

    // A noise during readback must not cancel the reply.
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": serde_json::Value::Null },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio.delta",
        "delta": SILENT_PCM_B64,
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.delta",
        "delta": "Your package arrives ",
    }));
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_started" }));
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_stopped" }));

    // A provider can still cancel independently and flush a partial transcript.
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.done",
        "transcript": "Your package arrives",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.done",
        "response": { "status": "cancelled" },
    }));

    // Wait for the next turn to reach history before checking for an unwanted cancellation.
    let next_answer = "Today is Saturday.";
    talk.send_direct_exchange("What day is today?", &[next_answer], next_answer);
    talk.wait_for_text_in_outline(next_answer);
    assert!(
        talk.client_frames.lock().unwrap()[before_readback..]
            .iter()
            .all(|frame| frame["type"] != "response.cancel"),
        "noise must not cancel Talk readback"
    );
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, agent_answer),
        1,
        "agent answer must appear once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, "Your package arrives"),
        1,
        "truncated cancelled readback must not leak a second fragment into history: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, next_answer),
        1,
        "direct voice reply after provider cancellation must stand once: {turns:?}"
    );
}

#[test]
fn talk_agent_failure_keeps_spoken_reason_in_history() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-agent-failure");

    let since = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Deploy to staging.",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_fail_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Deploy to staging." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let after_ack = talk.consume_silent_handover_ack(since);
    let _run_id = talk.wait_active_prompt("Deploy to staging.");
    // Agent stops without writing any answer in the pane.
    talk.agent_cancels_without_answer();
    talk.wait_client_frame_since(after_ack, "failure tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(after_ack, "response.create after agent failure", |f| {
        f["type"] == "response.create"
    });

    let spoken_reason = "The agent stopped without an answer for that request.";
    talk.send_voice_reply(&[spoken_reason], spoken_reason);
    talk.wait_for_text_in_outline(spoken_reason);
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, spoken_reason),
        1,
        "when the agent fails without an answer, the voice's spoken reason must stand in history: {turns:?}"
    );
}

#[test]
fn talk_history_after_restart_keeps_each_answer_once() {
    crate::test_support::isolated_env_test!();
    let temp = crate::test_temp_dir::TestTempDir::new("talk-restart-history");
    let config = ScriptedTalkHarness::vault_config(&temp);
    // The restarted provider needs the same working directory after the first router drops.
    let worktree = crate::test_support::TestWorktree::new("talk-restart-room");
    let session_id;
    let agent_id;
    let first = "Check the build for me.";
    let second = "Are we ready?";
    let agent_answer = "The build finished cleanly with zero errors.";
    let direct_answer = "Ready for the next step.";
    {
        let talk = ScriptedTalkHarness::start_with_config(
            crate::test_temp_dir::TestTempDir::new("talk-restart-inner"),
            config.clone(),
            |harness| owners_room_from(harness, worktree.session_request()),
        );
        session_id = talk.session_id.clone();
        agent_id = talk.agent_id.clone();

        let since = talk.client_frame_count();
        talk.send_openai(serde_json::json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": first,
        }));
        talk.send_openai(serde_json::json!({
            "type": "response.created",
            "response": { "conversation_id": "conv_1" },
        }));
        talk.send_openai(serde_json::json!({
            "type": "response.function_call_arguments.done",
            "call_id": "call_restart_1",
            "name": "ask_chariox_agent",
            "arguments": serde_json::json!({ "prompt": "Check the build." }).to_string(),
        }));
        talk.send_openai(serde_json::json!({ "type": "response.done" }));

        let after_ack = talk.consume_silent_handover_ack(since);
        let run_id = talk.wait_active_prompt("Check the build.");
        talk.agent_writes(&run_id, agent_answer);
        talk.agent_completes();
        talk.wait_client_frame_since(after_ack, "tool output sent", |f| {
            f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
        });
        talk.wait_client_frame_since(after_ack, "response.create sent", |f| {
            f["type"] == "response.create"
        });
        talk.send_out_of_band_reply(&[agent_answer], agent_answer);

        talk.send_direct_exchange(second, &["Ready for ", "the next step."], direct_answer);
        talk.wait_for_text_in_outline(direct_answer);
        // The pane holds the first page and refreshes the last two turns as output arrives.
        let live = talk.outline_turns();
        let short = outline_page(&talk.harness, &session_id, &agent_id, 2);
        assert_talk_pages(&live, &short, first, second, agent_answer, direct_answer);
        talk.end();
    }

    // Reopen a brand-new kernel router on the exact same operational.db & state.db.
    let restarted = LocalRouterTestHarness::with_config(config);
    let turns = outline_page(&restarted, &session_id, &agent_id, 4);
    assert_eq!(
        count_text_in_outline(&turns, agent_answer),
        1,
        "after restart, agent answer must still appear exactly once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, direct_answer),
        1,
        "after restart, direct voice answer must still appear exactly once: {turns:?}"
    );

    // The test allocator starts at zero on every bootstrap. Production reserves
    // prompt numbers on disk, so the typed prompt cannot reuse the handover ID.
    let allocator = restarted.with_app(|app| app.prompt_id_allocator());
    for id in turns.iter().filter_map(|turn| turn.prompt_id.as_deref()) {
        allocator.observe_prompt_id(id);
    }
    let LocalDaemonResponse::SessionAttached { attachment } = restarted
        .dispatch(super::attach_request(&session_id, "talk-follow-up"))
        .unwrap()
    else {
        panic!("expected an attachment")
    };
    let typed = "How long did it take?";
    restarted
        .dispatch(LocalDaemonRequest::SubmitPrompt(
            crate::local::SubmitPromptRequest {
                session_id: session_id.clone(),
                attachment_id: attachment.id().to_owned(),
                target_agent_id: Some(agent_id.clone()),
                prompt: typed.into(),
                attachments: Vec::new(),
            },
        ))
        .unwrap();
    let short = outline_page(&restarted, &session_id, &agent_id, 2);
    assert_eq!(
        short.last().unwrap().user_prompt.entry.text,
        format!("{typed}\n")
    );
    let typed_turn = short.last().unwrap();
    assert!(turns.iter().all(|turn| turn.turn_id != typed_turn.turn_id));
    assert_talk_pages(&turns, &short, first, second, agent_answer, direct_answer);
    let full = outline_turns_from(&restarted, &session_id, &agent_id);
    assert_talk_pages(&full, &short, first, second, agent_answer, direct_answer);
}

fn assert_talk_pages(
    full: &[crate::local::SessionHistoryOutlineTurn],
    short: &[crate::local::SessionHistoryOutlineTurn],
    first: &str,
    second: &str,
    agent_answer: &str,
    direct_answer: &str,
) {
    // Match room-session.ts mergeTranscript: a later page replaces by turn_id.
    let mut displayed = std::collections::BTreeMap::new();
    for turn in full.iter().chain(short) {
        displayed.insert(&turn.turn_id, turn);
    }
    for (question, suffix) in [(first, ":t1"), (second, ":t2")] {
        let saved: Vec<_> = full
            .iter()
            .filter(|t| t.user_prompt.entry.text == question)
            .collect();
        assert_eq!(saved.len(), 1, "saved occurrences of {question}");
        let turn = saved[0];
        assert_eq!(
            displayed
                .values()
                .filter(|t| t.user_prompt.entry.text == question)
                .count(),
            1,
            "visible occurrences of {question}"
        );
        assert!(
            turn.turn_id.ends_with(suffix),
            "unexpected turn for {question}: {}",
            turn.turn_id
        );
        assert_eq!(turn.prompt_id.as_deref(), Some(turn.turn_id.as_str()));
    }
    for answer in [agent_answer, direct_answer] {
        assert_eq!(
            count_text_in_outline(full, answer),
            1,
            "saved copies of {answer}"
        );
        assert_eq!(
            displayed
                .values()
                .flat_map(|t| turn_assistant_texts(t))
                .filter(|s| s.contains(answer))
                .count(),
            1,
            "visible copies of {answer}"
        );
    }
}

#[test]
fn talk_caption_updates_stay_in_one_turn_and_an_interruption_starts_another() {
    use crate::local::VoiceCaptionSpeaker::{Person, Voice};
    use crate::local::VoiceConversationFeedEvent::{Caption, State};
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = owners_room(&harness);
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let line = |line, speaker, text: &str| Caption {
        line,
        speaker,
        text: text.into(),
    };
    for event in [
        line(1, Person, "Tell"),
        line(1, Person, "Tell me more."),
        State {
            state: crate::local::VoiceConversationState::Speaking,
        },
        line(2, Voice, "One"),
        line(2, Voice, "One moment."),
        line(3, Person, "Stop."),
        line(4, Voice, "Stopped."),
    ] {
        tx.send(event).unwrap();
    }
    drop(tx);
    harness.block_on(super::super::voice_conversation::mirror_voice_history(
        harness.runtime_state(),
        session.clone(),
        agent.clone(),
        "interrupt".into(),
        rx,
    ));
    let turns = outline_turns_from(&harness, &session, &agent);
    assert_eq!(turns.len(), 2);
    for (turn, id, question, answer) in [
        (
            &turns[0],
            "voice:interrupt:t1",
            "Tell me more.",
            "One moment.",
        ),
        (&turns[1], "voice:interrupt:t2", "Stop.", "Stopped."),
    ] {
        assert_eq!(turn.turn_id, id);
        assert_eq!(turn.user_prompt.entry.text, question);
        assert_eq!(turn.summary.as_ref().unwrap().entry.text, answer);
        assert_eq!(
            turn.lifecycle,
            crate::local::SessionHistoryOutlineTurnLifecycle::Completed
        );
    }
}

#[test]
fn talk_agent_completion_mid_direct_response_keeps_direct_answer_and_suppresses_later_readback() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-overlap-mid-response");

    // Start slow agent work.
    let since = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Run the nightly audit.",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_overlap_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Run the nightly audit." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));
    let after_ack = talk.consume_silent_handover_ack(since);
    let run_id = talk.wait_active_prompt("Run the nightly audit.");

    // Person asks a direct question and the voice starts answering it BEFORE the slow agent finishes.
    let direct_answer = "Noon is twelve o'clock.";
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_started" }));
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_stopped" }));
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "What time is noon?",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio.delta",
        "delta": SILENT_PCM_B64,
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.delta",
        "delta": "Noon is ",
    }));

    // Mid-response, the slow agent finishes and sends its tool result back to live voice.
    let agent_answer = "Nightly audit passed cleanly.";
    talk.agent_writes(&run_id, agent_answer);
    talk.agent_completes();
    talk.wait_client_frame_since(after_ack, "overlap tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });

    // The in-flight direct response completes its transcript and finishes.
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.done",
        "transcript": direct_answer,
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    // Once the direct response ends, live voice queues the streamed out-of-band readback.
    talk.wait_client_frame_since(after_ack, "response.create after overlap tool", |f| {
        f["type"] == "response.create"
    });
    talk.send_out_of_band_reply(&[agent_answer], agent_answer);

    // Trailing direct turn synchronizes the mirror task without sleeps.
    talk.send_direct_exchange("Thanks.", &["You are welcome."], "You are welcome.");
    talk.wait_for_text_in_outline("You are welcome.");
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, direct_answer),
        1,
        "in-flight direct voice answer must still stand once when an agent finishes mid-response: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, agent_answer),
        1,
        "later readback of the agent answer must not be written twice: {turns:?}"
    );
}

#[test]
fn talk_noise_before_readback_response_started_does_not_duplicate_readback() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-noise-before-readback");

    let since = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check inventory.",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.created",
        "response": { "conversation_id": "conv_1" },
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_inv_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check inventory." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let after_ack = talk.consume_silent_handover_ack(since);
    let run_id = talk.wait_active_prompt("Check inventory.");
    let agent_answer = "Inventory is fully stocked.";
    talk.agent_writes(&run_id, agent_answer);
    talk.agent_completes();
    talk.wait_client_frame_since(after_ack, "inventory tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(after_ack, "response.create after inventory tool", |f| {
        f["type"] == "response.create"
    });

    // Person makes a brief sound after tool completion but BEFORE ResponseStarted arrives.
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_started" }));
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_stopped" }));

    // The readback response still follows and must not be duplicated into pane history.
    talk.send_out_of_band_reply(&[agent_answer], agent_answer);

    // Trailing direct turn synchronizes the mirror task without sleeps.
    talk.send_direct_exchange("Got it.", &["Sure thing."], "Sure thing.");
    talk.wait_for_text_in_outline("Sure thing.");
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, agent_answer),
        1,
        "readback after pre-response speech onset must still stand once: {turns:?}"
    );
    assert_eq!(count_text_in_outline(&turns, "Sure thing."), 1);
}

#[test]
fn prompt_the_agent_returns_plain_spoken_only_sentences_for_stopped_and_still_working() {
    use crate::voice_capabilities::duplex::AgentToolInvoker;
    use crate::voice_capabilities::{
        AgentPromptOutcomeHandler, AgentToolInvocation, AgentToolOutcome, SpokenAgentToolBridge,
    };
    use std::sync::Arc;
    use std::time::Duration;

    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id) = owners_room(&harness);
    let LocalDaemonResponse::SessionAttached { attachment } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            crate::local::AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "voice-conversation".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
            },
        ))
        .unwrap()
    else {
        panic!("expected SessionAttached");
    };
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "cmd-step-by-step-outcomes",
        None,
        None,
        &LocalDaemonRequest::VoiceConversation(VoiceConversationRequest {
            command: start(&session_id, &agent_id),
        }),
    );
    let asker = Arc::new(super::super::voice_conversation::PromptTheAgent {
        router: harness.router_for_test(),
        command,
        attachment_id: attachment.id().to_owned(),
    });

    // 1) Agent stops without an answer: plain sentence (never Err/DaemonError::to_string()),
    //    and stored_in_pane = false so live Talk still mirrors its spoken explanation.
    let asker_for_stopped = Arc::clone(&asker);
    let stopped_handler: AgentPromptOutcomeHandler =
        Arc::new(move |invocation: AgentToolInvocation| {
            let asker = Arc::clone(&asker_for_stopped);
            Box::pin(async move {
                asker
                    .ask_with_timeout(
                        &invocation.room_session_id,
                        &invocation.agent_id,
                        &invocation.prompt,
                        Duration::from_secs(5),
                    )
                    .await
            })
        });
    let bridge_stopped = SpokenAgentToolBridge::from_outcome(stopped_handler);

    let ask_task = harness.spawn_test_task({
        let session_id = session_id.clone();
        let agent_id = agent_id.clone();
        async move {
            bridge_stopped
                .invoke_agent_outcome(&session_id, &agent_id, "Deploy now.")
                .await
        }
    });
    wait_until("active prompt for stop test", || {
        harness.with_app(|app| {
            let session = app.sessions().get_session(&session_id).ok()?;
            session
                .active_prompt_for_agent(&agent_id)
                .filter(|p| p.prompt() == "Deploy now.")
                .map(|_| ())
        })
    });
    let LocalDaemonResponse::SessionAttached { attachment: term } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            crate::local::AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "person-terminal".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
            },
        ))
        .unwrap()
    else {
        panic!("expected SessionAttached");
    };
    harness
        .dispatch(LocalDaemonRequest::CancelActivePrompt(
            crate::local::CancelActivePromptRequest {
                session_id: session_id.clone(),
                attachment_id: term.id().to_owned(),
                target_agent_id: Some(agent_id.clone()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            },
        ))
        .unwrap();
    let outcome_stopped = harness.block_on(ask_task).unwrap().unwrap();
    assert_eq!(
        outcome_stopped,
        AgentToolOutcome::spoken_only("The agent stopped without an answer.")
    );

    // 2) Agent still working past the wait timeout: plain sentence for both step-by-step and live
    //    Talk, with stored_in_pane = false.
    let asker_for_timeout = Arc::clone(&asker);
    let timeout_handler: AgentPromptOutcomeHandler =
        Arc::new(move |invocation: AgentToolInvocation| {
            let asker = Arc::clone(&asker_for_timeout);
            Box::pin(async move {
                asker
                    .ask_with_timeout(
                        &invocation.room_session_id,
                        &invocation.agent_id,
                        &invocation.prompt,
                        Duration::from_millis(50),
                    )
                    .await
            })
        });
    let bridge_timeout = SpokenAgentToolBridge::from_outcome(timeout_handler);
    let outcome_timeout = harness.block_on(async {
        bridge_timeout
            .invoke_agent_outcome(&session_id, &agent_id, "Run long migration.")
            .await
            .unwrap()
    });
    assert_eq!(
        outcome_timeout,
        AgentToolOutcome::spoken_only(
            "The agent is still working on it; the answer will be in its pane."
        )
    );
    let plain_step_by_step = harness.block_on(async {
        bridge_timeout
            .invoke_agent(&session_id, &agent_id, "Run another long task.")
            .await
            .unwrap()
    });
    assert_eq!(
        plain_step_by_step,
        "The agent is still working on it; the answer will be in its pane."
    );
}

#[test]
fn voice_conversation_captions_do_not_echo_onto_agent_reply_stream() {
    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id) = owners_room(&harness);
    let state = harness.runtime_state();
    let mut replies = state
        .voice_service()
        .replies()
        .listen(&session_id, &agent_id);

    state.record_voice_conversation_caption(
        &session_id,
        &agent_id,
        "vc-no-echo-1",
        "voice:vc-no-echo-1:t1",
        1,
        crate::local::VoiceCaptionSpeaker::Voice,
        "One moment, I am asking your agent.",
        "One moment, I am asking your agent.",
    );

    assert!(
        replies.try_recv().is_err(),
        "voice captions must never be echoed back onto voice.replies() (would cause a speech feedback loop)"
    );
}

/// Row 2776: an outside agent talks through the owner's microphone while the owner accepts it. What
/// it started ends with that; a conversation the owner started goes on.
#[test]
fn a_conversation_of_an_accepted_outside_agent_ends_when_the_owner_takes_the_acceptance_back() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-conversation-outside-agent");
    let harness = unlocked_vault_harness(&temp);
    let (session_id, agent_id) = owners_room(&harness);
    let state = harness.runtime_state();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let outside = |grant: &str, user: &str| {
        let mut caller = crate::runtime::command::KernelCaller::default()
            .with_connection_class(crate::local::KernelConnectionClass::ExternalAgent);
        caller.caller_id = grant.to_owned();
        caller.user_id = Some(user.to_owned());
        let response = harness.dispatch_with_caller(
            LocalDaemonRequest::VoiceConversation(VoiceConversationRequest {
                command: start(&session_id, &agent_id),
            }),
            caller,
        )?;
        let LocalDaemonResponse::VoiceConversation {
            result: VoiceConversationResult::Conversation { conversation },
        } = response
        else {
            panic!("expected its conversation");
        };
        Ok::<_, DaemonError>(conversation.conversation_id)
    };
    let take_back = |grant: &str| {
        harness.block_on_test_task(async {
            state
                .revoke_kernel_access(Some(owner), Some(grant), "test_done")
                .unwrap()
        });
    };
    let open = || state.voice_conversations().list(owner);

    let grant = state.insert_access_grant_for_test(&session_id);
    assert!(outside("no-such-grant", owner).is_err());
    assert!(outside(&grant, "a-guest").is_err());
    let its = outside(&grant, owner).unwrap();
    let _its_device = watched(&harness, &its);
    assert_eq!(open().len(), 1);
    take_back(&grant);
    wait_until("its conversation ends with the acceptance", || {
        open().is_empty().then_some(())
    });
    assert!(outside(&grant, owner).is_err());

    // The next one had ended before, and the owner talks when that agent's acceptance ends.
    let grant = state.insert_access_grant_for_test(&session_id);
    let its = outside(&grant, owner).unwrap();
    conversation_ended(&harness, &its);
    let VoiceConversationResult::Conversation { conversation: own } =
        conversation(&harness, None, start(&session_id, &agent_id)).unwrap()
    else {
        panic!("expected the owner's conversation");
    };
    let _own_device = watched(&harness, &own.conversation_id);
    take_back(&grant);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(open().len(), 1, "the owner's own conversation goes on");
}
