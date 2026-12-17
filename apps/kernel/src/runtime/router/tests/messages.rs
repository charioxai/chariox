use std::sync::Arc;

use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    GetPersonInboxRequest, LocalDaemonRequest, LocalDaemonResponse, MessagesAgentRef,
    MessagesCommand, MessagesRequest, MessagesResult, MessagesRules, PersonInboxCardBody,
    PersonInboxNoticeAction, RespondToInteractionRequest, SmsAutoReplyMode, SmsContactRule,
    SmsRule, SmsSenderKind,
};
use crate::messages::sms_backend::MockSmsBackend;
use crate::transport::runtime_tools::{
    MESSAGES_GET_RULES, MESSAGES_LIST_THREADS, MESSAGES_PROPOSE_REPLY, MESSAGES_READ_THREAD,
    MESSAGES_SEND, MESSAGES_SET_RULES,
};

fn messages(
    harness: &LocalRouterTestHarness,
    user: &str,
    command: MessagesCommand,
) -> MessagesResult {
    let response = harness
        .dispatch_as_user(
            user,
            LocalDaemonRequest::Messages(MessagesRequest { command }),
        )
        .expect("messages request should succeed");
    let LocalDaemonResponse::Messages { result } = response else {
        panic!("expected Messages response, got {response:?}");
    };
    result
}

#[test]
fn messages_router_handles_send_receive_inbox_notice_and_mark_read_clear() {
    check_sms_inbox(LocalRouterTestHarness::new());
}

#[test]
fn messages_inbox_uses_the_enrolled_owner_even_without_rooms() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "alice".into(),
        realm_id: "test-realm".into(),
        relay_url: "wss://relay.example.test".into(),
        machine_id: Some(config.host_machine_id.clone()),
        ..Default::default()
    });
    let harness = LocalRouterTestHarness::with_config(config);
    assert_eq!(harness.runtime_state().kernel_owner_user_id(), "alice");
    check_sms_inbox(harness);
}

fn check_sms_inbox(harness: LocalRouterTestHarness) {
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&backend) as _);

    // Status reflects capable modem and 0 unread.
    let MessagesResult::Status { status } = messages(&harness, "alice", MessagesCommand::Status)
    else {
        panic!("expected status");
    };
    assert!(status.sms_capable);
    assert_eq!(status.modem_name.as_deref(), Some("mock-modem"));
    assert_eq!(status.unread_count, 0);

    // Receive an incoming SMS via the modem backend and feed it through handle_incoming_sms_event.
    let item = backend.push_incoming("+15550000101", "Are you free at 6?", 1_700_000_010_000);
    let event = harness.block_on_test_task(async {
        let state = harness.runtime_state();
        let ev = state
            .messages_service()
            .ingest_modem_sms("alice", item)
            .await
            .unwrap()
            .expect("event");
        state.handle_incoming_sms_event(ev.clone()).await;
        ev
    });
    assert_eq!(
        backend.modem_slot_count(),
        0,
        "SIM slot cleared after commit"
    );

    // Notification Center receives an incoming_sms_notice_origin_kernel notice with OpenMessages action.
    let LocalDaemonResponse::PersonInbox { cards, .. } = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
        )
        .expect("person inbox")
    else {
        panic!("expected PersonInbox");
    };
    let sms_notice = cards.iter().find_map(|card| match &card.body {
        PersonInboxCardBody::Notice(n)
            if matches!(
                n.action.as_ref(),
                Some(PersonInboxNoticeAction::OpenMessages { thread_id, .. })
                if thread_id == &event.thread.thread_id
            ) =>
        {
            Some(n)
        }
        _ => None,
    });
    assert!(
        sms_notice.is_some(),
        "expected incoming SMS notice with OpenMessages action in inbox"
    );

    let LocalDaemonResponse::PersonInbox { cards, .. } = harness
        .dispatch_as_user(
            "bob",
            LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
        )
        .expect("another user's inbox")
    else {
        panic!("expected PersonInbox");
    };
    assert!(cards.is_empty(), "another user must not see the SMS notice");

    // Reading the thread clears unread count AND dismisses the Notification Center notice.
    let MessagesResult::MarkedRead { unread_count, .. } = messages(
        &harness,
        "alice",
        MessagesCommand::MarkRead {
            thread_id: event.thread.thread_id.clone(),
            up_to_seq: None,
        },
    ) else {
        panic!("expected MarkedRead");
    };
    assert_eq!(unread_count, 0);

    let LocalDaemonResponse::PersonInbox { cards, .. } = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
        )
        .expect("person inbox after read")
    else {
        panic!("expected PersonInbox");
    };
    let still_present = cards.iter().any(|card| match &card.body {
        PersonInboxCardBody::Notice(n) => matches!(
            n.action.as_ref(),
            Some(PersonInboxNoticeAction::OpenMessages { thread_id, .. })
            if thread_id == &event.thread.thread_id
        ),
        _ => false,
    });
    assert!(
        !still_present,
        "reading the SMS thread must dismiss its Notification Center notice"
    );
}

