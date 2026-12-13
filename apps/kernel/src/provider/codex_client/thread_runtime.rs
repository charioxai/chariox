use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel, ProviderWriteAccessMode};

use super::mcp_config::{
    append_codex_mcp_overrides, append_runtime_mcp_overrides,
    codex_provider_facing_mcp_proxy_configs,
};
use super::permission::managed_codex_permission_policy;
use super::permission::CodexPermissionPolicy;
use super::{CodexClient, CodexNotification, CodexSocket};

#[derive(Debug, Clone, Deserialize)]
pub struct CodexThreadStartResponse {
    #[serde(default)]
    pub cwd: Option<std::path::PathBuf>,
    pub thread: CodexThread,
    pub model: String,
    #[serde(rename = "reasoningEffort", default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CodexThread {
    pub id: String,
    #[serde(default)]
    pub path: Option<std::path::PathBuf>,
}

impl CodexClient {
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing thread_start operation signature and explicit context arguments"
    )]
    pub fn thread_start(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        cwd: Option<&str>,
        model: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        developer_instructions: Option<&str>,
    ) -> Result<CodexThreadStartResponse, DaemonError> {
        let params = self.thread_start_params(
            cwd,
            model,
            write_access_mode,
            execution_mode,
            permission_level,
            developer_instructions,
        )?;
        self.send_request(socket, next_request_id, "thread/start", params)
    }

    pub(super) fn thread_start_params(
        &self,
        cwd: Option<&str>,
        model: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        developer_instructions: Option<&str>,
    ) -> Result<Value, DaemonError> {
        let policy = managed_codex_permission_policy(
            write_access_mode,
            execution_mode,
            permission_level,
            crate::provider::managed_isolation::managed_provider_isolation_required(),
        );
        crate::logging::info_with_fields(
            "daemon.provider.codex",
            "codex thread/start policy",
            json!({
                "provider_run_id": self.provider_run_id,
                "write_access_mode": format!("{write_access_mode:?}"),
                "execution_mode": format!("{execution_mode:?}"),
                "permission_level": format!("{permission_level:?}"),
                "approval_policy": policy.approval_policy,
                "sandbox": policy.sandbox,
                "cwd": cwd,
                "model": model,
            }),
        );
        let mut params = json!({
            "approvalPolicy": policy.approval_policy,
            "approvalsReviewer": "user",
            "ephemeral": false,
            "sandbox": policy.sandbox,
            "personality": "pragmatic",
            "persistExtendedHistory": true,
            "serviceName": "chariox",
        });
        let config_overrides = self.thread_config_overrides(&policy)?;
        if !config_overrides.is_empty() {
            self.log_thread_config_overrides("thread/start", &config_overrides);
            params["config"] = json!(config_overrides);
        }
        // MP-08 / MP-11: Isolated discovery settles native notifications; no rollout is required.
        if self.read_only_discovery_permissions {
            params["ephemeral"] = json!(true);
            params["persistExtendedHistory"] = json!(false);
        }
        if let Some(cwd) = cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(service_tier) = codex_service_tier_param(self.service_tier.as_deref()) {
            params["serviceTier"] = service_tier;
        }
        if let Some(developer_instructions) = developer_instructions
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            params["developerInstructions"] = json!(developer_instructions);
        }
        Ok(params)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing thread_resume operation signature and explicit context arguments"
    )]
    pub fn thread_resume(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        cwd: Option<&str>,
        model: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        developer_instructions: Option<&str>,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<CodexThreadStartResponse, DaemonError> {
        let params = self.thread_resume_params(
            thread_id,
            cwd,
            model,
            write_access_mode,
            execution_mode,
            permission_level,
            developer_instructions,
        )?;
        self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "thread/resume",
            params,
            buffered_notifications,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing thread_resume parameter list"
    )]
    pub(super) fn thread_resume_params(
        &self,
        thread_id: &str,
        cwd: Option<&str>,
        model: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        developer_instructions: Option<&str>,
    ) -> Result<Value, DaemonError> {
        let policy = managed_codex_permission_policy(
            write_access_mode,
            execution_mode,
            permission_level,
            crate::provider::managed_isolation::managed_provider_isolation_required(),
        );
        crate::logging::info_with_fields(
            "daemon.provider.codex",
            "codex thread/resume policy",
            json!({
                "provider_run_id": self.provider_run_id,
                "write_access_mode": format!("{write_access_mode:?}"),
                "execution_mode": format!("{execution_mode:?}"),
                "permission_level": format!("{permission_level:?}"),
                "approval_policy": policy.approval_policy,
                "sandbox": policy.sandbox,
                "cwd": cwd,
                "model": model,
            }),
        );
        let mut params = json!({
            "threadId": thread_id,
            // Native history stays in Codex; the kernel only needs this binding.
            "excludeTurns": true,
            "approvalPolicy": policy.approval_policy,
            "approvalsReviewer": "user",
            "sandbox": policy.sandbox,
            "personality": "pragmatic",
            "persistExtendedHistory": true,
            // The kernel keeps its own history; a long thread's turns would
            // otherwise come back in one message above the websocket bound.
            "excludeTurns": true,
        });
        let config_overrides = self.thread_config_overrides(&policy)?;
        if !config_overrides.is_empty() {
            self.log_thread_config_overrides("thread/resume", &config_overrides);
            params["config"] = json!(config_overrides);
        }
        if let Some(cwd) = cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(service_tier) = codex_service_tier_param(self.service_tier.as_deref()) {
            params["serviceTier"] = service_tier;
        }
        if let Some(developer_instructions) = developer_instructions.map(str::trim) {
            params["developerInstructions"] = json!(developer_instructions);
        }
        Ok(params)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing turn_start operation signature and explicit context arguments"
    )]
    pub fn turn_start(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        cwd: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        developer_instructions: Option<&str>,
        input: Vec<Value>,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<Value, DaemonError> {
        let params = self.turn_start_params_for_run(
            thread_id,
            input,
            cwd,
            model,
            effort,
            write_access_mode,
            execution_mode,
            permission_level,
            developer_instructions,
        );
        self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "turn/start",
            params,
            buffered_notifications,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn turn_start_params_for_run(
        &self,
        thread_id: &str,
        input: Vec<Value>,
        cwd: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        developer_instructions: Option<&str>,
    ) -> Value {
        let mut params = Self::turn_start_params(
            thread_id,
            input,
            cwd,
            model,
            effort,
            write_access_mode,
            execution_mode,
            permission_level,
            developer_instructions,
        );
        if let Some(service_tier) = codex_service_tier_param(self.service_tier.as_deref()) {
            params["serviceTier"] = service_tier;
        }
        params
    }

    pub fn turn_steer(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        expected_turn_id: &str,
        input: Vec<Value>,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<Value, DaemonError> {
        self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "turn/steer",
            Self::turn_steer_params(thread_id, expected_turn_id, input),
            buffered_notifications,
        )
    }

    /// Deliver Chariox context without adding it to native user-message history.
    pub(crate) fn thread_inject_hidden_context(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        context: &str,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<(), DaemonError> {
        let _: Value = self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "thread/inject_items",
            json!({
                "threadId": thread_id,
                "items": [{
                    "type": "message",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": context}],
                }],
            }),
            buffered_notifications,
        )?;
        Ok(())
    }

    pub(super) fn turn_steer_params(
        thread_id: &str,
        expected_turn_id: &str,
        input: Vec<Value>,
    ) -> Value {
        json!({
            "threadId": thread_id,
            "expectedTurnId": expected_turn_id,
            "input": input,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn turn_start_params(
        thread_id: &str,
        input: Vec<Value>,
        cwd: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        write_access_mode: ProviderWriteAccessMode,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        _developer_instructions: Option<&str>,
    ) -> Value {
        let policy = managed_codex_permission_policy(
            write_access_mode,
            execution_mode,
            permission_level,
            crate::provider::managed_isolation::managed_provider_isolation_required(),
        );
        let mut params = json!({
            "threadId": thread_id,
            "input": input,
            "approvalPolicy": policy.approval_policy,
            "approvalsReviewer": "user",
            "personality": "pragmatic",
            "sandboxPolicy": policy.sandbox_policy,
        });
        if codex_turn_supports_reasoning_summary(model) {
            params["summary"] = json!("detailed");
        }
        if let Some(cwd) = cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        params
    }

    pub fn turn_interrupt(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        turn_id: &str,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<(), DaemonError> {
        let _: Value = self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "turn/interrupt",
            json!({
                "threadId": thread_id,
                "turnId": turn_id,
            }),
            buffered_notifications,
        )?;
        Ok(())
    }

    /// MP-08 / MP-10: official Codex thread-scoped unified-exec teardown.
    /// Requires initialize.capabilities.experimentalApi (already enabled).
    pub fn thread_background_terminals_clean(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<(), DaemonError> {
        let _: Value = self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "thread/backgroundTerminals/clean",
            json!({ "threadId": thread_id }),
            buffered_notifications,
        )?;
        crate::logging::debug_with_fields(
            "daemon.provider.codex",
            "codex thread terminals cleaned trace",
            json!({"provider_run_id":self.provider_run_id}),
        );
        Ok(())
    }

    pub fn thread_turns_list(
        &self,
        socket: &mut CodexSocket,
        next_request_id: &mut u64,
        thread_id: &str,
        buffered_notifications: &mut Vec<CodexNotification>,
    ) -> Result<Value, DaemonError> {
        self.send_request_buffering_notifications(
            socket,
            next_request_id,
            "thread/turns/list",
            json!({
                "threadId": thread_id,
                "limit": 20,
                "itemsView": "summary",
                "sortDirection": "desc",
            }),
            buffered_notifications,
        )
    }

    pub(super) fn thread_config_overrides(
        &self,
        policy: &CodexPermissionPolicy,
    ) -> Result<BTreeMap<String, Value>, DaemonError> {
        let mut overrides = policy.config_overrides.clone();
        overrides.extend(self.provider_config_overrides.clone());
        if self.read_only_discovery_permissions {
            // Provider overrides are flat Codex config paths. Remove any
            // caller-provided MCP configuration as well as the normal runtime
            // binding below, then explicitly replace the process-level MCP
            // table. The managed Codex process may have been launched with
            // MCP entries in its argv before this discovery thread starts.
            overrides.retain(|key, _| key != "mcp_servers" && !key.starts_with("mcp_servers."));
            overrides.insert("mcp_servers".to_string(), json!({}));
            if self.metadata_only_discovery {
                // MP-08: Apply last so caller/adapter overrides cannot restore access.
                for feature in [
                    "shell_tool",
                    "unified_exec",
                    "view_image",
                    "image_generation",
                    "multi_agent",
                    "multi_agent_v2",
                    "plugins",
                    "remote_plugin",
                    "apps",
                    "skill_search",
                ] {
                    overrides.insert(format!("features.{feature}"), json!(false));
                }
                overrides.insert("features.skip_host_skill_discovery".into(), json!(true));
                overrides.insert("tools.view_image".into(), json!(false));
                overrides.insert("web_search".into(), json!("disabled"));
                overrides.insert("project_doc_max_bytes".into(), json!(0));
                overrides.insert("shell_environment_policy.inherit".into(), json!("none"));
            }
            return Ok(overrides);
        }
        let provider_mcp_servers = codex_provider_facing_mcp_proxy_configs(
            &self.mcp_servers,
            self.runtime_mcp_server_url.as_deref(),
            self.runtime_mcp_auth_token.as_deref(),
        )?;
        append_codex_mcp_overrides(&mut overrides, &provider_mcp_servers);
        if let (Some(server_url), Some(auth_token)) = (
            self.runtime_mcp_server_url.as_deref(),
            self.runtime_mcp_auth_token.as_deref(),
        ) {
            append_runtime_mcp_overrides(&mut overrides, server_url, auth_token);
        }
        Ok(overrides)
    }

    fn log_thread_config_overrides(
        &self,
        operation: &'static str,
        overrides: &BTreeMap<String, Value>,
    ) {
        crate::logging::debug_with_fields(
            "daemon.provider.codex",
            "sending codex thread config overrides",
            json!({
                "provider_run_id": self.provider_run_id,
                "operation": operation,
                "runtime_mcp_binding_present": self.runtime_mcp_server_url.is_some()
                    && self.runtime_mcp_auth_token.is_some(),
                "granted_mcp_servers": self
                    .mcp_servers
                    .iter()
                    .map(|server| server.name.as_str())
                    .collect::<Vec<_>>(),
                "config_override_keys": overrides.keys().cloned().collect::<Vec<_>>(),
            }),
        );
    }
}

fn codex_service_tier_param(service_tier: Option<&str>) -> Option<Value> {
    // None inherits the Codex profile's configured service_tier (omitting the key);
    // "standard" explicitly clears any profile or prior thread tier via JSON null.
    match service_tier
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None | Some("default") => None,
        Some("standard") => Some(Value::Null),
        Some(tier) => Some(json!(tier)),
    }
}

fn codex_turn_supports_reasoning_summary(model: Option<&str>) -> bool {
    let Some(model) = model else {
        return true;
    };
    let leaf = model.rsplit('/').next().unwrap_or(model).to_lowercase();
    !leaf.contains("spark")
}
