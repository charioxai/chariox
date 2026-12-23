// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-11: shared room admission and the subtree control policy.
use crate::{agent::AgentInstance, error::DaemonError};

/// Code a client sees for a refusal; the policy cannot change on a retry.
pub(crate) const REFUSED_CODE: &str = "room_tool_refused";

/// Code a client sees when the same call can succeed later; it may repeat it.
pub(crate) const RETRY_CODE: &str = "room_tool_retry";

/// Codes whose message the room tool wrote itself, as the sentence the user reads.
pub(crate) fn is_public_code(code: &str) -> bool {
    code == REFUSED_CODE || code == RETRY_CODE
}

/// The one way a room policy refuses: the message is the sentence the user reads.
pub(crate) fn denied(message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: REFUSED_CODE.into(),
        message: message.into(),
    }
}

/// A call that failed for a reason that passes: the sentence says when to repeat it.
pub(crate) fn retry_later(message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: RETRY_CODE.into(),
        message: message.into(),
    }
}

pub(crate) fn resolve_agent<'a>(
    agents: &'a [AgentInstance],
    room: &str,
    reference: &str,
) -> Result<&'a AgentInstance, DaemonError> {
    let mut matches = agents.iter().filter(|a| {
        a.session_id() == room
            && (a.id() == reference || a.agent_ref() == reference || a.alias() == Some(reference))
    });
    let target = matches
        .next()
        .ok_or_else(|| denied("agent is unavailable in this room"))?;
    if matches.next().is_some() {
        return Err(denied("ambiguous room agent reference"));
    }
    Ok(target)
}

/// The actor itself, or an agent below it. Row 405 leaves the settings read (`agent settings
/// [<agent>]`) of another account's agent; changes go through room admission.
pub(crate) fn self_or_below(
    actor: &AgentInstance,
    target: &AgentInstance,
    agents: &[AgentInstance],
) -> Result<(), DaemonError> {
    if target.id() == actor.id() && target.session_id() == actor.session_id() {
        Ok(())
    } else {
        in_subtree(actor, target, agents)
    }
}

/// A caller controls every agent below it, at any depth, and nothing else.
/// Membership only: the permission level or mode of either agent never decides.
pub(crate) fn in_subtree(
    actor: &AgentInstance,
    target: &AgentInstance,
    agents: &[AgentInstance],
) -> Result<(), DaemonError> {
    if target.session_id() == actor.session_id()
        && crate::agent::authority_limit::ancestors(target, agents)
            .iter()
            .any(|parent| parent.id() == actor.id())
    {
        return Ok(());
    }
    Err(denied(
        "only the agents above an agent in this room can control it",
    ))
}

/// Workflow execution can reset provider context, so peers are not bindings.
pub(crate) fn workflow_node(
    actor: &AgentInstance,
    target: &AgentInstance,
    agents: &[AgentInstance],
) -> Result<(), DaemonError> {
    if target.id() == actor.id() && target.session_id() == actor.session_id() {
        Ok(())
    } else {
        in_subtree(actor, target, agents)
    }
}

/// MP-08 / MP-10 / MP-11 A01-S04: execute an existing public graph in the same room.
/// New bindings still use `workflow_node`; running conveys no mutation authority.
pub(crate) fn workflow_execution_target(
    actor: &AgentInstance,
    target: &AgentInstance,
) -> Result<(), DaemonError> {
    if target.session_id() == actor.session_id() && target.owner_user_id() == actor.owner_user_id()
    {
        Ok(())
    } else {
        Err(denied(
            "workflow execution target is outside the caller room",
        ))
    }
}

pub(crate) fn owns_object(
    actor: &AgentInstance,
    creator: Option<&str>,
    agents: &[AgentInstance],
) -> bool {
    creator == Some(actor.id())
        || creator.is_some_and(|id| {
            agents
                .iter()
                .any(|child| child.id() == id && in_subtree(actor, child, agents).is_ok())
        })
}

