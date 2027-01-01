// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Exhaustive MCP runtime tool gate for guest turns (Point 16).
//!
//! Applies the same two-side rule and shared refusal sentence (`Refusal::GuestAsked`)
//! to every `chariox.*` runtime MCP tool that does not pass through `chariox_kernel_request`.

use super::{guest_turn_refusal, KernelRuntimeState};
use crate::error::DaemonError;

fn normalize_tool_name(name: &str) -> String {
    let trimmed = name.strip_prefix("mcp__chariox__").unwrap_or(name).trim();
    trimmed.replace('_', ".")
}

impl KernelRuntimeState {
    /// Checks whether a runtime MCP tool call from `auth_token` is allowed when the
    /// calling agent is working on a guest's words.
    ///
    /// Owner turns and autonomous owner work pass straight through.
    /// Borrowed (leased) agent forwarding runs before this on worker kernels (Point 17).
    pub fn authorize_runtime_tool_for_guest_turn(
        &self,
        auth_token: &str,
        tool_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        let [run] = runs.as_slice() else {
            return Ok(());
        };
        if self
            .owned
            .provider_run_projection
            .is_leased_provider_run(run.id())
        {
            // Point 17: a borrowed agent's authoritative turn consent lives on its home kernel,
            // which runs `authorize_guest_tool_for_agent` upon receiving the forwarded call.
            return Ok(());
        }
        let Some(agent_id) = run.agent_instance_id() else {
            return Ok(());
        };
        if !self.agent_is_in_guest_turn(agent_id) {
            return Ok(());
        }
        let caller_room = run.session_id();
        self.authorize_guest_tool_inner(agent_id, caller_room, tool_name, arguments)
    }

    /// Same check when the caller is already identified by `(agent_id, session_id)`
    /// (for forwarded calls arriving on the home kernel).
    pub fn authorize_guest_tool_for_agent(
        &self,
        agent_id: &str,
        caller_room: &str,
        tool_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), DaemonError> {
        if !self.agent_is_in_guest_turn(agent_id) {
            return Ok(());
        }
        self.authorize_guest_tool_inner(agent_id, caller_room, tool_name, arguments)
    }

