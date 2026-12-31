//! MP-08 / MP-10 / MP-11: one client flight, ordinary command admission and execution.
use crate::error::DaemonError;
use crate::local::{
    AttachSessionViewRequest, AttachToSessionRequest, GetSessionHistoryOutlineRequest,
    GetSessionStateRequest, LocalDaemonRequest, LocalDaemonResponse,
};
use crate::runtime::command::KernelCommand;

use super::CommandRouter;

const INITIAL_PANE_COUNT: usize = 6;
/// The most turns per agent an initial view may ask for; a pane needs a screenful, not the history.
const MAX_INITIAL_VIEW_PROMPTS: u32 = 20;

/// A view that does not ask gets the latest turn; one that does gets what its pane needs, capped.
fn initial_view_prompt_count(requested: Option<u32>) -> usize {
    usize::try_from(requested.unwrap_or(1).clamp(1, MAX_INITIAL_VIEW_PROMPTS)).unwrap_or(1)
}

impl CommandRouter {
    pub(super) async fn attach_session_view(
        &self,
        command: &KernelCommand,
        request: AttachSessionViewRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // A full terminal view is not an external-agent response surface.
        // Every component still passes the usual role, grant, membership and
        // caller-specific response protection in dispatch below.
        if command.external_grant_id().is_some() {
            return Err(crate::runtime::kernel_access::error(
                "initial session view requires a terminal",
            ));
        }
        // Register the ordinary recipient before either read. The owned,
        // caller-redacted snapshot selects only the initial pane group; both
        // serialized components still enter the usual dispatch/admission path.
        let attached = self
            .session_view_component(
                command,
                "attach",
                LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                    session_id: request.session_id.clone(),
                    client_id: request.client_id,
                    capability_level: request.capability_level,
                }),
            )
            .await?;
        let LocalDaemonResponse::SessionAttached { attachment } = attached else {
            return Err(unexpected_response());
        };
        // Read the ordinary caller-protected state once. Use that SAME state
        // to select the six-pane history group and return it to the client.
        let state = match self
            .session_view_component(
                command,
                "state",
                LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
                    session_id: request.session_id.clone(),
                }),
            )
            .await
        {
            Ok(state @ LocalDaemonResponse::SessionState { .. }) => state,
            result => {
                let error = result.err().unwrap_or_else(unexpected_response);
                return Err(self
                    .cleanup_failed_session_view(command, attachment.id(), error)
                    .await);
            }
        };
        let LocalDaemonResponse::SessionState {
            session: selected, ..
        } = &state
        else {
            unreachable!()
        };
        let preferred_agent_id = request.preferred_agent_id.clone();
        let (agent_ids, outside_group_ids) =
            initial_view_agent_ids(selected, preferred_agent_id.as_deref());
        let mut history = match self
            .session_view_component(
                command,
                "history",
                LocalDaemonRequest::GetSessionHistoryOutline(GetSessionHistoryOutlineRequest {
                    session_id: request.session_id,
                    agent_ids: Some(agent_ids),
                    latest_prompt_count: Some(initial_view_prompt_count(
                        request.latest_prompt_count,
                    )),
                    cursor: None,
                    after_sequence: Some(Default::default()),
                    include_prefetched_content: false,
                }),
            )
            .await
        {
            Ok(history @ LocalDaemonResponse::SessionHistoryOutline { .. }) => history,
            result => {
                let error = result.err().unwrap_or_else(unexpected_response);
                return Err(self
                    .cleanup_failed_session_view(command, attachment.id(), error)
                    .await);
            }
        };
        // Membership/agent visibility may change while the two reads run.
        // Never return history outside the final caller-scoped state, and name
        // any member agents not included in this attach reply via `remaining_agent_ids`.
        if let LocalDaemonResponse::SessionState { session, .. } = &state {
            reconcile_attach_history_membership(session, outside_group_ids, &mut history);
        }
        // Fit the combined `SessionViewAttached` payload (attachment + state + history)
        // under the relay reply ceiling without raising the ceiling or dropping the
        // looked-at agent; any agents that do not fit move into `remaining_agent_ids`.
        let view_budget =
            chariox_kernel_state::runtime::history_requests::session_outline::budget::ATTACH_VIEW_REPLY_BUDGET_BYTES;
        let state_and_attachment_bytes =
            chariox_kernel_state::runtime::history_requests::session_outline::budget::json_byte_len(
                &attachment,
            )?
            .saturating_add(
                chariox_kernel_state::runtime::history_requests::session_outline::budget::json_byte_len(
                    &state,
                )?,
            )
            .saturating_add(128);
        let history_budget = view_budget.saturating_sub(state_and_attachment_bytes);
        chariox_kernel_state::runtime::history_requests::session_outline::budget::pack_outline_response_to_budget(
            &mut history,
            history_budget,
            preferred_agent_id.as_deref(),
        )?;
        // If delivery fails, the client cannot watch or detach the attachment.
        // Start its lease before handing the reply to the transport.
        self.renew_terminal_attachment_lease(
            attachment.session_id(),
            attachment.id(),
            crate::session::unix_epoch_ms(),
        )
        .await?;
        Ok(LocalDaemonResponse::SessionViewAttached {
            attachment,
            state: Box::new(state),
            history: Box::new(history),
        })
    }

    async fn cleanup_failed_session_view(
        &self,
        command: &KernelCommand,
        attachment_id: &str,
        error: DaemonError,
    ) -> DaemonError {
        match self
            .session_view_component(
                command,
                "cleanup",
                LocalDaemonRequest::DetachFromSession(crate::local::DetachFromSessionRequest {
                    attachment_id: attachment_id.into(),
                }),
            )
            .await
        {
            Ok(_) => error,
            Err(_) => DaemonError::LocalTransport {
                operation: "attach initial session view",
                message: "initial view and attachment cleanup both failed".into(),
            },
        }
    }

    pub(super) async fn session_view_component(
        &self,
        command: &KernelCommand,
        component: &str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let mut component_command = KernelCommand::from_local_request_with_caller(
            format!("{}:view:{component}", command.command_id),
            command.source.clone(),
            command.caller.clone(),
            Some(command.correlation_id.clone()),
            Some(command.command_id.clone()),
            &request,
        );
        component_command.forwarded_for_agent = command.forwarded_for_agent.clone();
        Box::pin(self.dispatch(component_command, request)).await
    }
}

