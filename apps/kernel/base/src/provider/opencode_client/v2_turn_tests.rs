// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// One turn as OpenCode 2.6.7 reports it, shortened: thoughts, a command the
/// person is asked about, and the end.
const ASKED: &str = r#"
{"type":"session.inbox.delivered","created":1,"data":{"sessionID":"s","inboxID":"m1"}}
{"type":"session.execution.started","created":2,"data":{"sessionID":"s"}}
{"type":"session.step.started","created":3,"data":{"sessionID":"s","agent":"build","model":{"id":"big-pickle","providerID":"opencode","variant":"default"},"assistantMessageID":"a1"}}
{"type":"session.reasoning.started","created":4,"data":{"sessionID":"s","assistantMessageID":"a1","ordinal":0}}
{"type":"session.reasoning.delta","created":4,"data":{"sessionID":"s","assistantMessageID":"a1","ordinal":0,"delta":"Look"}}
{"type":"session.text.started","created":5,"data":{"sessionID":"s","assistantMessageID":"a1","ordinal":0}}
{"type":"session.text.delta","created":5,"data":{"sessionID":"s","assistantMessageID":"a1","ordinal":0,"delta":"One moment"}}
{"type":"session.text.ended","created":5,"data":{"sessionID":"s","assistantMessageID":"a1","ordinal":0,"text":"One moment"}}
{"type":"session.tool.input.started","created":6,"data":{"sessionID":"s","assistantMessageID":"a1","id":"t1","name":"shell"}}
{"type":"session.tool.called","created":7,"data":{"sessionID":"s","assistantMessageID":"a1","id":"t1","input":{"command":"cat note.txt"},"executed":false}}
{"type":"permission.asked","created":8,"data":{"id":"p1","sessionID":"s","action":"shell","resources":["cat note.txt"],"save":["cat *"],"source":{"type":"tool","messageID":"a1","id":"t1"}}}"#;

fn follow(translation: &mut EventTranslation, lines: &str) -> Vec<OpenCodeEvent> {
    lines
        .lines()
        .filter(|line| !line.is_empty())
        .flat_map(|line| translation.translate(line))
        .collect()
}

fn infos(events: &[OpenCodeEvent]) -> Vec<&OpenCodeMessageInfo> {
    events
        .iter()
        .filter_map(|event| match event {
            OpenCodeEvent::MessageUpdated { info } => Some(info),
            _ => None,
        })
        .collect()
}

fn tools(events: &[OpenCodeEvent]) -> Vec<&OpenCodePart> {
    events
        .iter()
        .filter_map(|event| match event {
            OpenCodeEvent::MessagePartUpdated { part } if part.kind == "tool" => Some(&**part),
            _ => None,
        })
        .collect()
}

