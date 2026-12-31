// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;

use crate::durable_state::app_agent_rules::AgentSwitch;
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    GetPersonInboxRequest, LocalDaemonRequest, LocalDaemonResponse, MessagesAgentRef,
    MessagesCommand, MessagesRequest, MessagesResult, MessagesRules, PersonInboxCardBody,
    PersonInboxNoticeAction, RespondToInteractionRequest, SmsAutoReplyMode, SmsContactRule,
    SmsRule, SmsSenderKind,
};
use crate::messages::sms_backend::MockSmsBackend;
use crate::runtime::state::agent_texts::AGENT_TEXTS_ID;
use crate::transport::runtime_tools::{
    MESSAGES_DELETE_MESSAGE, MESSAGES_GET_RULES, MESSAGES_LIST_THREADS, MESSAGES_PROPOSE_REPLY,
    MESSAGES_READ_THREAD, MESSAGES_SEND, MESSAGES_SET_RULES,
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
    let item = backend.push_incoming("+12025550101", "Are you free at 6?", 1_700_000_010_000);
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

    let notices = || {
        let state = harness.runtime_state();
        let now = crate::session::unix_epoch_ms();
        let kept = state
            .durable_state_store()
            .person_inbox_all_notices("alice", now);
        kept.unwrap().len()
    };
    delete(second);
    // The notice stays for the text that is still unread, and takes no words from it (row 1935).
    assert_eq!((shown().len(), notices()), (0, 1));
    delete(first);
    assert_eq!(notices(), 0, "nothing is left to read in the thread");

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

    // Seed an incoming SMS from +12025550202.
    let item = backend.push_incoming("+12025550202", "Can you make lunch?", 1_700_000_020_000);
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
                        "contact_rules": [{ "peer": "+12025550202", "mode": "ask_me", "instruction": "Say yes" }],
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
                peer: "+12025550202".into(),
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

    let expected_thread_len = harness
        .runtime_state()
        .messages_service()
        .get_thread("alice", &thread_id, None, None)
        .unwrap()
        .1
        .len()
        + 1;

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
                files: None,
            }),
        )
        .expect("answer approval card");

    // Wait for the spawned Send settlement task to deliver the SMS via the modem and commit it to
    // the thread store (`send_sms` completes before `record_sms_message` persists the row).
    harness.block_on_test_task(async {
        for _ in 0..200 {
            let committed = harness
                .runtime_state()
                .messages_service()
                .get_thread("alice", &thread_id, None, None)
                .is_ok_and(|(_, msgs)| msgs.len() >= expected_thread_len);
            if backend.sent_messages().len() == 2 && committed {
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
            to: "+12025550999".into(),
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
            .subscribe_modem()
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

    // SMS-capable machine: all 7 chariox.messages.* tools listed (deferred).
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
    assert_eq!(msg_names.len(), 7);
    for expected in [
        MESSAGES_LIST_THREADS,
        MESSAGES_READ_THREAD,
        MESSAGES_SEND,
        MESSAGES_GET_RULES,
        MESSAGES_SET_RULES,
        MESSAGES_PROPOSE_REPLY,
        MESSAGES_DELETE_MESSAGE,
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
    let item = backend.push_incoming("+12025550303", "Ping over feed", 1_700_000_030_000);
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
    // When the person sets Ask without standing send, the agent's text waits on a card (row 1336).
    crate::runtime::state::agent_texts::set_for_test(&harness.runtime_state(), AgentSwitch::Ask);
    let LocalDaemonResponse::Messages {
        result: MessagesResult::ApprovalRequested { .. },
    } = dispatch(
        &run,
        owner,
        MessagesCommand::Send {
            to: "+12025550101".into(),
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
                    peer: "+12025550101".into(),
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
            to: "+12025550101".into(),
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
fn messages_text_without_a_time_is_unread_but_never_announced_as_new() {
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
            state.handle_incoming_sms_event(event).await;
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
            .filter_map(|card| match card.body {
                PersonInboxCardBody::Notice(notice) => notice.body,
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let unread = || {
        let MessagesResult::Status { status } =
            messages(&harness, "alice", MessagesCommand::Status)
        else {
            panic!("expected status")
        };
        status.unread_count
    };
    receive("Delivery", "No time", 0);
    assert_eq!((unread(), notices().len()), (1, 0));

    receive("Delivery", "Just arrived", 1_700_000_010_000);
    assert_eq!((unread(), notices()), (2, vec!["Just arrived".to_string()]));

    // An older text announces itself, not the newest one of its thread.
    receive("Delivery", "Older", 1_700_000_000_000);
    assert_eq!((unread(), notices()), (3, vec!["Older".to_string()]));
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
            .notify_incoming_sms("alice", &thread_id, &second.message_id, "Delivery")
            .await
            .unwrap();
    });
    assert_eq!(notices(), [other.thread_id]);
}

/// Row 1935: Delete in Messages takes the words out of the notice and out of every file of the
/// kernel's folder. The texts are made up.
#[test]
fn messages_row1935_delete_leaves_no_words_in_the_kernel_folder() {
    fn holds(folder: &std::path::Path, words: &str) -> bool {
        std::fs::read_dir(folder).unwrap().flatten().any(|entry| {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                return holds(&entry.path(), words);
            }
            kind.is_file()
                && String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap_or_default())
                    .contains(words)
        })
    }
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    state.set_messages_backend(backend.clone());
    let folder = harness.block_on_test_task(async {
        let database = state.config_snapshot().await.durable_state_path();
        database.parent().unwrap().to_path_buf()
    });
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
    let previews = || {
        let LocalDaemonResponse::PersonInbox { cards, .. } = harness
            .dispatch_as_user(
                "alice",
                LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
            )
            .unwrap()
        else {
            panic!("expected inbox")
        };
        let mut previews: Vec<String> = cards
            .into_iter()
            .filter_map(|card| match card.body {
                PersonInboxCardBody::Notice(notice)
                    if matches!(
                        notice.action,
                        Some(PersonInboxNoticeAction::OpenMessages { .. })
                    ) =>
                {
                    notice.body
                }
                _ => None,
            })
            .collect();
        previews.sort();
        previews
    };
    let delete = |message_id: &str| {
        messages(
            &harness,
            "alice",
            MessagesCommand::DeleteMessage {
                message_id: message_id.into(),
            },
        )
    };

    let first = receive("+15550000101", "Birnbaum am Zaun", 1_700_000_000_000);
    let second = receive("+15550000101", "Kirschkern im Schuh", 1_700_000_000_001);
    let other = receive("+15550000102", "Haselnuss im Moos", 1_700_000_000_002);
    let sent = messages(
        &harness,
        "alice",
        MessagesCommand::Send {
            to: "+15550000103".into(),
            body: "Pflaumenmus im Glas".into(),
        },
    );
    let MessagesResult::Sent { message: sent, .. } = sent else {
        panic!("expected the sent text")
    };
    assert_eq!(previews(), ["Haselnuss im Moos", "Kirschkern im Schuh"]);
    for words in ["Birnbaum", "Kirschkern", "Haselnuss", "Pflaumenmus"] {
        assert!(
            holds(&folder, words),
            "the search finds a text that is there"
        );
    }

    delete(&second.message_id);
    assert!(!holds(&folder, "Kirschkern"));
    // The notice was about the deleted text: it takes no words from another one.
    assert_eq!(previews(), ["Haselnuss im Moos"]);
    delete(&sent.message_id);
    assert!(!holds(&folder, "Pflaumenmus"));
    delete(&first.message_id);
    assert!(!holds(&folder, "Birnbaum"));
    assert_eq!(previews(), ["Haselnuss im Moos"]);

    messages(
        &harness,
        "alice",
        MessagesCommand::DeleteThread {
            thread_id: other.thread_id,
        },
    );
    assert!(!holds(&folder, "Haselnuss"));
    assert!(previews().is_empty());

    // An older text that comes late announces itself, and leaves no words either.
    receive("+15550000101", "Quittenmus im Topf", 1_700_000_000_010);
    assert_eq!(previews(), ["Quittenmus im Topf"]);
    let late = receive("+15550000101", "Walnuss im Laub", 1_700_000_000_005);
    assert_eq!(previews(), ["Walnuss im Laub"]);
    assert!(holds(&folder, "Walnuss"));
    delete(&late.message_id);
    assert!(!holds(&folder, "Walnuss"));
    assert!(previews().is_empty());
    assert!(holds(&folder, "Quittenmus"), "the other text stays");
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
                    files: None,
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

    /// The person's own switch, from their Settings.
    fn set_agent_texts(&self, value: AgentSwitch) {
        let answer = self
            .harness
            .dispatch_as_user(&self.owner, agent_texts_change(value))
            .expect("the person sets the switch");
        assert_eq!(switch_in(&answer), Ok(value));
    }

    fn agent_texts(&self) -> AgentSwitch {
        let list = LocalDaemonRequest::ListAppAgentRules(crate::local::AppWorkerRequest {
            installation_id: AGENT_TEXTS_ID.into(),
        });
        let answer = self.harness.dispatch_as_user(&self.owner, list).unwrap();
        switch_in(&answer).expect("the switch is listed")
    }

    fn text(&self, to: &str) -> Result<serde_json::Value, String> {
        self.tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": to, "body": "Hello" }),
        )
        .map(|result| result.payload)
        .map_err(|error| error.to_string())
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

fn agent_texts_change(value: AgentSwitch) -> LocalDaemonRequest {
    LocalDaemonRequest::SetAppAgentRule(crate::local::SetAppAgentRuleRequest {
        installation_id: AGENT_TEXTS_ID.into(),
        change: crate::local::AppAgentRuleChange::Switch {
            group: "send".into(),
            value,
        },
    })
}

fn switch_in(
    answer: &LocalDaemonResponse,
) -> Result<AgentSwitch, crate::local::AppRequestErrorCode> {
    match answer {
        LocalDaemonResponse::AppAgentRules { groups, .. } => Ok(groups[0].value),
        LocalDaemonResponse::AppRequestFailed { code } => Err(code.clone()),
        other => panic!("not an answer about the switch: {other:?}"),
    }
}

#[test]
fn row_1628_the_persons_switch_decides_what_an_agents_text_does() {
    let rig = SendPreviewRig::new_local();
    let (_, token) = rig.launch_agent(&rig.agent);
    let state = rig.harness.runtime_state();
    let offered = || {
        state
            .runtime_tool_specs_for_auth_token(&token)
            .into_iter()
            .map(|spec| spec.name)
            .filter(|name| [MESSAGES_SEND, MESSAGES_PROPOSE_REPLY].contains(&name.as_str()))
            .count()
    };
    let sent = || rig.backend.sent_messages().len();
    // Every wall is looked at, also after one that gave way.
    let mut gave_way: Vec<&str> = Vec::new();
    let asked = |to: &str| {
        let before = sent();
        rig.text(to).unwrap()["kind"] == "approval_requested" && sent() == before
    };

    // Nobody set anything: the start value is Allow, sending regular unlocked texts directly.
    assert_eq!(rig.agent_texts(), AgentSwitch::Allow);
    assert_eq!(offered(), 2);
    assert_eq!(rig.text("+12025550601").unwrap()["kind"], "sent");
    assert_eq!(sent(), 1);
    if !asked("+18765550100") {
        gave_way.push("a number that costs extra keeps the person's card under Allow");
    }
    rig.set_agent_texts(AgentSwitch::Ask);
    if !asked("+12025550601") {
        gave_way.push("Ask holds a text for the person");
    }
    rig.set_agent_texts(AgentSwitch::Allow);
    rig.harness
        .block_on_test_task(async {
            state
                .device_services()
                .handle(crate::local::DeviceCommand::Lock(
                    crate::local::LockCommand::Lock,
                ))
                .await
        })
        .expect("the phone locks");
    if !asked("+12025550601") {
        gave_way.push("a locked phone asks under Allow");
    }

    rig.set_agent_texts(AgentSwitch::Off);
    let before = sent();
    if offered() != 0 {
        gave_way.push("Off: the agent is not offered to send");
    }
    let says_who = |answer: Result<serde_json::Value, String>| {
        answer.is_err_and(|refused| refused.contains("Turned off by the person: Send texts"))
    };
    if !says_who(rig.text("+12025550601")) {
        gave_way.push("Off: a text is refused with who turned it off");
    }
    let thread_id = state
        .messages_service()
        .list_threads(&rig.owner, None, None)
        .unwrap()
        .0[0]
        .thread_id
        .clone();
    let reply = rig
        .tool(
            MESSAGES_PROPOSE_REPLY,
            serde_json::json!({ "thread_id": thread_id, "body": "Hello" }),
        )
        .map(|result| result.payload)
        .map_err(|error| error.to_string());
    if !says_who(reply) {
        gave_way.push("Off: a proposed reply is refused with who turned it off");
    }
    assert_eq!(gave_way, Vec::<&str>::new());
    assert_eq!(sent(), before);

    // The person's own texts never depend on it.
    let own = messages(
        &rig.harness,
        &rig.owner,
        MessagesCommand::Send {
            to: "+12025550601".into(),
            body: "From me".into(),
        },
    );
    assert!(matches!(own, MessagesResult::Sent { .. }));
}

#[test]
fn card_276_agent_text_sends_by_default_while_paid_locked_and_stored_rules_hold() {
    let rig = SendPreviewRig::new_local();
    let (_run, _token) = rig.launch_agent(&rig.agent);
    let state = rig.harness.runtime_state();

    assert_eq!(rig.agent_texts(), AgentSwitch::Allow);
    assert_eq!(rig.text("+12025550601").unwrap()["kind"], "sent");
    assert_eq!(rig.backend.sent_messages().len(), 1);

    assert_eq!(
        rig.text("+18765550100").unwrap()["kind"],
        "approval_requested"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    rig.set_agent_texts(AgentSwitch::Ask);
    assert_eq!(
        rig.text("+12025550601").unwrap()["kind"],
        "approval_requested"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    rig.set_agent_texts(AgentSwitch::Allow);
    rig.harness
        .block_on_test_task(async {
            state
                .device_services()
                .handle(crate::local::DeviceCommand::Lock(
                    crate::local::LockCommand::Lock,
                ))
                .await
        })
        .expect("the phone locks");
    assert_eq!(
        rig.text("+12025550601").unwrap()["kind"],
        "approval_requested"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    rig.set_agent_texts(AgentSwitch::Off);
    let err = rig.text("+12025550601").unwrap_err();
    assert!(
        err.contains("Turned off by the person: Send texts"),
        "{err}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);
}

/// Every way an agent can send a change of the switch, none of which may loosen it.
#[test]
fn row_1628_no_agent_loosens_the_switch_whichever_way_it_asks() {
    use crate::local::{AppRequestErrorCode, KernelConnectionClass};
    use crate::runtime::command::KernelCaller;
    use crate::transport::relay_client::forwarded_answer;

    let rig = SendPreviewRig::new_local();
    let sub_agent = rig.harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&rig.session, "dev-stub")
                    .with_owner_user_id(&rig.owner)
                    .with_alias("helper"),
            )
            .unwrap()
            .id()
            .to_string()
    });
    let (run, token) = rig.launch_agent(&rig.agent);
    let (sub_run, sub_token) = rig.launch_agent(&sub_agent);
    let grant = rig
        .harness
        .runtime_state()
        .insert_access_grant_for_test(&rig.session);

    let caller = |class, id: String, agent: Option<&str>| {
        let mut caller = KernelCaller::default().with_connection_class(class);
        caller.caller_id = id;
        caller.user_id = Some(rig.owner.clone());
        caller.metaagent_id = agent.map(str::to_owned);
        caller
    };
    use KernelConnectionClass::{ExternalAgent, KernelAgent, Terminal};
    let here = [
        (
            "its request",
            caller(KernelAgent, format!("reach:{run}"), None),
        ),
        (
            "its shell",
            caller(KernelAgent, format!("agent-cli:{run}"), Some(&rig.agent)),
        ),
        (
            "a sub-agent",
            caller(KernelAgent, format!("reach:{sub_run}"), None),
        ),
        (
            "an Assistant",
            caller(Terminal, "assistant".into(), Some(&rig.agent)),
        ),
        (
            "an outside agent",
            caller(ExternalAgent, grant.clone(), None),
        ),
    ];

    // Every way is tried, also after one that got through.
    let mut got_through: Vec<String> = Vec::new();
    let mut check = |who: &str, from, looser, refused: bool| {
        if !refused || rig.agent_texts() != from {
            got_through.push(format!("{who}: {from:?} to {looser:?}"));
            rig.set_agent_texts(from);
        }
    };
    for from in [AgentSwitch::Ask, AgentSwitch::Off] {
        rig.set_agent_texts(from);
        for looser in [AgentSwitch::Allow, AgentSwitch::Ask] {
            if looser >= from {
                continue;
            }
            for (who, caller) in &here {
                let answer = rig
                    .harness
                    .dispatch_with_caller(agent_texts_change(looser), caller.clone());
                let refused = answer.map_or(true, |answer| {
                    switch_in(&answer) == Err(AppRequestErrorCode::PersonOnly)
                });
                check(who, from, looser, refused);
            }
            for (who, token) in [
                ("a typed command", &token),
                ("a sub-agent's typed command", &sub_token),
            ] {
                let word = if looser == AgentSwitch::Ask {
                    "ask"
                } else {
                    "allow"
                };
                let typed =
                    rig.room_command(token, &format!("app agents {word} {AGENT_TEXTS_ID} send"));
                check(who, from, looser, !typed.ok);
            }
            for (index, forwarded_as) in ["reach:remote-run", "sudo:remote-window", "outside-grant"]
                .into_iter()
                .enumerate()
            {
                let router = rig.harness.router_for_test();
                let command = format!("loosen-{from:?}-{looser:?}-{index}");
                let owner = rig.owner.clone();
                let answer = rig.harness.block_on_test_task(async move {
                    forwarded_answer(
                        &router,
                        &owner,
                        forwarded_as,
                        &command,
                        agent_texts_change(looser),
                    )
                    .await
                });
                let refused = answer.map_or(true, |answer| {
                    answer["AppRequestFailed"]["code"] == "person_only"
                });
                let who = format!("another machine as {forwarded_as}");
                check(&who, from, looser, refused);
            }
        }
    }

    assert_eq!(got_through, Vec::<String>::new());

    // An agent may make it stricter.
    rig.set_agent_texts(AgentSwitch::Ask);
    let answer = rig
        .harness
        .dispatch_with_caller(agent_texts_change(AgentSwitch::Off), here[0].1.clone())
        .unwrap();
    assert_eq!(switch_in(&answer), Ok(AgentSwitch::Off));
}

/// The text itself, not the switch: an outside agent and one on another machine are asked about too.
#[test]
fn row_1628_an_outside_agents_text_waits_for_the_person_unless_they_let_agents_text() {
    use crate::local::KernelConnectionClass;
    use crate::runtime::command::KernelCaller;
    use crate::transport::relay_client::forwarded_answer;

    let rig = SendPreviewRig::new_local();
    let grant = rig
        .harness
        .runtime_state()
        .insert_access_grant_for_test(&rig.session);
    let send = || {
        LocalDaemonRequest::Messages(MessagesRequest {
            command: MessagesCommand::Send {
                to: "+12025550602".into(),
                body: "Hello".into(),
            },
        })
    };
    let here = || {
        let mut caller =
            KernelCaller::default().with_connection_class(KernelConnectionClass::ExternalAgent);
        caller.caller_id = grant.clone();
        caller.user_id = Some(rig.owner.clone());
        rig.harness
            .dispatch_with_caller(send(), caller)
            .map(|answer| serde_json::to_value(answer).unwrap())
            .map_err(|error| error.to_string())
    };
    let elsewhere = |command: &'static str| {
        let (router, owner) = (rig.harness.router_for_test(), rig.owner.clone());
        rig.harness.block_on_test_task(async move {
            forwarded_answer(&router, &owner, "outside-grant", command, send()).await
        })
    };
    for (switch, wanted) in [
        (AgentSwitch::Ask, "approval_requested"),
        (AgentSwitch::Allow, "sent"),
    ] {
        rig.set_agent_texts(switch);
        let command = if wanted == "sent" {
            "text-allow"
        } else {
            "text-ask"
        };
        for answer in [here().unwrap(), elsewhere(command).unwrap()] {
            assert_eq!(answer["Messages"]["result"]["kind"], wanted, "{answer}");
        }
    }
    assert_eq!(rig.backend.sent_messages().len(), 2);
    rig.set_agent_texts(AgentSwitch::Off);
    assert!(here().unwrap_err().contains("Turned off by the person"));
    assert_eq!(elsewhere("text-off").unwrap_err(), "TURNED_OFF");
    assert_eq!(rig.backend.sent_messages().len(), 2);
}

/// An outside agent has no Room of its own. The person's agent for texts may stand in a Room that
/// was closed since: the card then appears in an open one.
#[test]
fn row_1628_an_outside_agents_card_needs_no_closed_room() {
    let rig = SendPreviewRig::new_local();
    rig.set_agent_texts(AgentSwitch::Ask);
    let grant = rig
        .harness
        .runtime_state()
        .insert_access_grant_for_test(&rig.session);
    let request = rig
        .harness
        .fixture_session_request("messages-closed-room")
        .with_owner_user_id(&rig.owner);
    let (closed, agent) = rig.harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
    });
    let state = rig.harness.runtime_state();
    let mut rules = state.messages_service().get_rules(&rig.owner).unwrap();
    rules.default_agent = Some(MessagesAgentRef {
        session_id: closed.id().to_string(),
        agent_id: agent.id().to_string(),
    });
    state
        .messages_service()
        .set_rules(&rig.owner, rules)
        .unwrap();
    let send = || {
        let mut caller = crate::runtime::command::KernelCaller::default()
            .with_connection_class(crate::local::KernelConnectionClass::ExternalAgent);
        caller.caller_id = grant.clone();
        caller.user_id = Some(rig.owner.clone());
        let answer = rig
            .harness
            .dispatch_with_caller(
                LocalDaemonRequest::Messages(MessagesRequest {
                    command: MessagesCommand::Send {
                        to: "+12025550603".into(),
                        body: "Hello".into(),
                    },
                }),
                caller,
            )
            .unwrap();
        serde_json::to_value(answer).unwrap()["Messages"]["result"].clone()
    };
    let room_of = |answer: &serde_json::Value| {
        assert_eq!(answer["kind"], "approval_requested", "{answer}");
        let card = answer["card_id"].as_str().unwrap();
        state
            .list_session_health_snapshots()
            .into_iter()
            .find(|room| {
                room.active_interactions()
                    .iter()
                    .any(|open| open.id() == card)
            })
            .map(|room| room.id().to_string())
    };
    assert_eq!(room_of(&send()).as_deref(), Some(closed.id()));
    rig.harness
        .block_on_test_task(async { state.end_session(closed.id()).await })
        .unwrap();
    assert_eq!(room_of(&send()).as_deref(), Some(rig.session.as_str()));
}

#[test]
fn messages_agent_send_to_a_new_number_waits_for_the_person_unless_standing_send() {
    let rig = SendPreviewRig::new();
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );

    // An agent's text to a number nobody texted yet raises the person's card and sends nothing.
    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550303", "body": "Hi, this is Alice's agent." }),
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
            .is_some_and(|title| title.contains("+12025550303")),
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
            serde_json::json!({ "to": "+12025550303", "body": "Second thoughts" }),
        )
        .expect("the reply is held for the person too");
    let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
    assert!(rig
        .card(&card_id)
        .title()
        .is_some_and(|title| title.contains("+12025550303")));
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
                    peer: "+12025550404".into(),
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
            serde_json::json!({ "to": "+12025550404", "body": "Standing send" }),
        )
        .expect("standing send goes out");
    assert_eq!(sent.payload["kind"], "sent");
    assert_eq!(rig.backend.sent_messages().len(), 2);

    // The person's own text from Messages is unchanged: sent at once.
    let MessagesResult::Sent { message, .. } = messages(
        &rig.harness,
        "alice",
        MessagesCommand::Send {
            to: "+12025550505".into(),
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
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );
    let refused = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "off" },
                "contact_rules": [{ "peer": "+12025550606", "mode": "auto_reply" }],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect_err("only the person grants standing send");
    let text = refused.to_string();
    assert!(
        text.contains("set auto_reply for +12025550606 in Messages rules"),
        "{text}"
    );

    // The refused rule did not take effect: the agent's text still waits for the person.
    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550606", "body": "Hello" }),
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
    rig.set_agent_texts(AgentSwitch::Ask);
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
            serde_json::json!({ "to": "+12025550701", "body": "Only the person may send this." }),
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
        files: None,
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

/// Row 1336: an external agent with the person's approved access grant texts under their switch as
/// every agent does (row 1628), recorded as an agent's. It ends with the grant.
#[test]
fn an_approved_external_agent_texts_under_the_persons_switch_until_its_grant_ends() {
    use crate::local::KernelConnectionClass;
    use crate::runtime::command::KernelCaller;

    let rig = SendPreviewRig::new_local();
    rig.set_agent_texts(AgentSwitch::Allow);
    let state = rig.harness.runtime_state();
    let grant = state.insert_access_grant_for_test(&rig.session);
    let send = |body: &str| {
        LocalDaemonRequest::Messages(MessagesRequest {
            command: MessagesCommand::Send {
                to: "+12025550336".into(),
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
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );
    // Create existing threads with two opted-out numbers and one non-opted-out number.
    for number in ["+12025550707", "+12025550708", "+12025550710"] {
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
                        peer: "+12025550707".into(),
                        mode: SmsAutoReplyMode::Off,
                        instruction: String::new(),
                    },
                    SmsContactRule {
                        peer: "+12025550708".into(),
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
                "contact_rules": [{ "peer": "+12025550708", "mode": "ask_me" }],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect_err("deleting Off opt-out under AutoReply default must be refused");
    assert!(drop_off.to_string().contains("+12025550707"), "{drop_off}");

    // Agent cannot omit the AskMe opt-out while keeping default_rule = AutoReply.
    let drop_ask = rig
        .tool(
            MESSAGES_SET_RULES,
            serde_json::json!({
                "default_rule": { "mode": "auto_reply" },
                "contact_rules": [{ "peer": "+12025550707", "mode": "off" }],
                "default_agent": { "session_id": rig.session, "agent_id": rig.agent }
            }),
        )
        .expect_err("deleting AskMe opt-out under AutoReply default must be refused");
    assert!(drop_ask.to_string().contains("+12025550708"), "{drop_ask}");

    // Opted-out contact still waits for confirmation; non-opted-out existing thread sends; new number waits.
    let held_opt_out = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550707", "body": "Still opted out" }),
        )
        .expect("opted-out contact waits");
    assert_eq!(held_opt_out.payload["kind"], "approval_requested");

    let held_new = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550709", "body": "Brand new number" }),
        )
        .expect("new number waits even under AutoReply default");
    assert_eq!(held_new.payload["kind"], "approval_requested");

    let sent_existing = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550710", "body": "Existing thread under default" }),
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
                    { "peer": "+12025550707", "mode": "off", "instruction": "Never auto-reply" },
                    { "peer": "+12025550708", "mode": "ask_me", "instruction": "Always confirm" }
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

#[test]
fn messages_sms_send_preview_settlement_wakes_idle_agent_immediately() {
    // 1. Send wakes the idle agent immediately (no 30s sweep).
    {
        let rig = SendPreviewRig::new_local();
        rig.set_agent_texts(AgentSwitch::Ask);
        let _ = rig.launch_agent(&rig.agent);
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "+12025550801", "body": "Immediate wake on send" }),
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
        rig.set_agent_texts(AgentSwitch::Ask);
        let _ = rig.launch_agent(&rig.agent);
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "+12025550802", "body": "Immediate wake on cancel" }),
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
        rig.set_agent_texts(AgentSwitch::Ask);
        let _ = rig.launch_agent(&rig.agent);
        rig.backend.fail_next_send("modem rejected test");
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "+12025550803", "body": "Immediate wake on fail" }),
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
        rig.set_agent_texts(AgentSwitch::Ask);
        let _ = rig.launch_agent(&rig.agent);
        let MessagesResult::Sent { thread, .. } = messages(
            &rig.harness,
            &rig.owner,
            MessagesCommand::Send {
                to: "+12025550804".into(),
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

#[test]
fn messages_row1983_the_owners_agent_deletes_one_text_and_a_guest_cannot() {
    let rig = SendPreviewRig::new();
    let guest = rig.harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&rig.session, "dev-stub")
                    .with_owner_user_id("bob"),
            )
            .unwrap()
    });
    let receive = |body: &str, at| {
        let item = rig.backend.push_incoming("+15550000202", body, at);
        rig.harness.block_on_test_task(async {
            rig.harness
                .runtime_state()
                .messages_service()
                .ingest_modem_sms("alice", item)
                .await
                .unwrap()
                .expect("incoming message")
                .message
        })
    };
    let kept = receive("Birnbaum am Zaun", 1_700_000_000_000);
    let wrong = receive("Kirschkern im Schuh", 1_700_000_000_001);
    let bodies = || {
        let thread = rig
            .tool(
                MESSAGES_READ_THREAD,
                serde_json::json!({ "thread_id": kept.thread_id }),
            )
            .expect("read_thread");
        thread.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["body"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };

    let refused = rig.harness.block_on_test_task(async {
        rig.harness
            .runtime_state()
            .dispatch_meta_runtime_tool_call_for_agent(
                &rig.session,
                guest.id(),
                MESSAGES_DELETE_MESSAGE,
                serde_json::json!({ "message_id": wrong.message_id }),
            )
            .await
    });
    assert!(refused.is_err(), "a guest's agent deletes nothing");
    // The conversation's id is not a text: nothing goes, and the agent is told.
    let unknown = rig
        .tool(
            MESSAGES_DELETE_MESSAGE,
            serde_json::json!({ "message_id": kept.thread_id }),
        )
        .expect_err("an unknown text is not reported as deleted");
    assert!(unknown.to_string().contains("read_thread"), "{unknown}");
    assert_eq!(bodies(), ["Birnbaum am Zaun", "Kirschkern im Schuh"]);

    let deleted = rig
        .tool(
            MESSAGES_DELETE_MESSAGE,
            serde_json::json!({ "message_id": wrong.message_id }),
        )
        .expect("delete_message");
    assert_eq!(deleted.payload["id"], wrong.message_id.as_str());
    assert_eq!(bodies(), ["Birnbaum am Zaun"]);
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

#[test]
fn messages_row2534_agent_gets_uncertain_state_and_sentence_and_can_send_again() {
    let rig = SendPreviewRig::new_local();
    rig.set_agent_texts(AgentSwitch::Allow);
    let _ = rig.launch_agent(&rig.agent);

    // 1. Direct agent send that becomes uncertain returns state="uncertain" and the plain sentence.
    rig.backend.uncertain_next_send(None);
    let first = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550899", "body": "On my way" }),
        )
        .expect("uncertain send returns ok tool result");
    assert_eq!(first.payload["kind"], "sent");
    assert_eq!(first.payload["message"]["state"], "uncertain");
    assert_eq!(
        first.payload["message"]["error_message"],
        crate::messages::UNCERTAIN_SMS_MESSAGE
    );
    assert_eq!(
        first.payload["status"],
        crate::messages::UNCERTAIN_SMS_MESSAGE
    );

    // 2. When the person asks the agent to send again, there is no block and no extra question.
    let second = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550899", "body": "On my way (second ask)" }),
        )
        .expect("second send allowed without block");
    assert_eq!(second.payload["kind"], "sent");
    assert_eq!(second.payload["message"]["state"], "sent");
    assert_eq!(rig.backend.sent_messages().len(), 2);

    // 3. Send-preview approval card reports status="uncertain" and the plain sentence in inbox.
    rig.set_agent_texts(AgentSwitch::Ask);
    rig.backend.uncertain_next_send(None);
    let waiting = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550899", "body": "Approved uncertain send" }),
        )
        .expect("held on send-preview card");
    let card_id = waiting.payload["card_id"].as_str().unwrap().to_string();
    rig.answer(&card_id, "send");
    let event = wait_woken(&rig, &card_id);
    assert_eq!(event.payload["status"], "uncertain");
    assert!(
        event.payload["message"]
            .as_str()
            .is_some_and(|m| m.contains(crate::messages::UNCERTAIN_SMS_MESSAGE)),
        "{event:?}"
    );
}

