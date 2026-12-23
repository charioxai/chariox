// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The way from a provider's own terminal window to the server that runs its agent: on this
//! kernel, or on the worker the agent is leased to.

use super::*;
use crate::agent::RemoteAgentBinding;
use crate::local::{
    LocalDaemonResponse, NativeProviderServerRequest, NativeServerOperation, NativeServerResult,
};
use crate::provider::{ask_opencode_server, worker_provider_run_id_from_projected_leased_id};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

impl KernelRuntimeState {
    /// Only who acts for the agent's owner reaches its server.
    pub(crate) async fn native_provider_server_for_client(
        &self,
        caller_user_id: &str,
        request: NativeProviderServerRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let NativeProviderServerRequest {
            session_id,
            agent_id,
            provider_run_id,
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
        let result = match agent.remote_execution() {
            Some(binding) => {
                self.forward_native_provider_server(binding, &provider_run_id, operation)
                    .await?
            }
            None => {
                let run = self.owned.provider_store.get_run(&provider_run_id)?;
                if run.session_id() != session_id || run.agent_instance_id() != Some(&*agent_id) {
                    return Err(DaemonError::ProviderRunNotInSession {
                        session_id,
                        provider_run_id,
                    });
                }
                ask_opencode_server(&run, operation).await?
            }
        };
        Ok(LocalDaemonResponse::NativeProviderServer { result })
    }

    async fn forward_native_provider_server(
        &self,
        binding: &RemoteAgentBinding,
        provider_run_id: &str,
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
            provider_run_id: worker_provider_run_id_from_projected_leased_id(
                &binding.leased_agent_id,
                provider_run_id,
            )
            .unwrap_or_else(|| provider_run_id.to_string()),
            operation,
        };
        match self
            .send_leased_worker_operation(binding, request, wait_ms)
            .await?
        {
            RelayPeerResponse::LeasedNativeProviderServer { result } => Ok(result),
            _ => Err(unavailable(
                "the machine that runs this agent gave an unexpected answer for OpenCode's window",
            )),
        }
    }

    /// The same from the home kernel that holds the lease: the run is one of this worker.
    pub(crate) async fn relay_native_provider_server(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        operation: NativeServerOperation,
    ) -> Result<NativeServerResult, DaemonError> {
        let (agent_id, run_id) = (leased_agent_id.to_string(), provider_run_id.to_string());
        let run = self
            .with_app_side_effect(move |app| {
                let mut runtime = crate::app::RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&agent_id)?;
                runtime.leased_provider_run(&agent_id, &run_id)
            })
            .await?;
        ask_opencode_server(&run, operation).await
    }
}

fn unavailable(message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "native_provider_server_unavailable".into(),
        message: message.into(),
    }
}
