// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409 / row 2369: the owner spoke to an agent on the locked phone.
//!
//! One default-hold allowlist governs every path (MCP tools, Room commands, typed kernel
//! requests, gateway forwarding, and the `chariox` CLI): while the phone is locked, a spoken
//! turn may run ONLY what is explicitly named as light here (music playback/selection, Todo,
//! time/weather/timer, volume, flashlight, and active call status/hangup). Everything else —
//! including contacts, files, gallery, history, messages, mail, placing calls, paying, deleting,
//! Vault, security settings, processes, other machines, external MCP servers, and any new tool,
//! command, request, or App — waits until the phone is unlocked.
use crate::error::DaemonError;
use crate::extension::ExtensionKind;
use crate::local::{
    CallCommand, CameraCommand, CameraFlashMode, DeviceCommand, DeviceRequest, LocalDaemonRequest,
    LockCommand,
};
use crate::runtime::action_facts::plain_tool_name;

/// An agent's program gives up on a call that waits much longer.
const HOLD: std::time::Duration = std::time::Duration::from_secs(8 * 60);

fn still_locked() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "locked_phone",
        message: "The phone is locked, and this waits for the unlock. Tell the person to unlock \
                  the phone; it has not been done. Then call it again."
            .into(),
    }
}

impl super::KernelRuntimeState {
    /// The running turn of `agent_id`, when it was spoken on this phone while locked and the
    /// phone still is.
    fn locked_turn(&self, session_id: &str, agent_id: &str) -> Option<String> {
        if !self.device_services().is_locked() {
            return None;
        }
        let session = self.owned.session_store.get_session(session_id).ok()?;
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent_id)
            .filter(|prompt| self.device_services().spoken_turns().has(prompt.id()))
            .map(|prompt| prompt.id().to_owned())
    }

    pub(crate) fn turn_waits_for_unlock(&self, session_id: &str, agent_id: &str) -> bool {
        self.locked_turn(session_id, agent_id).is_some()
    }

    /// Returns at once in every other turn. In a spoken one it waits for the unlock and then lets
    /// the same call go on; it ends with an error when the turn ends or the wait gets too long.
    pub(crate) async fn hold_until_unlocked(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(turn) = self.locked_turn(session_id, agent_id) else {
            return Ok(());
        };
        let device = self.device_services();
        let shown = device.talk();
        let waits = crate::local::LockTalkState::WaitsForUnlock;
        device.show_talk(Some(crate::local::LockTalk {
            state: waits,
            ..shown
                .clone()
                .unwrap_or_else(|| crate::local::LockTalk::new(waits))
        }));
        let mut locked = device.subscribe_lock_changes();
        let turn_ended = async {
            while self.locked_turn(session_id, agent_id).as_deref() == Some(turn.as_str()) {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            // An unlock ends this loop too; the select below sees it first.
        };
        let unlocked = tokio::select! {
            biased;
            changed = locked.wait_for(|locked| !locked) => changed.is_ok(),
            () = turn_ended => !device.is_locked(),
            () = tokio::time::sleep(HOLD) => false,
        };
        if unlocked {
            return Ok(());
        }
        device.show_talk(shown);
        Err(still_locked())
    }

    /// Whether `tool` is a direct tool of one of this run's granted Apps (and not shadowed by a
    /// non-App tool in the base catalog). Direct App tools enforce their own default-hold check
    /// in `invoke_bound_app_tool` -> `hold_app_call_until_unlocked`.
    fn is_bound_app_tool_for_auth_token(&self, auth_token: &str, tool: &str) -> bool {
        let (base, _) = self.runtime_tool_catalog_without_apps_for_auth_token(auth_token);
        if base.iter().any(|spec| spec.name == tool) {
            return false;
        }
        self.owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
            .into_iter()
            .filter_map(|run| run.agent_instance_id().map(str::to_owned))
            .filter_map(|agent_id| self.owned.agent_store.get_agent(&agent_id).ok())
            .any(|agent| {
                agent
                    .granted_extension_names(ExtensionKind::App)
                    .into_iter()
                    .any(|installation| {
                        chariox_app_runtime::app_catalog::is_installation_tool_name(
                            tool,
                            &installation,
                        )
                    })
            })
    }

    /// The door for every MCP tool call. Bound App direct tools proceed straight to
    /// `invoke_bound_app_tool`, which applies `app_action_waits_while_locked`.
    pub(crate) async fn hold_tool_until_unlocked(
        &self,
        auth_token: &str,
        tool: &str,
    ) -> Result<(), DaemonError> {
        if !self.device_services().is_locked() || !tool_waits(tool) {
            return Ok(());
        }
        if self.is_bound_app_tool_for_auth_token(auth_token, tool) {
            return Ok(());
        }
        for run in self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
        {
            if let Some(agent) = run.agent_instance_id() {
                self.hold_until_unlocked(run.session_id(), agent).await?;
            }
        }
        Ok(())
    }

    /// The door for what a general tool or a room command asks of this machine.
    pub(crate) async fn hold_request_until_unlocked(
        &self,
        session_id: &str,
        agent_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !self.device_services().is_locked() || !request_waits(request) {
            return Ok(());
        }
        self.hold_until_unlocked(session_id, agent_id).await
    }

    /// The door for external MCP proxy calls (`/mcp/proxy/<name>`), both local and
    /// home-forwarded: holds `tools/call`, `resources/read`, and `prompts/get` while locked.
    pub(crate) async fn hold_mcp_proxy_until_unlocked(
        &self,
        session_id: &str,
        agent_id: &str,
        payload: &serde_json::Value,
    ) -> Result<(), DaemonError> {
        if !self.device_services().is_locked() || !mcp_proxy_payload_waits(payload) {
            return Ok(());
        }
        self.hold_until_unlocked(session_id, agent_id).await
    }

    /// Refuses unconditionally while locked in a spoken turn (used for remote/other-machine
    /// gateway requests where nothing is light).
    pub(crate) fn refuse_while_locked(&self, agent_id: &str) -> Result<(), DaemonError> {
        if !self.device_services().is_locked() {
            return Ok(());
        }
        let session = self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .session_id()
            .to_owned();
        match self.locked_turn(&session, agent_id) {
            Some(_) => Err(still_locked()),
            None => Ok(()),
        }
    }

    /// The same door where nothing can wait (the `chariox` command line): it refuses.
    pub(crate) fn refuse_request_while_locked(
        &self,
        agent_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !self.device_services().is_locked() || !request_waits(request) {
            return Ok(());
        }
        self.refuse_while_locked(agent_id)
    }

    /// An input that names an agent or an Assistant, at any depth.
    pub(crate) fn input_names_an_agent(&self, input: &serde_json::Value) -> bool {
        match input {
            serde_json::Value::String(text) => {
                self.owned.agent_store.get_agent(text).is_ok() || self.assistant_room(text).is_ok()
            }
            serde_json::Value::Array(items) => {
                items.iter().any(|item| self.input_names_an_agent(item))
            }
            serde_json::Value::Object(fields) => fields
                .values()
                .any(|field| self.input_names_an_agent(field)),
            _ => false,
        }
    }
}

