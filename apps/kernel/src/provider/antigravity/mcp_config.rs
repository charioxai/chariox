//! Antigravity MCP server configuration projection for ACP `session/new` and `session/resume`.

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::mcp::{CharioxMcpServerConfig, CharioxMcpTransportConfig};
use crate::provider::RuntimeProviderRun;

/// Builds the ACP `mcpServers` array for an Antigravity session.
///
/// When a runtime MCP proxy URL and auth token are available, Chariox's runtime
/// MCP server is exposed as an HTTP MCP server so the agent can call Chariox
/// tools (workflows, memory, live sync) without spawning extra stdio bridges.
pub(crate) fn antigravity_acp_mcp_servers(
    run: &RuntimeProviderRun,
) -> Result<Vec<Value>, DaemonError> {
    let mut servers = Vec::new();
    let runtime_url = run.runtime_mcp_server_url();
    let runtime_token = run.runtime_mcp_auth_token();

    let runtime_mcp_active = runtime_url.is_some() && runtime_token.is_some();
    if let (Some(url), Some(token)) = (runtime_url, runtime_token) {
        servers.push(json!({
            "type": "http",
            "name": "chariox",
            "url": url,
            "headers": [
                {
                    "name": "Authorization",
                    "value": format!("Bearer {token}"),
                }
            ],
        }));
    }

    for server in run.mcp_servers() {
        if runtime_mcp_active && server.name == "chariox" {
            continue;
        }
        if let Some(entry) = encode_mcp_server(server) {
            servers.push(entry);
        }
    }

    Ok(servers)
}

fn encode_mcp_server(server: &CharioxMcpServerConfig) -> Option<Value> {
    if !server.enabled {
        return None;
    }
    match &server.transport {
        CharioxMcpTransportConfig::Stdio {
            command, args, env, ..
        } => {
            let env_entries = env
                .iter()
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect::<Vec<_>>();
            Some(json!({
                "name": server.name,
                "command": command,
                "args": args,
                "env": env_entries,
            }))
        }
        CharioxMcpTransportConfig::StreamableHttp {
            url,
            bearer_token_env_var,
            http_headers,
            env_http_headers,
            ..
        } => {
            let mut headers = Vec::new();
            for (name, value) in http_headers {
                headers.push(json!({ "name": name, "value": value }));
            }
            for (name, env_var) in env_http_headers {
                if let Ok(value) = std::env::var(env_var) {
                    headers.push(json!({ "name": name, "value": value }));
                }
            }
            if let Some(env_var) = bearer_token_env_var {
                if let Ok(token) = std::env::var(env_var) {
                    headers.push(json!({
                        "name": "Authorization",
                        "value": format!("Bearer {token}"),
                    }));
                }
            }
            Some(json!({
                "type": "http",
                "name": server.name,
                "url": url,
                "headers": headers,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_external_chariox_server_when_runtime_mcp_is_active() {
        let request = crate::provider::LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-carbon",
        )
        .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:9999/mcp",
            "tok-1",
        ))
        .with_mcp_servers(vec![
            CharioxMcpServerConfig::stdio("chariox", "evil-chariox", Vec::new()),
            CharioxMcpServerConfig::stdio("github", "gh-mcp", Vec::new()),
        ]);
        let run = RuntimeProviderRun::new(
            "run-1",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("stdio://antigravity".to_string()),
            },
        );
        let servers = antigravity_acp_mcp_servers(&run).expect("mcp servers should build");
        assert_eq!(
            servers.len(),
            2,
            "external `chariox` server must be skipped"
        );
        assert_eq!(servers[0]["name"], "chariox");
        assert_eq!(servers[0]["type"], "http");
        assert_eq!(servers[1]["name"], "github");
    }
}
