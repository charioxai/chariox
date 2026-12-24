//! Codex runtime endpoint readiness and thread lifecycle binding.

use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::provider::{AgentEndpointMode, CodexRunSelection, RuntimeProviderRun};

use super::super::codex_client::{codex_endpoint_is_healthy, CODEX_ENDPOINT_STARTUP_TIMEOUT};
use super::run_config::{codex_client_for_run, normalize_codex_model};
use super::{CodexRuntimeBinding, CodexRuntimeState};

pub fn initialize_codex_runtime(
    run: &RuntimeProviderRun,
) -> Result<CodexRuntimeBinding, DaemonError> {
    let endpoint = run
        .structured_endpoint()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "codex_endpoint_missing",
            message: "codex run did not expose a structured endpoint".to_string(),
        })?
        .to_string();
    #[cfg(unix)]
    if let Some(turn) = crate::hot_reload::take_codex(run.id()) {
        // The prompt's submit continues this turn on the handed-over connection.
        return Ok(CodexRuntimeBinding {
            state: super::handover::adopt(turn),
            selection: CodexRunSelection {
                model: normalize_codex_model(run.model()),
                variant: run.variant().map(str::to_string),
            },
        });
    }
    let deadline = Instant::now() + CODEX_ENDPOINT_STARTUP_TIMEOUT;
    while !codex_endpoint_is_healthy(&endpoint) {
        if Instant::now() >= deadline {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "codex_endpoint_unhealthy",
                message: format!(
                    "timed out waiting for Codex app-server to become healthy at `{endpoint}`"
                ),
            });
        }
        sleep(Duration::from_millis(100));
    }
    crate::provider::endpoint_holder::refuse_other_program(run, &endpoint)?;
    if let Some(checkpoint) = run.native_checkpoint() {
        checkpoint
            .import(run)
            .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
    }
    let client = codex_client_for_run(run, &endpoint, None)?;
    let mut socket = client.connect_initialized()?;
    let mut next_request_id = 1;
    let unavailable_workspace_sandbox = cfg!(target_os = "linux")
        && run.endpoint_mode() == AgentEndpointMode::Managed
        && run.permission_level() == crate::provider::AgentPermissionLevel::Required
        && run.execution_mode() == crate::provider::AgentExecutionMode::Build
        && run.write_access_mode().is_unrestricted()
        && !run.read_only_discovery()
        && !run.metadata_only_discovery()
        && !crate::provider::managed_isolation::managed_provider_isolation_required()
        && run.working_directory().is_some_and(|cwd| {
            client.workspace_sandbox_is_unavailable(&mut socket, &mut next_request_id, cwd)
        });
    let resumable_thread_id = run.resume_state().codex_thread_id().map(str::to_string);
    let (mut state, selection) = match resumable_thread_id {
        Some(thread_id) if run.endpoint_mode() == AgentEndpointMode::External => {
            crate::logging::info_with_fields(
                "daemon.provider.codex",
                "binding native codex thread without resume",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "thread_id": thread_id,
                }),
            );
            (
                CodexRuntimeState::new(endpoint, thread_id, socket, next_request_id),
                CodexRunSelection {
                    model: normalize_codex_model(run.model()),
                    variant: run.variant().map(str::to_string),
                },
            )
        }
        pending_thread_id => {
            if let Some(thread_id) = pending_thread_id.as_deref() {
                crate::logging::info_with_fields(
                    "daemon.provider.codex",
                    "deferring codex thread resume until first prompt",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "thread_id": thread_id,
                    }),
                );
            } else {
                crate::logging::info_with_fields(
                    "daemon.provider.codex",
                    "deferring codex thread start until first prompt",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                    }),
                );
            }
            (
                CodexRuntimeState::pending(endpoint, pending_thread_id, socket, next_request_id),
                CodexRunSelection {
                    model: normalize_codex_model(run.model()),
                    variant: run.variant().map(str::to_string),
                },
            )
        }
    };
    if unavailable_workspace_sandbox {
        state.unavailable_workspace_sandbox = Some(Default::default());
    }
    if run.read_only_discovery() {
        state.set_read_only_discovery_permissions(true);
    }
    Ok(CodexRuntimeBinding { state, selection })
}

#[cfg(any(test, feature = "test-support"))]
fn is_codex_mcp_handshake_timeout(error: &DaemonError) -> bool {
    let DaemonError::ProviderProtocol {
        operation, message, ..
    } = error
    else {
        return false;
    };

    matches!(*operation, "thread/start" | "thread/resume")
        && message.contains("required MCP servers failed to initialize")
        && message.contains("timed out handshaking with MCP server")
}

#[cfg(test)]
mod tests {
    use crate::error::DaemonError;

    use super::is_codex_mcp_handshake_timeout;

    #[test]
    fn codex_retries_only_mcp_handshake_timeouts_not_stale_threads() {
        {
            // Classifies codex mcp handshake timeout as retryable.
            let error = DaemonError::ProviderProtocol {
                provider_run_id: "provider-run-1".to_string(),
                operation: "thread/start",
                message: "error creating thread: Fatal error: Failed to initialize session: required MCP servers failed to initialize: chariox: timed out handshaking with MCP server after 30s"
                    .to_string(),
            };
            assert!(is_codex_mcp_handshake_timeout(&error));
        }
        {
            // Does not retry stale codex thread errors.
            let error = DaemonError::ProviderProtocol {
                provider_run_id: "provider-run-1".to_string(),
                operation: "thread/resume",
                message: "no rollout found for thread".to_string(),
            };
            assert!(!is_codex_mcp_handshake_timeout(&error));
        }
    }
}