/// Chariox runtime tools that run directly while the phone is locked:
/// - running-call status and hangup;
/// - timers and wake/inbox bookkeeping (never spawning processes or terminals);
/// - read-only tool and command documentation (`tools.find(call: ...)` re-enters this gate).
pub(crate) const LIGHT_TOOLS: &[&str] = &[
    "call_status",
    "call_hang_up",
    "events_timer",
    "events_yield",
    "events_subscriptions",
    "events_wakes",
    "events_cancel_wake",
    "events_cancel_wait",
    "events_inbox",
    "events_ack",
    "tools_find",
    "commands_docs",
    "commands_search",
    "meta_command_docs",
    "meta_search_commands",
];

/// Chariox dispatchers that immediately enforce the same default-hold allowlist on the specific
/// App action, typed kernel request, or Room command they carry.
pub(crate) const DELEGATED_TOOLS: &[&str] = &[
    "app_view_catalog",
    "app_view_state",
    "app_view_changes",
    "app_view_invoke",
    "app_view_batch",
    "kernel_request",
    "room_run_command",
    "meta_run_command",
];

/// Whether an MCP tool waits while the phone is locked. Default-hold: only Chariox tools named
/// in `LIGHT_TOOLS` or `DELEGATED_TOOLS` pass here; every other tool (including external MCP
/// servers, connectors, scripts, and any new Chariox tool) waits.
pub(crate) fn tool_waits(tool: &str) -> bool {
    let own = ["chariox.", "chariox_", "mcp__chariox__"];
    if !own.iter().any(|prefix| tool.starts_with(prefix)) {
        return true;
    }
    let name = plain_tool_name(tool);
    !(LIGHT_TOOLS.contains(&name.as_str()) || DELEGATED_TOOLS.contains(&name.as_str()))
}

