// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3317: the agent's own tools in a guest's turn. The owner's agent works on in the guest's Room; what belongs to
//! the owner beyond it (the machine, its Browser and files, the Vault, machines and kernels) stays theirs.
use super::*;

/// The tools that act in the agent's own Room, on its own turn, or with a rule of their own for a guest's words, by name
/// or by the beginning of a name. A tool that is not here reaches beyond the Room and is refused, a new one too.
const IN_THE_ROOM: &[&str] = &[
    // Its own turn, results, waits and jobs.
    "agents_",
    "events_",
    "jobs_",
    "permission_prompt",
    "request_popup",
    "tools_find",
    "whats_new",
    // The Room: its overview, agents, plans, workflows, terminals and shared files.
    "agent_app_action",
    "commands_",
    "get_session_agent",
    "guides_",
    "history_",
    "list_session_agents",
    "meta_",
    "notification_",
    "notify_person",
    "peek_agent",
    "promote_agent_message",
    "query_recall",
    "read_agent_entry",
    "room_",
    "search_recall",
    "send_agent_message",
    "terminal_",
    "trace_",
    "visual_",
    "watcher_",
    "workflow_",
    "apply_patch",
    "delete_artifact",
    "edit_artifact",
    "move_artifact",
    "read_artifact",
    "write_artifact",
    // The Room's own computer, and what the owner gave this agent.
    "app_",
    "http_request",
    "images_load",
    "list_extensions",
    "list_skills",
    "load_skill",
    "request_extension",
    "slice_",
    // A request is judged by the Room it names (`keep_to_the_guests_room`), a call by its own words, and an App from the
    // Store waits for the owner's yes (row 3229).
    "call_",
    "kernel_request",
    "store_",
];

/// The name without the prefixes that providers put before it.
fn plain(tool: &str) -> String {
    let name = tool.strip_prefix("mcp__chariox__").unwrap_or(tool);
    let name = name.replace('.', "_");
    match name.strip_prefix("chariox_") {
        Some(plain) => plain.to_owned(),
        None => name,
    }
}

fn is_in_the_room(tool: &str) -> bool {
    let name = plain(tool);
    IN_THE_ROOM
        .iter()
        .any(|known| match known.strip_suffix('_') {
            Some(_) => name.starts_with(known),
            None => name == *known,
        })
}

/// A tool of the kernel, by any of its names; everything else comes from an extension the owner gave this agent.
fn is_of_the_kernel(tool: &str) -> bool {
    use crate::transport::runtime_tools as tools;
    tool.starts_with("chariox")
        || tool.starts_with("mcp__chariox__")
        || tools::canonical_extension_tool_name(tool).is_some()
        || tools::canonical_skill_tool_name(tool).is_some()
        || tools::canonical_credential_tool_name(tool).is_some()
}

impl KernelRuntimeState {
    /// A guest's own agent already works under its owner's name, so every tool judges it by that.
    pub fn refuse_tool_beyond_the_guests_room(
        &self,
        auth_token: &str,
        tool: &str,
    ) -> Result<(), DaemonError> {
        let runs = &self.owned.provider_store;
        runs.get_runs_by_runtime_mcp_auth_token(auth_token)
            .iter()
            .filter_map(|run| run.agent_instance_id())
            .try_for_each(|agent| self.refuse_agents_tool_beyond_the_guests_room(agent, tool))
    }

    /// The same for a tool call that names its agent: one from a worker, or one of the Room's commands.
    pub fn refuse_agents_tool_beyond_the_guests_room(
        &self,
        agent_id: &str,
        tool: &str,
    ) -> Result<(), DaemonError> {
        if !is_of_the_kernel(tool) || is_in_the_room(tool) {
            return Ok(());
        }
        let agent = self.owned.agent_store.get_agent(agent_id);
        if agent.is_ok_and(|agent| {
            self.acts_for_kernel_owner(agent.owner_user_id())
                && self.owned.guest_behind(&agent).is_some()
        }) {
            return Err(Refusal::GuestsTurn.error());
        }
        Ok(())
    }

    /// The guest whose words are in this agent's turn. A guest's own agent already works under its owner's name and is
    /// judged by that.
    pub fn guest_beyond_the_owner(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Option<crate::session::TurnGuest> {
        (self.owned.guest_behind(agent))
            .filter(|guest| guest.user_id() != Some(agent.owner_user_id()))
    }

    /// Only its owner's word attaches an App or an extension to an agent: every way in which an agent does it by itself
    /// asks here. What is attached already is used in a guest's turn too.
    pub fn refuse_attaching_for_a_guest(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        match self.guest_beyond_the_owner(agent) {
            Some(_) => Err(Refusal::GuestsTurn.error()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_3317_a_tool_that_nobody_named_stays_with_the_owner() {
        for tool in [
            "chariox.something_new",
            "chariox.kernel_browser",
            "chariox.kernel_computer",
            "chariox_machines_acquire",
            "chariox.files.read",
            "chariox.vault.use_env",
            "chariox.privileged.run",
            "chariox.http_request_with_credential",
            "request_credential_secret",
            "chariox_register_mcp",
        ] {
            assert!(is_of_the_kernel(tool) && !is_in_the_room(tool), "{tool}");
        }
        for tool in [
            "chariox.room.run_command",
            "chariox_kernel_request",
            "mcp__chariox__chariox_send_agent_message",
            "chariox.events.yield",
            "chariox.http_request",
            "mcp__chariox__chariox_store_install",
            "chariox.slice_mouse",
        ] {
            assert!(is_in_the_room(tool), "{tool}");
        }
        assert!(
            !is_of_the_kernel("app_mail_send"),
            "what the owner gave this agent"
        );
    }
}
