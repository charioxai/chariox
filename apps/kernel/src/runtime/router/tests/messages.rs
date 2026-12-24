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

/// Row 1968: a deleted message is not left in the Notification Center while another one of its thread is unread.
#[test]
fn row_1968_the_notice_forgets_a_deleted_message() {
    let harness = LocalRouterTestHarness::new();
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&backend) as _);
    let receive = |body: &str, at_ms: u64| {
        let item = backend.push_incoming("+15550000101", body, at_ms);
        harness.block_on_test_task(async {
            let state = harness.runtime_state();
            let event = state
                .messages_service()
                .ingest_modem_sms("alice", item)
                .await
                .unwrap()
                .expect("event");
            state.handle_incoming_sms_event(event.clone()).await;
            event.message.message_id
        })
    };
    let shown = || {
        let LocalDaemonResponse::PersonInbox { cards, .. } = harness
            .dispatch_as_user(
                "alice",
                LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
            )
            .expect("person inbox")
        else {
            panic!("expected PersonInbox");
        };
        cards
            .into_iter()
            .filter_map(|card| match card.body {
                PersonInboxCardBody::Notice(notice) => notice.body,
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let delete = |message_id: String| {
        messages(
            &harness,
            "alice",
            MessagesCommand::DeleteMessage { message_id },
        )
    };
    let first = receive("The first one", 1_700_000_010_000);
    let second = receive("The second one", 1_700_000_020_000);
    assert_eq!(shown(), ["The second one"]);

    delete(second);
    assert_eq!(shown(), ["The first one"]);
    delete(first);
    assert!(shown().is_empty(), "nothing is left to read in the thread");

    // A notice the person dismissed is still in the file: the deleted words leave it too.
    let kept = || {
        let notices = harness
            .runtime_state()
            .durable_state_store()
            .person_inbox_all_notices("alice", crate::session::unix_epoch_ms())
            .unwrap();
        let bodies = notices.into_iter().filter_map(|notice| notice.body);
        bodies.collect::<Vec<_>>().join("|")
    };
    let dismiss_all = || {
        let inbox = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
        let LocalDaemonResponse::PersonInbox { cards, .. } =
            harness.dispatch_as_user("alice", inbox).unwrap()
        else {
            panic!("expected PersonInbox");
        };
        let change =
            LocalDaemonRequest::SetInboxCardState(crate::local::SetInboxCardStateRequest {
                card_ids: cards.into_iter().map(|card| card.card_id).collect(),
                change: crate::local::InboxCardChange::Dismiss {},
            });
        harness.dispatch_as_user("alice", change).unwrap();
        assert!(shown().is_empty(), "dismissed");
    };
    let third = receive("The third one", 1_700_000_030_000);
    let fourth = receive("The fourth one", 1_700_000_040_000);
    dismiss_all();
    assert!(kept().contains("The fourth one"));
    delete(fourth);
    assert!(!kept().contains("The fourth one"), "{}", kept());
    assert!(shown().is_empty(), "a dismissed notice does not come back");
    delete(third);
    assert_eq!(kept(), "");
}

/// Row 1968: when "deleted" is answered, the file has no word of the text any more, also not in a notice, whether it was
/// dismissed or not.
#[test]
fn row_1968_deleted_is_answered_when_the_file_has_no_word_of_it() {
    let config = crate::config::DaemonConfig::for_tests();
    let file = config.durable_state_path();
    let harness = LocalRouterTestHarness::with_config(config);
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&backend) as _);
    let receive = |peer: &str, body: &str, at_ms: u64| {
        let item = backend.push_incoming(peer, body, at_ms);
        harness.block_on_test_task(async {
            let state = harness.runtime_state();
            let event = state
                .messages_service()
                .ingest_modem_sms("alice", item)
                .await
                .unwrap()
                .expect("event");
            state.handle_incoming_sms_event(event.clone()).await;
            event.message
        })
    };
    let holds = |words: &str| {
        let mut log = file.clone().into_os_string();
        log.push("-wal");
        [file.clone(), log.into()].iter().any(|file| {
            std::fs::read(file).is_ok_and(|bytes| {
                bytes
                    .windows(words.len())
                    .any(|part| part == words.as_bytes())
            })
        })
    };
    let delete = |command| messages(&harness, "alice", command);

    receive("+15550000101", "STAYSWORDS", 1_700_000_010_000);
    let last = receive("+15550000101", "GONEWORDS one", 1_700_000_020_000);
    let other = receive("+15550000102", "GONEWORDS two", 1_700_000_030_000);
    assert!(holds("GONEWORDS one") && holds("GONEWORDS two"));
    delete(MessagesCommand::DeleteMessage {
        message_id: last.message_id,
    });
    assert!(!holds("GONEWORDS one"), "a message, its notice shown");
    assert!(holds("STAYSWORDS"));
    delete(MessagesCommand::DeleteThread {
        thread_id: other.thread_id,
    });
    assert!(!holds("GONEWORDS two"), "a conversation, its notice shown");

    let dismissed = receive("+15550000102", "GONEWORDS three", 1_700_000_040_000);
    let notices = harness
        .runtime_state()
        .durable_state_store()
        .person_inbox_all_notices("alice", crate::session::unix_epoch_ms())
        .unwrap();
    let change = LocalDaemonRequest::SetInboxCardState(crate::local::SetInboxCardStateRequest {
        card_ids: notices.into_iter().map(|notice| notice.card_id).collect(),
        change: crate::local::InboxCardChange::Dismiss {},
    });
    harness.dispatch_as_user("alice", change).unwrap();
    delete(MessagesCommand::DeleteThread {
        thread_id: dismissed.thread_id,
    });
    assert!(
        !holds("GONEWORDS three"),
        "a conversation, its notice dismissed"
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
                        "contact_rules": [{ "peer": "+15550000202", "mode": "ask_me", "instruction": "Say yes" }],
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
                mode: SmsAutoReplyMode::AskMe,
                instruction: "Say yes".into(),
            }],
            default_agent: Some(MessagesAgentRef {
                session_id: session.id().into(),
                agent_id: owner_agent.id().into(),
            }),
        }
    );

    // Standing send for this contact is the person's to grant (row 1336).
    let mut granted = saved_rules;
    granted.contact_rules[0].mode = SmsAutoReplyMode::AutoReply;
    let _ = messages(
        &harness,
        "alice",
        MessagesCommand::SetRules { rules: granted },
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
    // Without standing send the agent's text waits on the person's card (row 1336).
    let LocalDaemonResponse::Messages {
        result: MessagesResult::ApprovalRequested { .. },
    } = dispatch(
        &run,
        owner,
        MessagesCommand::Send {
            to: "+15550000101".into(),
            body: "On my way".into(),
        },
    )
    .expect("the send waits for the person")
    else {
        panic!("expected a send-preview card")
    };
    assert!(backend.sent_messages().is_empty());
    let _ = messages(
        &harness,
        owner,
        MessagesCommand::SetRules {
            rules: MessagesRules {
                default_rule: SmsRule::default(),
                contact_rules: vec![SmsContactRule {
                    peer: "+15550000101".into(),
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: String::new(),
                }],
                default_agent: Some(MessagesAgentRef {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                }),
            },
        },
    );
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
    .expect("standing send goes out at once")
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

struct SendPreviewRig {
    harness: LocalRouterTestHarness,
    backend: Arc<MockSmsBackend>,
    owner: String,
    session: String,
    agent: String,
}

impl SendPreviewRig {
    fn new() -> Self {
        Self::for_owner("alice")
    }

    fn new_local() -> Self {
        Self::for_owner(crate::session::DEFAULT_LOCAL_USER_ID)
    }

    fn for_owner(owner: &str) -> Self {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let harness = LocalRouterTestHarness::with_config(config);
        let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
        harness
            .runtime_state()
            .set_messages_backend(Arc::clone(&backend) as _);
        let request = harness
            .fixture_session_request("messages-send-preview")
            .with_owner_user_id(owner);
        let (session, agent) = harness.with_app_mut(|app| {
            crate::app::KernelSessionService::new(app)
                .create_session(request)
                .unwrap()
        });
        Self {
            harness,
            backend,
            owner: owner.to_string(),
            session: session.id().to_string(),
            agent: agent.id().to_string(),
        }
    }

    fn tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, crate::error::DaemonError> {
        self.harness.block_on_test_task(async {
            self.harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    &self.session,
                    &self.agent,
                    name,
                    arguments,
                )
                .await
        })
    }

    fn card(&self, card_id: &str) -> crate::session::RuntimeInteraction {
        let LocalDaemonResponse::PersonInbox { cards, .. } = self
            .harness
            .dispatch_as_user(
                &self.owner,
                LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
            )
            .expect("get person inbox")
        else {
            panic!("expected PersonInbox response");
        };
        let card = cards
            .into_iter()
            .find(|card| card.card_id == card_id)
            .expect("the send-preview card is in the person's inbox");
        let PersonInboxCardBody::NeedsYou { interaction } = card.body else {
            panic!("expected a NeedsYou card");
        };
        *interaction
    }

    fn answer(&self, card_id: &str, choice: &str) {
        self.harness
            .dispatch_as_user(
                &self.owner,
                LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                    session_id: self.session.clone(),
                    interaction_id: card_id.to_string(),
                    choice_id: choice.into(),
                    custom_reply: None,
                    passkey: None,
                    passkey_remember_minutes: None,
                }),
            )
            .expect("answer the send-preview card");
    }

    fn settled_event(&self, card_id: &str) -> crate::durable_state::agent_lifecycle::InboxEvent {
        let state = self.harness.runtime_state();
        let store = state.durable_state_store();
        self.harness.block_on_test_task(async {
            for _ in 0..80 {
                if let Some(event) = store
                    .agent_inbox(&self.session, &self.agent, 0)
                    .unwrap()
                    .into_iter()
                    .find(|event| {
                        event.kind == "sms_send_answered" && event.payload["card_id"] == card_id
                    })
                {
                    return event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            panic!("the agent was never told how its send-preview card ended");
        })
    }

    /// The agent's inbox event that settles `card_id`, once the card's settlement task wrote it.
    fn settled(&self, card_id: &str) -> serde_json::Value {
        self.settled_event(card_id).payload
    }

    fn launch_agent(&self, agent_id: &str) -> (String, String) {
        self.harness
            .launch_workflow_test_provider(&self.session, agent_id);
        self.harness.with_app(|app| {
            let run = app
                .providers()
                .get_run_for_agent(&self.session, agent_id)
                .expect("launched provider run");
            (
                run.id().to_string(),
                run.runtime_mcp_auth_token()
                    .expect("runtime mcp auth token")
                    .to_string(),
            )
        })
    }

    fn room_command(
        &self,
        auth_token: &str,
        command: &str,
    ) -> crate::transport::runtime_tools::RuntimeToolResult {
        self.harness
            .dispatch_runtime_tool(
                auth_token,
                "chariox.room.run_command",
                serde_json::json!({ "command": command }),
            )
            .expect("room.run_command tool response")
    }
}

#[test]
fn messages_agent_send_to_a_new_number_waits_for_the_person_unless_standing_send() {
    let rig = SendPreviewRig::new();

    // An agent's text to a number nobody texted yet raises the person's card and sends nothing.
    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000303", "body": "Hi, this is Alice's agent." }),
        )
        .expect("the send is held for the person");
    assert_eq!(waiting.payload["kind"], "approval_requested");
    let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
    assert!(
        waiting.payload["status"]
            .as_str()
            .is_some_and(|status| status.contains("Waiting for the person")),
        "{}",
        waiting.payload
    );
    assert!(
        rig.backend.sent_messages().is_empty(),
        "nothing sent before Send"
    );
    let card = rig.card(&card_id);
    assert!(
        card.title()
            .is_some_and(|title| title.contains("+15550000303")),
        "{:?}",
        card.title()
    );
    assert_eq!(card.message(), "Hi, this is Alice's agent.");
    let choices: Vec<&str> = card.choices().iter().map(|c| c.id()).collect();
    assert_eq!(choices, ["send", "cancel"]);
    assert_eq!(card.related_agent_id(), Some(rig.agent.as_str()));

    // Send: the text goes out exactly once, with agent attribution, and the agent is told.
    rig.answer(&card_id, "send");
    let told = rig.settled(&card_id);
    assert_eq!(told["status"], "sent", "{told}");
    let sent = rig.backend.sent_messages();
    assert_eq!(sent.len(), 1);
    let (_, msgs) = rig
        .harness
        .runtime_state()
        .messages_service()
        .get_thread("alice", told["thread_id"].as_str().unwrap(), None, None)
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].body, "Hi, this is Alice's agent.");
    assert_eq!(msgs[0].sent_by, SmsSenderKind::Agent);
    assert_eq!(msgs[0].agent_id.as_deref(), Some(rig.agent.as_str()));

    // Cancel: nothing goes out, also to the now existing thread, and the agent is told.
    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000303", "body": "Second thoughts" }),
        )
        .expect("the reply is held for the person too");
    let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
    assert!(rig
        .card(&card_id)
        .title()
        .is_some_and(|title| title.contains("+15550000303")));
    rig.answer(&card_id, "cancel");
    let told = rig.settled(&card_id);
    assert_eq!(told["status"], "cancelled", "{told}");
    assert!(
        told["message"]
            .as_str()
            .is_some_and(|text| text.contains("not sent")),
        "{told}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1, "Cancel sends nothing");

    // Standing send the person granted for this contact (contact rule auto_reply): sent at once.
    let _ = messages(
        &rig.harness,
        "alice",
        MessagesCommand::SetRules {
            rules: MessagesRules {
                default_rule: SmsRule::default(),
                contact_rules: vec![SmsContactRule {
                    peer: "+15550000404".into(),
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: String::new(),
                }],
                default_agent: Some(MessagesAgentRef {
                    session_id: rig.session.clone(),
                    agent_id: rig.agent.clone(),
                }),
            },
        },
    );
    let sent = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000404", "body": "Standing send" }),
        )
        .expect("standing send goes out");
    assert_eq!(sent.payload["kind"], "sent");
    assert_eq!(rig.backend.sent_messages().len(), 2);

    // The person's own text from Messages is unchanged: sent at once.
    let MessagesResult::Sent { message, .. } = messages(
        &rig.harness,
        "alice",
        MessagesCommand::Send {
            to: "+15550000505".into(),
            body: "From me".into(),
        },
    ) else {
        panic!("the person's own send goes out at once");
    };
    assert_eq!(message.sent_by, SmsSenderKind::Person);
    assert_eq!(rig.backend.sent_messages().len(), 3);
}

