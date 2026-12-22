use super::result::{
    meta_command_error, meta_command_failure_result, redacted_meta_command_for_payload,
};
use super::*;
use crate::durable_state::agent_lifecycle::{work_state, AgentTaskExecution, ExecutionState};

fn goal_summary_json(task: &AgentTaskExecution) -> serde_json::Value {
    let goal = task.goal.as_ref();
    serde_json::json!({
        "work_id": task.task_id,
        "agent_id": task.agent_id,
        "revision": task.revision,
        "state": work_state(&task.state),
        "reason": if task.reason.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(task.reason.clone()) },
        "goal_id": goal.map(|g| g.id.clone()),
        "objective": goal.map(|g| g.objective.clone()),
        "paused": goal.is_some_and(|g| g.paused),
        "check_in_minutes": goal.map(|g| g.check_in_minutes),
        "continuation_sequence": goal.map(|g| g.continuation_sequence),
    })
}

fn pick_goal_task<'a>(
    tasks: &'a [AgentTaskExecution],
    caller_agent_id: &str,
    explicit_agent_id: Option<&str>,
) -> Result<&'a AgentTaskExecution, DaemonError> {
    let active = |t: &&AgentTaskExecution| {
        !matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled)
    };
    if let Some(target_id) = explicit_agent_id {
        return tasks
            .iter()
            .filter(|t| t.agent_id == target_id)
            .find(active)
            .or_else(|| tasks.iter().rfind(|t| t.agent_id == target_id))
            .ok_or_else(|| meta_command_error("no goal found for that agent in this room"));
    }
    if let Some(own) = tasks
        .iter()
        .filter(|t| t.agent_id == caller_agent_id)
        .find(active)
    {
        return Ok(own);
    }
    let open: Vec<&AgentTaskExecution> = tasks.iter().filter(active).collect();
    match open.as_slice() {
        [only] => Ok(only),
        [] => Err(meta_command_error("no active or blocked goal in this room")),
        _ => Err(meta_command_error(
            "multiple goals exist in this room; pass the target agent alias or id",
        )),
    }
}

impl CommandRouter {
    pub(super) async fn dispatch_meta_goal_command(
        &self,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        command_text: &str,
        tokens: &[String],
    ) -> RuntimeToolResult {
        match self
            .execute_meta_goal_command(session, metaagent, command_text, tokens)
            .await
        {
            Ok(result) => result,
            Err(error) => meta_command_failure_result(command_text, error),
        }
    }

    async fn execute_meta_goal_command(
        &self,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        command_text: &str,
        tokens: &[String],
    ) -> Result<RuntimeToolResult, DaemonError> {
        let action = tokens.get(1).map(|s| s.to_lowercase()).ok_or_else(|| {
            meta_command_error(
                "usage: goal <status|resume|edit|cancel|pause|interval> [agent] [value]",
            )
        })?;
        let agents = self.runtime_state.session_agents(session.id());
        let resolve_optional_agent = |candidate: Option<&str>| -> Option<String> {
            candidate.and_then(|reference| {
                crate::runtime::room_tool_admission::resolve_agent(&agents, session.id(), reference)
                    .ok()
                    .map(|agent| agent.id().to_string())
            })
        };

        if action == "status" {
            let explicit_agent = if let Some(reference) = tokens.get(2) {
                Some(
                    crate::runtime::room_tool_admission::resolve_agent(
                        &agents,
                        session.id(),
                        reference,
                    )?
                    .id()
                    .to_string(),
                )
            } else {
                None
            };
            let tasks = self
                .runtime_state
                .goal_status_for_room(session.id(), explicit_agent.as_deref())?;
            let goals: Vec<serde_json::Value> = tasks.iter().map(goal_summary_json).collect();
            return Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "command": redacted_meta_command_for_payload(command_text),
                    "response": {
                        "session_id": session.id(),
                        "goals": goals,
                    },
                }),
            });
        }

        // Only agents belonging to the room owner may control goals (Row 1477 parity).
        if metaagent.owner_user_id() != session.owner_user_id() {
            return Err(crate::runtime::room_tool_admission::denied(
                "only the room owner's agents can control a goal",
            ));
        }

        let (explicit_agent_id, value): (Option<String>, Option<String>) = match action.as_str() {
            "resume" | "cancel" | "pause" => {
                if tokens.len() > 3 {
                    return Err(meta_command_error(format!("usage: goal {action} [agent]")));
                }
                let target = if let Some(reference) = tokens.get(2) {
                    Some(
                        crate::runtime::room_tool_admission::resolve_agent(
                            &agents,
                            session.id(),
                            reference,
                        )?
                        .id()
                        .to_string(),
                    )
                } else {
                    None
                };
                (target, None)
            }
            "edit" => {
                let rest = &tokens[2..];
                if rest.is_empty() {
                    return Err(meta_command_error("usage: goal edit [agent] <objective>"));
                }
                if rest.len() >= 2 {
                    if let Some(agent_id) = resolve_optional_agent(Some(&rest[0])) {
                        let objective = rest[1..].join(" ").trim().to_string();
                        if objective.is_empty() {
                            return Err(meta_command_error("usage: goal edit [agent] <objective>"));
                        }
                        (Some(agent_id), Some(objective))
                    } else {
                        (None, Some(rest.join(" ").trim().to_string()))
                    }
                } else {
                    (None, Some(rest[0].trim().to_string()))
                }
            }
            "interval" => {
                let rest = &tokens[2..];
                match rest {
                    [minutes] => (None, Some(minutes.clone())),
                    [agent_ref, minutes] => {
                        let agent_id = crate::runtime::room_tool_admission::resolve_agent(
                            &agents,
                            session.id(),
                            agent_ref,
                        )?
                        .id()
                        .to_string();
                        (Some(agent_id), Some(minutes.clone()))
                    }
                    _ => {
                        return Err(meta_command_error("usage: goal interval [agent] <1-60>"));
                    }
                }
            }
            _ => {
                return Err(meta_command_error(
                    "usage: goal <status|resume|edit|cancel|pause|interval> [agent] [value]",
                ));
            }
        };

        let tasks = self
            .runtime_state
            .goal_status_for_room(session.id(), explicit_agent_id.as_deref())?;
        let target_task = pick_goal_task(&tasks, metaagent.id(), explicit_agent_id.as_deref())?;
        let goal_id = target_task
            .goal
            .as_ref()
            .map(|g| g.id.clone())
            .ok_or_else(|| meta_command_error("goal unavailable in this room"))?;
        let updated = self
            .runtime_state
            .control_goal_for_owner(crate::runtime::state::GoalControlInput {
                session_id: session.id(),
                owner: session.owner_user_id(),
                target_agent_id: Some(&target_task.agent_id),
                goal_id: &goal_id,
                revision: target_task.revision,
                action: &action,
                value,
                sudo: None,
            })
            .await?;
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "command": redacted_meta_command_for_payload(command_text),
                "response": {
                    "session_id": session.id(),
                    "action": action,
                    "goal": goal_summary_json(&updated),
                },
            }),
        })
    }
}
