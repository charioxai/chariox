//! Room commands that talk to another agent: `agent message` and `agent steer`. Both are the
//! `chariox.send_agent_message` tool, so the authority rule, the sender stamp and the
//! cross-kernel relay are that tool's.
use super::result::{meta_command_error, meta_command_failure_result};
use super::*;

/// How a room command names an agent outside the caller's room: `--room`, and the kernel
/// (`--kernel` or `--machine`, the same references `agent spawn` takes) only with a room.
#[derive(Default)]
pub(super) struct PeerTarget<'a> {
    pub(super) room: Option<&'a str>,
    pub(super) kernel: Option<&'a str>,
    pub(super) reply_requested: bool,
}

impl<'a> PeerTarget<'a> {
    /// `None` is a usage error.
    pub(super) fn parse(options: &'a [String], reply_flag: bool) -> Option<Self> {
        let mut target = Self::default();
        let mut options = options.iter();
        while let Some(flag) = options.next() {
            match flag.as_str() {
                "--room" if target.room.is_none() => {
                    target.room = Some(options.next()?.as_str());
                }
                "--kernel" | "--machine" if target.kernel.is_none() => {
                    target.kernel = Some(options.next()?.as_str());
                }
                "--reply-requested" if reply_flag && !target.reply_requested => {
                    target.reply_requested = true;
                }
                _ => return None,
            }
        }
        (target.kernel.is_none() || target.room.is_some()).then_some(target)
    }
}

struct ParsedAgentMessageCommand<'a> {
    agent: Option<String>,
    agents: Option<Vec<String>>,
    scope: Option<crate::transport::runtime_tools::SendAgentMessageScope>,
    text: String,
    room: Option<&'a str>,
    kernel: Option<&'a str>,
    reply_requested: bool,
    notify: Option<crate::durable_state::agent_lifecycle::finish_notice::Notify>,
}

fn parse_agent_message_command(args: &[String]) -> Option<ParsedAgentMessageCommand<'_>> {
    use crate::transport::runtime_tools::SendAgentMessageScope;
    let mut room: Option<&str> = None;
    let mut kernel: Option<&str> = None;
    let mut reply_requested = false;
    let mut notify = None;
    let mut to_list: Vec<String> = Vec::new();
    let mut saw_to = false;
    let mut scope: Option<SendAgentMessageScope> = None;
    let mut positionals: Vec<&str> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--room" if room.is_none() => {
                room = Some(iter.next()?.as_str());
            }
            "--kernel" | "--machine" if kernel.is_none() => {
                kernel = Some(iter.next()?.as_str());
            }
            "--notify" if notify.is_none() => {
                notify = Some(
                    serde_json::from_value(serde_json::Value::String(iter.next()?.clone())).ok()?,
                );
            }
            "--reply-requested" if !reply_requested => {
                reply_requested = true;
            }
            "--to" => {
                saw_to = true;
                let value = iter.next()?;
                let parts: Vec<String> = value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .collect();
                if parts.is_empty() {
                    return None;
                }
                to_list.extend(parts);
            }
            "--descendants" if scope.is_none() => {
                scope = Some(SendAgentMessageScope::Descendants);
            }
            "--all-room" if scope.is_none() => {
                scope = Some(SendAgentMessageScope::Room);
            }
            other if other.starts_with("--") => return None,
            positional => positionals.push(positional),
        }
    }
    if kernel.is_some() && room.is_none() {
        return None;
    }
    if saw_to && scope.is_some() {
        return None;
    }
    if scope.is_some() && kernel.is_some() {
        return None;
    }
    if saw_to {
        let [text] = positionals.as_slice() else {
            return None;
        };
        return Some(ParsedAgentMessageCommand {
            agent: None,
            agents: Some(to_list),
            scope: None,
            text: (*text).to_owned(),
            room,
            kernel,
            reply_requested,
            notify,
        });
    }
    if let Some(scope) = scope {
        let [text] = positionals.as_slice() else {
            return None;
        };
        return Some(ParsedAgentMessageCommand {
            agent: None,
            agents: None,
            scope: Some(scope),
            text: (*text).to_owned(),
            room,
            kernel,
            reply_requested,
            notify,
        });
    }
    let [agent, text] = positionals.as_slice() else {
        return None;
    };
    Some(ParsedAgentMessageCommand {
        agent: Some((*agent).to_owned()),
        agents: None,
        scope: None,
        text: (*text).to_owned(),
        room,
        kernel,
        reply_requested,
        notify,
    })
}

