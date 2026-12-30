// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

pub const MESSAGES_LIST_THREADS: &str = "chariox.messages.list_threads";
pub const MESSAGES_READ_THREAD: &str = "chariox.messages.read_thread";
pub const MESSAGES_SEND: &str = "chariox.messages.send";
pub const MESSAGES_GET_RULES: &str = "chariox.messages.get_rules";
pub const MESSAGES_SET_RULES: &str = "chariox.messages.set_rules";
pub const MESSAGES_PROPOSE_REPLY: &str = "chariox.messages.propose_reply";
pub const MESSAGES_DELETE_MESSAGE: &str = "chariox.messages.delete_message";

/// Cellular SMS message tools for the Room owner's agents; loaded on demand via `chariox.tools.find`.
pub fn is_messages_tool(name: &str) -> bool {
    name.starts_with("chariox.messages.")
}

/// The tools that are gone while the person has agents' texts turned off.
pub fn sends_a_text(name: &str) -> bool {
    matches!(name, MESSAGES_SEND | MESSAGES_PROPOSE_REPLY)
}

pub fn messages_tool_specs() -> Vec<RuntimeToolSpec> {
    vec![
        RuntimeToolSpec {
            name: MESSAGES_LIST_THREADS.into(),
            description: "List cellular SMS threads on this phone with unread counts, contact names and latest message previews. `text_locked` instead of a preview: see read_thread.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "before_ms": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MESSAGES_READ_THREAD.into(),
            description: "Read messages in one cellular SMS thread by thread_id. A message with `text_locked: vault` and an empty body was read before; tell the person that it opens once they unlock the Vault. With `other_vault` it cannot be read any more.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["thread_id"],
                "properties": {
                    "thread_id": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "before_seq": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MESSAGES_SEND.into(),
            description: "Text an E.164 phone number or an existing thread_id. Sends at once when the person asked in this turn while unlocked, when agents may text while unlocked, under /sudo, or under an auto_reply rule. Do not add a closing signature or the owner's name unless the person asked for one. Otherwise (for example autonomous sends without a person's turn, locked phone, ask_me rule, or paid numbers) returns approval_requested with card_id and sends sms_send_answered to your inbox; only mention a Send/Cancel card if approval_requested is returned.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["to", "body"],
                "properties": {
                    "to": { "type": "string", "minLength": 1 },
                    "body": { "type": "string", "minLength": 1, "maxLength": 1600 }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MESSAGES_GET_RULES.into(),
            description: "Read the person's incoming-SMS auto-handling rules (default rule, per-contact overrides and default agent).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MESSAGES_SET_RULES.into(),
            description: "Update the person's incoming-SMS auto-handling rules (mode: off, ask_me or auto_reply; instruction; optional contact_rules and default_agent). Only the person turns a rule to auto_reply, in Messages rules.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["default_rule"],
                "properties": {
                    "default_rule": {
                        "type": "object",
                        "required": ["mode"],
                        "properties": {
                            "mode": { "type": "string", "enum": ["off", "ask_me", "auto_reply"] },
                            "instruction": { "type": "string", "maxLength": 1000 }
                        },
                        "additionalProperties": false
                    },
                    "contact_rules": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["peer", "mode"],
                            "properties": {
                                "peer": { "type": "string", "minLength": 1 },
                                "mode": { "type": "string", "enum": ["off", "ask_me", "auto_reply"] },
                                "instruction": { "type": "string", "maxLength": 1000 }
                            },
                            "additionalProperties": false
                        }
                    },
                    "default_agent": {
                        "oneOf": [
                            { "type": "null" },
                            {
                                "type": "object",
                                "required": ["session_id", "agent_id"],
                                "properties": {
                                    "session_id": { "type": "string", "minLength": 1 },
                                    "agent_id": { "type": "string", "minLength": 1 }
                                },
                                "additionalProperties": false
                            }
                        ]
                    }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MESSAGES_PROPOSE_REPLY.into(),
            description: "Draft a cellular SMS reply in a thread and ask the person on a Send/Cancel card, even for a contact with auto_reply. Do not add a closing signature or the owner's name unless the person asked for one. Your inbox gets sms_send_answered when they answer.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["thread_id", "body"],
                "properties": {
                    "thread_id": { "type": "string", "minLength": 1 },
                    "body": { "type": "string", "minLength": 1, "maxLength": 1600 }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MESSAGES_DELETE_MESSAGE.into(),
            description: "Delete one SMS from this phone for good, by the message_id that read_thread returns. Only when the person asked for it: it cannot be undone, and the person at the other end keeps their copy.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["message_id"],
                "properties": {
                    "message_id": { "type": "string", "minLength": 1 }
                },
                "additionalProperties": false
            }),
        },
    ]
}

#[cfg(test)]
mod row_2756_send_wording_tests {
    use super::*;

    #[test]
    fn row_2756_unlocked_send_descriptions_match_actual_card_rules() {
        let send_spec = messages_tool_specs()
            .into_iter()
            .find(|spec| spec.name == MESSAGES_SEND)
            .expect("messages.send spec");
        assert!(
            !send_spec
                .description
                .contains("nothing goes out before Send"),
            "stale Send/Cancel wording makes models claim a card when SMS sends at once: {}",
            send_spec.description
        );
        assert!(
            send_spec
                .description
                .contains("only mention a Send/Cancel card if approval_requested is returned"),
            "messages.send description must only mention a card when approval_requested is returned: {}",
            send_spec.description
        );
        assert!(
            send_spec
                .description
                .contains("Do not add a closing signature"),
            "messages.send description must keep row 2552 no-signature guidance: {}",
            send_spec.description
        );
        assert!(
            !send_spec.description.contains("saved contact by name"),
            "messages.send must not claim contact-name lookup before row 2759 lands: {}",
            send_spec.description
        );

        let propose_spec = messages_tool_specs()
            .into_iter()
            .find(|spec| spec.name == MESSAGES_PROPOSE_REPLY)
            .expect("messages.propose_reply spec");
        assert!(
            propose_spec.description.contains("Send/Cancel card"),
            "messages.propose_reply still always raises a Send/Cancel card"
        );

        let instructions = include_str!("../../provider/assistant_runtime_instructions.md");
        assert!(
            !instructions.contains("so the person confirms with a single Send/Cancel card"),
            "stale mail_send wording makes Assistant claim a Send/Cancel card when Mail sends at once"
        );
        assert!(
            instructions
                .contains("sends at once unless it returns a card; mention a card only then"),
            "assistant instructions must state mail_send sends at once unless a card is returned"
        );
    }
}