/// PR1 admits only room commands. Later capability/sudo PRs expand the typed policy.
pub(crate) fn command(tokens: &[String]) -> Result<(), DaemonError> {
    match tokens.first().map(String::as_str) {
        Some("agent")
            if matches!(
                tokens.get(1).map(String::as_str),
                Some(
                    "list"
                        | "ls"
                        | "status"
                        | "spawn"
                        | "move"
                        | "alias"
                        | "name"
                        | "delete"
                        | "destroy"
                        | "remove"
                        | "hide"
                        | "show"
                        | "unhide"
                        | "cancel"
                        | "steer"
                        | "message"
                        | "promote"
                        | "withdraw-reply"
                        | "deadline"
                        | "children"
                        | "revoke"
                        | "answer"
                        | "pass"
                        | "withdraw"
                        | "usage"
                        | "profiles"
                        | "settings"
                        | "resume"
                        | "parent"
                )
            ) =>
        {
            Ok(())
        }
        Some("agent")
            if matches!(
                (
                    tokens.get(1).map(String::as_str),
                    tokens.get(2).map(String::as_str),
                ),
                (Some("sub-agents"), Some("hide" | "show" | "unhide"))
                    | (Some("wait"), Some("cancel" | "cancel-all"))
            ) =>
        {
            Ok(())
        }
        Some("workflow" | "workflows") if tokens.get(1).map(String::as_str) != Some("pane") => {
            Ok(())
        }
        Some("goal")
            if matches!(
                tokens.get(1).map(String::as_str),
                Some("status" | "resume" | "edit" | "cancel" | "pause" | "interval")
            ) =>
        {
            Ok(())
        }
        Some("prompt") => Ok(()),
        // The person's own buttons, as service commands.
        Some(first)
            if crate::runtime::state::service_parity_tools::service_family(first).is_some() =>
        {
            Ok(())
        }
        // Row 1064: multi-use Vault secret bindings via on-demand room command.
        Some(first)
            if first.eq_ignore_ascii_case("vault")
                && tokens
                    .get(1)
                    .is_some_and(|word| word.eq_ignore_ascii_case("uses")) =>
        {
            Ok(())
        }
        // The room's own Project Environment: names and states, and what the user's other machines can hand over.
        Some("environment")
            if matches!(
                tokens.get(1).map(String::as_str),
                Some("status" | "update" | "setup" | "check")
            ) =>
        {
            Ok(())
        }
        // An agent subscribes itself; the request carries no agent argument.
        Some("trigger")
            if matches!(
                tokens.get(1).map(String::as_str),
                Some("notification" | "add" | "list" | "remove")
            ) =>
        {
            Ok(())
        }
        // MP-08/MP-11 A05: App bindings on the user's request or as a child subset.
        Some("extension" | "extensions")
            if matches!(tokens.get(1).map(String::as_str), Some("grant" | "revoke"))
                && tokens.get(2).map(String::as_str) == Some("app") =>
        {
            Ok(())
        }
        Some("session")
            if matches!(
                tokens.get(1).map(String::as_str),
                Some("overview" | "create" | "new")
            ) =>
        {
            Ok(())
        }
        Some("provider")
            if tokens.get(1).is_some_and(|v| v == "accounts")
                && tokens.get(2).is_some_and(|v| {
                    matches!(
                        v.as_str(),
                        "copy-offers" | "copy-targets" | "copy-from" | "copy-to"
                    )
                }) =>
        {
            Ok(())
        }
        // Row 1370: contained phone-surface room commands (zero context-budget growth).
        Some(
            "calls" | "recents" | "contacts" | "notifications" | "inbox" | "settings" | "device",
        ) => Ok(()),
        Some("kernel")
            if matches!(tokens, [_, verb] if matches!(verb.as_str(), "status" | "list-local" | "list-account"))
                || matches!(tokens, [_, verb, _] if matches!(verb.as_str(), "unlink" | "undo-unlink")) =>
        {
            Ok(())
        }
        // What `--room` and `--slice` accept for the caller, and the owner's Rooms it creates or deletes.
        // `slice` stays list-only here; the person's Slices page (inspect/start/stop/delete, any
        // machine) is the `slices` service command (rows 1142–1143), admitted with the service families.
        Some("room")
            if matches!(
                tokens.get(1).map(String::as_str),
                Some("list" | "agents" | "cards" | "card" | "create" | "delete")
            ) =>
        {
            Ok(())
        }
        Some("camera") => Ok(()),
        Some("slice") if tokens.len() == 2 && matches!(tokens[1].as_str(), "list" | "ls") => Ok(()),
        // Rows 883/908: screen change polling and batched UI actions stay on-demand.
        Some("ui") if matches!(tokens.get(1).map(String::as_str), Some("changes" | "batch")) => {
            Ok(())
        }
        _ => Err(denied("command is outside the regular room surface")),
    }
}

