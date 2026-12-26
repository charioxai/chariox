// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::time::Duration;

use crate::error::DaemonError;

pub fn forward_streamable_http_mcp_request(
    url: &str,
    bearer_token_env_var: Option<&str>,
    http_headers: &BTreeMap<String, String>,
    env_http_headers: &BTreeMap<String, String>,
    project_environment: &BTreeMap<String, String>,
    payload: serde_json::Value,
    timeout_sec: Option<u64>,
) -> Result<serde_json::Value, DaemonError> {
    let request_id = payload.get("id").cloned();
    let body = serde_json::to_vec(&payload).map_err(|error| DaemonError::LocalTransport {
        operation: "mcp.proxy.http.serialize",
        message: error.to_string(),
    })?;
    let timeout = Duration::from_secs(timeout_sec.unwrap_or(30).max(1));
    let agent = streamable_http_agent(url, timeout)?;
    let mut request = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json, text/event-stream");
    for (key, value) in http_headers {
        if !reserved_header(key) {
            request = request.set(key, value);
        }
    }
    for (key, env_var) in env_http_headers {
        if reserved_header(key) {
            continue;
        }
        if let Some(value) = project_environment
            .get(env_var)
            .cloned()
            .or_else(|| std::env::var(env_var).ok())
        {
            request = request.set(key, &value);
        }
    }
    if let Some(env_var) = bearer_token_env_var {
        if let Some(value) = project_environment
            .get(env_var)
            .cloned()
            .or_else(|| std::env::var(env_var).ok())
        {
            request = request.set("Authorization", &format!("Bearer {value}"));
        }
    }

    let response = match request.send_bytes(&body) {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            let body = response
                .into_string()
                .unwrap_or_else(|error| format!("<failed to read response body: {error}>"));
            return Err(DaemonError::LocalTransport {
                operation: "mcp.proxy.http.response",
                message: format!("upstream `{url}` returned HTTP {status}: {body}"),
            });
        }
        Err(error) => {
            return Err(DaemonError::LocalTransport {
                operation: "mcp.proxy.http.request",
                message: format!("failed to forward MCP HTTP request to `{url}`: {error}"),
            });
        }
    };
    if (300..400).contains(&response.status()) {
        return Err(DaemonError::LocalTransport {
            operation: "mcp.proxy.http.redirect",
            message: format!(
                "MCP endpoint returned HTTP {}; register the destination URL directly",
                response.status()
            ),
        });
    }
    let content_type = response
        .header("Content-Type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if content_type == "text/event-stream" {
        return read_sse_json_rpc_response(
            url,
            BufReader::new(response.into_reader()),
            request_id.as_ref(),
        );
    }
    let text = response
        .into_string()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "mcp.proxy.http.read",
            message: format!("failed to read MCP HTTP response from `{url}`: {error}"),
        })?;
    serde_json::from_str(&text).map_err(|error| DaemonError::LocalTransport {
        operation: "mcp.proxy.http.parse",
        message: format!("upstream `{url}` returned invalid JSON: {error}"),
    })
}

fn read_sse_json_rpc_response(
    url: &str,
    mut reader: impl BufRead,
    request_id: Option<&serde_json::Value>,
) -> Result<serde_json::Value, DaemonError> {
    let mut data_lines = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        let bytes_read =
            reader
                .read_line(&mut line)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "mcp.proxy.http.read",
                    message: format!("failed to read MCP HTTP response from `{url}`: {error}"),
                })?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if data_lines.is_empty() {
                if bytes_read == 0 {
                    break;
                }
                continue;
            }
            let data = data_lines.join("\n");
            data_lines.clear();
            let message = serde_json::from_str::<serde_json::Value>(&data).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "mcp.proxy.http.parse",
                    message: format!("upstream `{url}` returned invalid SSE JSON: {error}"),
                }
            })?;
            if request_id.is_none() || message.get("id") == request_id {
                return Ok(message);
            }
        } else if let Some(data) = line.strip_prefix("data:") {
            data_lines.push(data.strip_prefix(' ').unwrap_or(data).to_string());
        }
        if bytes_read == 0 {
            break;
        }
    }
    Err(DaemonError::LocalTransport {
        operation: "mcp.proxy.http.parse",
        message: match request_id {
            Some(request_id) => format!(
                "upstream `{url}` SSE stream ended without JSON-RPC response id {request_id}"
            ),
            None => format!("upstream `{url}` SSE stream did not contain a JSON-RPC message"),
        },
    })
}

fn streamable_http_agent(url: &str, timeout: Duration) -> Result<ureq::Agent, DaemonError> {
    // Credential bindings authorize this endpoint, so redirects need a new registration.
    let mut builder = crate::outbound_dial::agent_builder()
        .timeout(timeout)
        .redirects(0);
    if let Some(proxy) = configured_proxy_for_url(url)? {
        builder = builder.proxy(proxy);
    }
    Ok(builder.build())
}

pub fn configured_proxy_for_url(url: &str) -> Result<Option<ureq::Proxy>, DaemonError> {
    crate::outbound_dial::configured_proxy_for_url(url).map_err(|message| {
        DaemonError::LocalTransport {
            operation: "mcp.proxy.http.proxy",
            message: format!("MCP {message}"),
        }
    })
}

fn reserved_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host" | "content-length" | "connection" | "content-type" | "accept"
    )
}
