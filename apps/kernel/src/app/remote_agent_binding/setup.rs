// SPDX-License-Identifier: AGPL-3.0-only

//! Sets an agent up on its worker: lease, account, leased agent. Every step waits for the
//! other machine, which may be waiting for this one at the same moment, so nothing here can
//! reach the app: the caller plans under the app lock, runs this without it and commits
//! under the lock again (row 1758).
use super::worker_route::RemoteWorkerRoute;
use super::*;

pub(crate) type BindingAuthorizer = Arc<dyn Fn() -> Result<(), DaemonError> + Send + Sync>;

/// The settings the worker's copy of the agent is made with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemoteExecutionSettings {
    pub(super) execution_mode: crate::provider::AgentExecutionMode,
    pub(super) permission_level: crate::provider::AgentPermissionLevel,
    pub(super) workspace_live_sync_mode: crate::config::WorkspaceLiveSyncMode,
}

impl DaemonApp {
    pub(super) fn remote_execution_settings(
        &self,
        agent: &AgentInstance,
    ) -> Result<RemoteExecutionSettings, DaemonError> {
        let session = self.sessions.get_session(agent.session_id())?;
        let effective = self
            .agents
            .effective_execution_config(&session, agent, &self.sessions);
        Ok(RemoteExecutionSettings {
            execution_mode: effective.mode,
            permission_level: effective.permission_level,
            workspace_live_sync_mode:
                crate::provider::provider_workspace_live_sync_mode_for_session(
                    agent.provider(),
                    &self.config,
                    Some(&session),
                ),
        })
    }
}

pub(super) struct RemoteBindingSetup {
    pub(super) authorizer: BindingAuthorizer,
    pub(super) route: RemoteWorkerRoute,
    pub(super) agent: AgentInstance,
    pub(super) worker: RelayKernelPresence,
    pub(super) worktree_id: Option<String>,
    pub(super) worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    pub(super) relay_override: Option<DaemonConfig>,
    pub(super) settings: RemoteExecutionSettings,
    /// A moved agent takes the lease its Move was admitted for.
    pub(super) move_identity: Option<crate::agent_move::AgentMoveIdentity>,
}

/// What the worker holds for the agent. The home has recorded nothing yet: commit it, or
/// `release` it so the worker keeps no agent the home does not know.
pub(crate) struct EstablishedRemoteBinding {
    pub(super) remote_execution: RemoteAgentBinding,
    pub(super) worker_model: Option<String>,
    pub(super) worker_effort: Option<String>,
    pub(super) worker_service_tier: Option<String>,
    link: WorkerLink,
}

impl EstablishedRemoteBinding {
    #[cfg(test)]
    pub(super) fn for_tests(
        app: &DaemonApp,
        agent: &AgentInstance,
        binding: RemoteAgentBinding,
    ) -> Self {
        Self {
            link: WorkerLink {
                relay_config: app.config().clone(),
                relay_state: app.relay_client_state(),
                target: ClientTarget {
                    daemon_id: Some(binding.worker_kernel_id.clone()),
                    daemon_alias: None,
                },
                use_connected_relay: false,
            },
            remote_execution: binding,
            worker_model: agent.model().map(ToOwned::to_owned),
            worker_effort: agent.effort().map(ToOwned::to_owned),
            worker_service_tier: agent.service_tier().map(ToOwned::to_owned),
        }
    }

    pub(super) async fn release(&self) {
        self.link
            .release(
                &self.remote_execution.execution_lease_id,
                Some(&self.remote_execution.leased_agent_id),
            )
            .await;
    }
}

struct WorkerLink {
    relay_config: DaemonConfig,
    relay_state: Arc<tokio::sync::RwLock<RelayClientState>>,
    target: ClientTarget,
    use_connected_relay: bool,
}

