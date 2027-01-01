// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;

use super::capability_registry::{
    connector_registry, environment_registry_for_workspace, mcp_registry_for_workspace,
    script_registry_for_workspace,
};

impl KernelRuntimeState {
    pub async fn handle_request_extension_runtime_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        session_id: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let args = serde_json::from_value::<crate::transport::runtime_tools::RequestExtensionArgs>(
            arguments,
        )
        .map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_tool_request_extension",
            message: format!("invalid tool arguments: {error}"),
        })?;
        if agent.remote_execution().is_some() && agent.owner_user_id() != session.owner_user_id() {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: false,
                payload: serde_json::json!({
                    "error": "home-owned extensions for collaborator remote agents must be granted by the home session owner",
                    "agent_ref": agent.agent_ref(),
                    "kind": args.kind,
                    "name": args.name,
                    "authority": "home",
                    "owner_user_id": session.owner_user_id(),
                }),
            });
        }

        let bound_app = args.kind == crate::extension::ExtensionKind::App
            && self
                .owned
                .agent_store
                .get_agent(agent.id())?
                .has_extension_grant(crate::extension::ExtensionKind::App, &args.name);
        if !bound_app {
            self.refuse_attaching_for_a_guest(agent)?;
        }

        let mcp_registry = mcp_registry_for_workspace(session.workspace_id());
        let mut immediate_app_tools: Option<Vec<crate::transport::runtime_tools::RuntimeToolSpec>> =
            None;
        let (agent, effective_when, requires_provider_restart) = match args.kind.as_str() {
            "app" => {
                let grant = crate::extension::ExtensionGrant {
                    kind: crate::extension::ExtensionKind::App,
                    name: args.name.clone(),
                    environment: args.environment.clone(),
                    credential: args.credential.clone(),
                    max_safety: args.allow.clone(),
                };
                grant.validate_app_binding()?;
                if self.room_agent_tools_enabled() && self.slice_kernel_id().is_some() {
                    return Err(crate::runtime::room_tool_admission::denied(
                        "leased agents use their Room Browser/Computer route",
                    ));
                }

                // Nothing to change for an App already bound to this agent: no
                // grant, no provider reload and no resumed request. Arming the
                // reload again replayed the request after each reload, so an
                // agent asked to bind the App asked again, in a loop.
                if bound_app {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({
                            "granted": true,
                            "kind": "app",
                            "name": args.name,
                            "agent_ref": agent.agent_ref(),
                            "effective": "already_bound",
                            "requires_provider_restart": false,
                            "note": "This App is already bound to you. Nothing changed and no reload follows. Its tools are listed while the App can start; a catalog refresh from an earlier binding change applies after the current turn.",
                        }),
                    });
                }
                let permit = match self
                    .authorize_agent_app_binding(session_id, agent.id(), agent.id(), &args.name)
                    .await?
                {
                    crate::runtime::state::AppBindingApproval::Approved(permit) => *permit,
                    crate::runtime::state::AppBindingApproval::Denied => {
                        return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: false,
                            payload: serde_json::json!({
                                "granted": false, "kind": "app", "name": args.name,
                                "reason": {"kind": "permission_denied", "message": "The App binding was not approved."}
                            }),
                        });
                    }
                    crate::runtime::state::AppBindingApproval::TimedOut => {
                        return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: false,
                            payload: serde_json::json!({
                                "granted": false, "kind": "app", "name": args.name,
                                "reason": {"kind": "timed_out", "message": "The App binding approval timed out before the owner answered."}
                            }),
                        });
                    }
                };
                let previous_catalog = self.runtime_catalog_signature_for_agent(agent);
                let run_token = self
                    .owned
                    .provider_store
                    .get_run_for_agent(agent.session_id(), agent.id())
                    .and_then(|run| run.runtime_mcp_auth_token().map(str::to_owned));
                let previous_listed_names: std::collections::BTreeSet<String> = run_token
                    .as_deref()
                    .map(|token| {
                        self.runtime_tool_catalog_for_current_grants(token)
                            .0
                            .into_iter()
                            .map(|spec| spec.name)
                            .collect()
                    })
                    .unwrap_or_default();
                let granted_agent = self
                    .grant_agent_app_for_tool(
                        agent.id(),
                        grant,
                        agent.owner_user_id(),
                        Some(permit),
                    )
                    .await?;
                // Listed when it runs or may start on demand (the grant seeded it).
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                let active = {
                    let control = self.app_control();
                    let owner = granted_agent.owner_user_id();
                    control.active_app_lease(owner, &args.name).is_some()
                        || control.is_app_dormant(owner, &args.name)
                };
                #[cfg(not(any(
                    target_os = "macos",
                    all(target_os = "linux", target_env = "gnu")
                )))]
                let active = false;
                if active {
                    if self.agent_can_use_app_tools_immediately(&granted_agent) {
                        let requested_installation = args.name.as_str();
                        let mut added: Vec<_> = run_token
                            .as_deref()
                            .map(|token| {
                                self.runtime_tool_catalog_for_current_grants(token)
                                    .0
                                    .into_iter()
                                    .filter(|spec| {
                                        !previous_listed_names.contains(&spec.name)
                                            || chariox_app_runtime::app_catalog::is_installation_tool_name(
                                                &spec.name,
                                                requested_installation,
                                            )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        added.sort_by(|a, b| a.name.cmp(&b.name));
                        immediate_app_tools = Some(added);
                        (granted_agent, "now", false)
                    } else {
                        let previous = self
                            .owned
                            .session_store
                            .get_session(session_id)
                            .ok()
                            .and_then(|session| {
                                self.owned
                                    .prompt_state_owner
                                    .active_prompt_for_agent(&session, granted_agent.id())
                                    .map(|prompt| prompt.prompt().to_owned())
                            })
                            .unwrap_or_default();
                        let added_tools =
                            crate::runtime::state::provider_mcp_continuation_runtime::added_runtime_catalog_tools(
                                &previous_catalog,
                                &self.runtime_catalog_signature_for_agent(&granted_agent),
                            );
                        // Upfront runs without `chariox.tools.find` cache their tool list
                        // until the shared runtime MCP refreshes after the turn.
                        self.remember_pending_runtime_tools_continuation_with_tools(
                            session_id,
                            granted_agent.id(),
                            &previous,
                            added_tools,
                        );
                        (granted_agent, "after_provider_reload", true)
                    }
                } else {
                    (granted_agent, "binding_saved", false)
                }
            }
            "mcp" => {
                if mcp_registry.get(&args.name)?.is_none() {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({
                            "error": format!("MCP `{}` is not installed", args.name),
                            "kind": "mcp",
                            "name": args.name,
                        }),
                    });
                }
                let granted_agent = self
                    .grant_agent_mcp(agent.id(), args.name.clone(), agent.owner_user_id())
                    .await?;
                let previous_prompt = self
                    .owned
                    .session_store
                    .get_session(session_id)
                    .ok()
                    .and_then(|session| {
                        self.owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, granted_agent.id())
                            .map(|prompt| prompt.prompt().to_string())
                    })
                    .unwrap_or_default();
                self.remember_pending_mcp_continuation(
                    session_id,
                    granted_agent.id(),
                    &args.name,
                    &previous_prompt,
                );
                (granted_agent, "after_provider_reload", true)
            }
            "script" => {
                let environment =
                    args.environment
                        .clone()
                        .ok_or_else(|| DaemonError::LocalTransport {
                            operation: "runtime_tool_request_extension",
                            message: "script extension requests require environment".to_string(),
                        })?;
                let script_registry = script_registry_for_workspace(session.workspace_id());
                if script_registry.get(&args.name)?.is_none() {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({
                            "error": format!("script `{}` is not registered", args.name),
                            "kind": "script",
                            "name": args.name,
                        }),
                    });
                }
                let environment_registry =
                    environment_registry_for_workspace(session.workspace_id());
                if environment_registry.get(&environment)?.is_none() {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({
                            "error": format!("environment `{environment}` is not registered"),
                            "kind": "script",
                            "name": args.name,
                            "environment": environment,
                        }),
                    });
                }
                let granted_agent = self
                    .grant_agent_extension(
                        agent.id(),
                        crate::extension::ExtensionGrant::script(args.name.clone(), environment),
                        agent.owner_user_id(),
                    )
                    .await?;
                {
                    let (effective, restart) = self.runtime_catalog_grant_effect(
                        &granted_agent,
                        agent.has_extension_grant(
                            crate::extension::ExtensionKind::Script,
                            &args.name,
                        ),
                    );
                    (granted_agent, effective, restart)
                }
            }
            "connector" => {
                let connector_registry = connector_registry()?;
                if connector_registry.get(&args.name)?.is_none() {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({
                            "error": format!("connector `{}` is not registered", args.name),
                            "kind": "connector",
                            "name": args.name,
                        }),
                    });
                }
                let max_safety = crate::connector::ConnectorSafety::parse(args.allow.as_deref())?;
                if let Some(credential) = args.credential.as_deref() {
                    crate::runtime::capability_registry::ensure_credential_exists(credential)?;
                }
                let granted_agent = self
                    .grant_agent_extension(
                        agent.id(),
                        crate::extension::ExtensionGrant::connector(
                            args.name.clone(),
                            args.credential.clone(),
                            max_safety.as_str(),
                        ),
                        agent.owner_user_id(),
                    )
                    .await?;
                {
                    let (effective, restart) = self.runtime_catalog_grant_effect(
                        &granted_agent,
                        agent.has_extension_grant(
                            crate::extension::ExtensionKind::Connector,
                            &args.name,
                        ),
                    );
                    (granted_agent, effective, restart)
                }
            }
            _ => {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: false,
                    payload: serde_json::json!({
                        "error": "kind must be one of: mcp, script, connector, app"
                    }),
                });
            }
        };

        let mut payload = serde_json::json!({
            "granted": true,
            "kind": args.kind,
            "name": args.name,
            "agent_ref": agent.agent_ref(),
            "effective": effective_when,
            "requires_provider_restart": requires_provider_restart,
            "note": match effective_when {
                "binding_saved" => "The App binding is saved. The App is stopped or cannot start, so its tools are not listed; they appear once it can start again.",
                "after_provider_reload" => "Chariox will reload this provider conversation after the current turn and send an automatic continuation prompt once the MCP is available.",
                "next_provider_launch" => "MCP grants are rendered into provider-native MCP config when the provider run launches; restart/relaunch the agent provider run before using this MCP.",
                "now" => "The extension grant is persisted and available immediately in this turn.",
                _ => "The extension grant is persisted."
            }
        });
        if args.kind == crate::extension::ExtensionKind::App {
            if let Some(tools) = immediate_app_tools {
                let find_tool = if agent.provider() == "antigravity" {
                    "chariox_tools_find"
                } else {
                    "chariox.tools.find"
                };
                payload["tools_available"] = serde_json::json!(true);
                payload["tools"] = serde_json::json!(tools
                    .into_iter()
                    .map(|tool| serde_json::json!({
                        "name": tool.name,
                        "description": tool.description,
                        "input_schema": tool.input_schema,
                    }))
                    .collect::<Vec<_>>());
                payload["call_in_this_turn"] = serde_json::json!(format!(
                    "Use `{find_tool}` with `call: {{ name, arguments }}` (or `names: [...]`) to call these App tools immediately in this turn."
                ));
                payload["note"] = serde_json::json!(format!(
                    "The App is bound and its tools are available immediately in this turn without reloading. Call them now via `{find_tool}`. The App's current binding and permissions are checked again on every call."
                ));
            } else {
                payload["tools_available"] = serde_json::json!(false);
                if requires_provider_restart {
                    payload["note"] = serde_json::json!("Chariox will refresh its shared runtime tool catalog after this turn and resume the request. The App's current binding and permissions are checked again on every call.");
                }
            }
        }
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }
}