    fn authorize_guest_tool_inner(
        &self,
        agent_id: &str,
        caller_room: &str,
        tool_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), DaemonError> {
        let norm = normalize_tool_name(tool_name);
        let raw_stripped = tool_name
            .strip_prefix("mcp__chariox__")
            .unwrap_or(tool_name);

        // `chariox.call.read` enforces its own turn-origin check (`row 1967`) with its
        // specific refusal text; other `chariox.call.*` tools are refused here.
        if norm == "chariox.call.read" {
            return Ok(());
        }

        // 1. Explicitly refused owner-authority / host / cross-room tools.
        if matches!(
            norm.as_str(),
            "chariox.kernels.restart"
                | "chariox.store.list"
                | "chariox.store.get"
                | "chariox.store.install"
                | "chariox.device.wifi"
                | "chariox.kernel.browser"
                | "chariox.load.kernel.browser"
                | "chariox.kernel.browser.paste.secret"
                | "chariox.kernel.computer"
                | "chariox.handoff.request"
                | "chariox.owner.view"
                | "chariox.notify.person"
                | "chariox.manage.skills"
                | "chariox.request.extension"
                | "chariox.register.mcp"
                | "chariox.register.environment"
                | "chariox.register.script.path"
                | "chariox.register.connector.path"
                | "chariox.register.connector.adapter.path"
                | "chariox.machines.set.limits"
                | "chariox.workflow.registry.add"
                | "chariox.workflow.registry.add.from.workflow"
                | "chariox.workflow.registry.delete"
                | "chariox.environment.propose"
                | "chariox.environment.save"
                | "chariox.environment.use.vault.entry"
                | "chariox.vault.generate"
                | "chariox.vault.capture.command"
                | "chariox.vault.copy.for.use"
                | "chariox.vault.capture.file"
                | "chariox.vault.remove.capture"
                | "chariox.vault.capture.browser"
                | "chariox.privileged.run"
                | "chariox.agent.auth.register"
                | "request.credential.secret"
                | "chariox.request.credential.secret"
                | "chariox.app.view.catalog"
                | "chariox.app.view.invoke"
                | "chariox.app.view.state"
                | "chariox.app.view.changes"
                | "chariox.app.view.batch"
                | "chariox.resource.record"
                | "chariox.resource.list"
                | "chariox.resource.revoke"
                | "chariox.resource.set.revoke"
        ) || norm.starts_with("chariox.call.")
            || norm.starts_with("chariox.messages.")
            || norm.starts_with("chariox.appearance.")
            || norm.starts_with("chariox.mandate.")
            || norm.starts_with("chariox.kernel.browser.")
            || norm.starts_with("chariox.kernel.computer.")
        {
            return Err(guest_turn_refusal());
        }

        // 2. Kernel request goes through the central 597-variant gate (and rejects foreign kernel).
        if norm == "chariox.kernel.request" {
            return Ok(());
        }

        // 2b. Lean tool discovery (`chariox.tools.find`): discovery stays; direct `call` must pass this gate.
        if norm == "chariox.tools.find" {
            if let Some(call) = arguments.get("call").filter(|v| !v.is_null()) {
                let inner_name = non_empty_str(call.get("name")).ok_or_else(guest_turn_refusal)?;
                if normalize_tool_name(inner_name) == "chariox.tools.find" {
                    return Err(guest_turn_refusal());
                }
                let inner_args = call
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                return self.authorize_guest_tool_inner(
                    agent_id,
                    caller_room,
                    inner_name,
                    &inner_args,
                );
            }
            return Ok(());
        }

        // 3. Popups: plain own-Room popup stays; privileged action card is refused.
        if matches!(norm.as_str(), "request.popup" | "chariox.request.popup") {
            if arguments.get("action").is_some_and(|v| !v.is_null()) {
                return Err(guest_turn_refusal());
            }
            return Ok(());
        }

        // 4. Vault status/popup/extend/lock stay per row 2773 (matching `GetCredentialVaultStatus`);
        //    mutating actions are refused.
        if matches!(
            norm.as_str(),
            "manage.credential.vault" | "chariox.manage.credential.vault"
        ) {
            let action = arguments
                .get("action")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if matches!(
                action,
                "status" | "popup" | "extend" | "extend_60m" | "lock"
            ) {
                return Ok(());
            }
            return Err(guest_turn_refusal());
        }

        // 4b. Cloud account status read stays ("anyone in the Room may ask how it stands");
        // every mutating Cloud sign-in / logout / account-join action is refused.
        if norm == "chariox.cloud.account" {
            let action = arguments
                .get("action")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if action == "status" {
                return Ok(());
            }
            return Err(guest_turn_refusal());
        }

        // 4c. Read-only voice status (`action: "get"`) stays on a guest turn; every mutating
        // voice choice (`set_live_voice`, `set_talk_live_voice`, etc.) is refused.
        if norm == "chariox.voice" {
            let action = arguments
                .get("action")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if action == "get" {
                return Ok(());
            }
            return Err(guest_turn_refusal());
        }

        // 5. Agent messaging / listing / peeking: strictly own Room on this kernel.
        // (`chariox.send_agent_message` enforces its own Row 405 / PA12 guest-turn refusal for
        // cross-room and cross-kernel sends without leaking room existence.)
        if norm == "chariox.send.agent.message" {
            return Ok(());
        }
        if matches!(
            norm.as_str(),
            "chariox.promote.agent.message"
                | "chariox.list.session.agents"
                | "chariox.get.session.agent"
                | "chariox.peek.agent"
                | "chariox.read.agent.entry"
                | "chariox.agents.run"
        ) {
            if non_empty_str(arguments.get("kernel")).is_some() {
                return Err(guest_turn_refusal());
            }
            if let Some(room) = non_empty_str(arguments.get("room")) {
                if !self.room_ref_matches_caller(caller_room, room) {
                    return Err(guest_turn_refusal());
                }
            }
            return Ok(());
        }

        // 6. Recall & history: strictly own Room (no scope=all or other session_id/room/agent).
        if matches!(
            norm.as_str(),
            "chariox.search.recall"
                | "chariox.query.recall"
                | "chariox.history.search"
                | "chariox.history.read"
                | "chariox.history.turn"
        ) {
            if arguments
                .get("scope")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("global"))
            {
                return Err(guest_turn_refusal());
            }
            for key in ["session_id", "room"] {
                if let Some(room) = non_empty_str(arguments.get(key)) {
                    if !self.room_ref_matches_caller(caller_room, room) {
                        return Err(guest_turn_refusal());
                    }
                }
            }
            if let Some(agent_ref) = non_empty_str(arguments.get("agent_ref")) {
                if let Ok(target) = self.owned.agent_store.get_agent(agent_ref) {
                    if target.session_id() != caller_room {
                        return Err(guest_turn_refusal());
                    }
                }
            }
            return Ok(());
        }