/// Room command prefixes whose handlers translate straight into `dispatch_owner_kernel_request`
/// (which holds any remote `kernel` target and any non-light `LocalDaemonRequest`). Every other
/// Room command is held at the top of `dispatch_meta_run_command` / `dispatch_forwarded_meta_run_command`.
pub(crate) const DELEGATED_ROOM_COMMANDS: &[&str] = &["calls", "device", "settings", "camera"];

pub(crate) fn room_command_delegates_to_kernel_request(tokens: &[String]) -> bool {
    tokens
        .first()
        .is_some_and(|first| DELEGATED_ROOM_COMMANDS.contains(&first.to_ascii_lowercase().as_str()))
}

/// The single allowlist of typed `LocalDaemonRequest`s that may run locally while the phone is
/// locked: active call status/decline/hangup, sound/volume, lock-screen media pause/resume, and
/// toggling the flashlight torch on or off. Every other request waits.
pub(crate) fn request_is_light(request: &LocalDaemonRequest) -> bool {
    use LocalDaemonRequest as R;
    match request {
        R::Call(call) => matches!(
            call.command,
            CallCommand::Status | CallCommand::Decline { .. } | CallCommand::Hangup { .. }
        ),
        R::Device(DeviceRequest { command }) => device_is_light(command),
        _ => false,
    }
}

pub(crate) fn request_waits(request: &LocalDaemonRequest) -> bool {
    !request_is_light(request)
}

/// Whether an external MCP proxy JSON-RPC payload invokes a tool or reads a resource/prompt
/// (single object or JSON-RPC batch). Discovery/handshake methods (`initialize`, `tools/list`,
/// `resources/list`, `prompts/list`, `notifications/*`) remain allowed so providers can boot.
pub(crate) fn mcp_proxy_payload_waits(payload: &serde_json::Value) -> bool {
    match payload {
        serde_json::Value::Array(items) => items.iter().any(mcp_proxy_payload_waits),
        serde_json::Value::Object(map) => matches!(
            map.get("method").and_then(serde_json::Value::as_str),
            Some("tools/call" | "resources/read" | "prompts/get")
        ),
        _ => false,
    }
}