pub(crate) fn reconcile_attach_history_membership(
    session: &crate::session::RuntimeSession,
    outside_group_ids: Vec<String>,
    history: &mut LocalDaemonResponse,
) {
    let LocalDaemonResponse::SessionHistoryOutline {
        agents,
        remaining_agent_ids,
        ..
    } = history
    else {
        return;
    };
    let member_ids: std::collections::BTreeSet<&str> =
        session.agents().iter().map(|agent| agent.id()).collect();
    agents.retain(|outline| member_ids.contains(outline.agent_id.as_str()));
    let brought: std::collections::BTreeSet<String> = agents
        .iter()
        .map(|outline| outline.agent_id.clone())
        .collect();
    remaining_agent_ids.retain(|id| member_ids.contains(id.as_str()) && !brought.contains(id));
    let mut seen: std::collections::BTreeSet<String> =
        remaining_agent_ids.iter().cloned().collect();
    for id in outside_group_ids {
        if member_ids.contains(id.as_str()) && !brought.contains(&id) && seen.insert(id.clone()) {
            remaining_agent_ids.push(id);
        }
    }
    for agent in session.agents() {
        let id = agent.id();
        if !brought.contains(id) && seen.insert(id.to_string()) {
            remaining_agent_ids.push(id.to_string());
        }
    }
}

pub(crate) fn initial_view_agent_ids(
    session: &crate::session::RuntimeSession,
    preferred: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let agents = session.agents();
    let target = preferred.or(session.focused_agent_id());
    let index = target
        .and_then(|id| agents.iter().position(|agent| agent.id() == id))
        .unwrap_or(0);
    let group_start = index / INITIAL_PANE_COUNT * INITIAL_PANE_COUNT;
    let group_end = (group_start + INITIAL_PANE_COUNT).min(agents.len());
    let mut group_ids: Vec<String> = agents[group_start..group_end]
        .iter()
        .map(|agent| agent.id().to_string())
        .collect();
    if let Some(target_id) = target {
        if let Some(pos) = group_ids.iter().position(|id| id == target_id) {
            if pos > 0 {
                let first = group_ids.remove(pos);
                group_ids.insert(0, first);
            }
        }
    }
    let outside_group_ids = agents[..group_start]
        .iter()
        .chain(&agents[group_end..])
        .map(|agent| agent.id().to_string())
        .collect();
    (group_ids, outside_group_ids)
}

fn unexpected_response() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "attach initial session view",
        message: "unexpected component response".into(),
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_view_prompt_count_defaults_to_one_and_is_capped() {
        assert_eq!(initial_view_prompt_count(None), 1);
        assert_eq!(initial_view_prompt_count(Some(0)), 1);
        assert_eq!(initial_view_prompt_count(Some(8)), 8);
        assert_eq!(initial_view_prompt_count(Some(500)), 20);
    }
}