#[test]
fn messages_agent_cannot_grant_itself_standing_send() {
    let rig = SendPreviewRig::new();
    let refused = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "off" },
                "contact_rules": [{ "peer": "+15550000606", "mode": "auto_reply" }],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect_err("only the person grants standing send");
    let text = refused.to_string();
    assert!(
        text.contains("set auto_reply for +15550000606 in Messages rules"),
        "{text}"
    );

    // The refused rule did not take effect: the agent's text still waits for the person.
    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000606", "body": "Hello" }),
        )
        .expect("held for the person");
    assert_eq!(waiting.payload["kind"], "approval_requested");
    assert!(rig.backend.sent_messages().is_empty());

    // Lowering or keeping rules below auto_reply stays the agent's to change.
    let kept = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "ask_me", "instruction": "Say I am busy" },
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect("ask_me needs no grant");
    assert!(kept.ok);
}

#[test]
fn messages_sms_send_preview_card_is_person_only_across_all_agent_paths() {
    use crate::local::KernelConnectionClass;
    use crate::runtime::command::KernelCaller;

    let rig = SendPreviewRig::new_local();
    let sibling = rig.harness.with_app_mut(|app| {
        let spawned = crate::app::KernelSessionService::new(app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&rig.session, "dev-stub")
                    .with_owner_user_id(&rig.owner)
                    .with_alias("sibling"),
            )
            .unwrap()
            .id()
            .to_string();
        for agent_id in [rig.agent.as_str(), spawned.as_str()] {
            app.agents()
                .update_agent_config(
                    agent_id,
                    None,
                    Some(Some(crate::provider::AgentPermissionLevel::Yolo)),
                    None,
                    None,
                )
                .unwrap();
        }
        spawned
    });
    let (asker_run, asker_token) = rig.launch_agent(&rig.agent);
    let (_sibling_run, sibling_token) = rig.launch_agent(&sibling);

    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000701", "body": "Only the person may send this." }),
        )
        .expect("held on send-preview card");
    assert_eq!(waiting.payload["kind"], "approval_requested");
    let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
    assert!(rig.backend.sent_messages().is_empty());

    // Path 1: Room agents (asking agent and sibling) see answerable=false and cannot answer it.
    for (who, token) in [("asker", &asker_token), ("sibling", &sibling_token)] {
        let listed = rig.room_command(token, &format!("room cards {}", rig.session));
        assert!(listed.ok, "{who} room cards: {listed:?}");
        let card_row = listed.payload["response"]["cards"]
            .as_array()
            .expect("cards array")
            .iter()
            .find(|row| row["id"] == card_id)
            .unwrap_or_else(|| panic!("{who} should see card {card_id}: {listed:?}"));
        assert_eq!(
            card_row["answerable"], false,
            "{who} must not see sms_reply_approval as answerable: {card_row}"
        );

        let answered = rig.room_command(
            token,
            &format!("agent answer {card_id} send --room {}", rig.session),
        );
        assert!(
            !answered.ok,
            "{who} must not approve sms_reply_approval via room command: {answered:?}"
        );
    }
    assert!(rig.backend.sent_messages().is_empty());

    let answer_request = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
        session_id: rig.session.clone(),
        interaction_id: card_id.clone(),
        choice_id: "send".into(),
        custom_reply: None,
        passkey: None,
        passkey_remember_minutes: None,
    });

    // Path 2: Owner Room reach RespondToInteraction is refused.
    let mut reach_caller =
        KernelCaller::default().with_connection_class(KernelConnectionClass::KernelAgent);
    reach_caller.caller_id = format!("reach:{asker_run}");
    reach_caller.user_id = Some(rig.owner.clone());
    assert!(
        rig.harness
            .dispatch_with_caller(answer_request.clone(), reach_caller)
            .is_err(),
        "owner reach must not approve sms_reply_approval"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // Path 3: ExternalAgent with a local access grant is refused.
    let grant = rig
        .harness
        .runtime_state()
        .insert_access_grant_for_test(&rig.session);
    let mut external_caller =
        KernelCaller::default().with_connection_class(KernelConnectionClass::ExternalAgent);
    external_caller.caller_id = grant;
    external_caller.user_id = Some(rig.owner.clone());
    assert!(
        rig.harness
            .dispatch_with_caller(answer_request.clone(), external_caller)
            .is_err(),
        "ExternalAgent must not approve sms_reply_approval"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // Non-terminal Host connection class is also refused.
    let mut host_caller =
        KernelCaller::default().with_connection_class(KernelConnectionClass::Host);
    host_caller.user_id = Some(rig.owner.clone());
    assert!(
        rig.harness
            .dispatch_with_caller(answer_request.clone(), host_caller)
            .is_err(),
        "Host connection class must not approve sms_reply_approval"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // Only the person (Terminal caller) can approve; retrying Send fails with no duplicate SMS.
    rig.answer(&card_id, "send");
    let told = rig.settled(&card_id);
    assert_eq!(told["status"], "sent", "{told}");
    assert_eq!(rig.backend.sent_messages().len(), 1);

    assert!(
        rig.harness
            .dispatch_as_user(&rig.owner, answer_request)
            .is_err(),
        "duplicate RespondToInteraction must fail"
    );
    assert_eq!(
        rig.backend.sent_messages().len(),
        1,
        "retry must not send a duplicate SMS"
    );
}

/// Row 1336: the person's approved access grant is their OK to text, so the external agent's SMS
/// goes out with no Send card, recorded as an agent's. It ends with the grant.
#[test]
fn an_approved_external_agent_texts_without_a_send_card_until_its_grant_ends() {
    use crate::local::KernelConnectionClass;
    use crate::runtime::command::KernelCaller;

    let rig = SendPreviewRig::new_local();
    let state = rig.harness.runtime_state();
    let grant = state.insert_access_grant_for_test(&rig.session);
    let send = |body: &str| {
        LocalDaemonRequest::Messages(MessagesRequest {
            command: MessagesCommand::Send {
                to: "+15550000336".into(),
                body: body.into(),
            },
        })
    };
    let as_external = |user: &str, request: LocalDaemonRequest| {
        let mut caller =
            KernelCaller::default().with_connection_class(KernelConnectionClass::ExternalAgent);
        caller.caller_id = grant.clone();
        caller.user_id = Some(user.to_owned());
        rig.harness.dispatch_with_caller(request, caller)
    };

    state
        .authorize_external_request(&grant, &send("Approved"))
        .expect("the socket admits an approved agent's text");
    let LocalDaemonResponse::Messages {
        result: MessagesResult::Sent { message, .. },
    } = as_external(&rig.owner, send("Approved")).expect("an approved agent texts")
    else {
        panic!("the text is sent, not held on a card");
    };
    assert_eq!(message.sent_by, SmsSenderKind::Agent);
    assert_eq!(rig.backend.sent_messages().len(), 1);

    // Every run of the CLI is a new process: a retry is known by its command id alone.
    let retry = |command_id: &str, body: &str| {
        let mut caller =
            KernelCaller::default().with_connection_class(KernelConnectionClass::ExternalAgent);
        caller.caller_id = grant.clone();
        caller.user_id = Some(rig.owner.clone());
        rig.harness
            .dispatch_command_with_caller(command_id, send(body), caller)
    };
    let first = retry("text-1", "Once").expect("the text goes out");
    let again = retry("text-1", "Once").expect("a retry gets the first answer");
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(again).unwrap()
    );
    assert!(
        retry("text-1", "Another text").is_err(),
        "one command id stands for one text"
    );
    assert_eq!(rig.backend.sent_messages().len(), 2, "sent once");

    // The grant names one owner, and standing rules would outlive it.
    assert!(as_external("someone-else", send("Not theirs")).is_err());
    let rules = LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::SetRules {
            rules: Default::default(),
        },
    });
    assert!(state.authorize_external_request(&grant, &rules).is_err());

    state
        .revoke_kernel_access(Some(&rig.owner), Some(&grant), "test_done")
        .expect("the person ends the grant");
    assert!(state
        .authorize_external_request(&grant, &send("After"))
        .is_err());
    assert!(as_external(&rig.owner, send("After")).is_err());
    assert_eq!(
        rig.backend.sent_messages().len(),
        2,
        "nothing after the grant"
    );
}

