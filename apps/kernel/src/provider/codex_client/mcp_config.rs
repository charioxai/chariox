//! Codex `config` override mapping for runtime and granted MCP servers.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::mcp::{CharioxMcpServerConfig, CharioxMcpTransportConfig};

pub(super) fn append_runtime_mcp_overrides(
    overrides: &mut BTreeMap<String, Value>,
    server_url: &str,
    auth_token: &str,
) {
    // Codex infers Streamable HTTP transport from `url` and rejects `mcp_servers.*.transport`.
    overrides.insert(
        "mcp_servers.chariox.url".to_string(),
        json!(server_url.to_string()),
    );
    overrides.insert(
        "mcp_servers.chariox.http_headers.Authorization".to_string(),
        json!(format!("Bearer {auth_token}")),
    );
    overrides.insert("mcp_servers.chariox.required".to_string(), json!(true));
    overrides.insert(
        "mcp_servers.chariox.startup_timeout_sec".to_string(),
        json!(90),
    );
    overrides.insert(
        "mcp_servers.chariox.tool_timeout_sec".to_string(),
        json!(300),
    );
}

pub(super) fn codex_provider_facing_mcp_proxy_configs(
    backing_servers: &[CharioxMcpServerConfig],
    runtime_mcp_url: Option<&str>,
    runtime_mcp_auth_token: Option<&str>,
) -> Result<Vec<CharioxMcpServerConfig>, crate::error::DaemonError> {
    let Some(runtime_mcp_url) = runtime_mcp_url else {
        return Ok(backing_servers.to_vec());
    };
    let Some(runtime_mcp_auth_token) = runtime_mcp_auth_token else {
        return Ok(backing_servers.to_vec());
    };
    backing_servers
        .iter()
        .map(|server| {
            crate::provider::mcp_proxy::provider_facing_mcp_proxy_config_named(
                server,
                &codex_provider_facing_mcp_proxy_name(&server.name),
                runtime_mcp_url,
                runtime_mcp_auth_token,
            )
        })
        .collect()
}

fn codex_provider_facing_mcp_proxy_name(name: &str) -> String {
    format!("chariox_mcp_{name}")
}

pub(super) fn append_codex_mcp_overrides(
    overrides: &mut BTreeMap<String, Value>,
    servers: &[CharioxMcpServerConfig],
) {
    for server in servers {
        let prefix = format!("mcp_servers.{}", server.name);
        match &server.transport {
            CharioxMcpTransportConfig::Stdio {
                command,
                args,
                env,
                credential_env: _,
                env_vars,
                cwd,
            } => {
                overrides.insert(format!("{prefix}.command"), json!(command));
                if !args.is_empty() {
                    overrides.insert(format!("{prefix}.args"), json!(args));
                }
                for (key, value) in env {
                    overrides.insert(format!("{prefix}.env.{key}"), json!(value));
                }
                if !env_vars.is_empty() {
                    overrides.insert(format!("{prefix}.env_vars"), json!(env_vars));
                }
                if let Some(cwd) = cwd {
                    overrides.insert(format!("{prefix}.cwd"), json!(cwd.display().to_string()));
                }
            }
            CharioxMcpTransportConfig::StreamableHttp {
                url,
                bearer_token_env_var,
                bearer_token_credential: _,
                http_headers,
                credential_http_headers: _,
                env_http_headers,
            } => {
                // Codex infers Streamable HTTP transport from `url` and rejects `mcp_servers.*.transport`.
                overrides.insert(format!("{prefix}.url"), json!(url));
                if let Some(env_var) = bearer_token_env_var {
                    overrides.insert(format!("{prefix}.bearer_token_env_var"), json!(env_var));
                }
                for (key, value) in http_headers {
                    overrides.insert(format!("{prefix}.http_headers.{key}"), json!(value));
                }
                for (key, value) in env_http_headers {
                    overrides.insert(format!("{prefix}.env_http_headers.{key}"), json!(value));
                }
            }
        }
        overrides.insert(format!("{prefix}.enabled"), json!(server.enabled));
        if server.required {
            overrides.insert(format!("{prefix}.required"), json!(true));
        }
        if let Some(timeout) = server.startup_timeout_sec {
            overrides.insert(format!("{prefix}.startup_timeout_sec"), json!(timeout));
        }
        if let Some(timeout) = server.tool_timeout_sec {
            overrides.insert(format!("{prefix}.tool_timeout_sec"), json!(timeout));
        }
        if let Some(enabled_tools) = &server.enabled_tools {
            overrides.insert(format!("{prefix}.enabled_tools"), json!(enabled_tools));
        }
        if let Some(disabled_tools) = &server.disabled_tools {
            overrides.insert(format!("{prefix}.disabled_tools"), json!(disabled_tools));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::mcp::CharioxMcpServerConfig;

    // The reach passthrough is retired (docs/design/sub-agents.md 7.2).
    #[test]
    fn a_room_agent_gets_only_the_chariox_mcp_server() {
        let mut overrides = std::collections::BTreeMap::new();
        super::append_runtime_mcp_overrides(
            &mut overrides,
            "http://127.0.0.1:43120/mcp",
            "private-token",
        );
        assert!(
            overrides
                .keys()
                .all(|key| key.starts_with("mcp_servers.chariox.")),
            "{:?}",
            overrides.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn streamable_http_overrides_omit_unsupported_transport_field() {
        let mut overrides = std::collections::BTreeMap::new();
        super::append_runtime_mcp_overrides(
            &mut overrides,
            "http://127.0.0.1:43120/mcp",
            "private-token",
        );
        let proxied = super::codex_provider_facing_mcp_proxy_configs(
            &[CharioxMcpServerConfig::streamable_http(
                "docs",
                "https://mcp.example.invalid/mcp",
            )],
            Some("http://127.0.0.1:43120/mcp"),
            Some("private-token"),
        )
        .expect("proxy configs");
        super::append_codex_mcp_overrides(&mut overrides, &proxied);
        assert_eq!(
            overrides.get("mcp_servers.chariox.url"),
            Some(&serde_json::json!("http://127.0.0.1:43120/mcp"))
        );
        assert_eq!(
            overrides.get("mcp_servers.chariox_mcp_docs.url"),
            Some(&serde_json::json!("http://127.0.0.1:43120/mcp/proxy/docs"))
        );
        assert!(
            overrides.keys().all(|key| !key.ends_with(".transport")),
            "Codex rejects mcp_servers.*.transport: {:?}",
            overrides.keys().collect::<Vec<_>>()
        );
    }
}