#[test]
fn person_asked_owner_agent_sends_sms_without_card_while_off_paid_guest_and_autonomous_stay_gated()
{
    let rig = SendPreviewRig::new_local();
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );

    // 1) Autonomous call (no owner turn) still raises the Send/Cancel preview card.
    let autonomous = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550303", "body": "Unasked text." }),
        )
        .expect("autonomous send raises preview card");
    assert_eq!(autonomous.payload["kind"], "approval_requested");
    assert!(rig.backend.sent_messages().is_empty());

    // 2) Owner asks their Room agent in this turn: normal SMS sends without a card.
    rig.harness.with_app_mut(|app| {
        crate::test_support::admit_room_test_turn(app, &rig.session, &rig.agent);
    });
    let sent = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550303", "body": "On my way." }),
        )
        .expect("person-asked owner agent sends SMS without preview card");
    assert_eq!(
        sent.payload["kind"], "sent",
        "person-asked send must go out without card: {}",
        sent.payload
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    // 3) Paid / premium-area SMS stays gated on a card (payment boundary).
    let paid_reply = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+18765550100", "body": "DONATE" }),
        )
        .expect("paid number still requests preview card");
    assert_eq!(paid_reply.payload["kind"], "approval_requested");
    assert_eq!(rig.backend.sent_messages().len(), 1);

    // 4) Switch Off stays refused even when the person asked in this turn.
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Off,
    );
    let off_err = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "+12025550303", "body": "Blocked by off." }),
        )
        .expect_err("AgentSwitch::Off must still refuse even on a person-asked turn");
    assert!(
        off_err.to_string().contains("TURNED_OFF") || off_err.to_string().contains("off"),
        "expected TURNED_OFF refusal: {off_err}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    // 5) Guest-owned agent stays refused even with an active prompt.
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );
    let guest_agent_id = rig.harness.with_app_mut(|app| {
        let mut req = crate::agent::CreateAgentRequest::new(rig.session.clone(), "dev-stub");
        req.alias = Some("guest-sms-agent".to_string());
        req.owner_user_id = "guest-user".to_string();
        req.works_for_a_guest = true;
        let guest_agent = app.spawn_agent(req).unwrap();
        let guest_attachment = crate::app::KernelSessionService::new(app)
            .attach(crate::attachment::AttachRequest::for_user(
                &rig.session,
                "guest-sms-attachment",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                "guest-user",
            ))
            .unwrap();
        let turn = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            guest_attachment.id(),
            guest_agent.id(),
            "send sms",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(&rig.session, turn, false)
            .unwrap();
        guest_agent.id().to_string()
    });
    let guest_err = rig
        .harness
        .block_on_test_task(async {
            rig.harness
                .runtime_state()
                .dispatch_meta_runtime_tool_call_for_agent(
                    &rig.session,
                    &guest_agent_id,
                    MESSAGES_SEND,
                    serde_json::json!({ "to": "+12025550303", "body": "Guest text." }),
                )
                .await
        })
        .expect_err("guest agent must stay refused from sending owner SMS");
    assert!(
        guest_err.to_string().contains("messages_owner_only")
            || guest_err.to_string().contains("Only the phone owner"),
        "unexpected guest SMS error: {guest_err}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    // 6) Forwarded cross-kernel SMS (`messages_for_approved_agent`): `forwarded_person_asked = true`
    //    sends ordinary SMS without refusal, while `false` (autonomous or external grant) stays refused.
    let forwarded_auto_err = rig
        .harness
        .block_on_test_task(async {
            rig.harness
                .runtime_state()
                .messages_for_approved_agent(
                    &rig.owner,
                    "reach:remote-run-1",
                    MessagesCommand::Send {
                        to: "+12025550303".into(),
                        body: "Remote autonomous text.".into(),
                    },
                    false,
                )
                .await
        })
        .expect_err("forwarded autonomous reach send must stay refused on Ask");
    assert_eq!(
        crate::runtime::kernel_access::Refusal::exact(&forwarded_auto_err),
        Some(crate::runtime::kernel_access::Refusal::TextNeedsApproval)
    );
    assert_eq!(rig.backend.sent_messages().len(), 1);

    let forwarded_asked = rig
        .harness
        .block_on_test_task(async {
            rig.harness
                .runtime_state()
                .messages_for_approved_agent(
                    &rig.owner,
                    "reach:remote-run-1",
                    MessagesCommand::Send {
                        to: "+12025550303".into(),
                        body: "Remote person-asked text.".into(),
                    },
                    true,
                )
                .await
        })
        .expect("forwarded person-asked reach send must succeed without refusal");
    assert!(
        matches!(forwarded_asked, MessagesResult::Sent { .. }),
        "expected MessagesResult::Sent, got {forwarded_asked:?}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 2);
}

#[test]
fn agent_messages_send_resolves_spoken_and_spelled_contact_names_directly() {
    let sms_specs = crate::transport::runtime_tools::messages_tool_specs();
    let sms_spec = sms_specs
        .iter()
        .find(|spec| spec.name == MESSAGES_SEND)
        .expect("chariox.messages.send spec");
    assert!(
        sms_spec
            .description
            .contains("Never look in contacts first"),
        "MESSAGES_SEND must forbid checking contacts first: {}",
        sms_spec.description
    );
    assert!(
        sms_spec.description.contains("differs by sound or accent"),
        "MESSAGES_SEND must restrict sole near-match retry to sound or accent differences: {}",
        sms_spec.description
    );
    assert!(
        sms_spec.description.contains("clickable choices")
            && !sms_spec.description.contains("plus Cancel")
            && sms_spec.description.contains("only the people or numbers")
            && sms_spec.description.contains("question tool"),
        "MESSAGES_SEND must instruct asking with clickable choices (only the people or numbers, no extra Cancel) via the question tool: {}",
        sms_spec.description
    );
    assert!(
        sms_spec.description.contains("to whom you sent it"),
        "MESSAGES_SEND must tell the agent to say to whom it sent the text: {}",
        sms_spec.description
    );
    assert!(
        sms_spec.description.contains("spelled"),
        "MESSAGES_SEND must mention spelled contact names: {}",
        sms_spec.description
    );

    let rig = SendPreviewRig::new_local();
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );
    let (_run, _token) = rig.launch_agent(&rig.agent);
    rig.harness.with_app_mut(|app| {
        crate::test_support::admit_room_test_turn(app, &rig.session, &rig.agent);
    });
    let add_contact = |name: &str, number: &str| {
        let req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "PersonContacts": {
                "command": {
                    "action": "create",
                    "contact": {
                        "name": name,
                        "phones": [{ "number": number }],
                        "favorite": false,
                        "is_me": false
                    }
                }
            }
        }))
        .unwrap();
        rig.harness
            .dispatch_as_user(&rig.owner, req)
            .expect("contact created");
    };
    add_contact("Aino Korhonen Test", "+358401000101");
    add_contact("Veikko Halonen Test", "+358401000102");
    add_contact("Sanna Virtanen Test", "+358401000103");
    add_contact("Sanna Virta Test", "+358401000104");
    add_contact("José Morales Test", "+34600100105");
    add_contact("Henrik Laine Test", "+358401000106");

    let send_text = |to: &str, body: &str| {
        rig.tool(MESSAGES_SEND, serde_json::json!({ "to": to, "body": body }))
            .map(|result| result.payload)
            .map_err(|error| error.to_string())
    };

    // Direct spoken invented contact name sends at once without a card when the owner asked.
    let res = send_text("Aino Korhonen Test", "Hei Aino, nähdään pian.")
        .expect("exact contact name sends");
    assert_eq!(res["kind"], "sent");
    assert_eq!(
        rig.backend.sent_messages().last().unwrap().1,
        "+358401000101"
    );

    // Accent-only difference resolves as a unique exact match without asking.
    let res = send_text("Jose Morales Test", "Hola Jose.")
        .expect("accent-folded exact contact name sends");
    assert_eq!(res["kind"], "sent");
    assert_eq!(
        rig.backend.sent_messages().last().unwrap().1,
        "+34600100105"
    );

    // Spelled invented name resolves and sends directly.
    let res = send_text("V-E-I-K-K-O H-A-L-O-N-E-N", "Hei Veikko, tulen kohta.")
        .expect("spelled contact name sends");
    assert_eq!(res["kind"], "sent");
    assert_eq!(
        rig.backend.sent_messages().last().unwrap().1,
        "+358401000102"
    );

    // Single non-exact sound/spelling near match (Henrick -> Henrik) must NOT send silently: return
    // an ordinary non-error answer with the nearest exact name + sound/accent guard + "Nothing was sent.",
    // then succeed once retried with that exact name.
    let sent_before_near = rig.backend.sent_messages().len();
    let near_res = send_text("Henrick Laine Test", "Hei Henrik, olen matkalla.")
        .expect("single non-exact near match returns ordinary non-error answer");
    assert_eq!(near_res["kind"], "recipient_choice_needed");
    assert_eq!(near_res["sent"], false);
    let near_msg = near_res["status"].as_str().unwrap_or("");
    assert!(
        near_msg.contains("Henrik Laine Test")
            && near_msg.contains("differs only by sound or accent")
            && near_msg.contains("Nothing was sent"),
        "single near-match answer must name the closest contact, guard sound/accent retry, and say nothing was sent: {near_msg}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before_near);

    let res = send_text("Henrik Laine Test", "Hei Henrik, olen matkalla.")
        .expect("retrying with the exact contact name sends");
    assert_eq!(res["kind"], "sent");
    assert_eq!(
        rig.backend.sent_messages().last().unwrap().1,
        "+358401000106"
    );

    // Unfinished cut-off spelling never sends blindly.
    let sent_before = rig.backend.sent_messages().len();
    let unfinished = send_text("V double E double", "Hei, oletko siellä?")
        .expect("unfinished spelled name returns ordinary non-error answer");
    assert_eq!(unfinished["kind"], "recipient_choice_needed");
    assert_eq!(unfinished["sent"], false);
    assert!(
        unfinished["status"]
            .as_str()
            .unwrap_or("")
            .contains("Nothing was sent"),
        "unfinished spelling answer must say nothing was sent: {unfinished}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before);

    // Two matching contacts return an ordinary choice answer without sending.
    let ambig = send_text("Sanna", "Hei Sanna, soitellaan.")
        .expect("ambiguous contact name returns ordinary non-error choice answer");
    assert_eq!(ambig["kind"], "recipient_choice_needed");
    assert_eq!(ambig["sent"], false);
    let ambig_msg = ambig["status"].as_str().unwrap_or("");
    assert!(
        ambig_msg.contains("Sanna Virtanen Test") && ambig_msg.contains("Sanna Virta Test"),
        "ambiguous answer should name both candidates: {ambig_msg}"
    );
    assert!(
        ambig_msg.contains("Nothing was sent"),
        "ambiguous answer must say nothing was sent: {ambig_msg}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before);

    // Unknown name says nobody matched and offers to have the name spelled.
    let miss = send_text("Mikko Koskinen Test", "Hei Mikko, nähdään huomenna.")
        .expect("unknown contact name returns ordinary non-error answer");
    assert_eq!(miss["kind"], "recipient_choice_needed");
    assert_eq!(miss["sent"], false);
    let miss_msg = miss["status"].as_str().unwrap_or("");
    assert!(
        miss_msg.to_lowercase().contains("spell"),
        "unknown answer should offer to have the name spelled: {miss_msg}"
    );
    assert!(
        miss_msg.contains("Nothing was sent"),
        "unknown answer must say nothing was sent: {miss_msg}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before);

    // One contact with TWO saved phone numbers (exact AND near match) must return choice answer without sending.
    let multi_phone_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "PersonContacts": {
            "command": {
                "action": "create",
                "contact": {
                    "name": "Matti Meikäläinen Test",
                    "phones": [
                        { "number": "+358401000201", "label": "mobile" },
                        { "number": "+358401000202", "label": "work" }
                    ],
                    "favorite": false,
                    "is_me": false
                }
            }
        }
    }))
    .unwrap();
    rig.harness
        .dispatch_as_user(&rig.owner, multi_phone_req)
        .expect("multi-phone contact created");

    let multi_exact = send_text("Matti Meikäläinen Test", "Hei Matti, soitellaan.")
        .expect("contact with two phone numbers returns ordinary choice answer");
    assert_eq!(multi_exact["kind"], "recipient_choice_needed");
    assert_eq!(multi_exact["sent"], false);
    let multi_exact_msg = multi_exact["status"].as_str().unwrap_or("");
    assert!(
        multi_exact_msg.contains("More than one saved number fits")
            && multi_exact_msg.contains("Nothing was sent"),
        "multi-number answer must ask which number and send nothing: {multi_exact_msg}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before);

    let multi_near = send_text("Mati Meikäläinen Test", "Hei Matti, olen myöhässä.")
        .expect("near-matching contact with two phone numbers returns ordinary choice answer");
    assert_eq!(multi_near["kind"], "recipient_choice_needed");
    assert_eq!(multi_near["sent"], false);
    let multi_near_msg = multi_near["status"].as_str().unwrap_or("");
    assert!(
        multi_near_msg.contains("More than one saved number fits")
            && multi_near_msg.contains("Nothing was sent"),
        "near-match multi-number answer must ask which number and send nothing: {multi_near_msg}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before);

    // Two near-matching spoken contacts (`found.len() == 0, near.len() >= 2`) must return choice answer and never pick one.
    let near_ambig = send_text("Sana", "Hei, nähdään pian.")
        .expect("two near-matching contacts return ordinary choice answer");
    assert_eq!(near_ambig["kind"], "recipient_choice_needed");
    assert_eq!(near_ambig["sent"], false);
    let near_ambig_msg = near_ambig["status"].as_str().unwrap_or("");
    assert!(
        near_ambig_msg.contains("Sanna Virtanen Test")
            && near_ambig_msg.contains("Sanna Virta Test")
            && near_ambig_msg.contains("Nothing was sent"),
        "near-match ambiguity must name both candidates and send nothing: {near_ambig_msg}"
    );
    assert_eq!(rig.backend.sent_messages().len(), sent_before);
}

#[test]
fn agent_messages_send_second_request_after_near_match_cancel_changed_name_and_large_book() {
    // S1 (Cancel): near-match refusal, cancelled sms_reply_approval card for Veikko, then
    // second request for Aino must target only Aino and send 0 texts to Veikko.
    {
        let rig = SendPreviewRig::new_local();
        crate::runtime::state::agent_texts::set_for_test(
            &rig.harness.runtime_state(),
            AgentSwitch::Ask,
        );
        let (_run, _token) = rig.launch_agent(&rig.agent);
        let add_contact = |name: &str, number: &str| {
            let req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
                "PersonContacts": {
                    "command": {
                        "action": "create",
                        "contact": {
                            "name": name,
                            "phones": [{ "number": number }],
                            "favorite": false,
                            "is_me": false
                        }
                    }
                }
            }))
            .unwrap();
            rig.harness
                .dispatch_as_user(&rig.owner, req)
                .expect("contact created");
        };
        add_contact("Aino Korhonen Test", "+358401000101");
        add_contact("Veikko Halonen Test", "+358401000102");

        let near_res = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "Veiko Halonen Test", "body": "Hei" }),
            )
            .expect("single near match returns ordinary non-error answer before raising any card");
        assert_eq!(near_res.payload["kind"], "recipient_choice_needed");
        assert_eq!(near_res.payload["sent"], false);
        let near_msg = near_res.payload["status"].as_str().unwrap_or("");
        assert!(
            near_msg.contains("Veikko Halonen Test") && near_msg.contains("Nothing was sent"),
            "{near_msg}"
        );
        assert!(rig.backend.sent_messages().is_empty());

        // Card-gated path (without owner-asked auto-send): raise card for Veikko and Cancel it.
        let waiting = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "Veikko Halonen Test", "body": "Hei Veikko" }),
            )
            .expect("card-gated exact name raises approval card");
        assert_eq!(waiting.payload["kind"], "approval_requested");
        let card_1 = waiting.payload["card_id"].as_str().unwrap().to_string();
        assert!(rig
            .card(&card_1)
            .title()
            .is_some_and(|title| title.contains("+358401000102")));
        rig.answer(&card_1, "cancel");
        let told = rig.settled(&card_1);
        assert_eq!(told["status"], "cancelled", "{told}");
        assert!(rig.backend.sent_messages().is_empty());

        // Subsequent request for Aino targets only Aino; Veikko gets 0 texts.
        let waiting_2 = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": "Aino Korhonen Test", "body": "Hei Aino" }),
            )
            .expect("second request raises card for Aino");
        let card_2 = waiting_2.payload["card_id"].as_str().unwrap().to_string();
        assert!(rig
            .card(&card_2)
            .title()
            .is_some_and(|title| title.contains("+358401000101")));
        rig.answer(&card_2, "send");
        let told_2 = rig.settled(&card_2);
        assert_eq!(told_2["status"], "sent", "{told_2}");
        let sent = rig.backend.sent_messages();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "+358401000101");
    }

    // S2 (Changed name) + S3 (55-entry address book): after near-match refusal on #54 Veikko,
    // changed name to another near match, unknown, 10-way ambiguous Sanna (8 + "and 2 more"),
    // and finally exact #55 Aino delivers ONLY to #55 and 0 texts to Veikko or any Sanna.
    {
        let rig = SendPreviewRig::new_local();
        crate::runtime::state::agent_texts::set_for_test(
            &rig.harness.runtime_state(),
            AgentSwitch::Ask,
        );
        let (_run, _token) = rig.launch_agent(&rig.agent);
        rig.harness.with_app_mut(|app| {
            crate::test_support::admit_room_test_turn(app, &rig.session, &rig.agent);
        });
        let add_contact = |name: &str, number: &str| {
            let req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
                "PersonContacts": {
                    "command": {
                        "action": "create",
                        "contact": {
                            "name": name,
                            "phones": [{ "number": number }],
                            "favorite": false,
                            "is_me": false
                        }
                    }
                }
            }))
            .unwrap();
            rig.harness
                .dispatch_as_user(&rig.owner, req)
                .expect("contact created");
        };
        for idx in 1..=43u32 {
            add_contact(
                &format!("Kontakti {idx:02}"),
                &format!("+3584010000{idx:02}"),
            );
        }
        for idx in 1..=10u32 {
            add_contact(
                &format!("Sanna Surname{idx:02}"),
                &format!("+3584010001{idx:02}"),
            );
        }
        add_contact("Veikko Halonen Test", "+358401000154");
        add_contact("Aino Korhonen Test", "+358401000155");

        let send = |to: &str, body: &str| {
            rig.tool(MESSAGES_SEND, serde_json::json!({ "to": to, "body": body }))
                .map(|result| result.payload)
                .map_err(|error| error.to_string())
        };

        // Request #1: near match at #54 returns ordinary answer without sending.
        let near_veikko = send("Veiko Halonen Test", "Hei Veikko")
            .expect("near match #54 returns ordinary answer");
        assert_eq!(near_veikko["kind"], "recipient_choice_needed");
        assert_eq!(near_veikko["sent"], false);
        let near_veikko_msg = near_veikko["status"].as_str().unwrap_or("");
        assert!(
            near_veikko_msg.contains("Veikko Halonen Test")
                && near_veikko_msg.contains("Nothing was sent"),
            "{near_veikko_msg}"
        );
        assert!(rig.backend.sent_messages().is_empty());

        // S2a: changed to different near match names ONLY Aino (never Veikko).
        let near_aino = send("Aino Koronen Test", "Hei Aino")
            .expect("different near match returns ordinary answer");
        assert_eq!(near_aino["kind"], "recipient_choice_needed");
        assert_eq!(near_aino["sent"], false);
        let near_aino_msg = near_aino["status"].as_str().unwrap_or("");
        assert!(
            near_aino_msg.contains("Aino Korhonen Test")
                && !near_aino_msg.contains("Veikko Halonen Test")
                && near_aino_msg.contains("Nothing was sent"),
            "{near_aino_msg}"
        );
        assert!(rig.backend.sent_messages().is_empty());

        // S2b: changed to unknown returns ordinary answer with spell prompt.
        let unknown = send("Mikko Koskinen Test", "Hei Mikko")
            .expect("unknown contact returns ordinary answer");
        assert_eq!(unknown["kind"], "recipient_choice_needed");
        assert_eq!(unknown["sent"], false);
        let unknown_msg = unknown["status"].as_str().unwrap_or("");
        assert!(
            unknown_msg.to_lowercase().contains("spell")
                && unknown_msg.contains("Nothing was sent"),
            "{unknown_msg}"
        );
        assert!(rig.backend.sent_messages().is_empty());

        // S3a: changed to 10-contact ambiguous Sanna lists 8 + "and 2 more", 0 sent.
        let ambig_sanna =
            send("Sanna", "Hei Sanna").expect("10-way ambiguous Sanna returns ordinary answer");
        assert_eq!(ambig_sanna["kind"], "recipient_choice_needed");
        assert_eq!(ambig_sanna["sent"], false);
        let ambig_sanna_msg = ambig_sanna["status"].as_str().unwrap_or("");
        assert!(
            ambig_sanna_msg.contains("and 2 more") && ambig_sanna_msg.contains("Nothing was sent"),
            "{ambig_sanna_msg}"
        );
        assert!(rig.backend.sent_messages().is_empty());

        // S2c + S3b: changed to exact #55 Aino sends ONLY to +358401000155.
        let res = send("Aino Korhonen Test", "Hei Aino, nähdään pian.")
            .expect("exact contact #55 must send");
        assert_eq!(res["kind"], "sent");
        let sent = rig.backend.sent_messages();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "+358401000155");
    }
}

