// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Finds the worker an agent runs on. It owns all it needs, so the search, which waits for
//! the relay and for other machines, never keeps the app lock (row 1758).
use super::*;
use crate::runtime::projection::{
    DaemonConfigProjectionStore, RemoteRelayInventoryProjectionStore,
};

const REMOTE_KERNEL_REF_DISCOVERY_ATTEMPTS: usize = 20;
const REMOTE_KERNEL_REF_DISCOVERY_RETRY_DELAY_MS: u64 = 250;

#[derive(Clone)]
pub struct RemoteWorkerRoute {
    pub config: DaemonConfig,
    config_projection: DaemonConfigProjectionStore,
    pub relay_state: Arc<dyn RelayPeerPort>,
    pub provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    pub slices: crate::slice::SliceStore,
    pub inventory: RemoteRelayInventoryProjectionStore,
}

impl DaemonApp {
    pub fn remote_worker_route(&self) -> RemoteWorkerRoute {
        RemoteWorkerRoute {
            config: self.config.clone(),
            config_projection: self.config_projection.clone(),
            relay_state: self.relay_peer_port(),
            provider_account_profiles: self.provider_account_profiles.clone(),
            slices: self.slices.clone(),
            inventory: self.remote_relay_inventory_projection_store(),
        }
    }
}

impl RemoteWorkerRoute {
    pub async fn select_remote_kernel_for_machine_with_config(
        &self,
        machine_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
        since: tokio::time::Instant,
    ) -> Result<RelayKernelPresence, DaemonError> {
        let machine_ref = crate::config::DaemonConfig::resolve_registered_machine_ref(machine_ref)
            .unwrap_or_else(|| machine_ref.to_string());
        if self.can_use_connected_relay_inventory(&machine_ref, relay_config) {
            let (_, projected_kernels) = self.inventory.snapshot();
            if let Some(kernel) = select_remote_kernel(
                slice_recovery::ordinary_machine_workers(&self.slices, projected_kernels),
                &machine_ref,
                provider,
            ) {
                return Ok(kernel);
            }
        }
        let mut kernels =
            relay_discovery::list_live_kernels_for_machine(relay_config, &machine_ref).await?;
        // The grant can come from a list from before the machine connected: see
        // `find_kernel_or_machine`.
        if kernels.is_empty()
            && relay_config.relay_url == self.config.relay_url
            && !self.hosted_shared_slice_uses_connected_relay(&machine_ref)
            && relay_discovery::authorization::wait_for_newer_list(
                &self.config,
                &machine_ref,
                since,
                tokio::time::Instant::now(),
            )
            .await
        {
            let newer = crate::runtime::cloud_api_client::relay_metadata_discovery_config_to_find(
                &self.config,
                &machine_ref,
                Duration::ZERO,
            )
            .await?;
            kernels = relay_discovery::list_live_kernels_for_machine(&newer, &machine_ref).await?;
        }
        let kernels = slice_recovery::ordinary_machine_workers(&self.slices, kernels);
        let message = no_remote_kernel_available_message(&kernels, &machine_ref, provider);
        select_remote_kernel(kernels, &machine_ref, provider).ok_or_else(|| {
            DaemonError::NoRemoteKernelAvailable {
                machine_ref,
                provider: provider.to_string(),
                message,
            }
        })
    }

    /// The worker for an agent that a person or an agent orders to start now. Other agents that
    /// keep trying to reach the machine do not make it wait: it may ask for Cloud's list from the
    /// starts' own share.
    pub async fn worker_for_ordered_start(
        &self,
        kernel_ref: &str,
        provider: &str,
        relay_config: DaemonConfig,
    ) -> Result<RelayKernelPresence, DaemonError> {
        let ordered = tokio::time::Instant::now();
        let discovery = self
            .remote_worker_discovery_config(kernel_ref, relay_config)
            .await?;
        self.search_kernel_by_ref(kernel_ref, provider, &discovery, Some(ordered))
            .await
    }

    pub async fn select_remote_kernel_by_ref_with_config(
        &self,
        kernel_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
    ) -> Result<RelayKernelPresence, DaemonError> {
        self.search_kernel_by_ref(kernel_ref, provider, relay_config, None)
            .await
    }

