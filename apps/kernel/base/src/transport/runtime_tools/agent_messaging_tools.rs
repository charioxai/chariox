use serde::{Deserialize, Serialize};

use super::*;

pub const SEND_AGENT_MESSAGE_MAX_RECIPIENTS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendAgentMessageScope {
    Descendants,
    Room,
}

impl SendAgentMessageScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Descendants => "descendants",
            Self::Room => "room",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendAgentMessageArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SendAgentMessageScope>,
    /// Another room of the same owner on this kernel; the sender's room when absent.
    #[serde(default)]
    pub room: Option<String>,
    /// Another kernel of the same owner, by id or name; `room` then names a room there.
    #[serde(default)]
    pub kernel: Option<String>,
    pub message: String,
    pub origin_prompt_id: String,
    #[serde(default)]
    pub urgent: bool,
    #[serde(default)]
    pub reply_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<crate::durable_state::agent_lifecycle::finish_notice::Notify>,
    #[serde(default)]
    pub attachments: Vec<crate::session::PromptAttachment>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromoteAgentMessageArgs {
    /// The `message_id` a queued send answered.
    pub message_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSessionAgentArgs {
    pub agent: String,
    /// The job id an `older_jobs` line names: lists the jobs started before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

pub fn agent_messaging_runtime_tool_specs() -> Vec<RuntimeToolSpec> {
    vec![
        RuntimeToolSpec {
            name: OWNER_VIEW_TOOL.to_string(),
            description: "Watch the owner's hosted Web view read-only: Navigator, Settings, and each shown Room Browser pane's delivered frames/s, path and input-to-paint. The owner sees who is watching and can end the view. Use watch to attach, read (snapshot: true adds the picture the viewer drew), and leave to detach.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["operation"],
                "properties": {
                    "operation": { "enum": ["watch", "read", "leave"] },
                    "snapshot": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: LIST_SESSION_AGENTS_TOOL.to_string(),
            description: "List Room agents and their work, newest first; get_session_agent shows one agent. include_history adds hidden agents, finished work and settled obligations; work_id, one entry. Resume with next_*_cursor.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "agents_cursor": {"type":"string","maxLength":512},
                    "work_cursor": {"type":"integer","minimum":1},
                    "include_history": {"type":"boolean","default":false},
                    "work_id": {"type":"string"},
                    "obligations_cursor": {"type":"integer","minimum":1}
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: GET_SESSION_AGENT_TOOL.to_string(),
            description: "Read the safe configuration and current runtime status of one existing agent in the current Chariox session. Includes job summaries, newest first, for yourself and your same-owner direct children. Address the target by its unique alias, agent ref, or agent id. Provider credentials and resume state are never returned.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["agent"],
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "Unique agent alias (with or without @), agent ref, or agent id in the current session."
                    },
                    "before": {
                        "type": "string",
                        "description": "The job id an older_jobs line names, to list older jobs."
                    }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: SEND_AGENT_MESSAGE_TOOL.to_string(),
            description: "Send a visible message to an agent (`agent`), a named list (`agents`), or a `scope` (`descendants` or `room`). Include this turn's origin_prompt_id. Address targets by unique alias, agent ref, or agent id. Keep message as plain text, not JSON; send images/files as attachments. Without urgent, messages queue for each receiver's next turn. chariox.promote_agent_message, or resending with the same idempotency_key and urgent true, makes a queued message urgent. No reply unless reply_requested is true; answer with Reply to message <sequence>: with your answer; never send a courtesy reply. A stopped receiver stays stopped. Batch sends return one per-recipient result. Never creates agents; use chariox.list_session_agents first if unknown.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["message", "origin_prompt_id"],
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "Single target alias (with/without @), agent ref, or agent id in this session or `room`."
                    },
                    "agents": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": SEND_AGENT_MESSAGE_MAX_RECIPIENTS,
                        "items": { "type": "string" },
                        "description": "Named list of target aliases, refs, or ids (deduplicated; max 64)."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["descendants", "room"],
                        "description": "Send to all non-archived descendants of caller or all other active agents in `room` (default current)."
                    },
                    "room": {
                        "type": "string",
                        "description": "Optional id of another room of the owner on this kernel; the owner's agents reach its agents, a guest none."
                    },
                    "kernel": {
                        "type": "string",
                        "description": "Optional id or name of another kernel of the same owner; `room` names a room there. Reply with sender_kernel_id, sender_room_id and sender_agent_id."
                    },
                    "message": {
                        "type": "string",
                        "description": "Plain-text message for recipients. Do not wrap it in a JSON envelope."
                    },
                    "origin_prompt_id": {
                        "type": "string",
                        "description": "Exact kernel prompt ID supplied for this turn in hidden context."
                    },
                    "attachments": {
                        "type": "array",
                        "description": "Optional images or files displayed above the message, using the user prompt attachment format.",
                        "items": {
                            "type": "object",
                            "required": ["url", "mime"],
                            "properties": {
                                "url": {
                                    "type": "string",
                                    "description": "Attachment URL or data URL."
                                },
                                "mime": {
                                    "type": "string",
                                    "description": "Attachment MIME type."
                                },
                                "filename": {
                                    "type": "string",
                                    "description": "Optional display filename."
                                },
                                "contents_base64": {
                                    "type": "string",
                                    "description": "Optional base64-encoded contents."
                                }
                            },
                            "additionalProperties": false
                        }
                    },
                    "urgent": { "type": "boolean", "default": false, "description": "Steer the receiver's running turn, or start one if idle. False queues for the next turn." },
                    "notify": { "type": "string", "enum": ["results", "every_turn", "inbox_only"], "default": "results", "description": "Results, Every turn or Inbox only for the task you assign. Questions, failures and stalled tasks always wake you." },
                    "reply_requested": { "type": "boolean", "default": false, "description": "Request one correlated reply. Default requires no courtesy response." },
                    "idempotency_key": {
                        "type": "string",
                        "description": "Optional stable key for safely retrying the same send once."
                    }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: PROMOTE_AGENT_MESSAGE_TOOL.to_string(),
            description: "Make a message you sent urgent after it queued: the same message steers the receiver's running turn, or starts a turn if the receiver is idle, and is delivered once. Only the sender can promote it. A message that was already delivered is left as it is and the result says so.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["message_id"],
                "properties": {
                    "message_id": {
                        "type": "string",
                        "description": "The message_id the queued send returned."
                    }
                },
                "additionalProperties": false
            }),
        },
    ]
}

