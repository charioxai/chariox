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

/// A harness whose kernel Vault is set up and unlocked, so key lookups say what is there.
fn unlocked_vault_harness(temp: &crate::test_temp_dir::TestTempDir) -> LocalRouterTestHarness {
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
    LocalRouterTestHarness::with_config(config)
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
    guidance: Option<String>,
    response_creates: usize,
}

/// A live voice service stand-in on the OpenAI Realtime wire: after the session is set up it asks the agent once,
/// the way the live model passes the person's request on, finishes the immediate ack response, and records the
/// background answer guidance the kernel sends back.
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
                    Some("conversation.item.create") if event["item"]["role"] == "system" => {
                        seen.lock().unwrap().guidance = event["item"]["content"][0]["text"]
                            .as_str()
                            .map(str::to_owned);
                    }
                    Some("response.create") => {
                        let count = {
                            let mut guard = seen.lock().unwrap();
                            guard.response_creates += 1;
                            guard.response_creates
                        };
                        if count == 1 {
                            // Finish the immediate handover acknowledgement so the background
                            // agent answer can be delivered once ready.
                            for ack_frame in [
                                serde_json::json!({ "type": "response.created" }),
                                serde_json::json!({ "type": "response.done" }),
                            ] {
                                let _ = ws.send(Message::Text(ack_frame.to_string().into())).await;
                            }
                        }
                    }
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
    // The live engine reads its drill endpoint when the kernel starts; the whole process shares it, so each test that
    // talks to the stand-in runs in one of its own.
    std::env::set_var(
        "CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI",
        format!("ws://{}/v1/realtime", stand_in.local_addr().unwrap()),
    );
    let harness = unlocked_vault_harness(&temp);
    std::env::remove_var("CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI");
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

    fn voice_hears_ack(&self) -> String {
        wait_until("the immediate handover ack reaches the live voice", || {
            self.heard.lock().unwrap().tool_output.clone()
        })
    }

    fn voice_hears_answer(&self) -> String {
        wait_until("the agent's answer reaches the live voice", || {
            self.heard.lock().unwrap().guidance.clone()
        })
    }
}

#[test]
fn the_live_voice_passes_the_persons_request_to_the_agent_as_a_pane_turn_and_hears_its_answer() {
    crate::test_support::isolated_env_test!();
    let turn = live_turn("voice-conversation-turn", "Move the deploy to Thursday.");
    assert!(
        turn.voice_hears_ack()
            .contains("The answer is NOT back yet."),
        "live voice must get an immediate non-blocking handover ack"
    );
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

    // The agent's answer goes back to the live voice via background guidance, which then answers the person.
    let heard = turn.voice_hears_answer();
    assert!(
        heard.contains("Move the deploy to Thursday.")
            && heard.contains("Done: the deploy is on Thursday now."),
        "unexpected background answer guidance: {heard}"
    );
    wait_until("the live voice is asked to answer", || {
        (turn.heard.lock().unwrap().response_creates >= 2).then_some(())
    });
    conversation_ended(&turn.harness, &turn.conversation_id);
}