impl WorkerLink {
    async fn send(
        &self,
        request: RelayPeerRequest,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<RelayPeerResponse, DaemonError> {
        let timeout = request.off_lock_response_timeout(Duration::from_millis(
            self.relay_config.relay_request_timeout_ms,
        ));
        if self.use_connected_relay {
            send_peer_request_via_connected_relay_authorized(
                &self.relay_config,
                &self.relay_state,
                self.target.clone(),
                request,
                timeout,
                authorize,
            )
            .await
        } else {
            send_peer_request_via_temporary_connection_authorized(
                &self.relay_config,
                self.target.clone(),
                request,
                timeout,
                authorize,
            )
            .await
        }
    }

    async fn release(&self, lease_id: &str, leased_agent_id: Option<&str>) {
        if let Some(leased_agent_id) = leased_agent_id {
            let request = RelayPeerRequest::DestroyLeasedAgent {
                leased_agent_id: leased_agent_id.to_string(),
            };
            let _ = self.send(request, &|| Ok(())).await;
        }
        let request = RelayPeerRequest::DestroyExecutionLease {
            lease_id: lease_id.to_string(),
        };
        let _ = self.send(request, &|| Ok(())).await;
    }

    async fn remember_public_key(&self, worker: &RelayKernelPresence) -> Result<(), DaemonError> {
        let changed = || DaemonError::LocalTransport {
            operation: "bind remote worker identity",
            message: format!(
                "remote worker `{}` changed its public key",
                worker.kernel_id
            ),
        };
        if !DaemonConfig::claim_relay_peer_public_key(&worker.kernel_id, &worker.public_key)? {
            return Err(changed());
        }
        let Some(relay_url) = self.relay_config.relay_url.as_deref() else {
            return Ok(());
        };
        let mut state = self.relay_state.write().await;
        if state.connected()
            && state.connected_relay_url().as_deref() == Some(relay_url)
            && !state.claim_peer_public_key(&worker.kernel_id, &worker.public_key)
        {
            return Err(changed());
        }
        Ok(())
    }
}

impl RemoteBindingSetup {
    pub(super) async fn establish(self) -> Result<EstablishedRemoteBinding, DaemonError> {
        (self.authorizer)()?;
        let kernel_id = &self.worker.kernel_id;
        let use_connected_relay = self
            .route
            .hosted_shared_slice_uses_connected_relay(kernel_id)
            || self
                .route
                .relay_state
                .read()
                .await
                .direct_worker(kernel_id)
                .is_some();
        let link = WorkerLink {
            relay_config: self
                .relay_override
                .clone()
                .unwrap_or_else(|| self.route.config.clone()),
            relay_state: self.route.relay_state.clone(),
            target: ClientTarget {
                daemon_id: Some(kernel_id.clone()),
                daemon_alias: None,
            },
            use_connected_relay,
        };
        link.remember_public_key(&self.worker).await?;
        let (lease_id, protocol_version) = self.create_lease(&link).await?;
        let mut leased_agent_id = None;
        match self
            .fill_lease(&link, &lease_id, protocol_version, &mut leased_agent_id)
            .await
        {
            Ok((remote_execution, leased_agent)) => Ok(EstablishedRemoteBinding {
                remote_execution,
                worker_model: leased_agent.model,
                worker_effort: leased_agent.effort,
                worker_service_tier: leased_agent.service_tier,
                link,
            }),
            Err(error) => {
                link.release(&lease_id, leased_agent_id.as_deref()).await;
                Err(error)
            }
        }
    }

    async fn create_lease(&self, link: &WorkerLink) -> Result<(String, u32), DaemonError> {
        let request = match &self.move_identity {
            Some(identity) => RelayPeerRequest::AgentMove {
                request: crate::agent_move::peer::AgentMovePeerRequest::CreateLease {
                    identity: identity.clone(),
                    home_agent_metaagent: self.agent.is_metaagent(),
                },
            },
            None => RelayPeerRequest::CreateExecutionLease {
                home_kernel_id: self.route.config.daemon_id.clone(),
                home_session_id: self.agent.session_id().to_string(),
                home_agent_id: self.agent.id().to_string(),
                home_agent_metaagent: self.agent.is_metaagent(),
                owner_user_id: self.agent.owner_user_id().to_string(),
            },
        };
        match link.send(request, self.authorizer.as_ref()).await? {
            RelayPeerResponse::ExecutionLeaseCreated {
                lease,
                relay_peer_protocol_version,
            }
            | RelayPeerResponse::AgentMove {
                response:
                    crate::agent_move::peer::AgentMovePeerResponse::LeaseCreated {
                        lease,
                        relay_peer_protocol_version,
                    },
            } => Ok((lease.id, relay_peer_protocol_version)),
            other => Err(DaemonError::LocalTransport {
                operation: "create remote execution lease",
                message: format!("unexpected peer response: {other:?}"),
            }),
        }
    }