#[test]
fn row_2759_emergency_and_paid_numbers_blocked_by_contact_name_and_by_thread() {
    let rig = SendPreviewRig::new_local();
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Allow,
    );
    let (_run, _token) = rig.launch_agent(&rig.agent);
    rig.harness.with_app_mut(|app| {
        crate::test_support::admit_room_test_turn(app, &rig.session, &rig.agent);
    });
    let add_contact = |name: &str, number: &str| {
        let req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "PersonContacts": {
                "command": {
                    "action": "create",
                    "contact": {
                        "name": name,
                        "phones": [{ "number": number }],
                        "favorite": false,
                        "is_me": false
                    }
                }
            }
        }))
        .unwrap();
        rig.harness
            .dispatch_as_user(&rig.owner, req)
            .expect("contact created");
    };
    add_contact("Alert Desk Test", "112");
    add_contact("Alert Plus Test", "+112");
    add_contact("Alert Country Test", "+358112");
    add_contact("Paid Service Test", "+18765550100");

    // 1) Emergency numbers (short, plus-prefixed, and country-prefixed) saved under a contact name
    // must be refused outright (0 sent, no card).
    for contact_name in ["Alert Desk Test", "Alert Plus Test", "Alert Country Test"] {
        let err = rig
            .tool(
                MESSAGES_SEND,
                serde_json::json!({ "to": contact_name, "body": "Test" }),
            )
            .expect_err("emergency number resolved from contact name must be refused");
        assert!(
            err.to_string().contains("emergency") && err.to_string().contains("Nothing was sent"),
            "expected emergency refusal for {contact_name}: {err}"
        );
    }
    assert!(rig.backend.sent_messages().is_empty());

    // 2) Existing replyable (`can_reply: true`) emergency thread must hit `refuse_emergency_sms`
    // (never `messages_thread_read_only`, never sent, no card) on both Send and ProposeAgentReply.
    let emergency_thread_id = "thread-emergency-replyable-test".to_string();
    rig.harness
        .runtime_state()
        .durable_state_store()
        .record_sms_message(crate::durable_state::StoredSmsRecord {
            message_id: "msg-emergency-replyable-test".to_string(),
            thread_id: emergency_thread_id.clone(),
            owner_user_id: rig.owner.clone(),
            peer: "+358112".to_string(),
            can_reply: true,
            direction: crate::local::SmsDirection::Inbound,
            state: crate::local::SmsDeliveryState::Received,
            body: "Alert notice".to_string(),
            timestamp_ms: 1_700_000_040_000,
            read_at_ms: None,
            sent_by: crate::local::SmsSenderKind::Peer,
            agent_id: None,
            session_id: None,
            modem_sms_path: None,
            error_code: None,
            error_message: None,
        })
        .expect("record replyable emergency thread");
    let emergency_thread_err = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": emergency_thread_id, "body": "Test reply" }),
        )
        .expect_err("replying to a replyable emergency thread must hit refuse_emergency_sms");
    assert!(
        emergency_thread_err.to_string().contains("emergency")
            && emergency_thread_err.to_string().contains("Nothing was sent"),
        "expected messages_emergency_number refusal on replyable emergency thread: {emergency_thread_err}"
    );
    let emergency_propose_err = rig
        .tool(
            MESSAGES_PROPOSE_REPLY,
            serde_json::json!({ "thread_id": emergency_thread_id, "body": "Test reply" }),
        )
        .expect_err("propose_reply on a replyable emergency thread must hit refuse_emergency_sms");
    assert!(
        emergency_propose_err.to_string().contains("emergency")
            && emergency_propose_err
                .to_string()
                .contains("Nothing was sent"),
        "expected messages_emergency_number refusal on propose_reply: {emergency_propose_err}"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // 3) Paid number saved under a contact name still triggers the paid-number check after resolution
    // (must raise an approval card, never auto-send even under Allow + person_asked).
    let paid_by_name = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Paid Service Test", "body": "INFO" }),
        )
        .expect("paid contact name must request preview card instead of auto-sending");
    assert_eq!(paid_by_name.payload["kind"], "approval_requested");
    assert!(rig.backend.sent_messages().is_empty());

    // 4) Existing thread with a paid number also stays gated behind an approval card (0 auto-sent).
    let paid_item = rig
        .backend
        .push_incoming("+18765550100", "Reply INFO", 1_700_000_050_000);
    let paid_thread_id = rig.harness.block_on_test_task(async {
        let state = rig.harness.runtime_state();
        let ev = state
            .messages_service()
            .ingest_modem_sms(&rig.owner, paid_item)
            .await
            .unwrap()
            .expect("event");
        ev.thread.thread_id
    });
    let paid_by_thread = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": paid_thread_id, "body": "INFO" }),
        )
        .expect("paid thread must request preview card instead of auto-sending");
    assert_eq!(paid_by_thread.payload["kind"], "approval_requested");
    assert!(rig.backend.sent_messages().is_empty());
}

