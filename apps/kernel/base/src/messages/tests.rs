use super::*;
use crate::durable_state::DurableKernelStateStore;
use crate::local::{MessagesRules, SmsAutoReplyMode, SmsContactRule, SmsRule};
use crate::messages::sms_backend::MockSmsBackend;
use crate::test_support::TestTempDir;

fn test_store() -> (TestTempDir, Arc<DurableKernelStateStore>) {
    let dir = TestTempDir::new("messages-service");
    let store = Arc::new(
        DurableKernelStateStore::open(dir.path().join("kernel-state.sqlite"))
            .expect("open durable state store"),
    );
    (dir, store)
}

#[tokio::test]
async fn send_receive_thread_grouping_sim_cleanup_and_mark_read() {
    let (_dir, store) = test_store();
    let backend = Arc::new(MockSmsBackend::capable("Qualcomm SDM845"));
    let service = MessagesService::new(backend.clone(), store.clone());

    let status = service.status("owner-1").await.unwrap();
    assert!(status.sms_capable);
    assert_eq!(status.unread_count, 0);

    // Send outbound SMS to E.164 peer.
    let (sent, thread) = service
        .send_message(
            "owner-1",
            "+49 152 0000 1111",
            "Hello from Chariox",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(sent.peer, "+4915200001111");
    assert_eq!(sent.state, SmsDeliveryState::Sent);
    assert_eq!(sent.sent_by, SmsSenderKind::Person);
    assert_eq!(thread.unread_count, 0);
    assert!(!thread.thread_id.contains("4915200001111"));

    // Receive two inbound SMS from the same peer -> grouped into the SAME thread, SIM deleted only after commit.
    let in1 = backend.push_incoming("+4915200001111", "First reply", 1_700_000_001_000);
    let in2 = backend.push_incoming("004915200001111", "Second reply", 1_700_000_002_000);
    assert_eq!(backend.modem_slot_count(), 2);

    let synced = service.sync_modem_once("owner-1").await.unwrap();
    assert_eq!(synced.len(), 2);
    assert_eq!(backend.modem_slot_count(), 0);
    assert_eq!(
        backend.deleted_paths(),
        vec![in1.dbus_path.clone(), in2.dbus_path.clone()]
    );

    let (threads, unread) = service.list_threads("owner-1", None, None).unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].thread_id, thread.thread_id);
    assert_eq!(threads[0].unread_count, 2);
    assert_eq!(unread, 2);

    let (_t, msgs) = service
        .get_thread("owner-1", &thread.thread_id, None, None)
        .unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0].body, "Hello from Chariox");
    assert_eq!(msgs[1].body, "First reply");
    assert_eq!(msgs[2].body, "Second reply");

    // Mark read clears unread count authoritatively.
    let unread_after = service
        .mark_read("owner-1", &thread.thread_id, None)
        .unwrap();
    assert_eq!(unread_after, 0);

    // Re-opening the same durable store preserves every thread, message, and read state.
    let reopened = Arc::new(
        DurableKernelStateStore::open(store.path().to_path_buf()).expect("reopen durable state"),
    );
    let service2 = MessagesService::new(backend.clone(), reopened);
    let (threads2, unread2) = service2.list_threads("owner-1", None, None).unwrap();
    assert_eq!(threads2.len(), 1);
    assert_eq!(unread2, 0);
    let (_, msgs2) = service2
        .get_thread("owner-1", &thread.thread_id, None, None)
        .unwrap();
    assert_eq!(msgs2.len(), 3);
}