    async fn fill_lease(
        &self,
        link: &WorkerLink,
        lease_id: &str,
        protocol_version: u32,
        leased_agent_id: &mut Option<String>,
    ) -> Result<(RemoteAgentBinding, crate::execution_lease::LeasedAgent), DaemonError> {
        if protocol_version < MINIMUM_RELAY_PEER_RUNTIME_VERSION {
            return Err(DaemonError::LocalTransport {
                operation: "create remote execution lease",
                message: format!(
                    "remote worker `{}` uses relay peer protocol {protocol_version}, but this home kernel requires {MINIMUM_RELAY_PEER_RUNTIME_VERSION}. Upgrade and restart the worker kernel, then retry the remote agent.",
                    self.worker.kernel_id,
                ),
            });
        }
        let account = self.ensure_account(link, lease_id).await?;
        let agent = &self.agent;
        let request = RelayPeerRequest::SpawnLeasedAgent {
            lease_id: lease_id.to_string(),
            provider: agent.provider().to_string(),
            account_profile: worker_account_profile_for_spawn(
                agent.provider_account_profile(),
                account.as_ref(),
            ),
            model: agent.model().map(ToOwned::to_owned),
            effort: agent.effort().map(ToOwned::to_owned),
            service_tier: agent.service_tier().map(ToOwned::to_owned),
            service_tier_inherited: agent.service_tier_inherited().then_some(true),
            execution_mode: Some(self.settings.execution_mode),
            permission_level: Some(self.settings.permission_level),
            workspace_live_sync_mode: Some(self.settings.workspace_live_sync_mode),
            worktree_id: self.worktree_id.clone(),
            worktree_placement: self.worktree_placement.clone(),
        };
        let leased_agent = match link.send(request, self.authorizer.as_ref()).await? {
            RelayPeerResponse::LeasedAgentSpawned { leased_agent } => leased_agent,
            other => {
                return Err(DaemonError::LocalTransport {
                    operation: "spawn remote leased agent",
                    message: format!("unexpected peer response: {other:?}"),
                });
            }
        };
        *leased_agent_id = Some(leased_agent.id.clone());
        (self.authorizer)()?;
        let relay = self.relay_override.as_ref();
        let binding = RemoteAgentBinding {
            worker_kernel_id: self.worker.kernel_id.clone(),
            worker_machine_id: self.worker.machine_id.clone(),
            execution_lease_id: lease_id.to_string(),
            leased_agent_id: leased_agent.id.clone(),
            active_worker_provider_run_id: None,
            relay_url: relay.and_then(|config| config.relay_url.clone()),
            relay_token: relay.and_then(|config| config.relay_token.clone()),
            relay_peer_protocol_version: Some(protocol_version),
            // The agent runs in the checkout the worker created, not the folder it started from.
            worker_worktree_id: leased_agent
                .created_worktree_id
                .clone()
                .or_else(|| self.worktree_id.clone()),
        };
        Ok((binding, leased_agent))
    }

    /// The account the worker's agent runs with, sent over first when the worker has no copy.
    async fn ensure_account(
        &self,
        link: &WorkerLink,
        lease_id: &str,
    ) -> Result<Option<crate::account_profile::ProviderAccountReplicaMetadata>, DaemonError> {
        use crate::account_profile::ProviderAccountMaterializationState as State;
        let agent = &self.agent;
        if !remote_binding_uses_account_materialization(agent.provider()) {
            return Ok(None);
        }
        let profiles = &self.route.provider_account_profiles;
        let target_kind = self
            .route
            .remote_account_materialization_target_kind(&self.worker.kernel_id);
        let target_ref = &self.worker.kernel_id;
        let owner_user_id = crate::account_profile::provider_account_authority_owner_user_id(
            &self.route.config,
            agent.owner_user_id(),
        );
        let source = profiles.get(
            &owner_user_id,
            agent.provider(),
            agent.provider_account_profile(),
        )?;
        if let Some(installed) = installed_remote_account_metadata(
            &source,
            target_kind,
            target_ref,
            agent.owner_user_id(),
        ) {
            return Ok(Some(installed));
        }
        let record = |state: State, last_error: Option<&str>| {
            profiles
                .update_materialization_status(
                    &owner_user_id,
                    agent.provider(),
                    agent.provider_account_profile(),
                    crate::account_profile::ProviderAccountMaterializationStatus {
                        target_kind,
                        target_ref: target_ref.clone(),
                        state,
                        observed_at_ms: crate::session::unix_epoch_ms(),
                        last_error: last_error.map(str::to_string),
                    },
                )
                .map(drop)
        };
        let mut materialization = profiles
            .export_materialization(
                &owner_user_id,
                agent.provider(),
                agent.provider_account_profile(),
            )
            .inspect_err(|_| {
                let _ = record(State::Error, Some("account materialization export failed"));
            })?;
        // The home registry aliases the configured Cloud owner to `local`.
        // The worker lease remains scoped to the runtime owner identity, so
        // stamp that identity on the encrypted replica envelope.
        materialization.profile.owner_user_id = agent.owner_user_id().to_string();
        strip_worker_lease_credentials(target_kind, agent.provider(), &mut materialization);
        let expected = materialization.profile.clone();
        let credentialless = materialization.is_credentialless_opencode();
        let request = RelayPeerRequest::EnsureRemoteProviderAccount {
            context: crate::transport::relay_peer::RemoteProviderAccountSyncContext {
                home_kernel_id: self.route.config.daemon_id.clone(),
                home_session_id: agent.session_id().to_string(),
                home_agent_id: agent.id().to_string(),
                execution_lease_id: lease_id.to_string(),
            },
            materialization,
        };
        let response = link
            .send(request, self.authorizer.as_ref())
            .await
            .inspect_err(|_| {
                let _ = record(State::Error, Some("account materialization failed"));
            })?;
        let Some(confirmed) = remote_provider_account_confirmed(&response, &expected) else {
            let _ = record(
                State::Error,
                Some("worker rejected account materialization"),
            );
            return Err(DaemonError::LocalTransport {
                operation: "materialize remote provider account",
                message: format!("unexpected peer response: {response:?}"),
            });
        };
        // The home's own record says "installed" only for the copy it made; a login the worker
        // already held is asked about again.
        if !credentialless && confirmed.profile_id == expected.profile_id {
            record(State::Materialized, None)?;
        }
        Ok(Some(confirmed))
    }
}