    async fn search_kernel_by_ref(
        &self,
        kernel_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
        ordered: Option<tokio::time::Instant>,
    ) -> Result<RelayKernelPresence, DaemonError> {
        let kernel_ref = kernel_ref.trim();
        let expected_slice_worker =
            slice_recovery::recorded_slice_worker_id(&self.slices, kernel_ref)?;
        if expected_slice_worker.is_none() {
            let direct = self.relay_state.direct_worker(kernel_ref).await;
            if let Some(worker) = direct {
                return ensure_kernel_can_host_provider(worker, kernel_ref, provider);
            }
        }
        if self.can_use_connected_relay_inventory(kernel_ref, relay_config) {
            let (_, projected_kernels) = self.inventory.snapshot();
            if let Some(kernel) =
                projected_kernels
                    .iter()
                    .find(|kernel| match expected_slice_worker.as_deref() {
                        Some(expected) => kernel.kernel_id == expected,
                        None => kernel_presence_matches_ref(kernel, kernel_ref),
                    })
            {
                return ensure_kernel_can_host_provider(kernel.clone(), kernel_ref, provider);
            }
            // A machine name, as the machine and kernel pickers show it.
            if expected_slice_worker.is_none() {
                if let Some(kernel) = select_remote_kernel(
                    slice_recovery::ordinary_machine_workers(&self.slices, projected_kernels),
                    kernel_ref,
                    provider,
                ) {
                    return Ok(kernel);
                }
            }
        }
        // The relay resolves a machine name too, also before this kernel's own
        // inventory has synced; a refusal is final and needs no waiting.
        if expected_slice_worker.is_none() {
            match self
                .live_machine_worker(kernel_ref, provider, relay_config)
                .await
            {
                Ok(Some(kernel)) => return Ok(kernel),
                Ok(None) => {}
                Err(error) if relay_discovery::is_admission_refusal(&error) => {
                    return Err(self.kernel_ref_not_available(
                        kernel_ref,
                        provider,
                        &error,
                        Vec::new(),
                    ));
                }
                Err(_) => {}
            }
        }
        let mut grants = crate::runtime::cloud_api_client::SearchGrants::default();
        let mut renewed = None;
        let mut last_error = None;
        for attempt in 0..REMOTE_KERNEL_REF_DISCOVERY_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(
                    REMOTE_KERNEL_REF_DISCOVERY_RETRY_DELAY_MS,
                ))
                .await;
            }
            // An ordered start asks its own question before the first look, and only that one.
            let ordered = ordered.filter(|_| attempt == 0);
            let newer = if expected_slice_worker.is_none() && (attempt > 0 || ordered.is_some()) {
                self.renewed_discovery(&mut grants, kernel_ref, relay_config, ordered)
                    .await
            } else {
                None
            };
            if let Some(newer) = newer {
                let last = renewed.as_ref().unwrap_or(relay_config);
                let other_kernels = newer.relay_token != last.relay_token;
                // The look for a kernel below does not know machine names. A machine that
                // connected during the search is only found by its name here.
                if other_kernels {
                    if let Ok(Some(kernel)) =
                        self.live_machine_worker(kernel_ref, provider, &newer).await
                    {
                        return Ok(kernel);
                    }
                }
                renewed = Some(newer);
            }
            match relay_discovery::get_live_kernel(
                renewed.as_ref().unwrap_or(relay_config),
                expected_slice_worker.as_deref().unwrap_or(kernel_ref),
            )
            .await
            {
                Ok(kernel) => {
                    let kernel = slice_recovery::require_selected_slice_worker(
                        expected_slice_worker.as_deref(),
                        kernel,
                    )?;
                    return ensure_kernel_can_host_provider(kernel, kernel_ref, provider);
                }
                Err(error) => {
                    let refused = relay_discovery::is_admission_refusal(&error);
                    last_error = Some(error);
                    if refused {
                        break;
                    }
                }
            }
        }
        let error = last_error.unwrap_or_else(|| DaemonError::LocalTransport {
            operation: "select remote kernel",
            message: format!("kernel `{kernel_ref}` did not appear"),
        });
        let machines = if relay_discovery::is_admission_refusal(&error) {
            Vec::new()
        } else {
            relay_discovery::list_live_machines(relay_config)
                .await
                .unwrap_or_default()
        };
        Err(self.kernel_ref_not_available(kernel_ref, provider, &error, machines))
    }

    /// The live kernel of the machine `machine_ref` names that can run `provider` for others.
    async fn live_machine_worker(
        &self,
        machine_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
    ) -> Result<Option<RelayKernelPresence>, DaemonError> {
        let kernels =
            relay_discovery::list_live_kernels_for_machine(relay_config, machine_ref).await?;
        Ok(select_remote_kernel(
            slice_recovery::ordinary_machine_workers(&self.slices, kernels),
            machine_ref,
            provider,
        ))
    }

    /// A Cloud grant names the kernels online when it was made. A kernel that connects during
    /// the search is only found with a newer grant. `ordered` is when the start was ordered, for
    /// the question it has of its own.
    async fn renewed_discovery(
        &self,
        grants: &mut crate::runtime::cloud_api_client::SearchGrants,
        kernel_ref: &str,
        relay_config: &DaemonConfig,
        ordered: Option<tokio::time::Instant>,
    ) -> Option<DaemonConfig> {
        if relay_config.cloud_relay.is_some()
            || self.config.cloud_relay.is_none()
            || relay_config.relay_url != self.config.relay_url
            || self.hosted_shared_slice_uses_connected_relay(kernel_ref)
        {
            return None;
        }
        match ordered {
            Some(since) => {
                grants
                    .renew_for_start(&self.config, kernel_ref, since)
                    .await
            }
            None => grants.renew(&self.config, kernel_ref).await,
        }
    }

    pub fn kernel_ref_not_available(
        &self,
        kernel_ref: &str,
        provider: &str,
        error: &DaemonError,
        live_machines: Vec<chariox_relay::protocol::RelayMachinePresence>,
    ) -> DaemonError {
        let (_, projected_kernels) = self.inventory.snapshot();
        DaemonError::NoRemoteKernelAvailable {
            machine_ref: kernel_ref.to_string(),
            provider: provider.to_string(),
            message: format!(
                "{error}; {}",
                usable_kernel_refs_message(&projected_kernels, &live_machines, provider)
            ),
        }
    }

    pub fn can_use_connected_relay_inventory(
        &self,
        kernel_or_machine_ref: &str,
        relay_config: &DaemonConfig,
    ) -> bool {
        let current = self.config_projection.snapshot();
        relay_config.relay_url == current.relay_url
            && (relay_config.relay_token == current.relay_token
                || self.hosted_shared_slice_uses_connected_relay(kernel_or_machine_ref))
    }

    pub fn slice_relay_config_for_kernel_ref(&self, kernel_ref: &str) -> Option<DaemonConfig> {
        let slice = self.resolve_slice_by_connected_worker_ref(kernel_ref)?;
        self.config.slice_relay_override(&slice)
    }

    pub fn hosted_shared_slice_uses_connected_relay(&self, kernel_ref: &str) -> bool {
        self.resolve_slice_by_connected_worker_ref(kernel_ref)
            .and_then(|slice| slice.relay_endpoint)
            .is_some_and(|endpoint| {
                !endpoint.private && self.config.relay_url_uses_cloud_profile(&endpoint.url)
            })
    }

    pub fn resolve_slice_by_connected_worker_ref(
        &self,
        worker_ref: &str,
    ) -> Option<crate::slice::SliceRecord> {
        self.slices
            .resolve_by_worker_kernel_ref(worker_ref)
            .or_else(|| {
                let (_, projected_kernels) = self.inventory.snapshot();
                let worker = projected_kernels
                    .iter()
                    .find(|kernel| kernel_presence_matches_ref(kernel, worker_ref))?;
                let slice = [
                    worker.kernel_alias.as_deref(),
                    worker.relay_alias.as_deref(),
                    worker.machine_alias.as_deref(),
                    Some(worker.machine_id.as_str()),
                ]
                .into_iter()
                .flatten()
                .find_map(|candidate| self.slices.resolve_by_worker_kernel_ref(candidate));
                slice
            })
    }

    pub fn remote_account_materialization_target_kind(
        &self,
        kernel_ref: &str,
    ) -> crate::account_profile::ProviderAccountMaterializationTargetKind {
        if self
            .resolve_slice_by_connected_worker_ref(kernel_ref)
            .is_some()
        {
            crate::account_profile::ProviderAccountMaterializationTargetKind::Slice
        } else {
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker
        }
    }

    /// Whether `kernel_ref` can be reached without asking Cloud: the worker of a slice of this
    /// kernel or a machine paired directly.
    pub async fn is_found_without_cloud(&self, kernel_ref: &str) -> bool {
        self.resolve_slice_by_connected_worker_ref(kernel_ref)
            .is_some()
            || self.relay_state.direct_worker(kernel_ref).await.is_some()
            || self
                .relay_state
                .discover_paired_worker(&self.config, kernel_ref)
                .await
                .is_ok_and(|worker| worker.is_some())
    }

    pub async fn remote_worker_discovery_config(
        &self,
        kernel_ref: &str,
        config: DaemonConfig,
    ) -> Result<DaemonConfig, DaemonError> {
        if !self.hosted_shared_slice_uses_connected_relay(kernel_ref) {
            let ordinary =
                slice_recovery::recorded_slice_worker_id(&self.slices, kernel_ref)?.is_none();
            if ordinary
                && self
                    .relay_state
                    .discover_paired_worker(&config, kernel_ref)
                    .await?
                    .is_some()
            {
                return Ok(config);
            }
            return crate::runtime::cloud_api_client::relay_metadata_discovery_config_to_find(
                &config,
                kernel_ref,
                Duration::ZERO,
            )
            .await;
        }
        let profile = config
            .cloud_relay
            .clone()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "discover hosted slice worker",
                message: "hosted shared slice requires a Cloud relay profile".to_string(),
            })?;
        let token = crate::runtime::cloud_api_client::issue_cloud_slice_discovery_token(
            &profile,
            &self.config.daemon_id,
            kernel_ref,
        )
        .await?;
        Ok(relay_discovery::with_metadata_token(&config, token.token))
    }

    pub fn worker_worktree_id_for_kernel_ref(
        &self,
        kernel_ref: &str,
        requested_worktree_id: Option<String>,
    ) -> Option<String> {
        self.resolve_slice_by_connected_worker_ref(kernel_ref)
            .map(|slice| {
                slice
                    .development_publication
                    .map(|publication| publication.primary_repository_path)
                    .unwrap_or_else(|| "/workspace".to_string())
            })
            .or(requested_worktree_id)
    }

    pub async fn resolve_agent_move_kernel(
        &self,
        agent: &AgentInstance,
        kernel_id: &str,
    ) -> Result<(RelayKernelPresence, Option<DaemonConfig>), DaemonError> {
        let relay_override = self.slice_relay_config_for_kernel_ref(kernel_id);
        let relay = relay_override
            .clone()
            .unwrap_or_else(|| self.config.clone());
        let discovery = self
            .remote_worker_discovery_config(kernel_id, relay)
            .await?;
        let worker = self
            .select_remote_kernel_by_ref_with_config(kernel_id, agent.provider(), &discovery)
            .await?;
        Ok((worker, relay_override))
    }

    pub async fn resolve_agent_move_destination(
        &self,
        agent: &AgentInstance,
        reference: &str,
    ) -> Result<(RelayKernelPresence, Option<DaemonConfig>), DaemonError> {
        let (_, projected) = self.inventory.snapshot();
        if reference.starts_with("kernel-")
            || slice_recovery::recorded_slice_worker_id(&self.slices, reference)?.is_some()
            || projected
                .iter()
                .any(|kernel| kernel_presence_matches_ref(kernel, reference))
        {
            return self.resolve_agent_move_kernel(agent, reference).await;
        }
        let since = tokio::time::Instant::now();
        let relay_override = self.slice_relay_config_for_kernel_ref(reference);
        let relay = relay_override
            .clone()
            .unwrap_or_else(|| self.config.clone());
        let discovery = self
            .remote_worker_discovery_config(reference, relay)
            .await?;
        let worker = self
            .select_remote_kernel_for_machine_with_config(
                reference,
                agent.provider(),
                &discovery,
                since,
            )
            .await?;
        Ok((worker, relay_override))
    }
}