#[test]
fn messages_agent_tools_support_parity_and_ask_me_approval_card_and_deny_guests() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let harness = LocalRouterTestHarness::with_config(config);
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&backend) as _);

    // Create owner Room + owner agent, plus a guest agent in the same Room.
    let request = harness
        .fixture_session_request("messages-tools-room")
        .with_owner_user_id("alice");
    let (session, owner_agent, guest_agent) = harness.with_app_mut(|app| {
        let (session, owner_agent) = crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap();
        let guest_agent = crate::app::KernelSessionService::new(app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_owner_user_id("bob"),
            )
            .unwrap();
        (session, owner_agent, guest_agent)
    });

    // Seed an incoming SMS from +15550000202.
    let item = backend.push_incoming("+15550000202", "Can you make lunch?", 1_700_000_020_000);
    let thread_id = harness.block_on_test_task(async {
        harness
            .runtime_state()
            .messages_service()
            .ingest_modem_sms("alice", item)
            .await
            .unwrap()
            .unwrap()
            .thread
            .thread_id
    });

    // Guest agent is refused access to the phone owner's SMS.
    let guest_err = harness.block_on_test_task(async {
        harness
            .runtime_state()
            .dispatch_meta_runtime_tool_call_for_agent(
                session.id(),
                guest_agent.id(),
                MESSAGES_LIST_THREADS,
                serde_json::json!({}),
            )
            .await
    });
    assert!(guest_err.is_err(), "guest agent must not read owner SMS");

    // Owner's agent lists threads, reads thread, updates rules, and sends with agent attribution.
    let list_res = harness
        .block_on_test_task(async {
            harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    session.id(),
                    owner_agent.id(),
                    MESSAGES_LIST_THREADS,
                    serde_json::json!({}),
                )
                .await
        })
        .expect("list_threads");
    assert!(list_res.ok);
    assert_eq!(list_res.payload["threads"].as_array().unwrap().len(), 1);

    let read_res = harness
        .block_on_test_task(async {
            harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    session.id(),
                    owner_agent.id(),
                    MESSAGES_READ_THREAD,
                    serde_json::json!({ "thread_id": thread_id }),
                )
                .await
        })
        .expect("read_thread");
    assert_eq!(
        read_res.payload["messages"][0]["body"],
        "Can you make lunch?"
    );

    let set_rules_res = harness
        .block_on_test_task(async {
            harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    session.id(),
                    owner_agent.id(),
                    MESSAGES_SET_RULES,
                    serde_json::json!({
                        "default_rule": { "mode": "ask_me", "instruction": "Say I am busy" },
                        "contact_rules": [{ "peer": "+15550000202", "mode": "auto_reply", "instruction": "Say yes" }],
                        "default_agent": { "session_id": session.id(), "agent_id": owner_agent.id() }
                    }),
                )
                .await
        })
        .expect("set_rules");
    assert!(set_rules_res.ok);

    let get_rules_res = harness
        .block_on_test_task(async {
            harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    session.id(),
                    owner_agent.id(),
                    MESSAGES_GET_RULES,
                    serde_json::json!({}),
                )
                .await
        })
        .expect("get_rules");
    let saved_rules: MessagesRules =
        serde_json::from_value(get_rules_res.payload["rules"].clone()).unwrap();
    assert_eq!(
        saved_rules,
        MessagesRules {
            default_rule: SmsRule {
                mode: SmsAutoReplyMode::AskMe,
                instruction: "Say I am busy".into(),
            },
            contact_rules: vec![SmsContactRule {
                peer: "+15550000202".into(),
                mode: SmsAutoReplyMode::AutoReply,
                instruction: "Say yes".into(),
            }],
            default_agent: Some(MessagesAgentRef {
                session_id: session.id().into(),
                agent_id: owner_agent.id().into(),
            }),
        }
    );

    let send_res = harness
        .block_on_test_task(async {
            harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    session.id(),
                    owner_agent.id(),
                    MESSAGES_SEND,
                    serde_json::json!({ "to": thread_id, "body": "Yes, see you at noon!" }),
                )
                .await
        })
        .expect("send");
    assert_eq!(send_res.payload["message"]["sent_by"], "agent");
    assert_eq!(send_res.payload["message"]["agent_id"], owner_agent.id());
    assert_eq!(backend.sent_messages().len(), 1);

    // ask_me flow: agent proposes a reply -> raises sms_reply_approval card -> person taps Send -> SMS delivered.
    let propose_res = harness
        .block_on_test_task(async {
            harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    session.id(),
                    owner_agent.id(),
                    MESSAGES_PROPOSE_REPLY,
                    serde_json::json!({ "thread_id": thread_id, "body": "Running 5 min late" }),
                )
                .await
        })
        .expect("propose_reply");
    let card_id = propose_res.payload["card_id"].as_str().unwrap().to_string();
    assert_eq!(backend.sent_messages().len(), 1, "not sent before approval");

    // The approval card is visible in PersonInbox (Notification Center) with Send/Cancel choices.
    let LocalDaemonResponse::PersonInbox { cards, .. } = harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
        )
        .expect("get person inbox")
    else {
        panic!("expected PersonInbox response");
    };
    let approval_card = cards
        .iter()
        .find(|card| card.card_id == card_id)
        .expect("sms_reply_approval card should appear in PersonInbox");
    match &approval_card.body {
        PersonInboxCardBody::NeedsYou { interaction } => {
            assert_eq!(interaction.choices().len(), 2);
            assert_eq!(interaction.choices()[0].id(), "send");
            assert_eq!(interaction.choices()[1].id(), "cancel");
        }
        other => panic!("expected NeedsYou approval card, got {other:?}"),
    }

    harness
        .dispatch_as_user(
            "alice",
            LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                session_id: session.id().to_string(),
                interaction_id: card_id,
                choice_id: "send".into(),
                custom_reply: None,
                passkey: None,
                passkey_remember_minutes: None,
            }),
        )
        .expect("answer approval card");

    // Wait briefly for the spawned Send settlement task to deliver the SMS.
    harness.block_on_test_task(async {
        for _ in 0..40 {
            if backend.sent_messages().len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });
    assert_eq!(
        backend.sent_messages().len(),
        2,
        "approved reply sent via modem"
    );
    let (_, msgs) = harness
        .runtime_state()
        .messages_service()
        .get_thread("alice", &thread_id, None, None)
        .unwrap();
    let approved = msgs.last().unwrap();
    assert_eq!(approved.body, "Running 5 min late");
    assert_eq!(approved.sent_by, SmsSenderKind::Agent);
}

