// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::net::TcpListener;
use std::path::PathBuf;

use crate::error::DaemonError;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};

const SERVER: &str = "CHARIOX_DEV_STUB_SERVER";
const DATA: &str = "CHARIOX_DEV_STUB_DATA_DIR";

fn fixture_path(field: &'static str) -> Result<String, DaemonError> {
    std::env::var(field)
        .ok()
        .filter(|value| PathBuf::from(value).is_absolute())
        .ok_or(DaemonError::InvalidConfig {
            field,
            message: "set an absolute fixture path before starting the dev stub",
        })
}

pub(super) fn plan(request: &LaunchProviderRequest) -> Result<ProviderLaunchResult, DaemonError> {
    let server = fixture_path(SERVER)?;
    let data = fixture_path(DATA)?;
    let alias = request.fixture_agent_alias.clone().unwrap_or_default();
    let port = TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map_err(|error| DaemonError::LocalTransport {
            operation: "reserve fixture port",
            message: error.to_string(),
        })?
        .port();
    // The test runner supplies both paths. A Room can only select the model.
    let script = concat!(
        include_str!("runtime_mcp_client.cjs"),
        "\nrequire(process.argv[1])(requestRuntime, Number(process.argv[2]), process.argv[3], process.argv[4])",
    );
    Ok(ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "dev-stub:structured-fixture".into(),
        pty_target: None,
        pty_program: Some("node".into()),
        pty_args: vec![
            "-e".into(),
            script.into(),
            server,
            port.to_string(),
            alias,
            data,
        ],
        pty_env: super::dev_stub_pty_env(request),
        pty_env_remove: request.provider_env_remove.clone(),
        working_directory: request.working_directory.clone(),
        structured_endpoint: Some(format!("http://127.0.0.1:{port}")),
    })
}