#[test]
fn messages_agent_cannot_delete_contact_opt_out_under_auto_reply_default() {
    let rig = SendPreviewRig::new();
    // Create existing threads with two opted-out numbers and one non-opted-out number.
    for number in ["+15550000707", "+15550000708", "+15550000710"] {
        let _ = messages(
            &rig.harness,
            "alice",
            MessagesCommand::Send {
                to: number.into(),
                body: "Seed thread".into(),
            },
        );
    }
    assert_eq!(rig.backend.sent_messages().len(), 3);

    // Person grants AutoReply default (existing threads) with Off and AskMe opt-outs.
    let _ = messages(
        &rig.harness,
        "alice",
        MessagesCommand::SetRules {
            rules: MessagesRules {
                default_rule: SmsRule {
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: String::new(),
                },
                contact_rules: vec![
                    SmsContactRule {
                        peer: "+15550000707".into(),
                        mode: SmsAutoReplyMode::Off,
                        instruction: String::new(),
                    },
                    SmsContactRule {
                        peer: "+15550000708".into(),
                        mode: SmsAutoReplyMode::AskMe,
                        instruction: String::new(),
                    },
                ],
                default_agent: Some(MessagesAgentRef {
                    session_id: rig.session.clone(),
                    agent_id: rig.agent.clone(),
                }),
            },
        },
    );

    // Agent cannot omit the Off opt-out while keeping default_rule = AutoReply.
    let drop_off = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "auto_reply" },
                "contact_rules": [{ "peer": "+15550000708", "mode": "ask_me" }],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect_err("deleting Off opt-out under AutoReply default must be refused");
    assert!(drop_off.to_string().contains("+15550000707"), "{drop_off}");

    // Agent cannot omit the AskMe opt-out while keeping default_rule = AutoReply.
    let drop_ask = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "auto_reply" },
                "contact_rules": [{ "peer": "+15550000707", "mode": "off" }],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect_err("deleting AskMe opt-out under AutoReply default must be refused");
    assert!(drop_ask.to_string().contains("+15550000708"), "{drop_ask}");

    // Opted-out contact still waits for confirmation; non-opted-out existing thread sends; new number waits.
    let held_opt_out = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000707", "body": "Still opted out" }),
        )
        .expect("opted-out contact waits");
    assert_eq!(held_opt_out.payload["kind"], "approval_requested");

    let held_new = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000709", "body": "Brand new number" }),
        )
        .expect("new number waits even under AutoReply default");
    assert_eq!(held_new.payload["kind"], "approval_requested");

    let sent_existing = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000710", "body": "Existing thread under default" }),
        )
        .expect("existing non-opted-out thread sends");
    assert_eq!(sent_existing.payload["kind"], "sent");
    assert_eq!(rig.backend.sent_messages().len(), 4);

    // Agent may still edit instructions while preserving the opt-out, or lower default_rule.
    let edited = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "auto_reply" },
                "contact_rules": [
                    { "peer": "+15550000707", "mode": "off", "instruction": "Never auto-reply" },
                    { "peer": "+15550000708", "mode": "ask_me", "instruction": "Always confirm" }
                ],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect("editing instructions while keeping opt-outs stays allowed");
    assert!(edited.ok);

    let lowered = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "off" },
                "contact_rules": [],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect("lowering default_rule allows clearing contact rules");
    assert!(lowered.ok);
}

