// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An agent's binding names the connection format its worker spoke when the lease was made. After
//! the person updated both machines the worker speaks the current one, and only the worker can say
//! so: without asking it, every request for that agent is refused here for good (row 2087).
use super::*;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

impl KernelRuntimeState {
    /// Asks the worker for its format when the binding names one this kernel no longer speaks,
    /// and records the answer. A worker that is still the older one stays refused by the caller's
    /// own check; one that does not answer is the error a request to it would have had.
    pub async fn confirm_remote_worker_format(&self, agent_id: &str) -> Result<(), DaemonError> {
        self.confirm_remote_worker_format_at_least(
            agent_id,
            crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION,
        )
        .await
    }

    /// Asks the worker for its format when the binding records a version below `minimum_version`,
    /// and records the answer on the binding if it changed.
    pub async fn confirm_remote_worker_format_at_least(
        &self,
        agent_id: &str,
        minimum_version: u32,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let Some(binding) = agent.remote_execution().filter(|binding| {
            binding
                .relay_peer_protocol_version
                .is_none_or(|version| version < minimum_version)
        }) else {
            return Ok(());
        };
        super::worker_lease_trust::ensure_worker_machine_trusted(binding)?;
        let mut config = self.config_snapshot().await;
        if let (Some(url), Some(token)) = (binding.relay_url.clone(), binding.relay_token.clone()) {
            config.apply_remote_relay_override(url, token);
        }
        // Every older worker understands Ping. The value ties the answer to this question.
        let value = format!("worker-format:{:016x}", rand::random::<u64>());
        let ping = RelayPeerRequest::Ping {
            value: value.clone(),
        };
        let answer = Box::pin(self.send_remote_profile_request_once(
            &config,
            &binding.worker_kernel_id,
            ping,
        ))
        .await?;
        let RelayPeerResponse::Pong {
            value: received,
            relay_peer_protocol_version: Some(format),
            ..
        } = answer
        else {
            return Ok(());
        };
        if received != value || Some(format) == binding.relay_peer_protocol_version {
            return Ok(());
        }
        let _renewal = self.remote_binding_renewals.lock(agent_id).await;
        if self.owned.agent_store.set_remote_worker_format(
            agent_id,
            &binding.leased_agent_id,
            format,
        )? {
            crate::logging::info_with_fields(
                "daemon.remote_prompt_dispatch",
                "the worker of a leased agent speaks another connection format now",
                serde_json::json!({
                    "agent_id": agent_id,
                    "worker_kernel_id": binding.worker_kernel_id,
                    "leased_agent_id": binding.leased_agent_id,
                    "before": binding.relay_peer_protocol_version,
                    "now": format,
                }),
            );
        }
        Ok(())
    }
}