/// MP-08 / MP-11: discovery must describe the same room policy as execution.
pub(crate) fn command_doc(mut value: serde_json::Value) -> serde_json::Value {
    let name = value["name"].as_str().unwrap_or_default();
    let tokens =
        crate::runtime::metaagent_command_registry::tokenize_command(name).unwrap_or_default();
    let admitted = command(&tokens).is_ok();
    let destructive_agent = tokens.first().map(String::as_str) == Some("agent")
        && matches!(tokens.get(1).map(String::as_str), Some("alias" | "delete"));
    if let Some(doc) = value.as_object_mut() {
        doc.insert("scope".into(), "room".into());
        doc.insert(
            "authority".into(),
            if !admitted {
                "unavailable on the PR1 regular room surface"
            } else if destructive_agent {
                "immutable direct spawned child"
            } else if matches!(tokens.as_slice(), [a, b] if matches!((a.as_str(), b.as_str()), ("room", "list") | ("slice", "list")))
            {
                "read-only; what --room and --slice accept for this agent"
            } else if matches!(tokens.as_slice(), [a, b] if matches!((a.as_str(), b.as_str()), ("room", "create") | ("session", "create" | "new"))) {
                "owner rooms on this kernel; guests and agents of other owners cannot create Rooms"
            } else if matches!(tokens.as_slice(), [a, b] if a == "room" && b == "delete") {
                "only the agent that created the Room, or an agent above it"
            } else if tokens.first().map(String::as_str) == Some("room")
                || matches!(tokens.as_slice(), [a,b] if a == "agent" && b == "answer") {
                "owner rooms on this kernel; current authority; secret cards are owner-only; guests cannot reach other rooms"
            } else if matches!(tokens.as_slice(), [a, b] if a == "agent" && b == "settings") {
                "the calling agent, agents below it, or a same-owner peer"
            } else if matches!(tokens.as_slice(), [a, b, c] if a == "agent" && b == "settings" && c == "set")
            {
                "the calling agent, agents below it, or a same-owner peer within your own authority (never an agent above you)"
            } else if tokens.first().and_then(|first| crate::runtime::state::service_parity_tools::service_family(first)).is_some() {
                "the owner's machines, as the person's own buttons"
            } else if tokens.first().map(String::as_str) == Some("camera") {
                "the owner's machines, governed by Settings > Camera agent access rules"
            } else if tokens.first().is_some_and(|first| first.eq_ignore_ascii_case("vault")) {
                "the owner's Vault, for ordinary secrets"
            } else if tokens.first().map(String::as_str) == Some("goal") {
                "owner agents in this room (non-owner agents cannot control goals)"
            } else if tokens.first().map(String::as_str) == Some("ui") {
                "the person's open screens for this turn's sender"
            } else if tokens.first().map(String::as_str) == Some("extension") {
                "self on the user's request in this turn, or a direct child for an App you hold"
            } else {
                "current room; workflow mutations require self or direct-child creator"
            }
            .into(),
        );
        if !admitted {
            doc.insert("metaagent_policy".into(), "deny".into());
            doc.insert("routed".into(), false.into());
        }
        for key in ["usage", "description"] {
            if let Some(text) = doc.get(key).and_then(|v| v.as_str()) {
                doc.insert(
                    key.into(),
                    text.replace("chariox.meta.session_overview", "chariox.room.overview")
                        .replace("<owned-agent-ref>", "<room-agent-ref>")
                        .replace("metaagent", "agent")
                        .replace("Metaagent", "Agent")
                        .replace("owned regular agents", "room agents")
                        .into(),
                );
            }
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::GridPosition;
    use crate::transport::kernel_protocol::map_kernel_error;

    fn agent(id: &str, room: &str, owner: &str) -> AgentInstance {
        let mut agent = AgentInstance::new(
            id,
            format!("ref-{id}"),
            room,
            None,
            "dev-stub",
            None,
            None,
            None,
            GridPosition {
                row: 0,
                col: 0,
                row_span: 1,
                col_span: 1,
            },
        );
        agent.set_owner_user_id(owner);
        agent
    }

    /// A refusal reaches the user as its own sentence under its own code, and a client
    /// must not retry it.
    fn assert_plain_refusal(error: DaemonError, sentence: &str) {
        assert_eq!(error.to_string(), sentence);
        let mapped = map_kernel_error(&error);
        assert_eq!(mapped.code, REFUSED_CODE);
        assert_eq!(mapped.message, sentence);
        assert!(!mapped.retryable);
    }

    #[test]
    fn a_failure_that_passes_is_a_plain_retryable_sentence() {
        let error = retry_later("Public history changed; retry the query");
        assert_eq!(error.to_string(), "Public history changed; retry the query");
        let mapped = map_kernel_error(&error);
        assert_eq!(mapped.code, RETRY_CODE);
        assert_eq!(mapped.message, error.to_string());
        assert!(mapped.retryable);
    }

    #[test]
    fn every_admission_refusal_is_a_plain_non_retryable_sentence() {
        let actor = agent("actor", "room", "alice");
        let other_room = agent("stranger", "elsewhere", "bob");
        let sibling = agent("sibling", "room", "alice");
        let agents = vec![actor.clone(), sibling.clone()];

        assert_plain_refusal(
            resolve_agent(&agents, "room", "nobody").unwrap_err(),
            "agent is unavailable in this room",
        );
        let twin = agent("twin", "room", "alice");
        let mut aliased = vec![twin.clone(), twin];
        aliased.push(actor.clone());
        assert_plain_refusal(
            resolve_agent(&aliased, "room", "twin").unwrap_err(),
            "ambiguous room agent reference",
        );
        assert_plain_refusal(
            in_subtree(&actor, &sibling, &agents).unwrap_err(),
            "only the agents above an agent in this room can control it",
        );
        assert_plain_refusal(
            workflow_node(&actor, &sibling, &agents).unwrap_err(),
            "only the agents above an agent in this room can control it",
        );
        assert_plain_refusal(
            workflow_execution_target(&actor, &other_room).unwrap_err(),
            "workflow execution target is outside the caller room",
        );
        assert_plain_refusal(
            command(&["agent".to_owned(), "unknown".to_owned()]).unwrap_err(),
            "command is outside the regular room surface",
        );
    }

    #[test]
    fn room_command_docs_preserve_agent_settings_authority() {
        let read_doc = command_doc(
            crate::runtime::metaagent_command_registry::command_docs(
                crate::transport::runtime_tools::MetaCommandDocsArgs {
                    command: "agent settings".into(),
                },
            )
            .expect("agent settings docs exist"),
        );
        assert_eq!(
            read_doc["authority"].as_str(),
            Some("the calling agent, agents below it, or a same-owner peer")
        );

        let set_doc = command_doc(
            crate::runtime::metaagent_command_registry::command_docs(
                crate::transport::runtime_tools::MetaCommandDocsArgs {
                    command: "agent settings set".into(),
                },
            )
            .expect("agent settings set docs exist"),
        );
        assert_eq!(
            set_doc["authority"].as_str(),
            Some("the calling agent, agents below it, or a same-owner peer within your own authority (never an agent above you)")
        );
    }
}