pub fn canonical_agent_messaging_tool_name(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        OWNER_VIEW_TOOL | "chariox_owner_view" | "mcp__chariox__chariox_owner_view" => {
            Some(OWNER_VIEW_TOOL)
        }
        LIST_SESSION_AGENTS_TOOL
        | "chariox_list_session_agents"
        | "mcp__chariox__list_session_agents"
        | "mcp__chariox__chariox_list_session_agents" => Some(LIST_SESSION_AGENTS_TOOL),
        GET_SESSION_AGENT_TOOL
        | "chariox_get_session_agent"
        | "mcp__chariox__get_session_agent"
        | "mcp__chariox__chariox_get_session_agent" => Some(GET_SESSION_AGENT_TOOL),
        SEND_AGENT_MESSAGE_TOOL
        | "chariox_send_agent_message"
        | "mcp__chariox__send_agent_message"
        | "mcp__chariox__chariox_send_agent_message" => Some(SEND_AGENT_MESSAGE_TOOL),
        PROMOTE_AGENT_MESSAGE_TOOL
        | "chariox_promote_agent_message"
        | "mcp__chariox__promote_agent_message"
        | "mcp__chariox__chariox_promote_agent_message" => Some(PROMOTE_AGENT_MESSAGE_TOOL),
        _ => None,
    }
}

#[test]
fn message_wake_choice_round_trips_and_rejects_unknown_values() {
    for mode in ["results", "every_turn", "inbox_only", "unknown"] {
        let wire = serde_json::json!({"origin_prompt_id":"plan","agent":"Tree","message":"Pick fruit","notify":mode});
        let parsed = serde_json::from_value::<SendAgentMessageArgs>(wire);
        if mode == "unknown" {
            assert!(parsed.is_err());
        } else {
            assert_eq!(
                serde_json::to_value(parsed.unwrap()).unwrap()["notify"],
                mode
            );
        }
    }
}
