// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Protocol 1040: cellular SMS Messages (row 1039), `OpenMessages` person-inbox notice action,
//! `incoming_sms_notice_origin_kernel` and `sms_reply_approval` cards, and the `messages` kernel
//! resource watch.
use super::*;

#[test]
fn messages_1040_protocol_shapes_roundtrip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1040);
    };
    let requests = vec![
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::Status,
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::ListThreads {
                limit: Some(50),
                before_ms: None,
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::GetThread {
                thread_id: "thr_example".into(),
                limit: Some(50),
                before_seq: None,
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::Send {
                to: "+15550000100".into(),
                body: "On my way".into(),
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::MarkRead {
                thread_id: "thr_example".into(),
                up_to_seq: Some(4),
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::DeleteMessage {
                message_id: "sms-1".into(),
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::DeleteThread {
                thread_id: "thr_example".into(),
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::GetRules,
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::SetRules {
                rules: crate::local::MessagesRules {
                    default_rule: crate::local::SmsRule {
                        mode: crate::local::SmsAutoReplyMode::AskMe,
                        instruction: "Draft a brief polite reply.".into(),
                    },
                    contact_rules: vec![crate::local::SmsContactRule {
                        peer: "+15550000100".into(),
                        mode: crate::local::SmsAutoReplyMode::AutoReply,
                        instruction: "Say I am driving.".into(),
                    }],
                    default_agent: Some(crate::local::MessagesAgentRef {
                        session_id: "sess-1".into(),
                        agent_id: "agent-1".into(),
                    }),
                },
            },
        }),
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::ProposeAgentReply {
                thread_id: "thr_example".into(),
                body: "I am driving and will text back shortly.".into(),
            },
        }),
    ];
    for request in requests {
        let json = serde_json::to_value(&request).expect("request serializes");
        let parsed: LocalDaemonRequest = serde_json::from_value(json.clone()).expect("roundtrips");
        assert_eq!(serde_json::to_value(parsed).unwrap(), json);
    }

    let action = crate::local::PersonInboxNoticeAction::OpenMessages {
        kernel_id: "kernel-phone".into(),
        thread_id: "thr_example".into(),
        label: "Open conversation".into(),
    };
    let action_json = serde_json::to_value(&action).expect("OpenMessages serializes");
    assert_eq!(action_json["kind"], "open_messages");
    let action_back: crate::local::PersonInboxNoticeAction =
        serde_json::from_value(action_json).expect("OpenMessages deserializes");
    assert_eq!(action_back, action);

    // Local 1117 (row 2534): SmsDeliveryState::Uncertain roundtrips in MessagesResult::Sent.
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1117);
    };
    let uncertain = crate::local::MessagesResult::Sent {
        message: crate::local::SmsMessageRecord {
            message_id: "sms-uncertain-1".into(),
            seq: 2,
            thread_id: "thr_example".into(),
            peer: "+15550000100".into(),
            direction: crate::local::SmsDirection::Outbound,
            state: crate::local::SmsDeliveryState::Uncertain,
            body: "On my way".into(),
            timestamp_ms: 1_798_000_000_000,
            read_at_ms: Some(1_798_000_000_000),
            sent_by: crate::local::SmsSenderKind::Person,
            agent_id: None,
            session_id: None,
            error_code: Some("messages_send_uncertain".into()),
            error_message: Some("Not confirmed yet. It may still arrive.".into()),
            text_locked: None,
        },
        thread: crate::local::SmsThreadSummary {
            thread_id: "thr_example".into(),
            peer: "+15550000100".into(),
            can_reply: true,
            contact_name: None,
            last_message_preview: "On my way".into(),
            last_message_direction: crate::local::SmsDirection::Outbound,
            last_message_at_ms: 1_798_000_000_000,
            unread_count: 0,
            text_locked: None,
        },
    };
    let uncertain_json = serde_json::to_value(&uncertain).expect("uncertain result serializes");
    assert_eq!(uncertain_json["kind"], "sent");
    assert_eq!(uncertain_json["message"]["state"], "uncertain");
    let uncertain_back: crate::local::MessagesResult =
        serde_json::from_value(uncertain_json.clone()).expect("uncertain result deserializes");
    assert_eq!(
        serde_json::to_value(uncertain_back).unwrap(),
        uncertain_json
    );
}