impl CommandRouter {
    /// `agent message <agent> <text> [--room R [--kernel K|--machine M]] [--reply-requested]`,
    /// `agent message (--to <a,b,...> | --descendants | --all-room) <text> [--room R] [--reply-requested]`,
    /// and the same forms for `agent steer`.
    pub(super) async fn dispatch_meta_agent_message_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        command: &str,
        steer: bool,
        args: &[String],
    ) -> RuntimeToolResult {
        let usage = || {
            meta_command_failure_result(
                command,
                meta_command_error(if steer {
                    "usage: agent steer <agent-ref> <text> [--room <room> [--kernel <kernel>|--machine <machine>]] [--reply-requested] [--notify results|every_turn|inbox_only] | agent steer (--to <a,b,...> | --descendants | --all-room) <text> [--room <room>] [--reply-requested] [--notify results|every_turn|inbox_only]; the text is one quoted argument"
                } else {
                    "usage: agent message <agent-ref> <text> [--room <room> [--kernel <kernel>|--machine <machine>]] [--reply-requested] [--notify results|every_turn|inbox_only] | agent message (--to <a,b,...> | --descendants | --all-room) <text> [--room <room>] [--reply-requested] [--notify results|every_turn|inbox_only]; the text is one quoted argument"
                }),
            )
        };
        let Some(parsed) = parse_agent_message_command(args) else {
            return usage();
        };
        let (Some(provider_run), Some(prompt)) =
            (provider_run, session.active_prompt_for_agent(sender.id()))
        else {
            return meta_command_failure_result(
                command,
                meta_command_error("a message is sent from a running turn of the caller"),
            );
        };
        // Another kernel's answer can be lost: the same call again in this turn is then the
        // same request, so it lands once and never reaches a later turn twice.
        let idempotency_key = parsed.kernel.map(|kernel| {
            use sha2::{Digest, Sha256};
            let call = serde_json::json!([
                sender.id(),
                prompt.id(),
                kernel,
                parsed.room,
                &parsed.agent,
                &parsed.agents,
                parsed.scope.map(|scope| scope.as_str()),
                &parsed.text,
                steer,
                parsed.reply_requested,
            ]);
            Sha256::digest(call.to_string())[..16]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        });
        let message = serde_json::to_value(crate::transport::runtime_tools::SendAgentMessageArgs {
            agent: parsed.agent,
            agents: parsed.agents,
            scope: parsed.scope,
            room: parsed.room.map(str::to_owned),
            kernel: parsed.kernel.map(str::to_owned),
            message: parsed.text,
            origin_prompt_id: prompt.id().to_owned(),
            urgent: steer,
            reply_requested: parsed.reply_requested,
            notify: parsed.notify,
            attachments: Vec::new(),
            idempotency_key,
        });
        let result = match message {
            Ok(arguments) => {
                self.runtime_state
                    .send_agent_message_for_provider_run(provider_run, session, sender, arguments)
                    .await
            }
            Err(error) => Err(meta_command_error(error.to_string())),
        };
        match result {
            Ok(sent) if sent.ok => RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({"command": command, "response": sent.payload}),
            },
            Ok(mut refused) => {
                refused.payload["command"] =
                    super::result::redacted_meta_command_for_payload(command).into();
                refused
            }
            Err(error) => meta_command_failure_result(command, error),
        }
    }

    pub(super) fn dispatch_withdraw_reply_command(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> RuntimeToolResult {
        let Some(sequence) = args
            .first()
            .filter(|_| args.len() == 1)
            .and_then(|value| value.parse().ok())
        else {
            return meta_command_failure_result(
                command,
                meta_command_error("usage: agent withdraw-reply <message-id>"),
            );
        };
        match self
            .runtime_state
            .withdraw_agent_reply_request(session, sender, sequence)
        {
            Ok(()) => RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({"command": command, "response": {"message_id": sequence.to_string(), "status": "settled"}}),
            },
            Err(error) => meta_command_failure_result(command, error),
        }
    }

    /// `agent promote <message-id>`: the sender makes a message it queued urgent.
    pub(super) async fn dispatch_meta_agent_promote_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> RuntimeToolResult {
        let [message_id] = args else {
            return meta_command_failure_result(
                command,
                meta_command_error("usage: agent promote <message-id>"),
            );
        };
        let Some(provider_run) = provider_run else {
            return meta_command_failure_result(
                command,
                meta_command_error("a message is promoted from a running turn of the sender"),
            );
        };
        let result = self
            .runtime_state
            .promote_agent_message_for_provider_run(
                provider_run,
                session,
                sender,
                serde_json::json!({ "message_id": message_id }),
            )
            .await;
        match result {
            Ok(promoted) if promoted.ok => RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({"command": command, "response": promoted.payload}),
            },
            Ok(mut refused) => {
                refused.payload["command"] =
                    super::result::redacted_meta_command_for_payload(command).into();
                refused
            }
            Err(error) => meta_command_failure_result(command, error),
        }
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::parse_agent_message_command;

    #[test]
    fn task_notice_choice_for_one_or_many_recipients() {
        use crate::durable_state::agent_lifecycle::finish_notice::Notify;
        for target in ["Rowan", "--to Rowan,Oak", "--descendants", "--all-room"] {
            let parse = |option: &str| {
                let args = format!("{target} Plan {option}")
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                parse_agent_message_command(&args).map(|p| p.notify)
            };
            assert_eq!(parse(""), Some(None));
            assert_eq!(parse("--notify results"), Some(Some(Notify::Results)));
            assert_eq!(parse("--notify every_turn"), Some(Some(Notify::EveryTurn)));
            assert_eq!(parse("--notify inbox_only"), Some(Some(Notify::InboxOnly)));
            assert_eq!(parse("--notify unknown"), None);
            assert_eq!(parse("--notify results --notify inbox_only"), None);
        }
    }
}