#[test]
fn messages_sms_send_preview_settlement_wakes_idle_agent_immediately() {
    fn wait_woken(
        rig: &SendPreviewRig,
        card_id: &str,
    ) -> crate::durable_state::agent_lifecycle::InboxEvent {
        let state = rig.harness.runtime_state();
        let store = state.durable_state_store();
        rig.harness.block_on_test_task(async {
            for _ in 0..80 {
                if let Some(event) = store
                    .agent_inbox(&rig.session, &rig.agent, 0)
                    .unwrap()
                    .into_iter()
                    .find(|event| {
                        event.kind == "sms_send_answered"
                            && event.payload["card_id"] == card_id
                            && event.attempted_at_ms.is_some()
                    })
                {
                    return event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            let current = store
                .agent_inbox(&rig.session, &rig.agent, 0)
                .unwrap()
                .into_iter()
                .find(|event| event.payload["card_id"] == card_id);
            panic!("idle agent was not woken immediately for {card_id}: {current:?}");
        })
    }

    // 1. Send wakes the idle agent immediately (no 30s sweep).
    {
        let rig = SendPreviewRig::new_local();
        let _ = rig.launch_agent(&rig.agent);
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "+15550000801", "body": "Immediate wake on send" }),
            )
            .expect("held");
        let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
        let started = std::time::Instant::now();
        rig.answer(&card_id, "send");
        let event = wait_woken(&rig, &card_id);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(event.payload["status"], "sent");
        assert!(event.prompt_id.is_some(), "{event:?}");
        assert_eq!(rig.backend.sent_messages().len(), 1);
    }

    // 2. Cancel wakes the idle agent immediately with 0 sends.
    {
        let rig = SendPreviewRig::new_local();
        let _ = rig.launch_agent(&rig.agent);
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "+15550000802", "body": "Immediate wake on cancel" }),
            )
            .expect("held");
        let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
        let started = std::time::Instant::now();
        rig.answer(&card_id, "cancel");
        let event = wait_woken(&rig, &card_id);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(event.payload["status"], "cancelled");
        assert!(event.prompt_id.is_some(), "{event:?}");
        assert!(rig.backend.sent_messages().is_empty());
    }

    // 3. Modem failure wakes the idle agent immediately with status=failed.
    {
        let rig = SendPreviewRig::new_local();
        let _ = rig.launch_agent(&rig.agent);
        rig.backend.fail_next_send("modem rejected test");
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "+15550000803", "body": "Immediate wake on fail" }),
            )
            .expect("held");
        let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
        let started = std::time::Instant::now();
        rig.answer(&card_id, "send");
        let event = wait_woken(&rig, &card_id);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(event.payload["status"], "failed");
        assert!(event.prompt_id.is_some(), "{event:?}");
        assert!(rig.backend.sent_messages().is_empty());
    }

    // 4. Deleting the existing thread before tapping Send still sends cleanly to the peer.
    {
        let rig = SendPreviewRig::new_local();
        let _ = rig.launch_agent(&rig.agent);
        let MessagesResult::Sent { thread, .. } = messages(
            &rig.harness,
            &rig.owner,
            MessagesCommand::Send {
                to: "+15550000804".into(),
                body: "Seed thread".into(),
            },
        ) else {
            panic!("seed send");
        };
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": thread.thread_id, "body": "Send after thread deleted" }),
            )
            .expect("held");
        let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
        let _ = messages(
            &rig.harness,
            &rig.owner,
            MessagesCommand::DeleteThread {
                thread_id: thread.thread_id,
            },
        );
        rig.answer(&card_id, "send");
        let event = wait_woken(&rig, &card_id);
        assert_eq!(event.payload["status"], "sent");
        assert!(event.prompt_id.is_some(), "{event:?}");
        assert_eq!(rig.backend.sent_messages().len(), 2);
    }
}