#[tokio::test]
async fn incoming_rules_resolve_per_contact_and_default_and_redacted_debug_hides_pii() {
    let (_dir, store) = test_store();
    let backend = Arc::new(MockSmsBackend::capable("Qualcomm SDM845"));
    let service = MessagesService::new(backend.clone(), store);

    let saved = service
        .set_rules(
            "owner-1",
            MessagesRules {
                default_rule: SmsRule {
                    mode: SmsAutoReplyMode::AskMe,
                    instruction: "Ask if it is urgent".into(),
                },
                contact_rules: vec![SmsContactRule {
                    peer: "+49 152 0000 2222".into(),
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: "Say I am driving".into(),
                }],
                default_agent: Some(crate::local::MessagesAgentRef {
                    agent_id: "agent-1".into(),
                    session_id: "session-1".into(),
                }),
            },
        )
        .unwrap();
    assert_eq!(saved.contact_rules[0].peer, "+4915200002222");

    let in_contact = backend.push_incoming("+4915200002222", "Secret body text", 1_700_000_010_000);
    let ev1 = service
        .ingest_modem_sms("owner-1", in_contact)
        .await
        .unwrap()
        .expect("ingested");
    assert_eq!(ev1.matched_rule.mode, SmsAutoReplyMode::AutoReply);
    assert_eq!(ev1.matched_rule.instruction, "Say I am driving");

    let in_other = backend.push_incoming("+4915200003333", "Other message", 1_700_000_011_000);
    let ev2 = service
        .ingest_modem_sms("owner-1", in_other)
        .await
        .unwrap()
        .expect("ingested");
    assert_eq!(ev2.matched_rule.mode, SmsAutoReplyMode::AskMe);

    // Alphanumeric service sender is read-only and never auto-replied.
    let in_service =
        backend.push_incoming("CarrierAlert", "Your balance updated", 1_700_000_012_000);
    let ev3 = service
        .ingest_modem_sms("owner-1", in_service)
        .await
        .unwrap()
        .expect("ingested");
    assert!(!ev3.thread.can_reply);
    assert_eq!(ev3.matched_rule.mode, SmsAutoReplyMode::Off);
    let reply_err = service
        .send_message(
            "owner-1",
            &ev3.thread.thread_id,
            "Reply attempt",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(reply_err.to_string().contains("cannot receive replies"));

    // Debug output must never leak message body or phone number.
    let dbg = format!("{:?} {:?}", ev1.message, ev1.thread);
    assert!(!dbg.contains("Secret body text"));
    assert!(!dbg.contains("4915200002222"));
}

#[tokio::test]
async fn failed_send_is_persisted_for_inline_retry() {
    let (_dir, store) = test_store();
    let backend = Arc::new(MockSmsBackend::capable("Qualcomm SDM845"));
    backend.fail_next_send("network busy");
    let service = MessagesService::new(backend.clone(), store);

    let err = service
        .send_message(
            "owner-1",
            "+4915200004444",
            "Retry me",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("network busy"));

    let (threads, _) = service.list_threads("owner-1", None, None).unwrap();
    assert_eq!(threads.len(), 1);
    let (_, msgs) = service
        .get_thread("owner-1", &threads[0].thread_id, None, None)
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].state, SmsDeliveryState::Failed);
    assert_eq!(msgs[0].error_code.as_deref(), Some("messages_send_failed"));
}

#[tokio::test]
async fn uncertain_send_persists_sending_not_retryable_and_does_not_block_next_send() {
    let (_dir, store) = test_store();
    let backend = Arc::new(MockSmsBackend::capable("Qualcomm SDM845"));
    backend.uncertain_next_send();
    let service = MessagesService::new(backend.clone(), store);

    let err = service
        .send_message(
            "owner-1",
            "+15550000101",
            "Did this go through?",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            DaemonError::RelayTransport {
                code,
                message,
                retryable: false,
                ..
            } if code == SMS_SEND_UNCERTAIN_CODE && message == SMS_SEND_UNCERTAIN_MESSAGE
        ),
        "expected non-retryable messages_send_uncertain error, got: {err:?}"
    );

    let (threads, _) = service.list_threads("owner-1", None, None).unwrap();
    assert_eq!(threads.len(), 1);
    let (_, msgs) = service
        .get_thread("owner-1", &threads[0].thread_id, None, None)
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].state, SmsDeliveryState::Sending);
    assert_eq!(msgs[0].error_code.as_deref(), Some(SMS_SEND_UNCERTAIN_CODE));
    assert_eq!(
        msgs[0].error_message.as_deref(),
        Some(SMS_SEND_UNCERTAIN_MESSAGE)
    );

    let (next, _) = service
        .send_message(
            "owner-1",
            "+358400000202",
            "Next text still works",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .expect("subsequent SMS to another number must succeed");
    assert_eq!(next.state, SmsDeliveryState::Sent);
}

