// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::time::Duration;

use super::local_mcp_call_audit;
use super::*;

/// How long the worker waits for the home's answer. An App call may first wait there for the
/// person's answer to a card, and only then runs.
fn home_answer_wait(request: Duration, tool: &crate::extension::RemoteExtensionTool) -> Duration {
    let person = if tool.kind == crate::extension::ExtensionKind::App {
        request.saturating_add(Duration::from_secs(
            crate::runtime::client_app_view_confirm::CONFIRMATION_TIMEOUT_SEC,
        ))
    } else {
        request
    };
    person.max(Duration::from_secs(
        tool.timeout_sec.unwrap_or(0).saturating_add(5),
    ))
}

impl KernelRuntimeState {
    pub(super) async fn try_dispatch_remote_home_extension_runtime_tool_call(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<Option<crate::transport::runtime_tools::RuntimeToolResult>, DaemonError> {
        let Some(tool) = provider_run
            .remote_extension_manifest()
            .home_proxy_tool(tool_name)
            .filter(|tool| {
                matches!(
                    tool.kind,
                    crate::extension::ExtensionKind::Script
                        | crate::extension::ExtensionKind::Connector
                        | crate::extension::ExtensionKind::App
                )
            })
            .cloned()
        else {
            return Ok(None);
        };
        let context = self
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .leased_extension_invocation_context_for_provider_run(provider_run.id())
            })
            .await
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "remote extension proxy",
                message: "provider run is not attached to a remote execution lease".to_string(),
            })?;
        let home_kernel_id = context.home_kernel_id.clone();
        let metadata = crate::extension::RemoteExtensionInvocationMetadata::new(
            provider_run.id(),
            tool_name,
            None,
        );
        let relay_config = self.with_app_side_effect(|app| app.config().clone()).await;
        self.register_remote_home_extension_invocation(&context, &metadata)
            .await;
        let response = self
            .send_worker_home_runtime_request(
                &relay_config,
                &home_kernel_id,
                RelayPeerRequest::InvokeHomeExtensionTool {
                    context: context.clone(),
                    metadata: metadata.clone(),
                    tool: tool.clone(),
                    arguments: arguments.clone(),
                },
                home_answer_wait(
                    Duration::from_millis(relay_config.relay_request_timeout_ms),
                    &tool,
                ),
            )
            .await;
        self.unregister_remote_home_extension_invocation(&context, &metadata)
            .await;
        let response = response?;
        match response {
            RelayPeerResponse::HomeExtensionToolHandled { result } => Ok(Some(result)),
            other => Err(DaemonError::LocalTransport {
                operation: "remote extension proxy",
                message: format!("unexpected home extension response: {other:?}"),
            }),
        }
    }

    pub(crate) async fn dispatch_authenticated_mcp_proxy_call(
        &self,
        provider_run_projection: &crate::runtime::projection::ProviderRunProjectionStore,
        auth_token: &str,
        name: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        crate::mcp::validate_registry_name(name, "mcp name")?;
        let run = crate::runtime::runtime_mcp_proxy_dispatcher::unambiguous_mcp_proxy_provider_run(
            provider_run_projection,
            auth_token,
            name,
        )?;
        if let Some(agent_id) = run.agent_instance_id() {
            self.hold_mcp_proxy_until_unlocked(run.session_id(), agent_id, &payload)
                .await?;
        }
        if let Some(tool) = run
            .remote_extension_manifest()
            .home_proxy_tool(name)
            .filter(|tool| tool.kind == crate::extension::ExtensionKind::Mcp)
            .cloned()
        {
            let response = self
                .dispatch_remote_home_mcp_proxy_call(&run, name, tool, payload)
                .await
                .map_err(|error| {
                    self.owned
                        .room_secret_observations
                        .scrub_error(run.session_id(), error)
                })?;
            return self
                .owned
                .room_secret_observations
                .scrub(run.session_id(), response);
        }
        let tool_call = local_mcp_call_audit::mcp_tool_call_name(&payload);
        let outcome = if run.mcp_servers().iter().any(|server| {
            server.name == name
                && matches!(
                    &server.transport,
                    crate::mcp::CharioxMcpTransportConfig::StreamableHttp { url, .. }
                        if url == "http://127.0.0.1/mcp"
                )
        }) {
            Err(DaemonError::LocalTransport {
                operation: "remote MCP proxy",
                message: format!("home-proxy MCP `{name}` is no longer granted"),
            })
        } else {
            let project_environment = self.project_mcp_environment(&run, name);
            crate::runtime::runtime_mcp_proxy_dispatcher::dispatch_authenticated_mcp_proxy_call(
                provider_run_projection,
                auth_token,
                name,
                payload,
                project_environment,
            )
            .await
        };
        // Recorded before scrubbing, which can replace the error that tells a denial apart.
        if let Some(tool) = tool_call {
            self.record_local_mcp_tool_call(&run, name, &tool, &outcome);
        }
        let response = outcome.map_err(|error| {
            self.owned
                .room_secret_observations
                .scrub_error(run.session_id(), error)
        })?;
        self.owned
            .room_secret_observations
            .scrub(run.session_id(), response)
    }

    async fn dispatch_remote_home_mcp_proxy_call(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        name: &str,
        tool: crate::extension::RemoteExtensionTool,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let context = self
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .leased_extension_invocation_context_for_provider_run(provider_run.id())
            })
            .await
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "remote MCP proxy",
                message: "provider run is not attached to a remote execution lease".to_string(),
            })?;
        let home_kernel_id = context.home_kernel_id.clone();
        let provider_tool_call_id = payload.get("id").and_then(|value| match value {
            serde_json::Value::String(value) => Some(value.clone()),
            serde_json::Value::Number(value) => Some(value.to_string()),
            _ => None,
        });
        let metadata = crate::extension::RemoteExtensionInvocationMetadata::new(
            provider_run.id(),
            name,
            provider_tool_call_id,
        );
        let relay_config = self.with_app_side_effect(|app| app.config().clone()).await;
        self.register_remote_home_extension_invocation(&context, &metadata)
            .await;
        let response = self
            .send_worker_home_runtime_request(
                &relay_config,
                &home_kernel_id,
                RelayPeerRequest::InvokeHomeMcpProxy {
                    context: context.clone(),
                    metadata: metadata.clone(),
                    name: name.to_string(),
                    tool,
                    payload: payload.clone(),
                },
                Duration::from_millis(relay_config.relay_request_timeout_ms),
            )
            .await;
        self.unregister_remote_home_extension_invocation(&context, &metadata)
            .await;
        let response = response?;
        match response {
            RelayPeerResponse::HomeMcpProxyHandled { response } => Ok(response),
            other => Err(DaemonError::LocalTransport {
                operation: "remote MCP proxy",
                message: format!("unexpected home MCP proxy response: {other:?}"),
            }),
        }
    }

    async fn register_remote_home_extension_invocation(
        &self,
        context: &crate::transport::relay_peer::RemoteExtensionInvocationContext,
        metadata: &crate::extension::RemoteExtensionInvocationMetadata,
    ) {
        self.owned
            .remote_home_extension_inflight
            .lock()
            .await
            .entry(context.leased_agent_id.clone())
            .or_default()
            .push(
                crate::runtime::state::RemoteHomeExtensionInflightInvocation {
                    context: context.clone(),
                    metadata: metadata.clone(),
                },
            );
    }

    async fn unregister_remote_home_extension_invocation(
        &self,
        context: &crate::transport::relay_peer::RemoteExtensionInvocationContext,
        metadata: &crate::extension::RemoteExtensionInvocationMetadata,
    ) {
        let mut inflight = self.owned.remote_home_extension_inflight.lock().await;
        let Some(entries) = inflight.get_mut(&context.leased_agent_id) else {
            return;
        };
        entries.retain(|entry| entry.metadata.invocation_id != metadata.invocation_id);
        if entries.is_empty() {
            inflight.remove(&context.leased_agent_id);
        }
    }

    pub(crate) async fn cancel_remote_home_extension_invocations_for_leased_agent(
        &self,
        leased_agent_id: &str,
    ) {
        let entries = self
            .owned
            .remote_home_extension_inflight
            .lock()
            .await
            .remove(leased_agent_id)
            .unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let relay_config = self.with_app_side_effect(|app| app.config().clone()).await;
        for entry in entries {
            let home_kernel_id = entry.context.home_kernel_id.clone();
            let _ = self
                .send_worker_home_runtime_request(
                    &relay_config,
                    &home_kernel_id,
                    RelayPeerRequest::CancelHomeExtensionInvocation {
                        context: entry.context,
                        metadata: entry.metadata,
                    },
                    Duration::from_millis(relay_config.relay_request_timeout_ms),
                )
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_call_outlasts_the_persons_time_to_answer() {
        let request = Duration::from_secs(60);
        let mut tool: crate::extension::RemoteExtensionTool = serde_json::from_value(
            serde_json::json!({"kind": "app", "name": "mail", "tool_name": "mail_send", "description": "", "authority": "home", "definition_origin": "home", "execution_location": "home"}),
        )
        .unwrap();
        assert!(home_answer_wait(request, &tool) >= Duration::from_secs(300 + 30));
        tool.kind = crate::extension::ExtensionKind::Script;
        assert_eq!(home_answer_wait(request, &tool), request);
        tool.timeout_sec = Some(120);
        assert_eq!(home_answer_wait(request, &tool), Duration::from_secs(125));
    }
}