#[test]
fn row_2759_ambiguous_and_near_contact_return_ordinary_button_choice_while_faults_error() {
    let sms_specs = crate::transport::runtime_tools::messages_tool_specs();
    let sms_spec = sms_specs
        .iter()
        .find(|spec| spec.name == MESSAGES_SEND)
        .expect("chariox.messages.send spec");
    assert!(
        sms_spec.description.contains("question tool")
            && !sms_spec.description.contains("plus Cancel")
            && sms_spec.description.contains("only the people or numbers")
            && (sms_spec.description.contains("buttons")
                || sms_spec.description.contains("choices")),
        "MESSAGES_SEND must instruct asking with button choices (only the people or numbers, no extra Cancel) via the question tool: {}",
        sms_spec.description
    );

    let rig = SendPreviewRig::new_local();
    crate::runtime::state::agent_texts::set_for_test(
        &rig.harness.runtime_state(),
        AgentSwitch::Ask,
    );
    let (_run, _token) = rig.launch_agent(&rig.agent);
    rig.harness.with_app_mut(|app| {
        crate::test_support::admit_room_test_turn(app, &rig.session, &rig.agent);
    });
    let add_contact = |name: &str, phones: serde_json::Value| {
        let req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "PersonContacts": {
                "command": {
                    "action": "create",
                    "contact": {
                        "name": name,
                        "phones": phones,
                        "favorite": false,
                        "is_me": false
                    }
                }
            }
        }))
        .unwrap();
        rig.harness
            .dispatch_as_user(&rig.owner, req)
            .expect("contact created");
    };
    add_contact(
        "Henrik Halonen Test",
        serde_json::json!([{ "number": "+12025550102", "label": "mobile" }]),
    );
    add_contact(
        "Sami Korhonen Test",
        serde_json::json!([{ "number": "+12025550103", "label": "mobile" }]),
    );
    add_contact(
        "Sani Korhonen Test",
        serde_json::json!([{ "number": "+12025550104", "label": "mobile" }]),
    );
    add_contact(
        "Nora Salminen Test",
        serde_json::json!([
            { "number": "+12025550105", "label": "home" },
            { "number": "+12025550106", "label": "work" }
        ]),
    );
    add_contact(
        "Alert Desk Test",
        serde_json::json!([{ "number": "112", "label": "other" }]),
    );

    // 1. Two near contacts -> ordinary non-error answer (no red tool error), 0 sent, button wording.
    let two_contacts = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Sari Korhonen Test", "body": "Please take a look." }),
        )
        .expect("two near contacts must return an ordinary non-error choice answer");
    assert!(two_contacts.ok);
    assert_eq!(two_contacts.payload["kind"], "recipient_choice_needed");
    assert_eq!(two_contacts.payload["sent"], false);
    assert_eq!(two_contacts.payload["code"], "messages_contact_unclear");
    let status_two = two_contacts.payload["status"].as_str().unwrap_or("");
    assert!(
        status_two.contains("Sami Korhonen Test")
            && status_two.contains("Sani Korhonen Test")
            && status_two.contains("Nothing was sent")
            && !status_two.contains("Cancel")
            && status_two.contains("only the people")
            && status_two.contains("question tool"),
        "unexpected two-contact answer: {status_two}"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // 2. Near contact with two numbers -> ordinary non-error answer, 0 sent, button wording.
    let two_nums = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Norra Salminen Test", "body": "Uploaded the notes." }),
        )
        .expect("near contact with two numbers must return an ordinary non-error choice answer");
    assert!(two_nums.ok);
    assert_eq!(two_nums.payload["kind"], "recipient_choice_needed");
    assert_eq!(two_nums.payload["sent"], false);
    assert_eq!(two_nums.payload["code"], "messages_contact_unclear");
    let status_nums = two_nums.payload["status"].as_str().unwrap_or("");
    assert!(
        status_nums.contains("Nora Salminen Test")
            && status_nums.contains("0105")
            && status_nums.contains("0106")
            && status_nums.contains("Nothing was sent")
            && !status_nums.contains("Cancel")
            && status_nums.contains("only the numbers")
            && status_nums.contains("question tool"),
        "unexpected multi-number answer: {status_nums}"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // 3. Single sound-near contact (Henrick -> Henrik) -> ordinary non-error answer, 0 sent.
    let near = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Henrick Halonen Test", "body": "Thursday works for me." }),
        )
        .expect("single near match must return an ordinary non-error answer");
    assert!(near.ok);
    assert_eq!(near.payload["kind"], "recipient_choice_needed");
    assert_eq!(near.payload["sent"], false);
    assert_eq!(near.payload["code"], "messages_contact_not_found");
    let status_near = near.payload["status"].as_str().unwrap_or("");
    assert!(
        status_near.contains("Henrik Halonen Test")
            && status_near.contains("differs only by sound or accent")
            && !status_near.contains("Cancel")
            && status_near.contains("only that contact or number")
            && status_near.contains("Nothing was sent"),
        "unexpected single near-match answer: {status_near}"
    );
    assert!(rig.backend.sent_messages().is_empty());

    // 4. Real fault (emergency number via contact name) MUST still return Err (red).
    let emergency_err = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Alert Desk Test", "body": "Test" }),
        )
        .expect_err("real fault (emergency number) must stay an error");
    assert!(
        emergency_err.to_string().contains("emergency")
            && emergency_err.to_string().contains("Nothing was sent"),
        "{emergency_err}"
    );
    assert!(rig.backend.sent_messages().is_empty());
}

