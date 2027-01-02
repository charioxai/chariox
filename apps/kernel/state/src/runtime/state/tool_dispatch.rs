// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Runtime MCP tool dispatch.
//!
//! Provider tool calls enter here and are routed to workspace live sync handlers or other runtime-owned
//! tool surfaces with consistent authorization and JSON payload shaping.

use super::*;

pub mod agent_events;
pub mod agent_inbox_read;
pub mod agent_messaging;
pub mod agent_peek;
pub use agent_messaging::resolve_session_agent;
pub mod agent_process_permission;
pub mod agent_subscription_listing;
pub mod agent_wake_listing;
pub mod agent_wakes;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app;
pub mod capability_registry;
pub mod computer_secret;
pub mod connector;
pub mod credential;
pub mod extension_list_tool;
pub mod extension_registration_tool;
pub mod extension_request_tool;
pub mod home_connector_executor;
pub mod home_extension_authorizer;
pub mod messages;
pub mod notification;
pub mod popup;
pub mod ui_agent;
pub use popup::{blocking_popup_timeout_seconds, popup_status, CANCEL_CHOICE_ID};
pub use ui_agent::ui_command;
// Rows 574/655: the card rules the popup tests check directly; production code reaches them inside `popup`.
#[cfg(any(test, feature = "test-support"))]
pub use popup::{add_person_done, hidden_region_note};
pub fn authorize_remote_home_context_for_peer(
    state: &KernelRuntimeState,
    context: &crate::transport::relay_peer::RemoteExtensionInvocationContext,
) -> Result<crate::agent::AgentInstance, DaemonError> {
    home_extension_authorizer::authorize_remote_home_context(
        state,
        context,
        "authorize forwarded home context",
    )
}
pub mod home_extension_execution_policy;
pub mod home_mcp_proxy_executor;
pub mod home_room_browser_runtime;
pub mod home_script_executor;
pub mod list_page;
pub mod local_mcp_call_audit;
pub mod meta;
pub mod permission_prompt;
pub mod recall;
pub mod remote_capability_sync;
pub mod remote_extension_control_plane;
pub mod session_agent_listing;
pub use remote_extension_control_plane::OWNER_DECISION_FORWARD_TIMEOUT;
pub mod script;
pub mod skills;
pub mod slice;
pub mod terminal;
pub use slice::{
    capture_computer_secret_target, capture_room_environment_screenshot,
    execute_room_computer_observation, reset_room_computer_input,
    run_room_clipboard_read_authorized, run_room_clipboard_write, run_room_computer_hold,
    run_room_keyboard_key, run_room_keyboard_text, run_room_pointer_click, run_room_pointer_drag,
    run_room_pointer_move, run_room_pointer_scroll, run_room_secret_text_input,
};
pub mod worker_home_credential_client;
pub mod worker_home_extension_client;
pub mod worker_home_relay_client;
pub use worker_home_relay_client::send_worker_home_request;
pub mod worker_home_room_browser_client;
pub mod workflow_authenticated;
pub mod workflow_forwarding;
pub mod workspace_live_sync_access;
pub mod workspace_live_sync_local;
pub mod workspace_live_sync_managed_fanout;
pub mod workspace_live_sync_permission;
pub mod workspace_live_sync_remote_dispatch;

use workspace_live_sync_managed_fanout::*;

pub fn sudo_tool_spec() -> crate::transport::runtime_tools::RuntimeToolSpec {
    crate::transport::runtime_tools::RuntimeToolSpec {
        name: sudo::SUDO_TOOL.into(),
        description: "Act as the owner on this kernel or, with kernel, another of the owner's kernels, several of them (a list) or all of them (\"all\"); no /sudo, card or passkey. Submit a LocalDaemonRequest as case-sensitive externally tagged JSON, e.g. {\"request\":{\"ListSessions\":null}}; never method/params or type fields. To grant or revoke an App, MCP or extension for another agent (including in another Room), submit GrantAgentExtension or RevokeAgentExtension. ListSessions, ListArchivedSessions and ListRoomListSessions return compact paged overviews within the 64 KiB MCP limit; pass cursor (from next_cursor) and optional limit for more pages, and use GetSessionState for one Room's full state. With several kernels the answer is {\"GatewayFanOut\":{\"results\":[...]}}, one entry per kernel: outcome answered (its response), not_applicable (that kernel has no such request or setting: skipped, not an error) or failed (its own error code, e.g. kernel_offline). Refused: payments, opening the Vault, raw credentials, pairing links, relay tokens. For the owner's Assistant, CreateTerminalPairingLink is for self-hosted machines (paste the link in Settings > Machines > Add this machine) or explicit terminal_type \"cli\"; on Chariox Cloud another browser signs in with the same account instead of using a pairing link.".into(),
        input_schema: serde_json::json!({"type":"object","required":["request"],"properties":{"request":{"type":"object"},"kernel":{"oneOf":[{"type":"string"},{"type":"array","items":{"type":"string"},"minItems":1}],"description":"Another owner kernel, by name or id (ListGatewayKernels); a list of them; or \"all\" for every kernel of the owner including this one, whatever any screen has selected. A kernel really named all is addressed by its kernel id. Omit for this kernel only."},"cursor":{"type":["string","null"],"description":"Opaque next_cursor from a previous page of ListSessions, ListArchivedSessions, or ListRoomListSessions."},"limit":{"type":["integer","null"],"minimum":1,"description":"Maximum items to return in one page of ListSessions, ListArchivedSessions, or ListRoomListSessions."}},"additionalProperties":false}),
    }
}