#[test]
fn messages_command_payload_redacts_body_and_phone_number() {
    let request = LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::Send {
            to: "+15550000999".into(),
            body: "Secret verification 482910".into(),
        },
    });
    let cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cmd-sms-redact",
        None,
        None,
        &request,
    );
    let serialized = serde_json::to_string(&cmd.payload).unwrap();
    assert!(!serialized.contains("15550000999"));
    assert!(!serialized.contains("482910"));
    assert!(!serialized.contains("Secret verification"));
    assert_eq!(cmd.command_type, "messages");
}

#[test]
fn messages_tools_are_hardware_gated_and_never_upfront() {
    let upfront_json: serde_json::Value =
        serde_json::from_str(include_str!("../../../../agent_upfront_tools.json"))
            .expect("agent_upfront_tools.json parses");
    let upfront_text = upfront_json.to_string();
    assert!(
        !upfront_text.contains("chariox.messages."),
        "SMS tools must load progressively on demand, never upfront"
    );

    assert!(!crate::transport::runtime_tools::meta_runtime_tool_specs()
        .iter()
        .any(|spec| spec.name.starts_with("chariox.messages.")));

    check_messages_discovery(false);
    check_messages_discovery(true);
}

fn check_messages_discovery(meta: bool) {
    let mut config = crate::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let harness = LocalRouterTestHarness::with_config(config);
    let token = "sms-gate-token";
    let request = harness
        .fixture_session_request("ws-sms-gate")
        .with_owner_user_id("alice");
    harness.with_app_mut(|app| {
        let (session, owner_agent) = crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap();
        if meta {
            app.agents_mut()
                .activate_agent_meta_mode(owner_agent.id(), None)
                .unwrap();
        }
        let launch_req = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "codex",
            "codex",
            "default",
            "gpt-6.2-sol",
        )
        .with_agent_id(owner_agent.id())
        .with_client_interface(crate::provider::ProviderClientInterface::Chariox)
        .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:1/mcp",
            token,
        ));
        let launch = crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "codex".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://codex".into()),
        };
        let mut run = crate::provider::RuntimeProviderRun::new("run-sms-gate", &launch_req, launch);
        run.mark_running();
        app.providers_mut().insert_run_for_test(run);
    });

    // Non-SMS machine: zero chariox.messages.* tools listed.
    harness
        .runtime_state()
        .set_messages_backend(Arc::new(MockSmsBackend::incapable()));
    // A desktop system bus accepts signal subscriptions without a cellular modem.
    let _desktop_feed = harness.block_on_test_task(async {
        harness
            .runtime_state()
            .messages_service()
            .subscribe_modem_incoming()
            .await
            .unwrap()
            .expect("system bus subscription")
    });
    let desktop_specs = harness
        .runtime_state()
        .runtime_tool_specs_for_auth_token(token);
    assert!(
        !desktop_specs
            .iter()
            .any(|spec| spec.name.starts_with("chariox.messages.")),
        "non-SMS machines must not expose chariox.messages.* tools"
    );

    // SMS-capable machine: all 6 chariox.messages.* tools listed (deferred).
    harness
        .runtime_state()
        .set_messages_backend(Arc::new(MockSmsBackend::capable("qcom-sms")));
    let phone_specs = harness
        .runtime_state()
        .runtime_tool_specs_for_auth_token(token);
    let msg_names: Vec<&str> = phone_specs
        .iter()
        .filter(|spec| spec.name.starts_with("chariox.messages."))
        .map(|spec| spec.name.as_str())
        .collect();
    assert_eq!(msg_names.len(), 6);
    for expected in [
        MESSAGES_LIST_THREADS,
        MESSAGES_READ_THREAD,
        MESSAGES_SEND,
        MESSAGES_GET_RULES,
        MESSAGES_SET_RULES,
        MESSAGES_PROPOSE_REPLY,
    ] {
        let normalized = format!("mcp__chariox__{}", expected.replace('.', "_"));
        assert_eq!(
            crate::transport::runtime_tools::canonical_room_tool_name(&normalized),
            Some(expected)
        );
        assert!(
            msg_names.contains(&expected),
            "SMS-capable machine must expose {expected}, got {msg_names:?}"
        );
    }
}