#[test]
fn row2759_contact_saved_without_country_code_qualifies_with_sim_home_country_and_guards_unknown_paid_emergency(
) {
    let rig = SendPreviewRig::new_local();
    assert_eq!(rig.agent_texts(), AgentSwitch::Allow);
    let (modem, _) = rig.harness.runtime_state().calls().test_parts();
    modem.simulate_network_context(Vec::new(), Some("24405"), Some("24405"), Some("home"));

    rig.harness
        .runtime_state()
        .change_person_contacts(|_| {
            Ok(vec![
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "pekka-nat".into(),
                    details: crate::local::ContactDetails {
                        name: "Pekka National Test".into(),
                        phones: vec![crate::local::ContactPhone {
                            number: "040 1234567".into(),
                            label: None,
                        }],
                        ..Default::default()
                    }
                    .into(),
                },
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "sanna-00".into(),
                    details: crate::local::ContactDetails {
                        name: "Sanna Intl Test".into(),
                        phones: vec![crate::local::ContactPhone {
                            number: "00358 40 7654321".into(),
                            label: None,
                        }],
                        ..Default::default()
                    }
                    .into(),
                },
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "paid-nat".into(),
                    details: crate::local::ContactDetails {
                        name: "Helpline Paid Test".into(),
                        phones: vec![crate::local::ContactPhone {
                            number: "0600 555 010".into(),
                            label: None,
                        }],
                        ..Default::default()
                    }
                    .into(),
                },
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "emg-112".into(),
                    details: crate::local::ContactDetails {
                        name: "Emergency Desk Test".into(),
                        phones: vec![crate::local::ContactPhone {
                            number: "112".into(),
                            label: None,
                        }],
                        ..Default::default()
                    }
                    .into(),
                },
            ])
        })
        .unwrap();

    // 1. "040 1234567" with a Finnish SIM (244) is sent once to +358401234567.
    let sent = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Pekka National Test", "body": "Hei Pekka" }),
        )
        .expect("national contact number with Finnish SIM must send");
    assert_eq!(sent.payload["kind"], "sent", "got {:?}", sent.payload);
    assert_eq!(sent.payload["message"]["peer"], "+358401234567");
    assert_eq!(rig.backend.sent_messages().len(), 1);
    assert_eq!(rig.backend.sent_messages()[0].1, "+358401234567");

    // 1b. "00358 40 7654321" converts 00 -> + and sends once to +358407654321.
    let sent_00 = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Sanna Intl Test", "body": "Hei Sanna" }),
        )
        .expect("00-prefixed contact number must convert to + and send");
    assert_eq!(sent_00.payload["kind"], "sent", "got {:?}", sent_00.payload);
    assert_eq!(sent_00.payload["message"]["peer"], "+358407654321");
    assert_eq!(rig.backend.sent_messages().len(), 2);

    // 2. National paid number ("0600 555 010" -> +358600555010) raises the approval card and sends nothing.
    let paid = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Helpline Paid Test", "body": "Question" }),
        )
        .expect("national paid number must return approval_requested card");
    assert_eq!(
        paid.payload["kind"], "approval_requested",
        "paid national contact must require approval card: {:?}",
        paid.payload
    );
    assert_eq!(rig.backend.sent_messages().len(), 2);

    // 3. 112 stays refused as emergency.
    let emg_err = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Emergency Desk Test", "body": "Test" }),
        )
        .expect_err("112 contact must stay refused");
    assert!(
        emg_err.to_string().contains("emergency")
            && emg_err.to_string().contains("Nothing was sent"),
        "{emg_err}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 2);

    // 4. Home country unknown: ordinary answer (ok=true, sent=false) naming the person and saved
    //    number and asking for a new try with the full number; nothing is sent.
    modem.simulate_network_context(Vec::new(), None, None, None);
    let unknown = rig
        .tool(
            MESSAGES_SEND,
            serde_json::json!({ "to": "Pekka National Test", "body": "Hei again" }),
        )
        .expect("unknown home country must return ordinary non-error answer");
    assert!(unknown.ok);
    assert_eq!(unknown.payload["sent"], false);
    assert_eq!(
        unknown.payload["code"],
        "messages_contact_needs_country_code"
    );
    let status = unknown.payload["status"].as_str().unwrap_or("");
    assert!(
        status.contains("Pekka National Test")
            && status.contains("040 1234567")
            && status.contains("Nothing was sent")
            && status.contains("full number"),
        "unexpected unknown-country status: {status}"
    );
    assert_eq!(rig.backend.sent_messages().len(), 2);
}