/// Row 1968: a text that arrives while the Vault is closed can be read, and is locked once it was read. The person gets
/// both back by opening the Vault.
#[test]
fn row_1968_a_read_text_waits_locked_until_the_person_opens_the_vault() {
    crate::test_support::isolated_env_test!();
    let dir = crate::test_support::TestTempDir::new("message-text-vault");
    let vault = dir.path().join("vault.json");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    let harness = LocalRouterTestHarness::with_config(config);
    let state = harness.runtime_state();
    let owner = state.kernel_owner_user_id();
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    state.set_messages_backend(Arc::clone(&backend) as _);
    let passphrase = || crate::local::VaultPassphrase::new("words for a test");
    harness
        .block_on_test_task(async {
            state
                .create_credential_vault_for_owner(
                    &owner,
                    crate::local::CreateCredentialVaultRequest {
                        origin: crate::local::CredentialVaultOrigin::Passphrase {
                            passphrase: passphrase(),
                        },
                    },
                )
                .await
        })
        .expect("create the Vault");

    let arrive = |body: &str, at_ms: u64| {
        let item = backend.push_incoming("+15550000101", body, at_ms);
        harness.block_on_test_task(async {
            let event = state
                .messages_service()
                .ingest_modem_sms(&owner, item)
                .await
                .unwrap()
                .expect("a new text");
            let thread_id = event.thread.thread_id.clone();
            state.handle_incoming_sms_event(event).await;
            thread_id
        })
    };
    let read = |thread_id: &str| {
        messages(
            &harness,
            &owner,
            MessagesCommand::MarkRead {
                thread_id: thread_id.to_string(),
                up_to_seq: None,
            },
        );
    };
    let texts = |thread_id: &str| match messages(
        &harness,
        &owner,
        MessagesCommand::GetThread {
            thread_id: thread_id.to_string(),
            limit: None,
            before_seq: None,
        },
    ) {
        MessagesResult::Thread { thread, messages } => (
            thread.text_locked,
            messages
                .into_iter()
                .map(|message| (message.body, message.text_locked))
                .collect::<Vec<_>>(),
        ),
        other => panic!("unexpected {other:?}"),
    };

    let thread = arrive("Are you free?", 1_700_000_010_000);
    read(&thread);
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();
    arrive("At six then", 1_700_000_020_000);
    let locked = Some(crate::local::CallTextLock::Vault);
    assert_eq!(
        texts(&thread),
        (
            None,
            vec![(String::new(), locked), ("At six then".into(), None)]
        ),
        "the new text is readable behind the closed Vault"
    );
    read(&thread);
    assert_eq!(
        texts(&thread),
        (locked, vec![(String::new(), locked); 2]),
        "reading it locks it"
    );

    harness
        .block_on_test_task(async {
            state
                .unlock_credential_vault_for_owner(
                    &owner,
                    crate::local::UnlockCredentialVaultRequest {
                        passphrase: passphrase(),
                        duration: crate::local::VaultUnlockDuration::UntilKernelStops,
                        surface: crate::local::VaultUnlockSurface::VaultWindow,
                    },
                )
                .await
        })
        .expect("open the Vault");
    assert_eq!(
        texts(&thread),
        (
            None,
            vec![("Are you free?".into(), None), ("At six then".into(), None)]
        )
    );
}
