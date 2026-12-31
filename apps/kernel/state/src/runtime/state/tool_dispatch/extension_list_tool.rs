// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;

use super::capability_registry::{
    connector_registry, mcp_registry_for_workspace, script_registry_for_workspace,
};

impl KernelRuntimeState {
    pub fn handle_list_extensions_runtime_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let args = serde_json::from_value::<crate::transport::runtime_tools::ListExtensionsArgs>(
            arguments,
        )
        .map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_tool_list_extensions",
            message: format!("invalid tool arguments: {error}"),
        })?;
        let kind = args
            .kind
            .as_ref()
            .map(|kind| kind.as_str())
            .unwrap_or("all");
        let remote_home_proxy = agent.remote_execution().is_some();
        let active_execution_location = if remote_home_proxy { "home" } else { "worker" };
        let active_definition_origin = if remote_home_proxy { "home" } else { "worker" };
        if !matches!(kind, "all" | "mcp" | "script" | "connector" | "app") {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: false,
                payload: serde_json::json!({
                    "error": "kind must be one of: all, mcp, script, connector, app"
                }),
            });
        }
        if args.apps_cursor.is_some() && !matches!(kind, "all" | "app") {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tool_list_extensions",
                message: "apps_cursor requires kind app or all".into(),
            });
        }

        let mcp_registry = mcp_registry_for_workspace(session.workspace_id());
        let mcps = if matches!(kind, "all" | "mcp") {
            mcp_registry
                .list()?
                .into_iter()
                .map(|mcp| {
                    let granted =
                        agent.has_extension_grant(crate::extension::ExtensionKind::Mcp, &mcp.name);
                    serde_json::json!({
                        "kind": "mcp",
                        "name": mcp.name,
                        "enabled": mcp.enabled,
                        "required": mcp.required,
                        "granted": granted,
                        "authority": if remote_home_proxy { "home" } else { "worker" },
                        "definition_origin": active_definition_origin,
                        "execution_location": active_execution_location,
                        "effective_when_requested": "after_provider_reload",
                        "ready_state": if granted { "granted" } else { "available" }
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let script_registry = script_registry_for_workspace(session.workspace_id());
        let scripts = if matches!(kind, "all" | "script") {
            script_registry
                .list()?
                .into_iter()
                .map(|script| {
                    let granted = agent
                        .has_extension_grant(crate::extension::ExtensionKind::Script, &script.name);
                    serde_json::json!({
                        "kind": "script",
                        "name": script.name,
                        "description": script.description,
                        "runtime": script.runtime,
                        "definition_hash": script.definition_hash,
                        "granted": granted,
                        "authority": if remote_home_proxy { "home" } else { "worker" },
                        "definition_origin": active_definition_origin,
                        "execution_location": active_execution_location,
                        "effective_when_requested": self.runtime_catalog_grant_effect(agent, granted).0,
                        "ready_state": if granted { "ready" } else { "available" }
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let connector_registry = connector_registry()?;
        let connectors = if matches!(kind, "all" | "connector") {
            connector_registry
                .list()?
                .into_iter()
                .map(|connector| {
                    let grant = agent
                        .connector_grants()
                        .into_iter()
                        .find(|grant| grant.name == connector.name);
                    let max_safety = grant
                        .as_ref()
                        .and_then(|grant| {
                            crate::connector::ConnectorSafety::parse(grant.max_safety.as_deref())
                                .ok()
                        })
                        .unwrap_or(crate::connector::ConnectorSafety::Read);
                    let operations = connector
                        .operations
                        .iter()
                        .filter(|operation| operation.safety <= max_safety)
                        .map(|operation| {
                            serde_json::json!({
                                "name": operation.name,
                                "tool_name": crate::connector::connector_tool_name(&connector.name, &operation.name),
                                "description": operation.description,
                                "safety": operation.safety.as_str()
                            })
                        })
                        .collect::<Vec<_>>();
                    serde_json::json!({
                        "kind": "connector",
                        "name": connector.name,
                        "description": connector.description,
                        "adapter": connector.adapter,
                        "granted": grant.is_some(),
                        "authority": if remote_home_proxy { "home" } else { "worker" },
                        "definition_origin": active_definition_origin,
                        "execution_location": active_execution_location,
                        "max_safety": grant.as_ref().and_then(|grant| grant.max_safety.clone()).unwrap_or_else(|| "read".to_string()),
                        "operations": operations,
                        "effective_when_requested": self.runtime_catalog_grant_effect(agent, grant.is_some()).0,
                        "ready_state": if grant.is_some() { "ready" } else { "available" }
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let (apps, apps_next_cursor) = if matches!(kind, "all" | "app") {
            let page = self
                .owned
                .durable_state_store
                .list_app_installations(agent.owner_user_id(), args.apps_cursor.as_deref(), 100)
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime_tool_list_extensions",
                    message: "App installation inventory is unavailable".into(),
                })?;
            // An App whose worker runs or may start on demand is listed once
            // bound (a call starts it); a user stop or a failed generation is
            // not. The start gate answers that without loading the release.
            let control = self.app_control();
            let store = &self.owned.durable_state_store;
            let owner = agent.owner_user_id();
            let immediate = self.agent_can_use_app_tools_immediately(agent);
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            let include_installed = self.assistant_uses_person_apps(agent);
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            let switched_off = control.switched_off_notes(agent, include_installed);
            let apps = page
                .installations
                .into_iter()
                .filter(|installation| installation.visible_in_room(Some(agent.session_id())))
                .map(|installation| {
                    let id = installation.installation_id.as_str();
                    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                    let granted = self.agent_can_use_app(agent, id);
                    #[cfg(not(any(
                        target_os = "macos",
                        all(target_os = "linux", target_env = "gnu")
                    )))]
                    let granted =
                        agent.has_extension_grant(crate::extension::ExtensionKind::App, id);
                    let active = installation.active.is_some();
                    let start_gate = store.app_worker_start_gate(owner, id);
                    let listed = control.active_app_lease(owner, id).is_some()
                        || control.is_app_dormant(owner, id)
                        || matches!(
                            start_gate,
                            Ok(crate::durable_state::app_worker_lifecycle::StartGate::Allowed)
                        );
                    let (ready_state, effective) =
                        app_readiness(active, granted, listed, immediate);
                    let mut entry = serde_json::json!({
                        "kind": "app", "name": id,
                        "app_id": installation.app_id,
                        "granted": granted,
                        "active_release": active,
                        "tools_available": granted && listed,
                        "ready_state": ready_state,
                        "effective_when_requested": effective
                    });
                    if matches!(
                        start_gate,
                        Ok(crate::durable_state::app_worker_lifecycle::StartGate::UserStopped)
                    ) {
                        entry["note"] = serde_json::json!(
                            "Turned off by the person. They can turn it on in Settings > Apps."
                        );
                    }
                    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                    {
                        let off_notes: Vec<&str> = switched_off
                            .iter()
                            .filter(|note| note.installation_id == id && note.group_name.is_some())
                            .map(|note| note.message.as_str())
                            .collect();
                        if !off_notes.is_empty() {
                            entry["turned_off"] = serde_json::json!(off_notes);
                        }
                    }
                    entry
                })
                .collect::<Vec<_>>();
            (apps, page.next_cursor)
        } else {
            (Vec::new(), None)
        };

        let builtin_apps_missing = matches!(kind, "all" | "app")
            .then(|| {
                self.app_control()
                    .builtin_apps_missing(agent.owner_user_id())
            })
            .flatten();

        Ok(crate::transport::runtime_tools::RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "agent_ref": agent.agent_ref(),
                "extensions": {
                    "mcps": mcps,
                    "scripts": scripts,
                    "connectors": connectors,
                    "apps": apps,
                    "apps_next_cursor": apps_next_cursor,
                    "builtin_apps_missing": builtin_apps_missing
                }
            }),
        })
    }
}

/// An App's readiness for this agent, and when a request for it takes effect
/// (as `request_extension` answers it). `listed`: it runs or may start on
/// demand, so its tools are in the agent's catalog once bound. `immediate`:
/// this run reaches newly bound App tools in the same turn via `chariox.tools.find`.
fn app_readiness(
    active: bool,
    granted: bool,
    listed: bool,
    immediate: bool,
) -> (&'static str, &'static str) {
    match (active, granted, listed) {
        (false, _, _) => ("unavailable", "unavailable"),
        (true, true, true) => ("ready", "now"),
        (true, true, false) => ("stopped", "binding_saved"),
        (true, false, true) => (
            "available",
            if immediate {
                "now"
            } else {
                "after_provider_reload"
            },
        ),
        (true, false, false) => ("stopped", "binding_saved"),
    }
}

#[cfg(test)]
mod app_readiness_tests {
    #[test]
    fn app_readiness_matches_what_a_request_answers() {
        use super::app_readiness;
        assert_eq!(
            app_readiness(false, true, true, true),
            ("unavailable", "unavailable")
        );
        assert_eq!(app_readiness(true, true, true, true), ("ready", "now"));
        assert_eq!(
            app_readiness(true, true, false, true),
            ("stopped", "binding_saved")
        );
        assert_eq!(app_readiness(true, false, true, true), ("available", "now"));
        assert_eq!(
            app_readiness(true, false, true, false),
            ("available", "after_provider_reload")
        );
        // Unbound but stopped by the user or failed: a request only saves it.
        assert_eq!(
            app_readiness(true, false, false, true),
            ("stopped", "binding_saved")
        );
    }
}