#[test]
fn a_turn_that_stops_early_tells_the_voice_what_the_agent_last_wrote() {
    crate::test_support::isolated_env_test!();
    let turn = live_turn("voice-conversation-stopped", "Summarize the release notes.");
    assert!(
        turn.voice_hears_ack()
            .contains("The answer is NOT back yet."),
        "live voice must get an immediate non-blocking handover ack"
    );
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

    let heard = turn.voice_hears_answer();
    assert!(
        heard.contains("Summarize the release notes.")
            && heard.contains(
                "The agent stopped before answering: You've hit your usage limit until 21:00."
            ),
        "unexpected early-stop guidance: {heard}"
    );
    conversation_ended(&turn.harness, &turn.conversation_id);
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
        Self::start_with_config(temp, config)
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
        config: crate::config::DaemonConfig,
    ) -> Self {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let stand_in = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var(
            "CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI",
            format!("ws://{}/v1/realtime", stand_in.local_addr().unwrap()),
        );
        let harness = LocalRouterTestHarness::with_config(config);
        std::env::remove_var("CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI");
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
        self.send_openai(serde_json::json!({ "type": "response.created" }));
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

    fn send_voice_reply(&self, voice_chunks: &[&str], voice_final: &str) {
        self.send_openai(serde_json::json!({ "type": "response.created" }));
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

    fn wait_guidance_and_speak_request(&self, since: usize, label: &str, needle: &str) {
        self.wait_client_frame_since(since, label, |f| {
            f["type"] == "conversation.item.create"
                && f["item"]["role"] == "system"
                && f.to_string().contains(needle)
        });
        let after_item = self.client_frame_count();
        let has_create_since = {
            let frames = self.client_frames.lock().unwrap();
            frames[since..after_item]
                .iter()
                .any(|f| f["type"] == "response.create")
        };
        if !has_create_since {
            self.wait_client_frame_since(since, "response.create after guidance", |f| {
                f["type"] == "response.create"
            });
        }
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
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session_id.to_owned(),
                after_sequence: None,
                include_prefetched_content: false,
                agent_ids: Some(vec![agent_id.to_owned()]),
                latest_prompt_count: Some(20),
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

    // 1) Verbatim readback (the exact 08:55 phone case) with an immediate background handover ack.
    let since = talk.client_frame_count();
    let handover_line = "I am asking the agent to check the deploy schedule.";
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check the deploy schedule.",
    }));
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_sched_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check the deploy schedule." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let run_id = talk.wait_active_prompt("Check the deploy schedule.");
    talk.wait_client_frame_since(since, "immediate ack tool output sent to voice", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since, "response.create for handover ack", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(&[handover_line], handover_line);

    let after_ack = talk.client_frame_count();
    let verbatim = "The deploy is confirmed for Thursday at ten.";
    talk.agent_writes(&run_id, verbatim);
    talk.agent_completes();
    talk.wait_guidance_and_speak_request(
        after_ack,
        "agent answer guidance sent to voice",
        verbatim,
    );
    talk.send_voice_reply(
        &["The deploy is confirmed ", "for Thursday at ten."],
        verbatim,
    );

    // 2) Paraphrase readback (the 08:54 phone case: 404 bytes vs 293 bytes).
    let since2 = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check the test suite.",
    }));
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_tests_2",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check the test suite." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let run_id2 = talk.wait_active_prompt("Check the test suite.");
    talk.wait_client_frame_since(since2, "second immediate ack tool output", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since2, "second ack response.create", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(
        &["Asked the agent to check tests."],
        "Asked the agent to check tests.",
    );

    let after_ack2 = talk.client_frame_count();
    let agent_text2 = "All forty-two unit and integration checks passed on the branch.";
    let paraphrase2 = "Every check passed cleanly.";
    talk.agent_writes(&run_id2, agent_text2);
    talk.agent_completes();
    talk.wait_guidance_and_speak_request(after_ack2, "second agent answer guidance", agent_text2);
    talk.send_voice_reply(&[paraphrase2], paraphrase2);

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
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_slow_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Run the slow check." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));
    let run_id = talk.wait_active_prompt("Run the slow check.");
    talk.wait_client_frame_since(since, "immediate ack for slow check", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since, "ack response.create for slow check", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(
        &["Asked the agent to run the slow check."],
        "Asked the agent to run the slow check.",
    );

    // While the slow agent is still working, person asks a simple question the voice answers directly.
    let direct_answer = "Two plus two is four.";
    talk.send_direct_exchange("What is two plus two?", &[direct_answer], direct_answer);
    talk.wait_for_text_in_outline(direct_answer);

    // Slow agent now finishes and voice reads back its answer.
    let after_direct = talk.client_frame_count();
    let slow_answer = "The slow check finished with zero warnings.";
    talk.agent_writes(&run_id, slow_answer);
    talk.agent_completes();
    talk.wait_guidance_and_speak_request(
        after_direct,
        "slow agent guidance sent to voice",
        slow_answer,
    );
    talk.send_voice_reply(&[slow_answer], slow_answer);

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
fn talk_interruption_mid_readback_leaks_nothing_and_keeps_next_direct_reply() {
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-barge-in-readback");

    let since = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "When does my package arrive?",
    }));
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_pkg_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "When does my package arrive?" }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let run_id = talk.wait_active_prompt("When does my package arrive?");
    talk.wait_client_frame_since(since, "immediate ack for package", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since, "ack response.create for package", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(&["Checking on your package."], "Checking on your package.");

    let after_ack = talk.client_frame_count();
    let agent_answer = "Your package arrives on Friday afternoon.";
    talk.agent_writes(&run_id, agent_answer);
    talk.agent_completes();
    talk.wait_guidance_and_speak_request(after_ack, "package answer guidance sent", agent_answer);
    let before_barge = talk.client_frame_count();

    // Voice begins reading back, then person interrupts mid-reading.
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio.delta",
        "delta": SILENT_PCM_B64,
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.delta",
        "delta": "Your package arrives ",
    }));
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_started" }));
    talk.wait_client_frame_since(before_barge, "response.cancel on barge-in", |f| {
        f["type"] == "response.cancel"
    });
    // Provider flushes the truncated cancelled readback transcript and ends the cancelled response.
    talk.send_openai(serde_json::json!({
        "type": "response.output_audio_transcript.done",
        "transcript": "Your package arrives",
    }));
    talk.send_openai(serde_json::json!({
        "type": "response.done",
        "response": { "status": "cancelled" },
    }));

    // Person's interrupting direct question must be answered and mirrored normally.
    let next_answer = "Today is Saturday.";
    talk.send_direct_exchange("What day is today?", &[next_answer], next_answer);
    talk.wait_for_text_in_outline(next_answer);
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
        "direct voice reply after barge-in must stand once: {turns:?}"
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
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_fail_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Deploy to staging." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));

    let _run_id = talk.wait_active_prompt("Deploy to staging.");
    talk.wait_client_frame_since(since, "immediate ack for deploy", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since, "ack response.create for deploy", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(
        &["Asked the agent to deploy."],
        "Asked the agent to deploy.",
    );

    let after_ack = talk.client_frame_count();
    // Agent stops without writing any answer in the pane.
    talk.agent_cancels_without_answer();
    talk.wait_guidance_and_speak_request(
        after_ack,
        "failure guidance sent to voice",
        "stopped without an answer",
    );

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
    let session_id;
    let agent_id;
    let agent_answer = "The build finished cleanly with zero errors.";
    let direct_answer = "Ready for the next step.";
    {
        let talk = ScriptedTalkHarness::start_with_config(
            crate::test_temp_dir::TestTempDir::new("talk-restart-inner"),
            config.clone(),
        );
        session_id = talk.session_id.clone();
        agent_id = talk.agent_id.clone();

        let since = talk.client_frame_count();
        talk.send_openai(serde_json::json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": "Check the build.",
        }));
        talk.send_openai(serde_json::json!({ "type": "response.created" }));
        talk.send_openai(serde_json::json!({
            "type": "response.function_call_arguments.done",
            "call_id": "call_restart_1",
            "name": "ask_chariox_agent",
            "arguments": serde_json::json!({ "prompt": "Check the build." }).to_string(),
        }));
        talk.send_openai(serde_json::json!({ "type": "response.done" }));

        let run_id = talk.wait_active_prompt("Check the build.");
        talk.wait_client_frame_since(since, "immediate ack for build", |f| {
            f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
        });
        talk.wait_client_frame_since(since, "ack response.create for build", |f| {
            f["type"] == "response.create"
        });
        talk.send_voice_reply(
            &["Asked the agent to check the build."],
            "Asked the agent to check the build.",
        );

        let after_ack = talk.client_frame_count();
        talk.agent_writes(&run_id, agent_answer);
        talk.agent_completes();
        talk.wait_guidance_and_speak_request(after_ack, "build answer guidance sent", agent_answer);
        talk.send_voice_reply(&[agent_answer], agent_answer);

        talk.send_direct_exchange("Are we ready?", &[direct_answer], direct_answer);
        talk.wait_for_text_in_outline(direct_answer);
        talk.end();
    }

    // Reopen a brand-new kernel router on the exact same operational.db & state.db.
    let restarted = LocalRouterTestHarness::with_config(config);
    let turns = outline_turns_from(&restarted, &session_id, &agent_id);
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
}

