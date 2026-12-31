// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Agent parity tools for cellular SMS Messages (row 1039): owner's Room agents can read,
//! summarise, send/reply through the person's `sms_reply_approval` card, and update incoming-SMS
//! rules.
use super::*;
use crate::local::{
    MessagesAgentRef, MessagesCommand, MessagesResult, MessagesRules, SmsContactRule, SmsRule,
};
use crate::transport::runtime_tools::{
    RuntimeToolResult, MESSAGES_DELETE_MESSAGE, MESSAGES_GET_RULES, MESSAGES_LIST_THREADS,
    MESSAGES_PROPOSE_REPLY, MESSAGES_READ_THREAD, MESSAGES_SEND, MESSAGES_SET_RULES,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ListThreadsArgs {
    limit: Option<u32>,
    before_ms: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadThreadArgs {
    thread_id: String,
    limit: Option<u32>,
    before_seq: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    to: String,
    body: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SetRulesArgs {
    default_rule: SmsRule,
    #[serde(default)]
    contact_rules: Vec<SmsContactRule>,
    #[serde(default)]
    default_agent: Option<MessagesAgentRef>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposeReplyArgs {
    thread_id: String,
    body: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteMessageArgs {
    message_id: String,
}

fn invalid_args(error: impl std::fmt::Display) -> DaemonError {
    crate::messages::refuse(
        "messages_invalid_arguments",
        format!("Invalid messages tool arguments: {error}"),
        false,
    )
}

impl KernelRuntimeState {
    pub async fn dispatch_messages_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if !self.room_agent_tools_enabled() {
            return Err(crate::messages::refuse(
                "messages_tool_unavailable",
                "Messages tools require a live Room agent.",
                false,
            ));
        }
        let command = match name {
            MESSAGES_LIST_THREADS => {
                let args: ListThreadsArgs =
                    serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::ListThreads {
                    limit: args.limit,
                    before_ms: args.before_ms,
                }
            }
            MESSAGES_READ_THREAD => {
                let args: ReadThreadArgs =
                    serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::GetThread {
                    thread_id: args.thread_id,
                    limit: args.limit,
                    before_seq: args.before_seq,
                }
            }
            MESSAGES_SEND => {
                let args: SendArgs = serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::Send {
                    to: args.to,
                    body: args.body,
                }
            }
            MESSAGES_GET_RULES => {
                let _: EmptyArgs = serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::GetRules
            }
            MESSAGES_SET_RULES => {
                let args: SetRulesArgs = serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::SetRules {
                    rules: MessagesRules {
                        default_rule: args.default_rule,
                        contact_rules: args.contact_rules,
                        default_agent: args.default_agent,
                    },
                }
            }
            MESSAGES_PROPOSE_REPLY => {
                let args: ProposeReplyArgs =
                    serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::ProposeAgentReply {
                    thread_id: args.thread_id,
                    body: args.body,
                }
            }
            MESSAGES_DELETE_MESSAGE => {
                let args: DeleteMessageArgs =
                    serde_json::from_value(arguments).map_err(invalid_args)?;
                MessagesCommand::DeleteMessage {
                    message_id: args.message_id,
                }
            }
            other => {
                return Err(crate::messages::refuse(
                    "messages_unknown_tool",
                    format!("Unknown messages tool `{other}`."),
                    false,
                ));
            }
        };

        let result = match self.messages_agent_request(session, agent, command).await {
            Ok(result) => result,
            Err(DaemonError::RelayTransport {
                operation: "messages",
                code,
                message,
                ..
            }) if name == MESSAGES_SEND
                && matches!(
                    code.as_str(),
                    "messages_contact_unclear"
                        | "messages_contact_not_found"
                        | "messages_contact_needs_country_code"
                ) =>
            {
                self.authorize_current_external_response()?;
                return Ok(RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "kind": "recipient_choice_needed",
                        "sent": false,
                        "code": code,
                        "status": message,
                    }),
                });
            }
            Err(error) => return Err(error),
        };
        self.authorize_current_external_response()?;
        let mut payload =
            serde_json::to_value(&result).map_err(|error| DaemonError::LocalTransport {
                operation: "serialize messages tool result",
                message: error.to_string(),
            })?;
        if let MessagesResult::ApprovalRequested { card_id, .. } = &result {
            payload["status"] = serde_json::Value::String(format!(
                "Waiting for the person to confirm on card {card_id}: nothing is sent until they tap Send. Your inbox gets an `sms_send_answered` event when they send or cancel it; do not send it again meanwhile."
            ));
        } else if let MessagesResult::Sent { message, .. } = &result {
            if message.state == crate::local::SmsDeliveryState::Uncertain {
                payload["status"] = serde_json::Value::String(
                    message
                        .error_message
                        .clone()
                        .unwrap_or_else(|| crate::messages::UNCERTAIN_SMS_MESSAGE.to_string()),
                );
            }
        }
        Ok(RuntimeToolResult { ok: true, payload })
    }
}