fn device_is_light(command: &DeviceCommand) -> bool {
    match command {
        DeviceCommand::Sound(_) => true,
        DeviceCommand::Lock(LockCommand::PauseSound | LockCommand::ResumeSound) => true,
        DeviceCommand::Camera(CameraCommand::SetSettings {
            camera_id: None,
            lens: None,
            resolution: None,
            flash: Some(CameraFlashMode::Torch | CameraFlashMode::Off),
            timer_seconds: None,
            zoom_tenths: None,
            mode: None,
        }) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::*;
    use crate::transport::runtime_tools::*;

    /// Walk EVERY runtime tool registered in the kernel: every single one is either explicitly
    /// named light/delegated or held while locked. External/unknown tools also wait.
    #[test]
    fn row_2369_every_runtime_tool_is_named_light_or_held() {
        let mut specs = Vec::new();
        specs.extend(workflow_runtime_tool_specs());
        specs.extend(extension_runtime_tool_specs());
        specs.extend(recall_runtime_tool_specs());
        specs.extend(credential_runtime_tool_specs());
        specs.extend(agent_messaging_runtime_tool_specs());
        specs.extend(agent_peek_runtime_tool_specs());
        specs.extend(agent_run_tool_specs());
        specs.extend(agent_event_tool_specs());
        specs.extend(on_demand_agent_event_tool_specs());
        specs.extend(skill_runtime_tool_specs());
        specs.extend(slice_runtime_tool_specs());
        specs.extend(terminal_runtime_tool_specs());
        specs.extend(meta_runtime_tool_specs());
        specs.extend(workspace_live_sync_runtime_tool_specs());
        specs.extend(room_runtime_tool_specs());
        specs.extend(notification_tool_specs());
        specs.extend(messages_tool_specs());
        specs.push(permission_prompt_runtime_tool_spec());
        specs.push(crate::transport::mcp_server::lean_tools_find_spec_for_test());
        specs.extend(crate::runtime::state::extra_runtime_tool_specs_for_test());
        assert!(
            specs.len() >= 60,
            "expected full catalog, got {}",
            specs.len()
        );

        for spec in &specs {
            let plain = plain_tool_name(&spec.name);
            let named =
                LIGHT_TOOLS.contains(&plain.as_str()) || DELEGATED_TOOLS.contains(&plain.as_str());
            assert_eq!(
                !tool_waits(&spec.name),
                named,
                "runtime tool `{}` (plain `{plain}`) must be named light/delegated or wait",
                spec.name
            );
        }

        // Key light tools pass; key restricted and external/unknown tools wait.
        for light in [
            "chariox.call.status",
            "chariox.call.hang_up",
            "chariox.events.timer",
            "chariox.events.yield",
            "chariox.tools.find",
            "chariox.commands.docs",
            "chariox.app_view_invoke",
            "chariox_kernel_request",
            "chariox.room.run_command",
        ] {
            assert!(!tool_waits(light), "{light} should be light/delegated");
        }
        for waits in [
            "chariox.call.place",
            "chariox.messages.send",
            "chariox.messages.list_threads",
            "chariox.messages.read_thread",
            "chariox.files.list",
            "chariox.files.read",
            "chariox.files.trash",
            "chariox.history.read",
            "chariox.history.search",
            "chariox.list_credential_handles",
            "chariox.vault.uses",
            "chariox.vault.use_env",
            "chariox.vault.generate",
            "chariox.events.process",
            "chariox.events.terminal",
            "chariox.jobs.run",
            "chariox.terminal_send",
            "chariox.kernel_browser",
            "chariox.kernel_computer",
            "chariox.machines.acquire",
            "chariox.delete_artifact",
            "chariox.watcher.create",
            "chariox.ui_state",
            "chariox.ui_invoke",
            "chariox.send_agent_message",
            "chariox.agents.run",
            "chariox.device.wifi",
            "chariox.something_new",
            "weather_today",
            "mcp__github__list_issues",
            "call_status",
        ] {
            assert!(tool_waits(waits), "{waits} must wait while locked");
        }
    }

    /// Walk EVERY Room command in the command registry: every command is either held immediately
    /// or one of the 4 delegated prefixes whose handler checks `request_waits` and remote target.
    #[test]
    fn row_2369_every_room_command_is_delegated_or_held() {
        let names = crate::runtime::metaagent_command_registry::all_command_names();
        assert!(
            names.len() >= 20,
            "expected full room command registry, got {}",
            names.len()
        );
        for command in names {
            let tokens: Vec<String> = command.split_whitespace().map(str::to_string).collect();
            let first = tokens[0].to_ascii_lowercase();
            let delegated = DELEGATED_ROOM_COMMANDS.contains(&first.as_str());
            assert_eq!(
                room_command_delegates_to_kernel_request(&tokens),
                delegated,
                "room command `{command}` must be delegated or held"
            );
            // Contacts, files, vault, messages, notifications, location, agent, slice, machine,
            // workflow, etc. must NEVER bypass the top-level hold.
            if matches!(
                first.as_str(),
                "contacts"
                    | "files"
                    | "vault"
                    | "messages"
                    | "notifications"
                    | "inbox"
                    | "recents"
                    | "location"
                    | "agent"
                    | "machine"
                    | "machines"
                    | "slice"
                    | "slices"
                    | "workflow"
                    | "trigger"
                    | "ui"
                    | "voice"
                    | "provider"
                    | "goal"
                    | "prompt"
                    | "room"
            ) {
                assert!(
                    !delegated,
                    "room command `{command}` must be held before dispatch"
                );
            }
        }
    }

    /// Typed kernel requests: only light call status/decline/hangup, volume/sound, lock-screen
    /// media pause/resume, and flashlight on/off are allowed; everything else waits.
    #[test]
    fn row_2369_only_light_kernel_requests_pass() {
        let device = |command| LocalDaemonRequest::Device(DeviceRequest { command });
        let call = |command| LocalDaemonRequest::Call(CallRequest { command });
        let contacts =
            |command| LocalDaemonRequest::PersonContacts(PersonContactsRequest { command });

        // Light requests pass.
        assert!(!request_waits(&call(CallCommand::Status)));
        assert!(!request_waits(&call(CallCommand::Hangup {
            call_id: "c1".into()
        })));
        assert!(!request_waits(&call(CallCommand::Decline {
            call_id: "c1".into()
        })));
        assert!(!request_waits(&device(DeviceCommand::Sound(
            SoundCommand::Status
        ))));
        assert!(!request_waits(&device(DeviceCommand::Sound(
            SoundCommand::SetVolume {
                target: SoundTarget::Output,
                percent: 50,
            }
        ))));
        assert!(!request_waits(&device(DeviceCommand::Lock(
            LockCommand::PauseSound
        ))));
        assert!(!request_waits(&device(DeviceCommand::Lock(
            LockCommand::ResumeSound
        ))));
        assert!(!request_waits(&device(DeviceCommand::Camera(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: None,
                resolution: None,
                flash: Some(CameraFlashMode::Torch),
                timer_seconds: None,
                zoom_tenths: None,
                mode: None,
            }
        ))));
        assert!(!request_waits(&device(DeviceCommand::Camera(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: None,
                resolution: None,
                flash: Some(CameraFlashMode::Off),
                timer_seconds: None,
                zoom_tenths: None,
                mode: None,
            }
        ))));

        // Everything else waits — including contacts, gallery, Vault listing, lock settings,
        // camera capture/settings beyond flashlight, mobile, store, and messages.
        assert!(request_waits(&device(DeviceCommand::Lock(
            LockCommand::Status
        ))));
        assert!(request_waits(&device(DeviceCommand::Lock(
            LockCommand::SetTalkWhileLocked { on: false }
        ))));
        assert!(request_waits(&device(DeviceCommand::Mobile(
            MobileCommand::Status
        ))));
        assert!(request_waits(&device(DeviceCommand::Camera(
            CameraCommand::Gallery { limit: None }
        ))));
        assert!(request_waits(&device(DeviceCommand::Camera(
            CameraCommand::CapturePhoto {
                camera_id: None,
                lens: None,
                resolution: None,
                flash: None,
                timer_seconds: None,
                zoom_tenths: None,
            }
        ))));
        assert!(request_waits(&device(DeviceCommand::Camera(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: None,
                resolution: None,
                flash: Some(CameraFlashMode::Torch),
                timer_seconds: None,
                zoom_tenths: Some(20),
                mode: None,
            }
        ))));
        assert!(request_waits(&LocalDaemonRequest::Store(
            StoreRequest::List {
                query: None,
                category: None,
            }
        )));
        assert!(request_waits(&contacts(PersonContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        })));
        assert!(request_waits(&contacts(PersonContactsCommand::Get {
            id: "contact-1".into()
        })));
        assert!(request_waits(&contacts(PersonContactsCommand::Delete {
            id: "contact-1".into()
        })));
        assert!(request_waits(&LocalDaemonRequest::ListCredentials(
            ListCredentialsRequest {}
        )));
    }

    /// Walk EVERY `LocalDaemonRequest` variant in `request.rs`: default-hold guarantees that ONLY
    /// `Call` and `Device` can ever be light; every other variant (including any newly added one)
    /// falls into `_ => false` and waits automatically.
    #[test]
    fn row_2369_every_local_daemon_request_variant_defaults_to_waiting() {
        let requests = include_str!("../../local/api/types/request.rs");
        let requests = requests
            .split("pub enum LocalDaemonRequest ")
            .nth(1)
            .unwrap();
        let requests = requests.split("\n}\n").next().unwrap();
        let light_fn = include_str!("locked_turn.rs")
            .split("pub(crate) fn request_is_light")
            .nth(1)
            .unwrap()
            .split("pub(crate) fn request_waits")
            .next()
            .unwrap();
        let mut seen = 0;
        let mut allowed_variants = Vec::new();
        for line in requests.lines() {
            let Some(name) = line.strip_prefix("    ") else {
                continue;
            };
            if !name.starts_with(|first: char| first.is_ascii_uppercase()) {
                continue;
            }
            let end = name
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(name.len());
            let name = &name[..end];
            seen += 1;
            let matched_in_light = light_fn
                .split(&format!("R::{name}"))
                .skip(1)
                .any(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()));
            if matched_in_light {
                allowed_variants.push(name.to_string());
            }
        }
        assert!(
            seen > 500,
            "expected full LocalDaemonRequest enum, got {seen}"
        );
        allowed_variants.sort();
        assert_eq!(
            allowed_variants,
            vec!["Call".to_string(), "Device".to_string()],
            "only Call and Device may have light arms in request_is_light"
        );
    }

    #[test]
    fn row_2369_mcp_proxy_holds_tool_calls_resources_and_prompts_including_batches() {
        for method in ["tools/call", "resources/read", "prompts/get"] {
            let single = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method});
            assert!(mcp_proxy_payload_waits(&single), "{method}");
            let batch = serde_json::json!([
                {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                {"jsonrpc": "2.0", "id": 2, "method": method}
            ]);
            assert!(mcp_proxy_payload_waits(&batch), "batch {method}");
        }
        for method in [
            "initialize",
            "tools/list",
            "resources/list",
            "prompts/list",
            "ping",
        ] {
            let single = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method});
            assert!(!mcp_proxy_payload_waits(&single), "{method}");
        }
    }
}