#[test]
fn messages_resource_feed_notifies_on_inbound_and_mark_read_without_polling() {
    let harness = LocalRouterTestHarness::new();
    let backend = Arc::new(MockSmsBackend::capable("qcom-feed"));
    harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&backend) as _);

    let signal = harness.runtime_state().messages_changes();
    let initial = signal.sequence();

    // Incoming SMS bumps the messages change signal.
    let item = backend.push_incoming("+15550000303", "Ping over feed", 1_700_000_030_000);
    let thread_id = harness.block_on_test_task(async {
        let state = harness.runtime_state();
        let ev = state
            .messages_service()
            .ingest_modem_sms("alice", item)
            .await
            .unwrap()
            .expect("event");
        state.handle_incoming_sms_event(ev.clone()).await;
        ev.thread.thread_id
    });
    let after_inbound = signal.sequence();
    assert!(
        after_inbound > initial,
        "incoming SMS must bump messages_changes ({after_inbound} > {initial})"
    );

    // Marking the thread read bumps the change signal again so unread badge clears live.
    let _ = messages(
        &harness,
        "alice",
        MessagesCommand::MarkRead {
            thread_id,
            up_to_seq: None,
        },
    );
    let after_read = signal.sequence();
    assert!(
        after_read > after_inbound,
        "mark_read must bump messages_changes ({after_read} > {after_inbound})"
    );
}