pub fn agent_release_notes_tool_spec() -> crate::transport::runtime_tools::RuntimeToolSpec {
    crate::transport::runtime_tools::RuntimeToolSpec {
        name: crate::agent_release_notes::TOOL.into(),
        description: "Read what changed for agents in this kernel’s latest Chariox landing.".into(),
        input_schema: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn extra_runtime_tool_specs_for_test() -> Vec<crate::transport::runtime_tools::RuntimeToolSpec>
{
    let mut specs = Vec::new();
    specs.extend(super::kernel_browser_runtime::all_kernel_browser_tool_specs_for_test());
    specs.extend(super::kernel_computer_runtime::all_kernel_computer_tool_specs_for_test());
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    specs.extend(app::app_builtin_tool_specs_for_test());
    specs.push(sudo_tool_spec());
    specs.push(crate::transport::runtime_tools::cloud_account::spec());
    specs.push(super::vault_generate::vault_generate_spec());
    specs.extend(super::visual::visual_tool_specs());
    specs.extend(super::environment_tools::environment_tool_specs());
    specs.push(super::vault_command::capture_command_spec());
    specs.push(super::vault_command::copy_for_use_spec());
    specs.push(super::vault_command::use_env_spec());
    specs.push(super::vault_command::privileged_run_spec());
    specs.push(super::vault_command::capture_file_spec());
    specs.push(super::vault_command::write_file_spec());
    specs.push(super::vault_command::remove_capture_spec());
    specs.extend(super::resource_register::specs());
    specs.push(super::agent_auth::spec());
    specs.push(agent_release_notes_tool_spec());
    specs.push(super::file_copy_tool::file_copy_spec());
    specs.extend(super::machine_files_tools::files_tool_specs());
    specs.extend(super::machine_acquisition::machine_tool_specs());
    specs.extend(crate::runtime::store::store_tool_specs());
    specs.extend(super::kernel_enrollment::kernel_enrollment_tool_specs());
    specs.extend(super::machine_acquisition::limits_tool_specs());
    specs.push(super::kernel_restart_spec());
    specs.push(super::agent_result::spec());
    specs.extend(crate::transport::runtime_tools::on_demand_agent_event_tool_specs());
    specs
}

impl KernelRuntimeState {
    /// Marks every run this token authenticates as waiting on a runtime tool
    /// call, for as long as the returned guards live.
    pub fn begin_claude_runtime_tool_waits(
        &self,
        auth_token: &str,
    ) -> Vec<crate::provider::ClaudeRuntimeToolWait> {
        self.owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
            .iter()
            .map(|run| crate::provider::begin_claude_runtime_tool_wait(run.id()))
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn runtime_mcp_auth_token_for_provider_run(&self, provider_run_id: &str) -> Option<String> {
        self.owned
            .provider_store
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| run.runtime_mcp_auth_token().map(str::to_string))
    }

    /// The run the runtime MCP token belongs to, when exactly one run holds it.
    pub fn provider_run_for_auth_token(
        &self,
        auth_token: &str,
    ) -> Option<crate::provider::RuntimeProviderRun> {
        match self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
            .as_slice()
        {
            [run] => Some(run.clone()),
            _ => None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn runtime_tool_specs_for_auth_token(
        &self,
        auth_token: &str,
    ) -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
        self.refresh_user_domain_grants();
        self.runtime_tool_specs_for_current_grants(auth_token)
    }

    /// Lists tools against the grants as the last reconciliation left them.
    /// Catalog change detection walks every running provider, so it must not
    /// reconcile every grant holder once per provider; the transport pump does.
    pub fn runtime_tool_specs_for_current_grants(
        &self,
        auth_token: &str,
    ) -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
        self.runtime_tool_catalog_for_current_grants(auth_token).0
    }

    pub fn runtime_tool_catalog_for_current_grants(
        &self,
        auth_token: &str,
    ) -> (
        Vec<crate::transport::runtime_tools::RuntimeToolSpec>,
        std::collections::BTreeSet<String>,
    ) {
        if self.token_belongs_to_a_visitors_agent(auth_token) {
            return (Vec::new(), std::collections::BTreeSet::new());
        }
        let (mut specs, mut granted) =
            self.runtime_tool_catalog_without_apps_for_auth_token(auth_token);
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        // Legacy synchronous callers have a Vec-only interface. Production HTTP
        // discovery uses the Result-returning async path below so a failed App
        // projection is never cached as a successful incomplete catalog.
        if let Ok((app_specs, app_granted)) =
            self.app_runtime_tool_catalog_for_auth_token(auth_token, &specs, None)
        {
            specs.extend(app_specs);
            granted.extend(app_granted);
        }
        (specs, granted)
    }

    /// HTTP discovery can touch current App trust in SQLite. Reserve admission
    /// before submitting blocking work and keep the async coordinator free.
    pub async fn runtime_tool_specs_for_auth_token_async(
        &self,
        auth_token: String,
    ) -> Result<Vec<crate::transport::runtime_tools::RuntimeToolSpec>, DaemonError> {
        self.runtime_tool_catalog_for_auth_token_async(auth_token)
            .await
            .map(|(specs, _)| specs)
    }

    pub async fn runtime_tool_catalog_for_auth_token_async(
        &self,
        auth_token: String,
    ) -> Result<
        (
            Vec<crate::transport::runtime_tools::RuntimeToolSpec>,
            std::collections::BTreeSet<String>,
        ),
        DaemonError,
    > {
        if self.token_belongs_to_a_visitors_agent(&auth_token) {
            return Ok((Vec::new(), std::collections::BTreeSet::new()));
        }
        self.refresh_user_domain_grants();
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let needs_apps = self.has_app_grants_for_auth_token(&auth_token);
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        let needs_apps = false;
        if !needs_apps {
            return Ok(self.runtime_tool_catalog_without_apps_for_auth_token(&auth_token));
        }
        let Ok(permit) = self.app_control().try_admit() else {
            // Saturated: an agent whose Apps neither run nor are dormant keeps
            // its other tools now, and a catalog refresh lists its Apps once a
            // slot frees; a running App's tools must not silently disappear.
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            if !self.has_active_apps_for_auth_token(&auth_token) {
                self.refresh_app_catalog_later(&auth_token);
                return Ok(self.runtime_tool_catalog_without_apps_for_auth_token(&auth_token));
            }
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tools.list",
                message: "App tool discovery is busy".into(),
            });
        };
        let state = self.clone();
        tokio::task::spawn_blocking(move || {
            let (mut specs, mut granted) =
                state.runtime_tool_catalog_without_apps_for_auth_token(&auth_token);
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            {
                let (app_specs, app_granted) = state.app_runtime_tool_catalog_for_auth_token(
                    &auth_token,
                    &specs,
                    Some(&permit),
                )?;
                specs.extend(app_specs);
                granted.extend(app_granted);
            }
            drop(permit);
            Ok((specs, granted))
        })
        .await
        .map_err(|_| DaemonError::LocalTransport {
            operation: "runtime_tools.list",
            message: "App tool discovery did not complete".into(),
        })?
    }

    /// MP-08/MP-10/MP-11: a visitor is a stranger. Their agent is started without a token; one that
    /// had it anyway (an agent of an older run) still gets nothing.
    pub fn token_belongs_to_a_visitors_agent(&self, auth_token: &str) -> bool {
        self.owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
            .iter()
            .filter_map(|run| run.agent_instance_id())
            .any(|agent| {
                self.owned
                    .agent_store
                    .get_agent(agent)
                    .is_ok_and(|agent| agent.answers_visitor())
            })
    }

    pub fn runtime_tool_catalog_without_apps_for_auth_token(
        &self,
        auth_token: &str,
    ) -> (
        Vec<crate::transport::runtime_tools::RuntimeToolSpec>,
        std::collections::BTreeSet<String>,
    ) {
        if self.token_belongs_to_a_visitors_agent(auth_token) {
            return (Vec::new(), std::collections::BTreeSet::new());
        }
        let mut granted_extension_tools = std::collections::BTreeSet::new();
        let provider_runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        let mut specs = self.kernel_browser_tool_specs(&provider_runs);
        specs.extend(self.kernel_computer_tool_specs(&provider_runs));
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        specs.extend(self.app_view_tool_specs(&provider_runs));
        if matches!(provider_runs.as_slice(), [run]
            if crate::provider::provider_run_uses_claude_permission_prompt_tool(run))
        {
            specs.push(crate::transport::runtime_tools::permission_prompt_runtime_tool_spec());
        }
        // Row 405: every live run of the owner's agents may call chariox_kernel_request.
        // Advertising an interface conveys no authority: dispatch checks the caller.
        // Vault generation is an ordinary tool bound to its entry's destination.
        if matches!(provider_runs.as_slice(), [run]
            if run.state() != crate::provider::ProviderRunState::Ended)
        {
            specs.push(sudo_tool_spec());
            specs.push(crate::transport::runtime_tools::wifi::spec());
            specs.push(crate::transport::runtime_tools::cloud_account::spec());
            specs.push(super::vault_generate::vault_generate_spec());
            specs.extend(ui_agent::specs());
            specs.extend(super::visual::visual_tool_specs());
            specs.extend(self.call_tool_specs(&provider_runs));
            if matches!(provider_runs.as_slice(), [run] if self.appearance_tools_listed(run)) {
                specs.extend(super::appearance_tools::appearance_tool_specs());
            }
            specs.extend(self.environment_tool_specs_for(auth_token));
            specs.push(super::vault_command::capture_command_spec());
            specs.push(super::vault_command::copy_for_use_spec());
            specs.push(super::vault_command::use_env_spec());
            specs.push(super::vault_command::privileged_run_spec());
            specs.push(super::vault_command::capture_file_spec());
            specs.push(super::vault_command::write_file_spec());
            specs.push(super::vault_command::remove_capture_spec());
            specs.extend(super::resource_register::specs());
            specs.push(super::agent_auth::spec());
            specs.push(agent_release_notes_tool_spec());
            specs.push(super::file_copy_tool::file_copy_spec());
            specs.extend(super::machine_files_tools::files_tool_specs());
            specs.extend(super::machine_acquisition::machine_tool_specs());
            specs.extend(crate::runtime::store::store_tool_specs());
            // Enrolling a kernel needs this kernel's Cloud sign-in: the tool appears only when it can work.
            if crate::runtime::cloud_relay_control::active_cloud_profile(
                &self.owned.config_projection.snapshot(),
            )
            .is_some_and(|profile| {
                profile
                    .kernel_credential
                    .as_deref()
                    .is_some_and(|credential| !credential.is_empty())
            }) {
                specs.extend(super::kernel_enrollment::kernel_enrollment_tool_specs());
                // The account's limits live with the connected account: no account, no limit tools.
                specs.extend(super::machine_acquisition::limits_tool_specs());
            }
            specs.push(super::kernel_restart_spec());
        }
        if matches!(provider_runs.as_slice(), [run] if self.agent_result_available(run)) {
            specs.push(super::agent_result::spec());
        }
        if provider_runs.len() == 1 && self.skills_v2_runtime_available() {
            specs.extend(crate::transport::runtime_tools::skill_runtime_tool_specs());
        }
        let meta_tools = self.meta_runtime_tool_specs_enabled_for_auth_token(auth_token);
        let room_tools = self.room_agent_tools_enabled();
        if room_tools
            && (meta_tools || provider_runs.len() == 1)
            && self.messages_service().sms_capable_cached()
        {
            let may_text = !self.agent_texts_are_off();
            specs.extend(
                crate::transport::runtime_tools::messages_tool_specs()
                    .into_iter()
                    .filter(|spec| {
                        may_text || !crate::transport::runtime_tools::sends_a_text(&spec.name)
                    }),
            );
        }
        if meta_tools {
            specs.extend(
                crate::transport::runtime_tools::meta_runtime_tool_specs()
                    .into_iter()
                    .filter(|spec| {
                        room_tools
                            || (spec.name
                                != crate::transport::runtime_tools::META_HISTORY_SEARCH_TOOL
                                && !crate::transport::runtime_tools::is_notification_tool(
                                    &spec.name,
                                ))
                    }),
            );
            if room_tools {
                specs.extend(crate::transport::runtime_tools::agent_run_tool_specs());
            }
            specs.extend(crate::transport::runtime_tools::agent_messaging_runtime_tool_specs());
            specs.extend(crate::transport::runtime_tools::agent_peek_runtime_tool_specs());
            specs.extend(
                crate::transport::runtime_tools::workspace_live_sync_runtime_tool_specs()
                    .into_iter()
                    .filter(|spec| {
                        spec.name == crate::transport::runtime_tools::READ_ARTIFACT_TOOL
                    }),
            );
            if !room_tools {
                specs.extend(crate::transport::runtime_tools::recall_runtime_tool_specs());
            }
            if let [run] = provider_runs.as_slice() {
                for tool in &run.remote_extension_manifest().tools {
                    if tool.kind == crate::extension::ExtensionKind::App
                        && tool.execution_location
                            == crate::extension::ExtensionExecutionLocation::Home
                    {
                        granted_extension_tools.insert(tool.tool_name.clone());
                        specs.push(crate::transport::runtime_tools::RuntimeToolSpec {
                            name: tool.tool_name.clone(),
                            description: tool.description.clone(),
                            input_schema: tool.input_schema.clone(),
                        });
                    }
                }
            }
            specs.extend(self.slice_tool_specs_for_provider_runs(&provider_runs));
            return (specs, granted_extension_tools);
        }
        if let [run] = provider_runs.as_slice() {
            if room_tools {
                specs.extend(crate::transport::runtime_tools::room_runtime_tool_specs());
                specs.extend(crate::transport::runtime_tools::agent_event_tool_specs());
                specs.extend(self.conditional_agent_event_tool_specs(run));
                specs.extend(crate::transport::runtime_tools::agent_run_tool_specs());
            }
            specs.extend(crate::transport::runtime_tools::agent_messaging_runtime_tool_specs());
            specs.extend(crate::transport::runtime_tools::agent_peek_runtime_tool_specs());
            specs.extend(crate::transport::runtime_tools::workspace_live_sync_runtime_tool_specs());
            specs.extend(crate::transport::runtime_tools::extension_runtime_tool_specs());
            if !room_tools {
                specs.extend(crate::transport::runtime_tools::recall_runtime_tool_specs());
            }
            specs.extend(crate::transport::runtime_tools::terminal_runtime_tool_specs());
            for spec in provider_runs.iter().flat_map(|run| {
                run.remote_extension_manifest()
                    .home_proxy_runtime_tool_specs()
            }) {
                granted_extension_tools.insert(spec.name.clone());
                specs.push(spec);
            }
            for spec in self.script_runtime_tool_specs_for_auth_token(auth_token) {
                granted_extension_tools.insert(spec.name.clone());
                specs.push(spec);
            }
            for spec in self.connector_runtime_tool_specs_for_auth_token(auth_token) {
                granted_extension_tools.insert(spec.name.clone());
                specs.push(spec);
            }
            specs.extend(crate::transport::runtime_tools::credential_runtime_tool_specs());
            specs.extend(self.slice_tool_specs_for_provider_runs(&provider_runs));
        }
        // MCP discovery runs independently of the app mutex.  Leased-run identity is
        // projected into the lock-free provider projection when the lease launches or
        // reuses a backing run, so contention cannot silently hide lease-only tools.
        let leased_provider_run = provider_runs.iter().any(|run| {
            self.owned
                .provider_run_projection
                .is_leased_provider_run(run.id())
        });
        let workflow_tools_enabled =
            leased_provider_run || provider_runs.iter().any(|run| run.workflow_tools_enabled());
        if workflow_tools_enabled {
            specs.extend(crate::transport::runtime_tools::workflow_runtime_tool_specs());
        }
        (specs, granted_extension_tools)
    }

    pub fn conditional_agent_event_tool_specs(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
        let room = run.session_id();
        let has_wait = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), None)
            .ok()
            .is_some_and(|tasks| tasks.iter().any(|task| task.wait.is_some()))
            || self
                .owned
                .durable_state_store
                .agent_live_wakes(room)
                .ok()
                .is_some_and(|wakes| !wakes.is_empty());
        let has_sub_agents = self
            .owned
            .agent_store
            .get_session_agents(room)
            .iter()
            .any(|agent| agent.parent_agent_id().is_some());
        let run_key = run.runtime_mcp_auth_token().unwrap_or_else(|| run.id());
        let (list_cancel_wait, list_hide_sub_agents) = {
            let mut sticky = self
                .owned
                .sticky_conditional_tools
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if has_wait || has_sub_agents {
                let entry = sticky.entry(run_key.to_owned()).or_insert((false, false));
                entry.0 |= has_wait;
                entry.1 |= has_sub_agents;
                *entry
            } else {
                sticky.get(run_key).copied().unwrap_or((false, false))
            }
        };
        let mut specs = Vec::new();
        if list_cancel_wait {
            specs.push(crate::transport::runtime_tools::cancel_wait_tool_spec());
        }
        if list_hide_sub_agents {
            specs.push(crate::transport::runtime_tools::hide_sub_agents_tool_spec());
        }
        specs
    }

    pub fn retain_sticky_conditional_tools(&self, running: &std::collections::BTreeSet<String>) {
        self.owned
            .sticky_conditional_tools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|token, _| running.contains(token));
    }

    pub async fn dispatch_authenticated_runtime_tool_call(
        &self,
        auth_token: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let kernel_browser = tool_name == "chariox.kernel_browser";
        let kernel_snapshot = kernel_browser && arguments["command"]["op"] == "snapshot";
        let arguments_op_is_open = kernel_browser && arguments["command"]["op"] == "open";
        let chosen_clipboard = tool_name == "chariox.kernel_computer"
            && arguments["command"]["op"] == "clipboard_read";
        let browser_state = kernel_browser
            && matches!(
                arguments["command"]["op"].as_str(),
                Some(
                    "start"
                        | "state"
                        | "open"
                        | "close"
                        | "navigate"
                        | "resize"
                        | "pointer_cursor"
                        | "input"
                        | "dialog"
                        | "cancel_download"
                        | "wait"
                        | "stop"
                        | "restart"
                )
            );
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        // Do this before dispatch, including tools with an early return.
        // A message sent by this call can still be the last action.
        for run in &runs {
            self.owned
                .durable_state_store
                .continued_after_message(run.id(), |_| Ok(true))?;
        }
        let rooms = runs
            .into_iter()
            .map(|run| run.session_id().to_string())
            .collect::<std::collections::BTreeSet<_>>();
        // MD-4: do not inline every provider/tool future into transport callers.
        let dispatched = Box::pin(crate::runtime::cpu_attribution::instrument_future(
            crate::runtime::cpu_attribution::CpuSubsystem::Mcp,
            self.dispatch_authenticated_runtime_tool_call_inner(auth_token, tool_name, arguments),
        ))
        .await;
        let dispatched = self
            .open_working_questions_after(auth_token, dispatched)
            .await;
        let mut result = match dispatched {
            Ok(result) => result,
            Err(mut error) => {
                for room in rooms {
                    error = self
                        .owned
                        .room_secret_observations
                        .scrub_runtime_error(&room, error);
                }
                return Err(error);
            }
        };
        for room in rooms {
            let protection = &self.owned.room_secret_observations;
            if kernel_snapshot {
                result.payload = protection.scrub_kernel_snapshot_result(&room, result.payload)?;
            } else if browser_state {
                result.payload = protection.scrub_kernel_browser_state(&room, result.payload)?;
            } else if !chosen_clipboard {
                result = protection.scrub_runtime_result(&room, result)?;
            }
        }
        // After the scrub, which keeps only the browser's own keys: the answer to the Assistant says whether the
        // Browser now shows on the person's screen.
        if kernel_browser && result.ok && arguments_op_is_open {
            if let Some(shown) = self.show_browser_for_assistant_open(auth_token).await {
                if let Some(object) = result.payload.as_object_mut() {
                    object.insert("shown_on_screen".into(), shown.into());
                }
            }
        }
        Ok(result)
    }

    /// Row 773: a call that left its task working beside a question to the owner opens that
    /// question, whether or not the call itself succeeded, and a result names it.
    pub async fn open_working_questions_after(
        &self,
        auth_token: &str,
        mut dispatched: Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError>,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if !self.owned.config_projection.snapshot().room_agent_tools {
            return dispatched;
        }
        let mut unnamed = crate::transport::runtime_tools::RuntimeToolResult {
            ok: false,
            payload: serde_json::Value::Null,
        };
        for run in self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
        {
            if let Some(agent) = run.agent_instance_id() {
                Box::pin(self.with_working_question(
                    run.session_id(),
                    agent,
                    Some(&run),
                    dispatched.as_mut().unwrap_or(&mut unnamed),
                ))
                .await;
            }
        }
        dispatched
    }

    pub async fn dispatch_authenticated_runtime_tool_call_inner(
        &self,
        auth_token: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if self.token_belongs_to_a_visitors_agent(auth_token) {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tools.call",
                message: "an agent that answers a visitor has no tools of this computer".into(),
            });
        }
        self.clear_satisfied_runtime_catalog_continuation_for_tool(auth_token, tool_name);
        if tool_name == super::kernel_restart_tool::TOOL {
            return self.kernel_restart_tool(auth_token, arguments).await;
        }
        if matches!(
            tool_name,
            "chariox.machines.options"
                | "chariox.machines.acquire"
                | "chariox.machines.status"
                | "chariox.machines.release"
                | "chariox.machines.limits"
                | "chariox.machines.set_limits"
        ) {
            return self.machine_tool(auth_token, tool_name, arguments).await;
        }
        if matches!(
            tool_name,
            "chariox.store.list" | "chariox.store.get" | "chariox.store.install"
        ) {
            return crate::runtime::store::dispatch_store_tool(
                self, auth_token, tool_name, arguments,
            )
            .await;
        }
        if tool_name == super::kernel_enrollment::ENROLL_TOOL {
            return self.kernel_enrollment_tool(auth_token, arguments).await;
        }

        for run in self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
        {
            if let Some(agent) = run.agent_instance_id() {
                self.refuse_during_completion_check(run.session_id(), agent)?;
            }
        }
        if let Some(result) =
            Box::pin(self.try_kernel_browser_tool(auth_token, tool_name, arguments.clone())).await
        {
            return result;
        }
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        if let Some(result) =
            Box::pin(self.try_app_view_tool(auth_token, tool_name, arguments.clone())).await
        {
            return result;
        }
        if ui_agent::is_ui_tool(tool_name) {
            return Box::pin(self.ui_tool(auth_token, tool_name, arguments)).await;
        }
        if matches!(
            tool_name,
            super::resource_register::RECORD
                | super::resource_register::LIST
                | super::resource_register::REVOKE
                | super::resource_register::SET_REVOKE
        ) {
            return Box::pin(self.resource_register_tool(auth_token, tool_name, arguments)).await;
        }
        if tool_name == super::agent_auth::REGISTER {
            return Box::pin(self.agent_auth_register(auth_token, arguments)).await;
        }
        if super::environment_tools::is_environment_tool(tool_name) {
            return Box::pin(self.environment_tool(auth_token, tool_name, arguments)).await;
        }
        if super::machine_files_tools::is_files_tool(tool_name) {
            return Box::pin(self.files_tool(auth_token, tool_name, arguments)).await;
        }
        if super::agent_result::is_result_tool(tool_name) {
            return Box::pin(self.agent_result_tool(auth_token, arguments)).await;
        }
        if super::file_copy_tool::is_file_copy_tool(tool_name) {
            return Box::pin(self.file_copy_tool(auth_token, arguments)).await;
        }
        if super::call_tools::is_call_tool(tool_name) {
            return Box::pin(self.call_tool(auth_token, tool_name, arguments)).await;
        }
        if super::visual::is_visual_tool(tool_name) {
            return Box::pin(self.visual_tool(auth_token, tool_name, arguments)).await;
        }
        if super::appearance_tools::is_appearance_tool(tool_name) {
            return Box::pin(self.appearance_tool(auth_token, tool_name, arguments)).await;
        }
        if tool_name == super::vault_generate::VAULT_GENERATE {
            return Box::pin(self.vault_generate(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::VAULT_CAPTURE_COMMAND {
            return Box::pin(self.vault_capture_command(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::VAULT_COPY_FOR_USE {
            return Box::pin(self.vault_copy_for_use(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::VAULT_USE_ENV {
            return Box::pin(self.vault_use_env(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::PRIVILEGED_RUN {
            return Box::pin(self.privileged_run(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::VAULT_CAPTURE_FILE {
            return Box::pin(self.vault_capture_file(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::VAULT_WRITE_FILE {
            return Box::pin(self.vault_write_file(auth_token, arguments)).await;
        }
        if tool_name == super::vault_command::VAULT_REMOVE_CAPTURE {
            return Box::pin(self.vault_remove_capture(auth_token, arguments)).await;
        }
        {
            let owned = &self.owned;
            let canonical_tool_name =
                crate::transport::runtime_tools::canonical_agent_messaging_tool_name(tool_name)
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_agent_peek_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_workspace_live_sync_tool_name(
                            tool_name,
                        )
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_extension_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_skill_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_recall_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_credential_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_slice_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_terminal_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_meta_tool_name(tool_name)
                    })
                    .or_else(|| {
                        crate::transport::runtime_tools::canonical_workflow_tool_name(tool_name)
                    })
                    .unwrap_or_else(|| tool_name.strip_prefix("chariox_").unwrap_or(tool_name));
            let provider_runs = owned
                .provider_store
                .get_runs_by_runtime_mcp_auth_token(auth_token);
            if provider_runs.is_empty() {
                return Err(DaemonError::LocalTransport {
                    operation: "dispatch_authenticated_runtime_tool_call",
                    message: "invalid runtime MCP auth token".to_string(),
                });
            }
            let _runtime_tool_call = owned.runtime_tool_call_activity.begin_named(
                canonical_tool_name,
                provider_runs.iter().map(|run| run.id().to_string()),
                owned.provider_output_deadlines.clone(),
            );
            if matches!(
                tool_name,
                crate::agent_release_notes::TOOL
                    | "chariox_whats_new"
                    | "mcp__chariox__chariox_whats_new"
            ) {
                unambiguous_runtime_tool_provider_run(&provider_runs, tool_name)?;
                if arguments.as_object().is_none_or(|args| !args.is_empty()) {
                    return Err(DaemonError::LocalTransport {
                        operation: "agent_release_notes.read",
                        message: "Read the release note with an empty arguments object.".into(),
                    });
                }
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "landing": crate::agent_release_notes::LANDING,
                        "text": crate::agent_release_notes::NOTE,
                    }),
                });
            }
            if canonical_tool_name == crate::transport::runtime_tools::PERMISSION_PROMPT_TOOL {
                let run =
                    unambiguous_runtime_tool_provider_run(&provider_runs, canonical_tool_name)?;
                return Box::pin(self.dispatch_permission_prompt_runtime_tool_call(run, arguments))
                    .await;
            }
            if let Some(name) =
                crate::transport::runtime_tools::canonical_agent_event_tool_name(tool_name)
            {
                let run = unambiguous_runtime_tool_provider_run(&provider_runs, name)?;
                // A10: a leased run's events belong to the home ledger.
                if let Some(result) = self
                    .try_dispatch_remote_meta_runtime_tool_call(run, name, arguments.clone())
                    .await?
                {
                    return Ok(result);
                }
                return self.dispatch_agent_event_tool(run, name, arguments).await;
            }
            let is_metaagent_auth_token =
                self.meta_runtime_tool_specs_enabled_for_auth_token(auth_token);
            // Apps share the current binding and operation dispatcher in every
            // agent mode. Their exact known tools are checked before the Meta
            // fixed-tool allowlist, with the same unique provider-run identity.
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            if canonical_tool_name.starts_with("app_") {
                let run =
                    unambiguous_runtime_tool_provider_run(&provider_runs, canonical_tool_name)?;
                if run
                    .remote_extension_manifest()
                    .home_proxy_tool(canonical_tool_name)
                    .is_some_and(|tool| tool.kind == crate::extension::ExtensionKind::App)
                {
                    if let Some(result) =
                        Box::pin(self.try_dispatch_remote_home_extension_runtime_tool_call(
                            run,
                            canonical_tool_name,
                            arguments.clone(),
                        ))
                        .await?
                    {
                        return Ok(result);
                    }
                }
                if let Some(result) = Box::pin(self.try_dispatch_app_runtime_tool_call(
                    run,
                    auth_token,
                    canonical_tool_name,
                    arguments.clone(),
                ))
                .await?
                {
                    return Ok(result);
                }
            }
            let is_meta_tool =
                crate::transport::runtime_tools::canonical_meta_tool_name(tool_name).is_some();
            let is_metaagent_allowed_direct_tool = is_metaagent_direct_runtime_tool_allowed(
                canonical_tool_name,
                self.slice_kernel_id().is_some()
                    || matches!(provider_runs.as_slice(), [run]
                    if room_browser_tools_available(
                        self.room_browser_slice_for_tool(run.session_id(), canonical_tool_name).is_some(),
                        run.remote_extension_manifest().room_browser_available,
                    )),
            );
            if is_metaagent_auth_token && !is_meta_tool && !is_metaagent_allowed_direct_tool {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: false,
                    payload: serde_json::json!({
                        "error": format!("runtime tool `{canonical_tool_name}` is not available to agents in Meta mode"),
                        "tool": canonical_tool_name,
                    }),
                });
            }
            if is_meta_tool {
                let (provider_run, _, _) = self.metaagent_context_for_auth_token(auth_token)?;
                if canonical_tool_name == crate::transport::runtime_tools::META_RUN_COMMAND_TOOL
                    && self
                        .remote_credential_context_for_provider_run(&provider_run)
                        .await
                        .is_some()
                {
                    if let Some(command) =
                        arguments.get("command").and_then(serde_json::Value::as_str)
                    {
                        if let Some(Ok(vault_args)) =
                            super::vault_command::vault_uses_command(command)
                        {
                            // Validate leased-worker workspace paths locally before forwarding to home.
                            super::vault_command::validate_vault_uses_for_run(
                                &provider_run,
                                &vault_args,
                            )?;
                        }
                    }
                }
                if let Some(result) = self
                    .try_dispatch_remote_meta_runtime_tool_call(
                        &provider_run,
                        canonical_tool_name,
                        arguments.clone(),
                    )
                    .await?
                {
                    return Ok(result);
                }
                return Box::pin(self.dispatch_meta_runtime_tool_call(
                    &provider_run,
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            let is_workflow_tool =
                crate::transport::runtime_tools::canonical_workflow_tool_name(tool_name).is_some();
            let provider_run = if is_workflow_tool {
                None
            } else {
                Some(unambiguous_runtime_tool_provider_run(
                    &provider_runs,
                    canonical_tool_name,
                )?)
            };
            if is_workflow_tool {
                return Box::pin(self.dispatch_authenticated_workflow_runtime_tool_call(
                    &provider_runs,
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            if matches!(
                canonical_tool_name,
                crate::transport::runtime_tools::READ_ARTIFACT_TOOL
                    | crate::transport::runtime_tools::EDIT_ARTIFACT_TOOL
                    | crate::transport::runtime_tools::APPLY_PATCH_TOOL
                    | crate::transport::runtime_tools::DELETE_ARTIFACT_TOOL
                    | crate::transport::runtime_tools::MOVE_ARTIFACT_TOOL
                    | crate::transport::runtime_tools::WRITE_ARTIFACT_TOOL
            ) {
                if let Some(result) = Box::pin(
                    self.try_dispatch_remote_workspace_live_sync_runtime_tool_call(
                        provider_run.expect("non-workflow tool should have provider run"),
                        canonical_tool_name,
                        arguments.clone(),
                    ),
                )
                .await?
                {
                    return Ok(result);
                }
                return Box::pin(self.dispatch_workspace_live_sync_runtime_tool_call(
                    provider_run.expect("non-workflow tool should have provider run"),
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            if matches!(
                canonical_tool_name,
                crate::transport::runtime_tools::OWNER_VIEW_TOOL
                    | crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL
                    | crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL
                    | crate::transport::runtime_tools::PEEK_AGENT_TOOL
                    | crate::transport::runtime_tools::READ_AGENT_ENTRY_TOOL
                    | crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL
                    | crate::transport::runtime_tools::PROMOTE_AGENT_MESSAGE_TOOL
                    | crate::transport::runtime_tools::LIST_EXTENSIONS_TOOL
                    | crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL
                    | crate::transport::runtime_tools::REGISTER_MCP_TOOL
                    | crate::transport::runtime_tools::REGISTER_ENVIRONMENT_TOOL
                    | crate::transport::runtime_tools::REGISTER_SCRIPT_PATH_TOOL
                    | crate::transport::runtime_tools::REGISTER_CONNECTOR_PATH_TOOL
                    | crate::transport::runtime_tools::REGISTER_CONNECTOR_ADAPTER_PATH_TOOL
                    | crate::transport::runtime_tools::LIST_SKILLS_TOOL
                    | crate::transport::runtime_tools::LOAD_SKILL_TOOL
                    | crate::transport::runtime_tools::MANAGE_SKILLS_TOOL
            ) {
                if let Some(result) =
                    Box::pin(self.try_dispatch_remote_capability_runtime_tool_call(
                        provider_run.expect("non-workflow tool should have provider run"),
                        canonical_tool_name,
                        arguments.clone(),
                    ))
                    .await?
                {
                    return Ok(result);
                }
                return Box::pin(self.dispatch_capability_runtime_tool_call(
                    provider_run.expect("non-workflow tool should have provider run"),
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            if crate::transport::runtime_tools::canonical_terminal_tool_name(canonical_tool_name)
                .is_some()
            {
                return self
                    .dispatch_terminal_runtime_tool_call(
                        provider_run.expect("non-workflow tool should have provider run"),
                        canonical_tool_name,
                        arguments,
                    )
                    .await;
            }
            if matches!(
                canonical_tool_name,
                crate::transport::runtime_tools::SEARCH_RECALL_TOOL
                    | crate::transport::runtime_tools::QUERY_RECALL_TOOL
            ) {
                return Box::pin(self.dispatch_recall_runtime_tool_call(
                    provider_run.expect("non-workflow tool should have provider run"),
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            if let Some(result) =
                Box::pin(self.try_dispatch_remote_home_extension_runtime_tool_call(
                    provider_run.expect("non-workflow tool should have provider run"),
                    canonical_tool_name,
                    arguments.clone(),
                ))
                .await?
            {
                return Ok(result);
            }
            if let Some(result) = Box::pin(self.try_dispatch_script_runtime_tool_call(
                provider_run.expect("non-workflow tool should have provider run"),
                canonical_tool_name,
                arguments.clone(),
            ))
            .await?
            {
                return Ok(result);
            }
            if let Some(result) = Box::pin(self.try_dispatch_connector_runtime_tool_call(
                provider_run.expect("non-workflow tool should have provider run"),
                canonical_tool_name,
                arguments.clone(),
            ))
            .await?
            {
                return Ok(result);
            }
            if matches!(
                canonical_tool_name,
                crate::transport::runtime_tools::META_SESSION_OVERVIEW_TOOL
                    | crate::transport::runtime_tools::META_SEARCH_COMMANDS_TOOL
                    | crate::transport::runtime_tools::META_LIST_COMMANDS_TOOL
                    | crate::transport::runtime_tools::META_COMMAND_DOCS_TOOL
                    | crate::transport::runtime_tools::META_SEARCH_GUIDES_TOOL
                    | crate::transport::runtime_tools::META_LIST_GUIDES_TOOL
                    | crate::transport::runtime_tools::META_READ_GUIDE_TOOL
                    | crate::transport::runtime_tools::META_RUN_COMMAND_TOOL
                    | crate::transport::runtime_tools::META_LIST_EVENTS_TOOL
                    | crate::transport::runtime_tools::META_READ_EVENT_TOOL
                    | crate::transport::runtime_tools::META_ACK_EVENT_TOOL
                    | crate::transport::runtime_tools::META_TURN_OVERVIEW_TOOL
                    | crate::transport::runtime_tools::META_TURN_BLOB_TOOL
                    | crate::transport::runtime_tools::META_SUBSCRIBE_TRACE_TOOL
                    | crate::transport::runtime_tools::META_POLL_TRACE_TOOL
                    | crate::transport::runtime_tools::META_WAIT_TRACE_TOOL
                    | crate::transport::runtime_tools::META_UNSUBSCRIBE_TRACE_TOOL
                    | crate::transport::runtime_tools::META_SUBSCRIBE_EVENTS_TOOL
                    | crate::transport::runtime_tools::META_UNSUBSCRIBE_EVENTS_TOOL
                    | crate::transport::runtime_tools::META_LIST_SUBSCRIPTIONS_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_CREATE_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_READ_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_LIST_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_UPDATE_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_DELETE_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_VALIDATE_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_APPLY_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_RUN_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_EXPORT_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_IMPORT_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL
                    | crate::transport::runtime_tools::META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL
            ) {
                if let Some(result) = Box::pin(self
                    .try_dispatch_remote_meta_runtime_tool_call(
                        provider_run.expect("non-workflow tool should have provider run"),
                        canonical_tool_name,
                        arguments.clone(),
                    ))
                    .await?
                {
                    return Ok(result);
                }
                return Box::pin(self
                    .dispatch_meta_runtime_tool_call(
                        provider_run.expect("non-workflow tool should have provider run"),
                        canonical_tool_name,
                        arguments,
                    ))
                    .await;
            }
            if is_home_credential_runtime_tool(canonical_tool_name) {
                let provider_run =
                    provider_run.expect("non-workflow tool should have provider run");
                if let Some(result) =
                    Box::pin(self.try_dispatch_remote_home_credential_runtime_tool_call(
                        provider_run,
                        canonical_tool_name,
                        arguments.clone(),
                    ))
                    .await?
                {
                    return Ok(result);
                }
                if canonical_tool_name
                    == crate::transport::runtime_tools::PASTE_SECRET_TO_COMPUTER_TOOL
                {
                    let agent_id = provider_run.agent_instance_id().ok_or_else(|| {
                        DaemonError::LocalTransport {
                            operation: "runtime_tool_paste_secret_to_computer",
                            message: "provider run is not bound to an agent".to_string(),
                        }
                    })?;
                    return Box::pin(self.dispatch_computer_secret_input_tool(
                        provider_run,
                        agent_id,
                        arguments,
                    ))
                    .await;
                }
                return Box::pin(self.dispatch_credential_runtime_tool_call(
                    provider_run,
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            if is_slice_runtime_tool(canonical_tool_name) {
                let provider_run =
                    provider_run.expect("non-workflow tool should have provider run");
                if let Some(result) =
                    Box::pin(self.try_dispatch_remote_room_browser_runtime_tool_call(
                        provider_run,
                        canonical_tool_name,
                        arguments.clone(),
                    ))
                    .await?
                {
                    return Ok(result);
                }
                ensure_leased_room_browser_context(
                    owned
                        .provider_run_projection
                        .is_leased_provider_run(provider_run.id()),
                    is_room_browser_controller_runtime_tool(canonical_tool_name),
                )?;
                return Box::pin(self.dispatch_slice_runtime_tool_call(
                    provider_run,
                    canonical_tool_name,
                    arguments,
                ))
                .await;
            }
            // Workflow tools returned above; anything left is not a runtime tool.
            Err(DaemonError::LocalTransport {
                operation: "dispatch_authenticated_runtime_tool_call",
                message: format!("unknown runtime tool `{tool_name}`"),
            })
        }
    }

    pub fn slice_tool_specs_for_provider_runs(
        &self,
        runs: &[crate::provider::RuntimeProviderRun],
    ) -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
        crate::transport::runtime_tools::slice_runtime_tool_specs()
            .into_iter()
            .filter(|spec| {
                self.slice_kernel_id().is_some()
                    || matches!(runs, [run]
                    if room_browser_tools_available(
                        self.room_browser_slice_for_tool(run.session_id(), &spec.name).is_some(),
                        run.remote_extension_manifest().room_browser_available,
                    ))
            })
            .collect()
    }

    pub fn room_browser_slice_for_tool(&self, session_id: &str, tool_name: &str) -> Option<String> {
        // Home and leased callers use the same Room controller operations,
        // including the home-owned Vault insertion path and its aliases.
        if !is_room_browser_controller_runtime_tool(tool_name) {
            return None;
        }
        self.owned
            .slice_store
            .environment_slice(session_id)
            .map(|slice| slice.id)
    }

    pub fn slice_kernel_id(&self) -> Option<String> {
        crate::slice::slice_worker_id_for_config(&self.owned.config_projection.snapshot())
    }
}

pub fn room_browser_tools_available(
    local_environment_available: bool,
    home_manifest_available: bool,
) -> bool {
    local_environment_available || home_manifest_available
}

pub fn ensure_leased_room_browser_context(
    is_leased_provider_run: bool,
    is_room_browser_tool: bool,
) -> Result<(), DaemonError> {
    if is_leased_provider_run && is_room_browser_tool {
        return Err(DaemonError::LocalTransport {
            operation: "dispatch leased Room browser runtime tool",
            message: "leased Room browser tool has no authoritative home invocation context; refusing local slice fallback".to_string(),
        });
    }
    Ok(())
}

pub fn is_home_credential_runtime_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        crate::transport::runtime_tools::LIST_CREDENTIAL_HANDLES_TOOL
            | crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL
            | crate::transport::runtime_tools::HTTP_REQUEST_WITH_CREDENTIAL_TOOL
            | crate::transport::runtime_tools::HTTP_REQUEST_TOOL
            | crate::transport::runtime_tools::SEND_SECRET_TO_TERMINAL_TOOL
            | crate::transport::runtime_tools::PASTE_SECRET_TO_COMPUTER_TOOL
            | crate::transport::runtime_tools::REQUEST_POPUP_TOOL
            | crate::transport::runtime_tools::MANAGE_CREDENTIAL_VAULT_TOOL
    )
}

pub fn is_slice_runtime_tool(tool_name: &str) -> bool {
    crate::transport::runtime_tools::canonical_slice_tool_name(tool_name).is_some()
        || tool_name == crate::transport::runtime_tools::PASTE_SECRET_TO_SLICE_TOOL
}

pub fn is_room_browser_controller_runtime_tool(tool_name: &str) -> bool {
    canonical_room_browser_runtime_tool(tool_name).is_some()
}

pub fn canonical_room_browser_runtime_tool(tool_name: &str) -> Option<&'static str> {
    use crate::transport::runtime_tools::*;
    let canonical =
        canonical_slice_tool_name(tool_name).or_else(|| canonical_credential_tool_name(tool_name));
    if matches!(
        canonical,
        Some(
            PASTE_SECRET_TO_SLICE_TOOL
                | SLICE_SCREEN_STATUS_TOOL
                | SLICE_OCR_TOOL
                | SLICE_ACCESSIBILITY_TOOL
                | SLICE_TARGET_ACTION_TOOL
                | SLICE_FIND_TEXT_TOOL
                | SLICE_BROWSER_STATUS_TOOL
                | SLICE_BROWSER_TAB_TOOL
                | SLICE_BROWSER_HISTORY_TOOL
                | SLICE_SCREENSHOT_TOOL
                | SLICE_MOUSE_TOOL
                | SLICE_KEYBOARD_TOOL
                | SLICE_CLIPBOARD_WRITE_TOOL
                | SLICE_OPEN_URL_TOOL
                | SLICE_BROWSER_CLICK_TOOL
                | SLICE_BROWSER_FILL_TOOL
                | SLICE_BROWSER_SUBMIT_TOOL
                | SLICE_BROWSER_DIALOG_TOOL
                | SLICE_BROWSER_EVENTS_TOOL
                | SLICE_BROWSER_DOWNLOADS_TOOL
                | SLICE_BROWSER_UPLOAD_TOOL
                | SLICE_BROWSER_ARTIFACT_TOOL
                | SLICE_BROWSER_PERMISSION_TOOL
                | SLICE_BROWSER_FIND_TOOL
                | SLICE_BROWSER_TEXT_TOOL
                | SLICE_BROWSER_WAIT_FOR_TEXT_TOOL
                | SLICE_BROWSER_WAIT_FOR_SELECTOR_TOOL
                | SLICE_BROWSER_WAIT_FOR_IDLE_TOOL
        )
    ) {
        canonical
    } else {
        None
    }
}

pub fn unambiguous_runtime_tool_provider_run<'a>(
    provider_runs: &'a [crate::provider::RuntimeProviderRun],
    tool_name: &str,
) -> Result<&'a crate::provider::RuntimeProviderRun, DaemonError> {
    match provider_runs {
        [provider_run] => Ok(provider_run),
        [] => Err(DaemonError::LocalTransport {
            operation: "dispatch_authenticated_runtime_tool_call",
            message: "invalid runtime MCP auth token".to_string(),
        }),
        runs => {
            let mut run_ids = runs
                .iter()
                .map(|run| run.id().to_string())
                .collect::<Vec<_>>();
            run_ids.sort();
            Err(DaemonError::LocalTransport {
                operation: "dispatch_authenticated_runtime_tool_call",
                message: format!(
                    "runtime MCP auth token is bound to multiple active provider runs ({}) while dispatching `{tool_name}`. Non-workflow runtime tools require one authoritative provider run; run /kernel health and /provider processes, then stop duplicate provider runs before retrying.",
                    run_ids.join(",")
                ),
            })
        }
    }
}

pub fn is_metaagent_direct_runtime_tool_allowed(tool_name: &str, slice_available: bool) -> bool {
    matches!(
        tool_name,
        crate::transport::runtime_tools::OWNER_VIEW_TOOL
            | crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL
            | crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL
            | crate::transport::runtime_tools::PEEK_AGENT_TOOL
            | crate::transport::runtime_tools::READ_AGENT_ENTRY_TOOL
            | crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL
            | crate::transport::runtime_tools::PROMOTE_AGENT_MESSAGE_TOOL
            | crate::transport::runtime_tools::READ_ARTIFACT_TOOL
            | crate::transport::runtime_tools::SEARCH_RECALL_TOOL
            | crate::transport::runtime_tools::QUERY_RECALL_TOOL
            | crate::transport::runtime_tools::LIST_SKILLS_TOOL
            | crate::transport::runtime_tools::LOAD_SKILL_TOOL
            | crate::transport::runtime_tools::MANAGE_SKILLS_TOOL
    ) || (slice_available
        && crate::transport::runtime_tools::canonical_slice_tool_name(tool_name).is_some())
}

impl KernelRuntimeState {
    /// A completion check judges the turn; it runs no tool and no room command, whatever its
    /// family (one gate for tool calls and both room-command paths).
    pub fn refuse_during_completion_check(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|p| p.prompt_origin() == crate::session::PromptOrigin::CompletionCheck)
        {
            return Err(crate::durable_state::agent_lifecycle::error(
                "completion_check cannot run tools",
            ));
        }
        if self
            .owned
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))?
            .iter()
            .any(|t| {
                t.state == crate::durable_state::agent_lifecycle::ExecutionState::Working
                    && crate::durable_state::agent_lifecycle::goals::is_check(t, &t.prompt_id)
            })
        {
            return Err(crate::durable_state::agent_lifecycle::error(
                "completion_check is assessment only; tools cannot run work or mint authority",
            ));
        }
        Ok(())
    }

    /// Makes a completion check the agent's active turn (the agent must have no turn running).
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_completion_check_for_test(&self, session_id: &str, agent_id: &str) {
        let session = self.owned.session_store.get_session(session_id).unwrap();
        let prompt = crate::session::PromptQueueItem::new(
            "completion-check-1",
            "test-client",
            agent_id,
            "check",
            crate::session::PromptStatus::Running,
        )
        .with_prompt_origin(crate::session::PromptOrigin::CompletionCheck);
        self.owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .unwrap();
        assert!(self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|p| p.prompt_origin() == crate::session::PromptOrigin::CompletionCheck));
    }
}

#[cfg(test)]
pub mod tests {
    #[test]
    fn every_advertised_slice_tool_uses_the_slice_dispatch_path() {
        for spec in crate::transport::runtime_tools::slice_runtime_tool_specs() {
            assert!(
                super::is_slice_runtime_tool(&spec.name),
                "advertised slice tool {} must use slice dispatch",
                spec.name
            );
        }
    }

    #[test]
    fn browser_secret_paste_uses_slice_dispatch_and_computer_secret_uses_home_authority() {
        assert!(super::is_slice_runtime_tool(
            crate::transport::runtime_tools::PASTE_SECRET_TO_SLICE_TOOL
        ));
        assert!(!super::is_slice_runtime_tool(
            crate::transport::runtime_tools::PASTE_SECRET_TO_COMPUTER_TOOL
        ));
        assert!(super::is_home_credential_runtime_tool(
            crate::transport::runtime_tools::PASTE_SECRET_TO_COMPUTER_TOOL
        ));
    }

    #[test]
    fn worker_room_browser_forwarding_has_one_explicit_tool_allowlist() {
        use crate::transport::runtime_tools::*;
        for tool_name in [
            SLICE_SCREEN_STATUS_TOOL,
            SLICE_SCREENSHOT_TOOL,
            SLICE_OCR_TOOL,
            SLICE_FIND_TEXT_TOOL,
            SLICE_MOUSE_TOOL,
            SLICE_KEYBOARD_TOOL,
            SLICE_CLIPBOARD_WRITE_TOOL,
            SLICE_BROWSER_STATUS_TOOL,
            SLICE_BROWSER_TAB_TOOL,
            SLICE_BROWSER_HISTORY_TOOL,
            SLICE_OPEN_URL_TOOL,
            SLICE_BROWSER_CLICK_TOOL,
            SLICE_BROWSER_FILL_TOOL,
            SLICE_BROWSER_SUBMIT_TOOL,
            SLICE_BROWSER_DIALOG_TOOL,
            SLICE_BROWSER_EVENTS_TOOL,
            SLICE_BROWSER_DOWNLOADS_TOOL,
            SLICE_BROWSER_UPLOAD_TOOL,
            SLICE_BROWSER_PERMISSION_TOOL,
            SLICE_BROWSER_FIND_TOOL,
            SLICE_BROWSER_TEXT_TOOL,
            SLICE_BROWSER_WAIT_FOR_TEXT_TOOL,
            SLICE_BROWSER_WAIT_FOR_SELECTOR_TOOL,
            SLICE_BROWSER_WAIT_FOR_IDLE_TOOL,
        ] {
            assert!(super::is_room_browser_controller_runtime_tool(tool_name));
        }
        assert!(super::is_room_browser_controller_runtime_tool(
            PASTE_SECRET_TO_SLICE_TOOL
        ));
        assert!(!super::is_room_browser_controller_runtime_tool(
            PASTE_SECRET_TO_COMPUTER_TOOL
        ));
    }

    #[test]
    fn browser_secret_aliases_use_the_home_room_route_without_admitting_other_credentials() {
        use crate::transport::runtime_tools::*;
        for name in [
            PASTE_SECRET_TO_SLICE_TOOL,
            PASTE_SECRET_TO_SLICE_TOOL_ALIAS,
            "mcp__chariox__paste_secret_to_slice",
            "chariox_paste_secret_to_slice",
        ] {
            assert_eq!(
                super::canonical_room_browser_runtime_tool(name),
                Some(PASTE_SECRET_TO_SLICE_TOOL)
            );
        }
        for name in [
            REQUEST_CREDENTIAL_SECRET_TOOL,
            MANAGE_CREDENTIAL_VAULT_TOOL,
            PASTE_SECRET_TO_COMPUTER_TOOL,
            "bash",
        ] {
            assert_eq!(super::canonical_room_browser_runtime_tool(name), None);
        }
    }

    #[test]
    fn room_browser_tools_are_not_advertised_without_environment_or_home_capability() {
        let manifest = crate::extension::RemoteExtensionManifest::default();
        let available = super::room_browser_tools_available(false, manifest.room_browser_available);
        let advertised = crate::transport::runtime_tools::slice_runtime_tool_specs()
            .into_iter()
            .filter(|_| available)
            .collect::<Vec<_>>();

        assert!(advertised.is_empty());
        assert!(!super::room_browser_tools_available(false, false));
        assert!(super::room_browser_tools_available(true, false));
        assert!(super::room_browser_tools_available(false, true));
    }

    #[test]
    fn leased_room_browser_missing_context_fails_closed_before_local_fallback() {
        let error = super::ensure_leased_room_browser_context(true, true)
            .expect_err("missing home context must reject the local fallback");

        assert!(error.to_string().contains("refusing local slice fallback"));
        assert!(super::ensure_leased_room_browser_context(false, true).is_ok());
        assert!(super::ensure_leased_room_browser_context(true, false).is_ok());
    }
}
