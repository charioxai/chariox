// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The way from a provider's own terminal window to the server that runs its agent: on this
//! kernel, or on the worker the agent is leased to.

use super::*;
use crate::agent::RemoteAgentBinding;
use crate::local::{
    LocalDaemonResponse, NativeProviderServerRequest, NativeServerOperation, NativeServerResult,
};
use crate::provider::{ask_opencode_server, ProviderRunState, RuntimeProviderRun};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

impl KernelRuntimeState {
    /// Only who acts for the agent's owner reaches its server.
    pub async fn native_provider_server_for_client(
        &self,
        caller_user_id: &str,
        request: NativeProviderServerRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let NativeProviderServerRequest {
            session_id,
            agent_id,
            operation,
        } = request;
        let agent = self
            .ensure_agent_owner(&agent_id, caller_user_id, "use the provider's own window")
            .await?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id,
                agent_id,
            });
        }
        let form_reply_id = opencode_form_reply_id(&operation);
        let result = match agent.remote_execution() {
            Some(binding) => {
                self.forward_native_provider_server(binding, operation)
                    .await?
            }
            None => {
                let run = self
                    .owned
                    .provider_store
                    .get_run_for_agent(&session_id, &agent_id);
                ask_opencode_server(&running(run)?, operation).await?
            }
        };
        if let (Some(form_id), NativeServerResult::Response { status, .. }) =
            (form_reply_id.as_deref(), &result)
        {
            if (200..300).contains(status) {
                let prefix = format!("opencode-question-{form_id}-");
                let _ = self.owned.withdraw_agent_interactions_with_prefix(
                    &session_id,
                    &agent_id,
                    &prefix,
                );
            }
        }
        Ok(LocalDaemonResponse::NativeProviderServer { result })
    }

    async fn forward_native_provider_server(
        &self,
        binding: &RemoteAgentBinding,
        operation: NativeServerOperation,
    ) -> Result<NativeServerResult, DaemonError> {
        if !binding.relay_peer_protocol_compatible() {
            return Err(unavailable(
                "the machine that runs this agent has another version of Chariox; update it to use OpenCode's own window",
            ));
        }
        let wait_ms = operation.wait_ms();
        let request = RelayPeerRequest::LeasedNativeProviderServer {
            leased_agent_id: binding.leased_agent_id.clone(),
            operation,
        };
        let answer = self
            .send_leased_worker_operation(binding, request, wait_ms)
            .await;
        // A worker that came back without its leases has no run either; a start renews the lease.
        if matches!(&answer, Err(DaemonError::RelayTransport { code, .. })
            if code == NOT_RUNNING || code == "leased_agent_not_found")
        {
            return Err(not_running());
        }
        match answer? {
            RelayPeerResponse::LeasedNativeProviderServer { result } => Ok(result),
            _ => Err(unavailable(
                "the machine that runs this agent gave an unexpected answer for OpenCode's window",
            )),
        }
    }

    /// The same from the home kernel that holds the lease.
    pub async fn relay_native_provider_server(
        &self,
        leased_agent_id: &str,
        operation: NativeServerOperation,
    ) -> Result<NativeServerResult, DaemonError> {
        let agent_id = leased_agent_id.to_string();
        let run = self
            .with_app_side_effect(move |app| {
                let mut runtime = crate::app::RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&agent_id)?;
                runtime.leased_agent_run(&agent_id)
            })
            .await?;
        ask_opencode_server(&running(run)?, operation).await
    }
}

/// Extracts `form_id` from `POST /api/session/<sid>/form/<form_id>/reply` (ignoring query string).
fn opencode_form_reply_id(operation: &NativeServerOperation) -> Option<String> {
    let NativeServerOperation::Request { method, path, .. } = operation else {
        return None;
    };
    if method != "POST" {
        return None;
    }
    let route = path.split('?').next().unwrap_or_default();
    let mut parts = route.strip_prefix("/api/session/")?.split('/');
    let _session_id = parts.next().filter(|segment| !segment.is_empty())?;
    if parts.next() != Some("form") {
        return None;
    }
    let form_id = parts.next().filter(|segment| !segment.is_empty())?;
    if parts.next() != Some("reply") || parts.next().is_some() {
        return None;
    }
    Some(form_id.to_string())
}

/// A restart ends the run of an idle agent, and its next message starts another one.
fn running(run: Option<RuntimeProviderRun>) -> Result<RuntimeProviderRun, DaemonError> {
    let run = run.ok_or_else(not_running)?;
    // Until its start is finished the server lists no models, and the window would take no message.
    if run.state() == ProviderRunState::Starting {
        return Err(unavailable("OpenCode is starting for this agent"));
    }
    Ok(run)
}

/// The window starts the agent's run again when it reads this code.
const NOT_RUNNING: &str = "native_provider_not_running";

fn not_running() -> DaemonError {
    DaemonError::MachineRequest {
        code: NOT_RUNNING.into(),
        message: "OpenCode is not running for this agent; it starts with the next message".into(),
    }
}

fn unavailable(message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "native_provider_server_unavailable".into(),
        message: message.into(),
    }
}