        // 7. Meta event subscriptions: strictly own Room on this kernel.
        if matches!(
            norm.as_str(),
            "chariox.events.subscribe"
                | "chariox.events.unsubscribe"
                | "chariox.events.list.subscriptions"
        ) {
            if non_empty_str(arguments.get("kernel")).is_some() {
                return Err(guest_turn_refusal());
            }
            if let Some(room) = non_empty_str(arguments.get("room"))
                .or_else(|| non_empty_str(arguments.get("session_id")))
            {
                if !self.room_ref_matches_caller(caller_room, room) {
                    return Err(guest_turn_refusal());
                }
            }
            return Ok(());
        }

        // 8. Workflow registry read/load/run: workspace scope only (Point 14).
        if matches!(
            norm.as_str(),
            "chariox.workflow.registry.list"
                | "chariox.workflow.registry.get"
                | "chariox.workflow.registry.load"
                | "chariox.workflow.registry.run"
        ) {
            if arguments
                .get("scope")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("user"))
            {
                return Err(guest_turn_refusal());
            }
            return Ok(());
        }

        // 9. Point 15: chariox.files.* strictly local and inside own Room's file fence.
        if matches!(
            norm.as_str(),
            "chariox.files.list"
                | "chariox.files.read"
                | "chariox.files.copy"
                | "chariox.files.transfer"
                | "chariox.files.trash"
                | "chariox.files.restore"
        ) {
            return self.authorize_guest_files_tool(agent_id, caller_room, &norm, arguments);
        }

        // 9b. Own-Room watcher status stays allowed; creating, dry-running, activating, or
        // removing watchers is refused on a guest turn (default-deny below).
        if norm == "chariox.watcher.status" {
            if let Some(watcher_id) = non_empty_str(arguments.get("watcher_id")) {
                if !self.watcher_belongs_to_room(watcher_id, caller_room) {
                    return Err(guest_turn_refusal());
                }
            }
            return Ok(());
        }

        // 10. Point 12: chariox.machines.status / release strictly own Room's allocations.
        if norm == "chariox.machines.release" {
            let alloc =
                non_empty_str(arguments.get("allocation_ref")).ok_or_else(guest_turn_refusal)?;
            if !self.allocation_belongs_to_room(alloc, caller_room) {
                return Err(guest_turn_refusal());
            }
            return Ok(());
        }
        if norm == "chariox.machines.status" {
            if let Some(alloc) = non_empty_str(arguments.get("allocation_ref")) {
                if !self.allocation_belongs_to_room(alloc, caller_room) {
                    return Err(guest_turn_refusal());
                }
            }
            return Ok(());
        }

        // 11. chariox.jobs.run: refuse placing onto another owner machine not rented for this Room.
        if norm == "chariox.jobs.run" {
            if non_empty_str(arguments.get("machine")).is_some()
                || non_empty_str(arguments.get("kernel")).is_some()
            {
                return Err(guest_turn_refusal());
            }
            return Ok(());
        }

        // 12. chariox.room.run_command / chariox.meta.run_command: own Room only, no --room <other>,
        // no --kernel/--machine, and no owner-authority commands. For a collaborator's own agent,
        // keep the existing collaborator-agent room-command refusal path.
        if matches!(
            norm.as_str(),
            "chariox.room.run.command" | "chariox.meta.run.command"
        ) || crate::transport::runtime_tools::canonical_meta_tool_name(tool_name)
            == Some(crate::transport::runtime_tools::META_RUN_COMMAND_TOOL)
        {
            let is_owners_agent = self
                .owned
                .agent_store
                .get_agent(agent_id)
                .is_ok_and(|agent| self.acts_for_kernel_owner(agent.owner_user_id()));
            if !is_owners_agent {
                return Ok(());
            }
            let command = arguments
                .get("command")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            return self.authorize_guest_room_command(caller_room, command);
        }

        // 13. Explicitly allowed own-Room tools & existing owner cards (#1 machines, #2 enroll).
        if matches!(
            norm.as_str(),
            "chariox.machines.options"
                | "chariox.machines.acquire"
                | "chariox.machines.limits"
                | "chariox.kernels.enroll"
                | "chariox.file.copy"
                | "chariox.agents.result"
                | "chariox.agents.hide.sub.agents"
                | "chariox.whats.new"
                | "permission.prompt"
                | "chariox.permission.prompt"
                | "chariox.room.overview"
                | "chariox.commands.search"
                | "chariox.commands.list"
                | "chariox.commands.docs"
                | "chariox.guides.search"
                | "chariox.guides.list"
                | "chariox.guides.read"
                | "chariox.events.list"
                | "chariox.events.read"
                | "chariox.events.ack"
                | "chariox.events.timer"
                | "chariox.events.process"
                | "chariox.events.terminal"
                | "chariox.events.wakes"
                | "chariox.events.yield"
                | "chariox.events.inbox"
                | "chariox.events.subscriptions"
                | "chariox.events.cancel.wake"
                | "chariox.events.cancel.wait"
                | "chariox.events.blocked"
                | "chariox.jobs.list"
                | "chariox.jobs.status"
                | "chariox.jobs.cancel"
                | "chariox.turn.overview"
                | "chariox.turn.blob"
                | "chariox.trace.subscribe"
                | "chariox.trace.poll"
                | "chariox.trace.wait"
                | "chariox.trace.unsubscribe"
                | "chariox.meta.plan"
                | "chariox.meta.task"
                | "chariox.meta.complete"
                | "chariox.meta.blocked"
                | "chariox.meta.session.overview"
                | "chariox.meta.search.commands"
                | "chariox.meta.list.commands"
                | "chariox.meta.command.docs"
                | "chariox.meta.search.guides"
                | "chariox.meta.list.guides"
                | "chariox.meta.read.guide"
                | "chariox.meta.list.events"
                | "chariox.meta.read.event"
                | "chariox.meta.ack.event"
                | "chariox.meta.turn.overview"
                | "chariox.meta.turn.blob"
                | "chariox.meta.subscribe.trace"
                | "chariox.meta.poll.trace"
                | "chariox.meta.wait.trace"
                | "chariox.meta.unsubscribe.trace"
                | "chariox.list.skills"
                | "chariox.load.skill"
                | "chariox.list.extensions"
                | "chariox.environment.read"
                | "chariox.environment.check"
                | "chariox.visual.preview"
                | "chariox.visual.show"
                | "list.credential.handles"
                | "chariox.list.credential.handles"
                | "http.request.with.credential"
                | "chariox.http.request.with.credential"
                | "http.request"
                | "chariox.http.request"
                | "send.secret.to.terminal"
                | "chariox.send.secret.to.terminal"
                | "paste.secret.to.computer"
                | "chariox.paste.secret.to.computer"
                | "paste.secret.to.slice"
                | "chariox.paste.secret.to.slice"
                | "chariox.vault.use.env"
                | "chariox.vault.write.file"
                | "chariox.vault.fill.field"
                | "read.artifact"
                | "edit.artifact"
                | "apply.patch"
                | "write.artifact"
                | "delete.artifact"
                | "move.artifact"
                | "chariox.read.artifact"
                | "chariox.edit.artifact"
                | "chariox.apply.patch"
                | "chariox.write.artifact"
                | "chariox.delete.artifact"
                | "chariox.move.artifact"
        ) || norm.starts_with("chariox.workflow.code.")
            || norm.starts_with("chariox.workflow.")
            || norm.starts_with("chariox.terminal.")
            || norm.starts_with("chariox.slice.")
            || norm.starts_with("slice.")
            // `ui_agent` strictly scopes UI screen listing/state/invocation to the turn writer's
            // own screens and refuses opening pages in the owner's browser on guest turns.
            || norm.starts_with("chariox.ui.")
        {
            return Ok(());
        }

        // 14. Granted extensions / Apps / MCP proxy / script / connector tools already granted to
        // this agent (each App tool still enforces `door()` / `why_not_the_owners`).
        if raw_stripped.starts_with("app_")
            || norm.starts_with("chariox.app.")
            || !norm.starts_with("chariox.")
        {
            return Ok(());
        }

        // Unknown `chariox.*` tool fails closed on a guest turn.
        Err(guest_turn_refusal())
    }

    fn authorize_guest_files_tool(
        &self,
        agent_id: &str,
        caller_room: &str,
        norm: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), DaemonError> {
        let local_only = |machine: Option<&str>| -> Result<(), DaemonError> {
            let Some(m) = machine.map(str::trim).filter(|m| !m.is_empty()) else {
                return Ok(());
            };
            let config = self.owned.config_projection.snapshot();
            if m == config.daemon_id || config.machine_name().as_deref() == Some(m) {
                Ok(())
            } else {
                Err(guest_turn_refusal())
            }
        };
        match norm {
            "chariox.files.list" | "chariox.files.read" => {
                local_only(arguments.get("machine").and_then(serde_json::Value::as_str))?;
                let path = non_empty_str(arguments.get("path")).ok_or_else(guest_turn_refusal)?;
                self.authorize_guest_file_path(caller_room, Some(agent_id), path)
            }
            "chariox.files.copy" => {
                let src = arguments.get("source").ok_or_else(guest_turn_refusal)?;
                let dst = arguments
                    .get("destination")
                    .ok_or_else(guest_turn_refusal)?;
                local_only(src.get("machine").and_then(serde_json::Value::as_str))?;
                local_only(dst.get("machine").and_then(serde_json::Value::as_str))?;
                let src_path = non_empty_str(src.get("path")).ok_or_else(guest_turn_refusal)?;
                let dst_folder = non_empty_str(dst.get("folder")).ok_or_else(guest_turn_refusal)?;
                self.authorize_guest_file_path(caller_room, Some(agent_id), src_path)?;
                self.authorize_guest_file_path(caller_room, Some(agent_id), dst_folder)
            }
            "chariox.files.trash" => {
                local_only(arguments.get("machine").and_then(serde_json::Value::as_str))?;
                let paths = arguments
                    .get("paths")
                    .and_then(serde_json::Value::as_array)
                    .ok_or_else(guest_turn_refusal)?;
                if paths.is_empty() {
                    return Err(guest_turn_refusal());
                }
                for path in paths {
                    let p = non_empty_str(Some(path)).ok_or_else(guest_turn_refusal)?;
                    self.authorize_guest_file_path(caller_room, Some(agent_id), p)?;
                }
                Ok(())
            }
            "chariox.files.restore" => {
                local_only(arguments.get("machine").and_then(serde_json::Value::as_str))?;
                let items = arguments
                    .get("items")
                    .and_then(serde_json::Value::as_array)
                    .ok_or_else(guest_turn_refusal)?;
                if items.is_empty() {
                    return Err(guest_turn_refusal());
                }
                for item in items {
                    let p = non_empty_str(item.get("path")).ok_or_else(guest_turn_refusal)?;
                    self.authorize_guest_file_path(caller_room, Some(agent_id), p)?;
                }
                Ok(())
            }
            "chariox.files.transfer" => {
                local_only(arguments.get("machine").and_then(serde_json::Value::as_str))
            }
            _ => Err(guest_turn_refusal()),
        }
    }

    /// Checks a `chariox.room.run_command` command string on a guest turn.
    pub fn authorize_guest_room_command(
        &self,
        caller_room: &str,
        command: &str,
    ) -> Result<(), DaemonError> {
        let tokens = crate::runtime::metaagent_command_registry::tokenize_command(command)
            .unwrap_or_else(|_| {
                command
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
        let Some(first) = tokens.first().map(String::as_str) else {
            return Ok(());
        };
        let second = tokens.get(1).map(String::as_str).unwrap_or("");
        let third = tokens.get(2).map(String::as_str).unwrap_or("");

        // Refuse any flag targeting another kernel, machine, or another Room.
        // (`agent cancel` and `agent spawn` enforce their own Row 405 guest-turn refusals on
        // `--room` / `--kernel` without leaking whether the target room exists.)
        let row405_own_room_refusal = first == "agent" && matches!(second, "cancel" | "spawn");
        let mut idx = 0;
        while !row405_own_room_refusal && idx < tokens.len() {
            let tok = tokens[idx].as_str();
            if tok == "--kernel"
                || tok.starts_with("--kernel=")
                || tok == "--machine"
                || tok.starts_with("--machine=")
                || tok == "--all-rooms"
            {
                return Err(guest_turn_refusal());
            }
            if tok == "--room" {
                let target = tokens.get(idx + 1).map(String::as_str).unwrap_or("");
                if !self.room_ref_matches_caller(caller_room, target) {
                    return Err(guest_turn_refusal());
                }
                idx += 2;
                continue;
            }
            if let Some(target) = tok.strip_prefix("--room=") {
                if !self.room_ref_matches_caller(caller_room, target) {
                    return Err(guest_turn_refusal());
                }
            }
            idx += 1;
        }

        // Allowlist-only command gate inside `chariox.room.run_command` on a guest turn:
        // only explicitly named own-Room commands are allowed; everything else is refused by
        // default. (`calls` stays on this pass-through only so rows 1802 / 1936 emit their own
        // specific refusal messages; `agent spawn` / `settings` / `parent` / `deadline` are
        // further constrained by `guest_turn_gate.rs`.)
        let allowed_command = match first {
            "agent" => {
                let spawn_flags_ok = second != "spawn"
                    || !tokens.iter().any(|tok| {
                        let lower = tok.to_ascii_lowercase();
                        lower == "--kernel"
                            || lower.starts_with("--kernel=")
                            || lower == "--slice"
                            || lower.starts_with("--slice=")
                    });
                spawn_flags_ok
                    && matches!(
                        second,
                        "list"
                            | "ls"
                            | "status"
                            | "spawn"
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
                            | "sub-agents"
                            | "wait"
                    )
            }
            "room" => matches!(second, "list" | "agents" | "cards" | "card"),
            "workflow" | "workflows" => {
                second != "pane"
                    && !(second == "registry" && matches!(third, "add" | "delete" | "remove"))
            }
            "goal" => matches!(
                second,
                "status" | "resume" | "edit" | "cancel" | "pause" | "interval"
            ),
            "prompt" => true,
            "environment" => matches!(second, "status" | "check"),
            "voice" => second == "get",
            "calls" => true,
            "help" | "guide" => true,
            _ => false,
        };
        if !allowed_command {
            return Err(guest_turn_refusal());
        }
        Ok(())
    }

    fn room_ref_matches_caller(&self, caller_room: &str, room_ref: &str) -> bool {
        let trimmed = room_ref.trim();
        if trimmed == caller_room {
            return true;
        }
        self.owned
            .session_store
            .get_session(caller_room)
            .ok()
            .and_then(|s| s.alias().map(|a| a == trimmed))
            .unwrap_or(false)
    }
}

fn non_empty_str(value: Option<&serde_json::Value>) -> Option<&str> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
