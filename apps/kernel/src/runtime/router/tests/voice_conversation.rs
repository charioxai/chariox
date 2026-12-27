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
    let request = harness.fixture_session_request("voice-conversation");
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
