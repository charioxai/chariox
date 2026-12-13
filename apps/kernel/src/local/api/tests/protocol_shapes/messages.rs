//! Protocol 1035: cellular SMS Messages (row 1039), `OpenMessages` person-inbox notice action,
//! `incoming_sms_notice_origin_kernel` and `sms_reply_approval` cards, and the `messages` kernel
//! resource watch.
use super::*;

#[test]
fn messages_1035_protocol_shapes_roundtrip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1035);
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
}