#[tokio::test]
async fn modem_restart_reusing_an_object_path_keeps_new_messages() {
    let (_dir, store) = test_store();
    for (timestamp, body) in [(1000, "first"), (1000, "second"), (2000, "second")] {
        let backend = Arc::new(MockSmsBackend::capable("test modem"));
        let service = MessagesService::new(backend.clone(), store.clone());
        let item = backend.push_incoming("+4915200001111", body, timestamp);
        assert!(service
            .ingest_modem_sms("owner", item.clone())
            .await
            .unwrap()
            .is_some());
        assert!(service
            .ingest_modem_sms("owner", item)
            .await
            .unwrap()
            .is_none());
    }
    assert_eq!(store.sms_unread_count("owner").unwrap(), 3);
}

#[tokio::test]
async fn malformed_sender_does_not_hide_later_buffered_messages() {
    let (_dir, store) = test_store();
    let backend = Arc::new(MockSmsBackend::capable("test modem"));
    let service = MessagesService::new(backend.clone(), store);
    backend.push_incoming("", "invalid", 1000);
    let valid = backend.push_incoming("+4915200001111", "valid", 2000);
    assert_eq!(service.sync_modem_once("owner").await.unwrap().len(), 1);
    assert_eq!(backend.deleted_paths(), vec![valid.dbus_path]);
    assert_eq!(backend.modem_slot_count(), 1);
}

#[test]
fn active_reply_rules_require_an_agent() {
    let mut rules = MessagesRules::default();
    assert!(validate_rules(rules.clone()).is_ok());
    rules.default_rule.mode = SmsAutoReplyMode::AskMe;
    assert!(validate_rules(rules.clone()).is_err());
    rules.default_rule.mode = SmsAutoReplyMode::Off;
    rules.contact_rules.push(SmsContactRule {
        peer: "+4915200002222".into(),
        mode: SmsAutoReplyMode::AutoReply,
        instruction: String::new(),
    });
    assert!(validate_rules(rules).is_err());
}

#[test]
fn new_standing_sends_blocks_opt_out_deletion_under_auto_reply_default() {
    let agent = Some(crate::local::MessagesAgentRef {
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
    });
    let current = MessagesRules {
        default_rule: SmsRule {
            mode: SmsAutoReplyMode::AutoReply,
            instruction: String::new(),
        },
        contact_rules: vec![
            SmsContactRule {
                peer: "+15550000901".into(),
                mode: SmsAutoReplyMode::Off,
                instruction: String::new(),
            },
            SmsContactRule {
                peer: "+15550000902".into(),
                mode: SmsAutoReplyMode::AskMe,
                instruction: String::new(),
            },
            SmsContactRule {
                peer: "+15550000903".into(),
                mode: SmsAutoReplyMode::AutoReply,
                instruction: String::new(),
            },
        ],
        default_agent: agent.clone(),
    };

    // Deleting an Off or AskMe opt-out while default_rule stays AutoReply grants standing send.
    let drop_opt_outs = MessagesRules {
        default_rule: current.default_rule.clone(),
        contact_rules: vec![],
        default_agent: agent.clone(),
    };
    assert_eq!(
        new_standing_sends(&current, &drop_opt_outs),
        vec!["+15550000901".to_string(), "+15550000902".to_string()]
    );

    // Keeping opt-outs (or editing their instructions / dropping an AutoReply contact) is allowed.
    let keep_opt_outs = MessagesRules {
        default_rule: current.default_rule.clone(),
        contact_rules: vec![
            SmsContactRule {
                peer: "+15550000901".into(),
                mode: SmsAutoReplyMode::AskMe,
                instruction: "Ask before replying".into(),
            },
            SmsContactRule {
                peer: "+15550000902".into(),
                mode: SmsAutoReplyMode::Off,
                instruction: String::new(),
            },
        ],
        default_agent: agent.clone(),
    };
    assert!(new_standing_sends(&current, &keep_opt_outs).is_empty());

    // Lowering default_rule below AutoReply allows removing opt-out entries too.
    let lower_default = MessagesRules {
        default_rule: SmsRule {
            mode: SmsAutoReplyMode::Off,
            instruction: String::new(),
        },
        contact_rules: vec![],
        default_agent: agent,
    };
    assert!(new_standing_sends(&current, &lower_default).is_empty());
}
