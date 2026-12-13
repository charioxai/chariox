use super::*;

pub const MESSAGES_LIST_THREADS: &str = "chariox.messages.list_threads";
pub const MESSAGES_READ_THREAD: &str = "chariox.messages.read_thread";
pub const MESSAGES_SEND: &str = "chariox.messages.send";
pub const MESSAGES_GET_RULES: &str = "chariox.messages.get_rules";
pub const MESSAGES_SET_RULES: &str = "chariox.messages.set_rules";
pub const MESSAGES_PROPOSE_REPLY: &str = "chariox.messages.propose_reply";

/// Cellular SMS message tools for the Room owner's agents; loaded on demand via `chariox.tools.find`.
pub fn is_messages_tool(name: &str) -> bool {
    name.starts_with("chariox.messages.")
}

pub fn messages_tool_specs() -> Vec<RuntimeToolSpec> {
    vec![
        RuntimeToolSpec {
            name: MESSAGES_LIST_THREADS.into(),
            description: "List cellular SMS threads on this phone with unread counts, contact names and latest message previews.".into(),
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
            description: "Read messages in one cellular SMS thread by thread_id.".into(),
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
            description: "Send a cellular SMS to an E.164 phone number or an existing thread_id. Recorded with agent attribution.".into(),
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
            description: "Update the person's incoming-SMS auto-handling rules (mode: off, ask_me or auto_reply; instruction; optional contact_rules and default_agent).".into(),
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
            description: "Draft a cellular SMS reply and ask the person for approval with a Send/Cancel card before sending (used under ask_me rules).".into(),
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
    ]
}
