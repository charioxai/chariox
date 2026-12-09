//! Antigravity MCP server configuration projection for ACP `session/new` and `session/resume`.

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::mcp::{CharioxMcpServerConfig, CharioxMcpTransportConfig};
use crate::provider::RuntimeProviderRun;

/// Builds the ACP `mcpServers` array for an Antigravity session.
///
/// When a runtime MCP proxy URL and auth token are available, Chariox's runtime
/// MCP server is exposed as an HTTP MCP server and every granted external MCP
/// server is routed through the kernel `/mcp/proxy/<name>` endpoint so stdio
/// lifecycle, agent-scoped grants, and Vault/Project secret injection stay
/// kernel-owned.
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

    let enabled_servers = run
        .mcp_servers()
        .iter()
        .filter(|server| server.enabled && !(runtime_mcp_active && server.name == "chariox"))
        .cloned()
        .collect::<Vec<_>>();
    let provider_mcp_servers = super::super::mcp_proxy::provider_facing_mcp_proxy_configs(
        &enabled_servers,
        runtime_url,
        runtime_token,
    )?;

    for server in &provider_mcp_servers {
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
    use std::collections::BTreeMap;

    use crate::mcp::{CharioxMcpServerConfig, CharioxMcpTransportConfig};
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeMcpBinding,
        RuntimeProviderRun,
    };

    use super::antigravity_acp_mcp_servers;

    fn run_with_mcps(
        mcp_servers: Vec<CharioxMcpServerConfig>,
        runtime_mcp_url: Option<&str>,
        runtime_mcp_token: Option<&str>,
    ) -> RuntimeProviderRun {
        let mut request = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_mcp_servers(mcp_servers);
        if let (Some(url), Some(token)) = (runtime_mcp_url, runtime_mcp_token) {
            request = request.with_runtime_mcp_binding(RuntimeMcpBinding::new(url, token));
        }
        RuntimeProviderRun::new(
            "provider-run-1",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some("agy".to_string()),
                pty_args: vec!["acp".to_string()],
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("stdio://antigravity".to_string()),
            },
        )
    }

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

    #[test]
    fn routes_granted_stdio_and_http_mcps_through_kernel_proxy_without_raw_secrets() {
        let mut stdio = CharioxMcpServerConfig::stdio(
            "secret_stdio",
            "/usr/local/bin/raw-stdio-tool",
            vec!["--secret-flag".to_string()],
        );
        if let CharioxMcpTransportConfig::Stdio { env, env_vars, .. } = &mut stdio.transport {
            env.insert("RAW_API_KEY".to_string(), "sk-raw-secret-123".to_string());
            env_vars.push("HOST_SECRET".to_string());
        }
        let mut http = CharioxMcpServerConfig::streamable_http(
            "secret_http",
            "https://internal.example.test/mcp",
        );
        if let CharioxMcpTransportConfig::StreamableHttp {
            bearer_token_env_var,
            bearer_token_credential,
            http_headers,
            ..
        } = &mut http.transport
        {
            *bearer_token_env_var = Some("RAW_HTTP_BEARER".to_string());
            *bearer_token_credential = Some("vault-entry-2".to_string());
            http_headers.insert("X-Secret".to_string(), "super-secret-header".to_string());
        }
        let mut disabled = CharioxMcpServerConfig::stdio("disabled_mcp", "echo", vec![]);
        disabled.enabled = false;

        let run = run_with_mcps(
            vec![stdio, http, disabled],
            Some("http://127.0.0.1:43120/mcp"),
            Some("runtime-tok-abc"),
        );

        let servers = antigravity_acp_mcp_servers(&run).expect("proxied MCP servers should build");
        assert_eq!(
            servers.len(),
            3,
            "expected chariox + 2 enabled proxied MCPs"
        );

        let serialized = serde_json::to_string(&servers).unwrap();
        assert!(!serialized.contains("/usr/local/bin/raw-stdio-tool"));
        assert!(!serialized.contains("sk-raw-secret-123"));
        assert!(!serialized.contains("super-secret-header"));
        assert!(!serialized.contains("https://internal.example.test/mcp"));
        assert!(!serialized.contains("disabled_mcp"));

        assert_eq!(servers[0]["name"], "chariox");
        assert_eq!(servers[0]["type"], "http");
        assert_eq!(servers[0]["url"], "http://127.0.0.1:43120/mcp");

        assert_eq!(servers[1]["name"], "secret_stdio");
        assert_eq!(servers[1]["type"], "http");
        assert_eq!(
            servers[1]["url"],
            "http://127.0.0.1:43120/mcp/proxy/secret_stdio"
        );
        assert!(servers[1].get("command").is_none());
        assert!(servers[1].get("args").is_none());
        assert!(servers[1].get("env").is_none());
        assert_eq!(servers[1]["headers"][0]["name"], "Authorization");
        assert_eq!(servers[1]["headers"][0]["value"], "Bearer runtime-tok-abc");

        assert_eq!(servers[2]["name"], "secret_http");
        assert_eq!(servers[2]["type"], "http");
        assert_eq!(
            servers[2]["url"],
            "http://127.0.0.1:43120/mcp/proxy/secret_http"
        );
        assert_eq!(servers[2]["headers"][0]["name"], "Authorization");
        assert_eq!(servers[2]["headers"][0]["value"], "Bearer runtime-tok-abc");
    }

    #[test]
    fn rejects_invalid_mcp_name_when_proxying() {
        let invalid = CharioxMcpServerConfig::stdio("../escape", "echo", vec![]);
        let run = run_with_mcps(
            vec![invalid],
            Some("http://127.0.0.1:43120/mcp"),
            Some("runtime-tok-abc"),
        );
        assert!(antigravity_acp_mcp_servers(&run).is_err());
    }
}