#[test]
fn messages_reach_requires_a_live_owner_run_and_attributes_agent_sends() {
    use crate::local::KernelConnectionClass;
    use crate::runtime::command::KernelCaller;

    let harness = LocalRouterTestHarness::new();
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    harness
        .runtime_state()
        .set_messages_backend(backend.clone());
    let request = harness.fixture_session_request("messages-owner-cli");
    let (session, agent) = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
    });
    harness.launch_workflow_test_provider(session.id(), agent.id());
    let run = harness.wait_for_active_provider_run(session.id());
    let dispatch = |run: &str, user: &str, command| {
        let mut caller =
            KernelCaller::default().with_connection_class(KernelConnectionClass::KernelAgent);
        caller.caller_id = format!("reach:{run}");
        caller.user_id = Some(user.to_owned());
        harness.dispatch_with_caller(
            LocalDaemonRequest::Messages(MessagesRequest { command }),
            caller,
        )
    };
    let owner = agent.owner_user_id();
    assert!(dispatch("expired", owner, MessagesCommand::Status).is_err());
    assert!(dispatch(&run, "different-owner", MessagesCommand::Status).is_err());
    let status = dispatch(&run, owner, MessagesCommand::Status)
        .expect("live owner can read Messages status");
    let mut reply = serde_json::to_value(status).unwrap();
    crate::runtime::external_response::project_response_value(&mut reply)
        .expect("the CLI must return the authorized Messages reply");
    assert_eq!(reply["Messages"]["result"]["status"]["sms_capable"], true);
    let LocalDaemonResponse::Messages {
        result: MessagesResult::Sent { message, .. },
    } = dispatch(
        &run,
        owner,
        MessagesCommand::Send {
            to: "+15550000101".into(),
            body: "On my way".into(),
        },
    )
    .expect("live owner can send")
    else {
        panic!("expected an outgoing message")
    };
    assert_eq!(message.sent_by, SmsSenderKind::Agent);
    assert_eq!(message.agent_id.as_deref(), Some(agent.id()));
    assert_eq!(message.session_id.as_deref(), Some(session.id()));
    assert_eq!(backend.sent_messages().len(), 1);
}

#[test]
fn messages_partial_read_preserves_the_newer_notice_in_the_same_thread() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    state.set_messages_backend(backend.clone());
    let receive = |sender: &str, body: &str, at| {
        let item = backend.push_incoming(sender, body, at);
        harness.block_on_test_task(async {
            let event = state
                .messages_service()
                .ingest_modem_sms("alice", item)
                .await
                .unwrap()
                .expect("incoming message");
            let message = event.message.clone();
            state.handle_incoming_sms_event(event).await;
            message
        })
    };
    let notices = || {
        let LocalDaemonResponse::PersonInbox { cards, .. } = harness
            .dispatch_as_user(
                "alice",
                LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
            )
            .unwrap()
        else {
            panic!("expected inbox")
        };
        cards
            .into_iter()
            .filter_map(|card| {
                let PersonInboxCardBody::Notice(notice) = card.body else {
                    return None;
                };
                match notice.action {
                    Some(PersonInboxNoticeAction::OpenMessages { thread_id, .. }) => {
                        Some(thread_id)
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>()
    };
    let first = receive("Delivery", "First", 1_700_000_000_000);
    let thread_id = first.thread_id;
    let MessagesResult::Thread {
        messages: displayed,
        ..
    } = messages(
        &harness,
        "alice",
        MessagesCommand::GetThread {
            thread_id: thread_id.clone(),
            limit: None,
            before_seq: None,
        },
    )
    else {
        panic!("expected thread")
    };
    let mark = |seq| {
        let MessagesResult::MarkedRead { unread_count, .. } = messages(
            &harness,
            "alice",
            MessagesCommand::MarkRead {
                thread_id: thread_id.clone(),
                up_to_seq: Some(seq),
            },
        ) else {
            panic!("expected read receipt")
        };
        unread_count
    };
    let second = receive("Delivery", "Second", 1_700_000_000_001);
    assert_eq!(mark(displayed.last().unwrap().seq), 1);
    assert_eq!(
        notices(),
        std::slice::from_ref(&thread_id),
        "newer unread SMS lost its notice"
    );

    // The global unread count cannot decide whether to clear this thread.
    let other = receive("Dispatch", "Other", 1_700_000_000_002);
    assert_eq!(mark(second.seq), 1);
    // A delayed notification must not recreate a card the receipt already cleared.
    harness.block_on_test_task(async {
        state
            .notify_incoming_sms(
                "alice",
                &thread_id,
                &second.message_id,
                "Delivery",
                "Second",
            )
            .await
            .unwrap();
    });
    assert_eq!(notices(), [other.thread_id]);
}