#[test]
fn talk_rt_join_sound_end_failure_and_interrupted_before_heard_keep_each_answer_once() {
    use base64::Engine as _;
    use std::time::Duration;
    crate::test_support::isolated_env_test!();
    let talk = ScriptedTalkHarness::start("talk-rt-join");
    let chunk_100ms_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 4_800]);
    let send_8x_voice_burst = |text: &str| {
        let first_audio = std::time::Instant::now();
        talk.send_openai(serde_json::json!({ "type": "response.created" }));
        for _ in 0..8 {
            talk.send_openai(serde_json::json!({
                "type": "response.output_audio.delta",
                "delta": chunk_100ms_b64,
            }));
            std::thread::sleep(Duration::from_millis(12));
        }
        talk.send_openai(serde_json::json!({
            "type": "response.output_audio_transcript.delta",
            "delta": text,
        }));
        talk.send_openai(serde_json::json!({
            "type": "response.output_audio_transcript.done",
            "transcript": text,
        }));
        talk.send_openai(serde_json::json!({ "type": "response.done" }));
        first_audio
    };

    // 1) Slow agent answer that waits until 800 ms 8x-speed sound finishes stands ONCE in history.
    let since1 = talk.client_frame_count();
    let handover1 = "I asked the agent to check staging.";
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check staging deploy.",
    }));
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_join_1",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check staging deploy." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));
    let run_id1 = talk.wait_active_prompt("Check staging deploy.");
    talk.wait_client_frame_since(since1, "ack1 tool output", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since1, "ack1 response.create", |f| {
        f["type"] == "response.create"
    });
    let first_audio1 = send_8x_voice_burst(handover1);
    let after_ack1 = talk.client_frame_count();
    let answer1 = "Staging deploy succeeded cleanly.";
    talk.agent_writes(&run_id1, answer1);
    talk.agent_completes();
    std::thread::sleep(Duration::from_millis(250));
    {
        let frames = talk.client_frames.lock().unwrap();
        assert!(
            !frames[after_ack1..]
                .iter()
                .any(|f| f["item"]["role"] == "system" && f.to_string().contains(answer1)),
            "agent answer must wait until 800 ms sound ends (elapsed {:?})",
            first_audio1.elapsed()
        );
    }
    talk.wait_guidance_and_speak_request(after_ack1, "answer1 guidance after sound", answer1);
    assert!(
        first_audio1.elapsed() >= Duration::from_millis(740),
        "answer1 delivered before sound ended: {:?}",
        first_audio1.elapsed()
    );
    talk.send_voice_reply(&[answer1], answer1);

    // 2) Agent failure spoken by the voice stands ONCE in conversation history too.
    let since2 = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Run broken task.",
    }));
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_join_2",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Run broken task." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));
    let _run_id2 = talk.wait_active_prompt("Run broken task.");
    talk.wait_client_frame_since(since2, "ack2 tool output", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since2, "ack2 response.create", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(
        &["Asked the agent to run the task."],
        "Asked the agent to run the task.",
    );
    let after_ack2 = talk.client_frame_count();
    talk.agent_cancels_without_answer();
    talk.wait_guidance_and_speak_request(
        after_ack2,
        "failure guidance sent",
        "stopped without an answer",
    );
    let spoken_failure = "The agent could not finish that task.";
    talk.send_voice_reply(&[spoken_failure], spoken_failure);

    // 3) Answer interrupted BEFORE it was heard (both mid-sound AND after guidance before PlayAudio)
    //    is delivered again after the person's turn and NOT written twice in pane history.
    let since3 = talk.client_frame_count();
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check invoice status.",
    }));
    talk.send_openai(serde_json::json!({ "type": "response.created" }));
    talk.send_openai(serde_json::json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_join_3",
        "name": "ask_chariox_agent",
        "arguments": serde_json::json!({ "prompt": "Check invoice status." }).to_string(),
    }));
    talk.send_openai(serde_json::json!({ "type": "response.done" }));
    let run_id3 = talk.wait_active_prompt("Check invoice status.");
    talk.wait_client_frame_since(since3, "ack3 tool output", |f| {
        f["type"] == "conversation.item.create" && f["item"]["type"] == "function_call_output"
    });
    talk.wait_client_frame_since(since3, "ack3 response.create", |f| {
        f["type"] == "response.create"
    });
    talk.send_voice_reply(
        &["Checking invoice status now."],
        "Checking invoice status now.",
    );
    let after_ack3 = talk.client_frame_count();
    let answer3 = "Invoice seven is paid in full.";
    talk.agent_writes(&run_id3, answer3);
    talk.agent_completes();
    talk.wait_guidance_and_speak_request(after_ack3, "first delivery of answer3", answer3);

    // Person interrupts BEFORE any PlayAudio of answer3 is heard!
    let before_requeue = talk.client_frame_count();
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_started" }));
    std::thread::sleep(Duration::from_millis(60));
    let direct_mid = "Six.";
    talk.send_openai(serde_json::json!({ "type": "input_audio_buffer.speech_stopped" }));
    talk.send_openai(serde_json::json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "What is three plus three?",
    }));
    talk.send_voice_reply(&[direct_mid], direct_mid);

    // After the person's turn finishes sounding, answer3 MUST be delivered again!
    talk.wait_guidance_and_speak_request(before_requeue, "redelivery of unheard answer3", answer3);
    talk.send_voice_reply(&[answer3], answer3);

    // Trailing direct exchange synchronizes history mirror before ending.
    talk.send_direct_exchange("All done?", &["All done."], "All done.");
    talk.wait_for_text_in_outline("All done.");
    talk.end();

    let turns = talk.outline_turns();
    assert_eq!(
        count_text_in_outline(&turns, handover1),
        1,
        "handover sentence must stand once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, answer1),
        1,
        "sound-end-waited agent answer must stand once (not doubled): {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, spoken_failure),
        1,
        "spoken agent failure reason must stand once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, direct_mid),
        1,
        "interrupting direct answer must stand once: {turns:?}"
    );
    assert_eq!(
        count_text_in_outline(&turns, answer3),
        1,
        "redelivered unheard agent answer must stand once (not written twice): {turns:?}"
    );
}
