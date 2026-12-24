use std::collections::BTreeMap;
use std::env;

use crate::error::DaemonError;
use crate::mcp::{CharioxMcpServerConfig, CharioxMcpTransportConfig};
use crate::provider::LaunchProviderRequest;

const OPENCODE_CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// A provider without models. OpenCode adds the providers of its settings last, so once this
/// one is there, only the models of a gateway can still follow.
pub(in crate::provider) const MODEL_LIST_END: &str = "chariox-model-list-end";

pub(super) fn runtime_mcp_env(
    request: Option<&LaunchProviderRequest>,
) -> Result<BTreeMap<String, String>, DaemonError> {
    let mut env = BTreeMap::new();
    let Some(request) = request else {
        return Ok(env);
    };
    // `codemode: false`: an agent sees each tool by its name instead of one tool that runs code.
    let mut config = serde_json::Map::new();
    let mut mcp = serde_json::Map::new();
    let provider_mcp_servers = super::super::mcp_proxy::provider_facing_mcp_proxy_configs(
        &request.mcp_servers,
        request
            .runtime_mcp_binding
            .as_ref()
            .map(|binding| binding.server_url.as_str()),
        request
            .runtime_mcp_binding
            .as_ref()
            .map(|binding| binding.auth_token.as_str()),
    )?;
    for server in &provider_mcp_servers {
        mcp.insert(server.name.clone(), opencode_mcp_config(server));
    }
    if let Some(binding) = request.runtime_mcp_binding.as_ref() {
        mcp.insert(
            "chariox".to_string(),
            serde_json::json!({
                "type": "remote",
                "url": binding.server_url,
                "oauth": false,
                "codemode": false,
                "timeout": {"execution": 300_000},
                "headers": {
                    "Authorization": format!("Bearer {}", binding.auth_token),
                }
            }),
        );
    }
    if !mcp.is_empty() {
        config.insert("mcp".to_string(), serde_json::json!({ "servers": mcp }));
    }
    // Alone it would hide the settings the kernel's own environment hands on.
    if !config.is_empty() || env::var_os(OPENCODE_CONFIG_CONTENT_ENV).is_none() {
        config.insert(
            "providers".to_string(),
            serde_json::json!({ MODEL_LIST_END: { "name": "Chariox" } }),
        );
        env.insert(
            OPENCODE_CONFIG_CONTENT_ENV.to_string(),
            serde_json::Value::Object(config).to_string(),
        );
    }
    Ok(env)
}

fn opencode_mcp_config(server: &CharioxMcpServerConfig) -> serde_json::Value {
    match &server.transport {
        CharioxMcpTransportConfig::Stdio {
            command,
            args,
            env: static_env,
            credential_env: _,
            env_vars,
            cwd,
        } => {
            let mut environment = static_env.clone();
            for name in env_vars {
                if let Ok(value) = env::var(name) {
                    environment.insert(name.clone(), value);
                }
            }
            let command_parts = std::iter::once(command.clone())
                .chain(args.iter().cloned())
                .collect::<Vec<_>>();
            let mut config = serde_json::json!({
                "type": "local",
                "command": command_parts,
                "disabled": !server.enabled,
                "codemode": false,
                "timeout": opencode_mcp_timeout(server),
                "environment": environment,
            });
            if let Some(cwd) = cwd {
                config["cwd"] = serde_json::Value::String(cwd.display().to_string());
            }
            config
        }
        CharioxMcpTransportConfig::StreamableHttp {
            url,
            bearer_token_env_var,
            bearer_token_credential: _,
            http_headers,
            credential_http_headers: _,
            env_http_headers,
        } => {
            let mut headers = http_headers.clone();
            for (header, env_var) in env_http_headers {
                if let Ok(value) = env::var(env_var) {
                    headers.insert(header.clone(), value);
                }
            }
            if let Some(env_var) = bearer_token_env_var {
                if let Ok(value) = env::var(env_var) {
                    headers.insert("Authorization".to_string(), format!("Bearer {value}"));
                }
            }
            serde_json::json!({
                "type": "remote",
                "url": url,
                "disabled": !server.enabled,
                "codemode": false,
                "oauth": false,
                "timeout": opencode_mcp_timeout(server),
                "headers": headers,
            })
        }
    }
}

fn opencode_mcp_timeout(server: &CharioxMcpServerConfig) -> serde_json::Value {
    let mut timeout = serde_json::json!({
        "execution": server
            .tool_timeout_sec
            .or(server.startup_timeout_sec)
            .unwrap_or(45)
            .saturating_mul(1_000),
    });
    if let Some(startup) = server.startup_timeout_sec {
        timeout["startup"] = startup.saturating_mul(1_000).into();
    }
    timeout
}

#[cfg(test)]
mod tests {
    use crate::provider::{LaunchProviderRequest, RuntimeMcpBinding};

    // The reach passthrough is retired (docs/design/sub-agents.md 7.2).
    #[test]
    fn a_room_agent_gets_only_the_chariox_mcp_server() {
        let request =
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "model")
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    "private-token",
                ));
        let env = super::runtime_mcp_env(Some(&request)).expect("config");
        let config: serde_json::Value =
            serde_json::from_str(&env[super::OPENCODE_CONFIG_CONTENT_ENV]).expect("json");
        let servers: Vec<_> = config["mcp"]["servers"]
            .as_object()
            .expect("mcp servers")
            .keys()
            .collect();
        assert_eq!(servers, ["chariox"]);
        assert_eq!(config["mcp"]["servers"]["chariox"]["codemode"], false);
        assert!(config["providers"][super::MODEL_LIST_END].is_object());
    }

    #[test]
    fn a_server_without_tools_also_marks_the_end_of_its_model_list() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        std::env::remove_var(super::OPENCODE_CONFIG_CONTENT_ENV);
        let request =
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "model");
        let env = super::runtime_mcp_env(Some(&request)).expect("config");
        let config: serde_json::Value =
            serde_json::from_str(&env[super::OPENCODE_CONFIG_CONTENT_ENV]).expect("json");
        assert_eq!(
            config,
            serde_json::json!({"providers": {super::MODEL_LIST_END: {"name": "Chariox"}}})
        );

        std::env::set_var(super::OPENCODE_CONFIG_CONTENT_ENV, "{}");
        let env = super::runtime_mcp_env(Some(&request)).expect("config");
        std::env::remove_var(super::OPENCODE_CONFIG_CONTENT_ENV);
        assert!(env.is_empty(), "the settings handed on stay in force");
    }
}
