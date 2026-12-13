//! Agent parity tools for cellular SMS Messages (row 1039): owner's Room agents can read,
//! summarise, send/reply, update incoming-SMS rules, and raise `sms_reply_approval` cards.
use super::*;
use crate::local::{
    MessagesAgentRef, MessagesCommand, MessagesRules, SmsContactRule, SmsRule, SmsSenderKind,
};
use crate::transport::runtime_tools::{
    RuntimeToolResult, MESSAGES_GET_RULES, MESSAGES_LIST_THREADS, MESSAGES_PROPOSE_REPLY,
    MESSAGES_READ_THREAD, MESSAGES_SEND, MESSAGES_SET_RULES,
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

fn invalid_args(error: impl std::fmt::Display) -> DaemonError {
    crate::messages::refuse(
        "messages_invalid_arguments",
        format!("Invalid messages tool arguments: {error}"),
        false,
    )
}

impl KernelRuntimeState {
    pub(in crate::runtime::state) async fn dispatch_messages_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if !self.room_agent_tools_enabled()
            || agent.archived()
            || agent.session_id() != session.id()
            || session.status() == crate::session::SessionStatus::Ended
        {
            return Err(crate::messages::refuse(
                "messages_tool_unavailable",
                "Messages tools require a live Room agent.",
                false,
            ));
        }
        self.authorize_room_provider_epoch(
            self.room_provider_origin
                .as_ref()
                .map(|(agent, _)| agent.as_str()),
            self.room_provider_origin
                .as_ref()
                .map(|(_, run)| run.as_str()),
        )?;
        // Parity belongs to the phone owner's own agents; guests in a shared Room cannot read or
        // send the owner's cellular SMS.
        let guest = self.notification_guest(session.owner_user_id(), agent.owner_user_id());
        if guest {
            return Err(crate::messages::refuse(
                "messages_owner_only",
                "Only the phone owner's agents can access cellular SMS messages.",
                false,
            ));
        }

        let owner = session.owner_user_id();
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
                let needs_approval = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(session, agent.id())
                    .is_some_and(|prompt| {
                        prompt.id().starts_with(
                            crate::runtime::state::messages_runtime::SMS_ASK_PROMPT_PREFIX,
                        )
                    });
                if needs_approval {
                    return Err(crate::messages::refuse(
                        "messages_approval_required",
                        "Use chariox.messages.propose_reply so the person can approve this reply.",
                        false,
                    ));
                }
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
            other => {
                return Err(crate::messages::refuse(
                    "messages_unknown_tool",
                    format!("Unknown messages tool `{other}`."),
                    false,
                ));
            }
        };

        let result = self
            .messages_request(
                owner,
                command,
                SmsSenderKind::Agent,
                Some(agent.id().to_string()),
                Some(session.id().to_string()),
            )
            .await?;
        self.authorize_current_external_response()?;
        let payload =
            serde_json::to_value(&result).map_err(|error| DaemonError::LocalTransport {
                operation: "serialize messages tool result",
                message: error.to_string(),
            })?;
        Ok(RuntimeToolResult { ok: true, payload })
    }
}