fn statuses(events: &[OpenCodeEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            OpenCodeEvent::SessionStatus { status, .. } => Some(status.kind.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_turn_becomes_the_kernels_messages_parts_and_question() {
    let mut translation = EventTranslation::default();
    let events = follow(&mut translation, ASKED);
    let infos_seen = infos(&events);
    assert_eq!(infos_seen[0].id, "m1");
    assert_eq!(infos_seen[0].role, "user");
    assert_eq!(infos_seen[1].parent_id.as_deref(), Some("m1"));
    assert_eq!(
        infos_seen[1].resolved_model().as_deref(),
        Some("opencode/big-pickle")
    );
    assert_eq!(
        infos_seen[1].variant, None,
        "\"default\" is no choice of a variant"
    );
    let deltas = events
        .iter()
        .filter_map(|event| match event {
            OpenCodeEvent::MessagePartDelta { part_id, delta, .. } => {
                Some((part_id.as_str(), delta.as_str()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        deltas,
        [("a1:reasoning:0", "Look"), ("a1:text:0", "One moment")]
    );
    let tool = tools(&events)[1];
    assert_eq!(tool.tool, "bash", "the kernel's screens know this name");
    let state = tool.state.as_ref().unwrap();
    assert_eq!(state.status, "running");
    assert_eq!(state.input["command"], "cat note.txt");
    let Some(OpenCodeEvent::PermissionAsked { request }) = events.last() else {
        panic!("the last event asks the person");
    };
    assert_eq!(request.permission, "bash");
    assert_eq!(request.command.as_deref(), Some("cat note.txt"));
    assert_eq!(request.message_id.as_deref(), Some("a1"));
    assert_eq!(request.patterns, ["cat note.txt"]);
    assert_eq!(request.session_patterns, ["cat *"]);

    let events = follow(
        &mut translation,
        r#"
{"type":"session.tool.success","created":9,"data":{"sessionID":"s","assistantMessageID":"a1","id":"t1","content":[{"type":"text","text":"blue lamp"}],"metadata":{"exit":0}}}
{"type":"session.step.ended","created":10.5,"data":{"sessionID":"s","assistantMessageID":"a1","finish":"stop","tokens":{"input":5,"output":2,"reasoning":1,"cache":{"read":3,"write":0}}}}
{"type":"session.execution.succeeded","created":11,"data":{"sessionID":"s"}}"#,
    );
    let state = tools(&events)[0].state.as_ref().unwrap();
    assert_eq!(
        (state.status.as_str(), state.output.as_str()),
        ("completed", "blue lamp")
    );
    assert_eq!(state.input["command"], "cat note.txt");
    let ended = infos(&events)[0];
    assert!(ended.is_terminal_assistant_completion());
    assert_eq!(ended.time.completed, Some(10));
    let usage = ended.model_turn_usage().expect("the use of the turn");
    assert_eq!(usage.model, "opencode/big-pickle");
    assert_eq!(usage.tokens.input_tokens, 8);
    assert_eq!(statuses(&events), ["idle"]);
    assert!(translation.tools.is_empty());
}

#[test]
fn a_refused_command_is_no_error_of_the_turn() {
    let mut translation = EventTranslation::default();
    follow(&mut translation, ASKED);
    let events = follow(
        &mut translation,
        r#"
{"type":"session.tool.failed","created":9,"data":{"sessionID":"s","assistantMessageID":"a1","id":"t1","error":{"type":"aborted","message":"The user declined this tool call"}}}
{"type":"session.step.failed","created":10,"data":{"sessionID":"s","assistantMessageID":"a1","error":{"type":"aborted","message":"Step interrupted"},"tokens":{"input":5,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}}}
{"type":"session.execution.interrupted","created":11,"data":{"sessionID":"s","reason":"user"}}"#,
    );
    let refused = crate::provider::opencode_runtime::NATIVE_PERMISSION_DENIED;
    assert_eq!(tools(&events)[0].state.as_ref().unwrap().error, refused);
    let step = infos(&events)[0];
    assert_eq!(step.error, None);
    assert!(step.model_turn_usage().is_some());
    assert_eq!(statuses(&events), ["idle"]);

    let listed = messages(
        "s",
        &[
            json!({"id":"m1","type":"user","text":"Read it"}),
            json!({"id":"a1","type":"assistant","model":{"id":"big-pickle","providerID":"opencode"},
                "time":{"created":3},"error":{"type":"aborted","message":"Step interrupted"},
                "content":[{"type":"tool","id":"t1","name":"shell","time":{"ran":7,"completed":9},
                    "state":{"status":"error","input":{"command":"cat note.txt"},"content":[],
                        "error":{"type":"aborted","message":"The user declined this tool call"}}}]}),
        ],
    );
    assert_eq!(listed[1].info.error, None);
    assert!(!listed[1].info.is_terminal_assistant_completion());
    assert_eq!(listed[1].parts[0].state.as_ref().unwrap().error, refused);
}

#[test]
fn listed_messages_carry_the_same_ids_as_the_events() {
    let listed = messages(
        "s",
        &[
            json!({"id":"m1","type":"user","text":"Change it"}),
            json!({"id":"x","type":"system"}),
            json!({"id":"a1","type":"assistant","finish":"stop","time":{"created":3,"completed":9.5},
                "model":{"id":"big-pickle","providerID":"opencode","variant":"high"},
                "tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}},
                "content":[{"type":"text","text":"First"},{"type":"reasoning","text":"Hm"},
                    {"type":"tool","id":"t1","name":"edit","time":{"ran":4,"completed":5},"state":{"status":"completed",
                        "input":{"path":"note.txt","oldString":"blue","newString":"green"},
                        "content":[{"type":"text","text":"Edited"},{"type":"file","mime":"image/png","uri":"data:image/png;base64,AA=="}]}},
                    {"type":"text","text":"Second"}]}),
        ],
    );
    assert_eq!(listed.len(), 2);
    let reply = &listed[1];
    assert_eq!(reply.info.parent_id.as_deref(), Some("m1"));
    assert_eq!(reply.info.variant.as_deref(), Some("high"));
    assert!(reply.info.is_terminal_assistant_completion());
    let ids = reply.parts.iter().map(|part| part.id.as_str());
    assert_eq!(
        ids.collect::<Vec<_>>(),
        ["a1:text:0", "a1:reasoning:0", "a1:tool:t1", "a1:text:1"]
    );
    let state = reply.parts[2].state.as_ref().unwrap();
    assert_eq!(state.input["filePath"], "note.txt");
    assert_eq!(state.output, "Edited");
    assert_eq!(state.attachments[0].mime, "image/png");
}

#[test]
fn a_failed_turn_names_its_cause_and_a_retry_its_reason() {
    let mut translation = EventTranslation::default();
    follow(&mut translation, ASKED);
    let events = follow(
        &mut translation,
        r#"
{"type":"session.retry.scheduled","created":9,"data":{"sessionID":"s","assistantMessageID":"a1","attempt":1,"at":99.5,"error":{"type":"api_error","status":429,"message":"Wait","response":{"body":"FreeUsageLimitError"}}}}
{"type":"session.execution.failed","created":10,"data":{"sessionID":"s","error":{"type":"api_error","status":401,"message":"No access"}}}"#,
    );
    let OpenCodeEvent::SessionStatus { status, .. } = &events[0] else {
        panic!("a retry is a status");
    };
    assert_eq!((status.kind.as_str(), status.next), ("retry", Some(99)));
    assert!(format!("{status:?}").contains("free_tier_limit"));
    let error = infos(&events)[0].terminal_error_message().unwrap();
    assert!(
        error.contains("unauthorized") && error.contains("No access"),
        "{error}"
    );
    assert_eq!(statuses(&events), ["retry", "idle"]);
}

#[test]
fn a_command_keeps_its_output_when_its_times_carry_fractions() {
    let mut translation = EventTranslation::default();
    follow(
        &mut translation,
        &ASKED.replace("\"created\":7,", "\"created\":7.5,"),
    );
    let events = follow(
        &mut translation,
        r#"{"type":"session.tool.success","created":9.25,"data":{"sessionID":"s","assistantMessageID":"a1","id":"t1","content":[{"type":"text","text":"green"}]}}"#,
    );
    let listed = messages(
        "s",
        &[
            json!({"id":"a1","type":"assistant","time":{"created":3.5,"completed":9.5},
            "content":[{"type":"tool","id":"t1","name":"shell","time":{"ran":7.5,"completed":9.25},
                "state":{"status":"completed","input":{"command":"cat note.txt"},
                    "content":[{"type":"text","text":"green"}]}}]}),
        ],
    );
    for part in [tools(&events)[0], &listed[0].parts[0]] {
        let state = part.state.as_ref().unwrap();
        assert_eq!(state.output, "green");
        let time = state.time.as_ref().unwrap();
        assert_eq!((time.start, time.end), (Some(7), Some(9)));
    }
}

#[test]
fn unknown_and_unreadable_events_are_passed_over() {
    let mut translation = EventTranslation::default();
    for payload in [
        "",
        "{",
        r#"{"type":"server.connected","data":{}}"#,
        r#"{"type":"session.new-thing","data":{"sessionID":"s"}}"#,
        r#"{"type":"session.tool.success","data":{"sessionID":"s","id":"earlier"}}"#,
    ] {
        assert!(translation.translate(payload).is_empty(), "{payload}");
    }
}

/// A failure before any reply keeps OpenCode's own words and gets its kind from the HTTP status,
/// the type of the error or its text.
#[test]
fn a_failure_without_a_reply_is_typed_and_keeps_its_words() {
    use crate::provider::{TurnOutcome, TurnOutcomeKind::*};
    for (kind, status, message, expected, retryable) in [
        (
            "api_error",
            Some(401),
            "Request rejected",
            SignInRequired,
            false,
        ),
        (
            "api_error",
            Some(403),
            "Invalid API key",
            SignInRequired,
            false,
        ),
        (
            "api_error",
            Some(403),
            "permission_error: model access denied",
            ModelRefused,
            false,
        ),
        (
            "api_error",
            Some(429),
            "Rate limit exceeded",
            UsageLimit,
            true,
        ),
        ("api_error", Some(529), "Overloaded", Overloaded, true),
        ("api_error", Some(500), "Internal Server Error", Other, true),
        ("context_overflow", None, "Request rejected", Other, false),
        ("aborted", None, "Request rejected", Cancelled, false),
        (
            "unknown",
            None,
            "Model not found: opencode/glm-5.3-flash. Did you mean: glm-5.3-flash-free?",
            ModelRefused,
            false,
        ),
        (
            "unknown",
            None,
            "Unable to connect. Is the computer able to access the url?",
            Network,
            true,
        ),
    ] {
        // A stopped turn is no failure: it shows no words.
        let words = if expected == Cancelled { "" } else { message };
        let mut error = serde_json::json!({"type": kind, "message": message});
        if let Some(status) = status {
            error["status"] = status.into();
        }
        let event = serde_json::json!({"type": "session.execution.failed", "created": 1,
            "data": {"sessionID": "s", "error": error}});
        let events = EventTranslation::default().translate(&event.to_string());
        let OpenCodeEvent::SessionError { message: told, .. } = &events[0] else {
            panic!("a failure without a reply is one of the conversation: {events:?}");
        };
        assert_eq!(
            TurnOutcome::classify("opencode", told),
            TurnOutcome::new(expected, retryable, words),
            "{kind} {status:?}"
        );
    }
}

#[test]
fn a_failure_without_words_gets_the_kernels_own() {
    let events = EventTranslation::default().translate(
        r#"{"type":"session.execution.failed","created":1,"data":{"sessionID":"s","error":{"type":"unknown"}}}"#,
    );
    let OpenCodeEvent::SessionError { message, .. } = &events[0] else {
        panic!("a failure without a reply is one of the conversation: {events:?}");
    };
    assert_eq!(message, "OpenCode could not finish this request.");
}

#[test]
fn opencode_v2_compaction_failed_error_type_translates_to_structured_compaction_failed() {
    let events = EventTranslation::default().translate(
        r#"{"type":"session.execution.failed","created":1,"data":{"sessionID":"s","error":{"type":"compaction.failed","message":"Compaction summary did not match the required template"}}}"#,
    );
    let OpenCodeEvent::SessionError { message, .. } = &events[0] else {
        panic!("expected SessionError for compaction.failed, got: {events:?}");
    };
    assert_eq!(
        message,
        "OpenCode error [compaction_failed]: Compaction summary did not match the required template"
    );
}

#[test]
fn a_failure_before_a_reply_is_not_put_on_the_reply_of_the_turn_before() {
    let mut translation = EventTranslation::default();
    for ended in ["succeeded", "interrupted", "failed"] {
        follow(
            &mut translation,
            &format!(
                r#"
{{"type":"session.step.started","created":1,"data":{{"sessionID":"s","assistantMessageID":"a1","model":{{"id":"big-pickle","providerID":"opencode"}}}}}}
{{"type":"session.execution.{ended}","created":2,"data":{{"sessionID":"s","error":{{"type":"unknown","message":"First"}}}}}}"#
            ),
        );
        let events = translation.translate(
            r#"{"type":"session.execution.failed","created":3,"data":{"sessionID":"s","error":{"type":"unknown","message":"Second"}}}"#,
        );
        let OpenCodeEvent::SessionError { message, .. } = &events[0] else {
            panic!("{ended}: the failure is one of the conversation: {events:?}");
        };
        assert_eq!(message, "Second", "{ended}");
    }
}

#[test]
fn form_created_translates_into_question_asked_with_single_and_multi_fields() {
    let mut translation = EventTranslation::default();
    let payload = serde_json::json!({
        "type": "form.created",
        "created": 10,
        "data": {
            "form": {
                "id": "frm_123",
                "sessionID": "ses_1",
                "title": "Questions",
                "metadata": {
                    "kind": "question",
                    "tool": { "messageID": "msg_1", "id": "call_1" }
                },
                "fields": [
                    {
                        "key": "q0",
                        "title": "Color",
                        "description": "Pick a color?",
                        "type": "string",
                        "options": [
                            { "value": "Crimson", "label": "Crimson", "description": "Warm red" },
                            { "value": "Cobalt", "label": "Cobalt" }
                        ],
                        "custom": true
                    },
                    {
                        "key": "q1",
                        "title": "Fruits",
                        "description": "Pick fruits?",
                        "type": "multiselect",
                        "options": [
                            { "value": "Mango", "label": "Mango" },
                            { "value": "Plum", "label": "Plum" }
                        ],
                        "custom": true
                    },
                    {
                        "key": "q2",
                        "title": "Web search",
                        "description": "Allow OpenCode to search the web?",
                        "type": "boolean",
                        "custom": false
                    },
                    {
                        "key": "q3",
                        "title": "Limit",
                        "description": "Max results?",
                        "type": "number"
                    }
                ]
            }
        }
    })
    .to_string();
    let events = translation.translate(&payload);
    assert_eq!(events.len(), 1);
    let OpenCodeEvent::QuestionAsked { request } = &events[0] else {
        panic!("expected QuestionAsked, got {events:?}");
    };
    assert_eq!(request.id, "frm_123");
    assert_eq!(request.session_id, "ses_1");
    assert_eq!(request.message_id.as_deref(), Some("msg_1"));
    assert_eq!(request.call_id.as_deref(), Some("call_1"));
    assert_eq!(request.questions.len(), 4);
    assert_eq!(request.questions[0].key, "q0");
    assert_eq!(
        request.questions[0].field_type,
        crate::provider::opencode_client::OpenCodeQuestionFieldType::String
    );
    assert!(!request.questions[0].multiple);
    assert_eq!(request.questions[0].options.len(), 2);
    assert_eq!(
        request.questions[0].options[0].description.as_deref(),
        Some("Warm red")
    );
    assert_eq!(request.questions[1].key, "q1");
    assert_eq!(
        request.questions[1].field_type,
        crate::provider::opencode_client::OpenCodeQuestionFieldType::MultiSelect
    );
    assert!(request.questions[1].multiple);
    assert_eq!(request.questions[2].key, "q2");
    assert_eq!(
        request.questions[2].field_type,
        crate::provider::opencode_client::OpenCodeQuestionFieldType::Boolean
    );
    assert!(!request.questions[2].custom);
    assert_eq!(request.questions[2].options.len(), 2);
    assert_eq!(request.questions[3].key, "q3");
    assert_eq!(
        request.questions[3].field_type,
        crate::provider::opencode_client::OpenCodeQuestionFieldType::Number
    );
}
