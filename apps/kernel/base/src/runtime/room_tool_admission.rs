// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-11: shared room admission and the subtree control policy.
use crate::{agent::AgentInstance, error::DaemonError};

/// Code a client sees for a refusal; the policy cannot change on a retry.
pub use crate::boundary_constants::ROOM_TOOL_REFUSED_CODE as REFUSED_CODE;

/// Code a client sees when the same call can succeed later; it may repeat it.
pub use crate::boundary_constants::ROOM_TOOL_RETRY_CODE as RETRY_CODE;

/// Codes whose message the room tool wrote itself, as the sentence the user reads.
pub use crate::boundary_helpers::is_room_tool_public_code as is_public_code;

/// The one way a room policy refuses: the message is the sentence the user reads.
pub fn denied(message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: REFUSED_CODE.into(),
        message: message.into(),
    }
}

/// A call that failed for a reason that passes: the sentence says when to repeat it.
pub fn retry_later(message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: RETRY_CODE.into(),
        message: message.into(),
    }
}

pub fn resolve_agent<'a>(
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
pub fn self_or_below(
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
pub fn in_subtree(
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
pub fn workflow_node(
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
pub fn workflow_execution_target(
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

pub fn owns_object(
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
