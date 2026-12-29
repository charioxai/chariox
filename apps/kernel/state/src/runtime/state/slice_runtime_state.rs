// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[derive(Debug, Clone)]
pub struct SliceAgentRelaunchManifest {
    pub session_id: String,
    pub agent_id: String,
    pub owner_user_id: String,
    pub source_remote_execution: crate::agent::RemoteAgentBinding,
    pub execution_mode: crate::provider::AgentExecutionMode,
    pub permission_level: crate::provider::AgentPermissionLevel,
    pub existing_provider_run_id: Option<String>,
    /// Set only for an agent whose provider ran in a native terminal when the slice stopped.
    /// Every other agent's provider starts with its next prompt, the way its first one did: a
    /// relaunched native terminal that no client drives stops at Claude's workspace-trust
    /// question, and the first prompt typed into it answers "No, exit".
    pub native_terminal: Option<SliceAgentNativeTerminal>,
}

/// The provider selection a slice start relaunches in a native terminal.
#[derive(Debug, Clone)]
pub struct SliceAgentNativeTerminal {
    pub adapter_key: String,
    pub provider: String,
    pub account_profile: String,
    pub model: String,
    pub variant: Option<String>,
    pub provider_session_id: Option<String>,
}

impl KernelRuntimeState {
    pub fn list_slices(&self) -> Vec<crate::slice::SliceRecord> {
        self.owned.slice_store.list()
    }

    /// The provider auth found in the running Docker slices; callers that overlap share one pass.
    pub async fn inspect_running_slice_provider_auth(
        &self,
        candidates: Vec<crate::slice::SliceRecord>,
    ) -> Result<super::slice_auth_inspection::DetectedProviderAuth, DaemonError> {
        match &*self.slice_auth_inspections.inspect(candidates).await {
            Ok(detected) => Ok(detected.clone()),
            Err(message) => Err(DaemonError::LocalTransport {
                operation: "slice.auth.inspect",
                message: message.clone(),
            }),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn create_slice(
        &self,
        request: crate::local::CreateSliceRequest,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.create_slice_with_agent_lifetime(request, false).await
    }

    pub async fn create_slice_with_agent_lifetime(
        &self,
        request: crate::local::CreateSliceRequest,
        delete_when_unused: bool,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        if request.backend == crate::slice::SliceBackendKind::LocalDocker
            && crate::slice::local_docker_slices_unavailable()
        {
            // A permanent fact about this machine, in the kernel's own words: every
            // caller, including a grant holder or sudo turn, reads it and picks another machine.
            return Err(DaemonError::MachineRequest {
                code: "slice_service_missing".to_string(),
                message: "This machine cannot run slices: its Chariox release has no slice service. Create the slice on a machine that runs slices.".to_string(),
            });
        }
        let config = self.owned.config_projection.snapshot();
        self.refuse_unhostable_slice_worker(
            request.worker_kernel_ref.as_deref(),
            &request.backend,
        )?;
        self.validate_slice_development_selection(
            request.development.as_ref(),
            &request.backend,
            request.workspace_id.as_deref(),
            request.worktree_id.as_deref(),
            request.source_slice_ref.as_deref(),
        )?;
        let development_storage_parent = (request.development.is_some()
            && request.backend == crate::slice::SliceBackendKind::LocalDocker)
            .then(|| self.prepare_slice_development_storage_parent(&config))
            .transpose()?;
        let from_saved_state = match request.from_saved_state.as_deref() {
            Some(state_ref) => Some(self.owned.slice_store.saved_state(state_ref)?),
            None if request.base == Some(crate::local::SliceCreateBase::Clean) => None,
            None => crate::slice::default_local_docker_saved_state(
                &crate::slice::LocalDockerSliceOptions::from_config(&config),
                request.backend.clone(),
                &request.os,
            )?,
        };
        let mut slice = self.owned.slice_store.create_with_agent_lifetime(
            &config.daemon_id,
            &config.host_machine_id,
            crate::slice::CreateSliceInput {
                source_slice_ref: request.source_slice_ref,
                name: request.name,
                backend: request.backend,
                os: request.os,
                display_mode: request.display_mode,
                display_backend: request.display_backend,
                workspace_id: request.workspace_id,
                worktree_id: request.worktree_id,
                workspace_mount: request.workspace_mount,
                development: request.development,
                worker_kernel_ref: request.worker_kernel_ref,
                display_url: request.display_url,
                provider_auth: Vec::new(),
                from_saved_state,
                now_ms: crate::session::unix_epoch_ms(),
            },
            delete_when_unused,
        )?;
        if let Some(storage_parent) = development_storage_parent {
            let storage_root = storage_parent.join(&slice.id);
            slice = self.owned.slice_store.set_development_storage_root(
                &slice.id,
                storage_root
                    .to_str()
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "slice.development.storage",
                        message: "slice development storage path is not portable UTF-8".to_string(),
                    })?
                    .to_string(),
                crate::session::unix_epoch_ms(),
            )?;
        }
        self.append_slice_durable_event("slice.created", &slice)?;
        self.record_slice_audit_event(&slice, "create", "completed", None, None)?;
        Ok(slice)
    }

    /// Cloud-hosted slice workers register under the identity this kernel mints, so a request that
    /// names another worker could only fail at start, after leaving a record that blocks that
    /// machine. Refuse before any record exists.
    pub fn refuse_unhostable_slice_worker(
        &self,
        worker_kernel_ref: Option<&str>,
        backend: &crate::slice::SliceBackendKind,
    ) -> Result<(), DaemonError> {
        let config = self.owned.config_projection.snapshot();
        let config = &config;
        let Some(worker) = worker_kernel_ref.filter(|worker| !worker.trim().is_empty()) else {
            return Ok(());
        };
        if *backend != crate::slice::SliceBackendKind::LocalDocker
            || !crate::runtime::cloud_relay_control::hosted_slice_launch(config)
            || crate::slice::machine_scoped_slice_worker_ref(worker, &config.host_machine_id)
        {
            return Ok(());
        }
        crate::logging::warn_with_fields(
            "daemon.slice",
            "refused a hosted slice naming another worker kernel",
            serde_json::json!({ "worker_kernel_ref": worker, "machine_id": config.host_machine_id }),
        );
        Err(DaemonError::MachineRequest {
            code: "slice_placement_unavailable".to_string(),
            message: "A new slice runs on this machine and cannot be placed on another one. To run the agent on that machine, spawn it there without --slice; to use a slice, spawn with --slice new and no --kernel.".to_string(),
        })
    }

    pub fn resolve_slice(&self, slice_ref: &str) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.owned.slice_store.resolve(slice_ref)
    }

    pub async fn reconcile_slice_agent_attachments(
        &self,
        slice: &crate::slice::SliceRecord,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let mut current = slice.clone();
        let config = self.owned.config_projection.snapshot();
        let recorded_slices = self.owned.slice_store.list();
        let missing_attachments = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter_map(|agent| {
                let remote = agent.remote_execution()?;
                let targets_slice = crate::slice::recorded_slice_for_worker(
                    &config,
                    &recorded_slices,
                    &remote.worker_kernel_id,
                    &remote.worker_machine_id,
                )
                .is_some_and(|record| record.id == slice.id);
                (targets_slice
                    && !slice
                        .agent_ids
                        .iter()
                        .any(|agent_id| agent_id == agent.id()))
                .then(|| crate::slice::SliceAgentAttachment {
                    slice_ref: slice.id.clone(),
                    session_id: agent.session_id().to_string(),
                    agent_id: agent.id().to_string(),
                })
            })
            .collect::<Vec<_>>();
        for attached in self
            .owned
            .slice_store
            .attach_agents(missing_attachments, crate::session::unix_epoch_ms())?
        {
            current = attached;
            self.append_slice_durable_event("slice.updated", &current)?;
        }

        for agent_id in current.agent_ids.clone() {
            let matches_canonical_agent = self
                .owned
                .agent_store
                .get_agent(&agent_id)
                .ok()
                .is_some_and(|agent| {
                    let session_exists = self
                        .owned
                        .session_store
                        .get_session(agent.session_id())
                        .is_ok();
                    let remote = agent.remote_execution();
                    session_exists
                        && remote.is_some_and(|remote| {
                            crate::slice::retained_slice_attachment_matches(
                                &config,
                                &recorded_slices,
                                &current,
                                &remote.worker_kernel_id,
                                &remote.worker_machine_id,
                            )
                        })
                });
            if !matches_canonical_agent {
                current = self.owned.slice_store.detach_agent(
                    &current.id,
                    &agent_id,
                    crate::session::unix_epoch_ms(),
                )?;
                self.append_slice_durable_event("slice.updated", &current)?;
            }
        }

        for session_id in current.session_ids.clone() {
            if self.owned.session_store.get_session(&session_id).is_err() {
                current = self.owned.slice_store.detach_session(
                    &current.id,
                    &session_id,
                    crate::session::unix_epoch_ms(),
                )?;
                self.append_slice_durable_event("slice.updated", &current)?;
            }
        }
        Ok(current)
    }

    pub fn slice_agent_relaunch_manifests(
        &self,
        slice: &crate::slice::SliceRecord,
        operation: &'static str,
    ) -> Result<Vec<SliceAgentRelaunchManifest>, DaemonError> {
        let mut busy_agents = Vec::new();
        let mut manifests = Vec::new();
        for agent_id in &slice.agent_ids {
            let agent = self.owned.agent_store.get_agent(agent_id)?;
            let session = self.owned.session_store.get_session(agent.session_id())?;
            let source_remote_execution = agent.remote_execution().cloned().ok_or_else(|| {
                DaemonError::LocalTransport {
                    operation,
                    message: format!(
                        "cannot relaunch slice agent `{}` because its remote execution binding is missing; detach the stale agent or start it again",
                        agent.id()
                    ),
                }
            })?;
            let effective_config =
                crate::session::effective_agent_execution_config(&session, Some(&agent));
            if self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent.id())
                .is_some()
            {
                busy_agents.push(agent.id().to_string());
                continue;
            }
            let projected_run = self
                .owned
                .provider_store
                .get_run_for_agent(session.id(), agent.id())
                .or_else(|| {
                    self.owned
                        .provider_run_projection
                        .get_for_agent(session.id(), agent.id())
                });
            let manifest = if let Some(run) = projected_run {
                if run.state() == crate::provider::ProviderRunState::Starting {
                    busy_agents.push(agent.id().to_string());
                    continue;
                }
                let native_terminal = (run.client_interface()
                    == crate::provider::ProviderClientInterface::NativeTui)
                    .then(|| SliceAgentNativeTerminal {
                        adapter_key: run.adapter_key().to_string(),
                        provider: run.provider().to_string(),
                        account_profile: run.account_profile().to_string(),
                        model: run.model().to_string(),
                        variant: run.variant().or_else(|| agent.effort()).map(str::to_string),
                        provider_session_id: run
                            .provider_session_id()
                            .or_else(|| run.resume_state().provider_session_id(run.adapter_key()))
                            .map(str::to_string),
                    });
                SliceAgentRelaunchManifest {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    owner_user_id: agent.owner_user_id().to_string(),
                    source_remote_execution: source_remote_execution.clone(),
                    execution_mode: effective_config.mode,
                    permission_level: effective_config.permission_level,
                    existing_provider_run_id: Some(run.id().to_string()),
                    native_terminal,
                }
            } else {
                SliceAgentRelaunchManifest {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    owner_user_id: agent.owner_user_id().to_string(),
                    source_remote_execution,
                    execution_mode: effective_config.mode,
                    permission_level: effective_config.permission_level,
                    existing_provider_run_id: None,
                    native_terminal: None,
                }
            };
            manifests.push(manifest);
        }
        if !busy_agents.is_empty() {
            return Err(DaemonError::LocalTransport {
                operation,
                message: busy_slice_agents_message(operation, &busy_agents),
            });
        }
        Ok(manifests)
    }

    pub async fn park_slice_agent_provider_runs(
        &self,
        manifests: &[SliceAgentRelaunchManifest],
    ) -> Result<(), DaemonError> {
        for manifest in manifests {
            if let Some(run_id) = manifest.existing_provider_run_id.as_deref() {
                if let Ok(run) = self.owned.provider_store.get_run(run_id) {
                    if run.state() != crate::provider::ProviderRunState::Ended {
                        if let Ok(outcome) = self
                            .owned
                            .provider_store
                            .terminate_run_provider_only(&manifest.session_id, run_id)
                        {
                            self.owned.clear_active_provider_run_session_pointer(
                                &manifest.session_id,
                                outcome.run().id(),
                            )?;
                            self.owned
                                .provider_run_projection
                                .update(outcome.into_run());
                        }
                    }
                } else if let Some(projected_run) = self.owned.provider_run_projection.get(run_id) {
                    if projected_run.state() != crate::provider::ProviderRunState::Ended {
                        self.owned
                            .end_projected_provider_run(&manifest.session_id, projected_run)?;
                    }
                }
                let _ = self.retire_provider_run_process(run_id).await;
            }
            let _ = self
                .owned
                .agent_store
                .set_remote_execution_active_worker_provider_run_id(&manifest.agent_id, None)?;
        }
        Ok(())
    }

    pub async fn rebind_and_relaunch_slice_agents(
        &self,
        manifests: Vec<SliceAgentRelaunchManifest>,
        worker: &chariox_relay::protocol::RelayKernelPresence,
        operation: &crate::slice::SliceOperationGuard,
    ) -> Result<(), DaemonError> {
        for manifest in manifests {
            let source_agent = self.owned.agent_store.get_agent(&manifest.agent_id)?;
            let source_session = self.owned.session_store.get_session(&manifest.session_id)?;
            let current_binding = source_agent.remote_execution().ok_or_else(|| {
                DaemonError::LocalTransport {
                    operation: "slice.agent.relaunch",
                    message: format!(
                        "cannot relaunch slice agent `{}` because its remote execution binding disappeared; retry /slice start",
                        manifest.agent_id
                    ),
                }
            })?;
            if !same_slice_relaunch_source_binding(
                current_binding,
                &manifest.source_remote_execution,
            ) {
                return Err(DaemonError::LocalTransport {
                    operation: "slice.agent.relaunch",
                    message: format!(
                        "cannot relaunch slice agent `{}` because its remote execution binding changed; retry /slice start",
                        manifest.agent_id
                    ),
                });
            }
            let current_config = crate::session::effective_agent_execution_config(
                &source_session,
                Some(&source_agent),
            );
            if current_config.mode != manifest.execution_mode
                || current_config.permission_level != manifest.permission_level
            {
                return Err(DaemonError::LocalTransport {
                    operation: "slice.agent.relaunch",
                    message: format!(
                        "cannot relaunch slice agent `{}` because its execution permissions changed; retry /slice start",
                        manifest.agent_id
                    ),
                });
            }
            let rebound = self
                .refresh_remote_agent_binding_on_slice(&manifest.agent_id, worker, operation)
                .await?;
            self.append_agent_durable_event("agent.remote_binding_refreshed", &rebound, None)
                .await?;

            let Some(terminal) = manifest.native_terminal.as_ref() else {
                continue;
            };
            let request = crate::local::LaunchProviderRunRequest {
                session_id: manifest.session_id.clone(),
                agent_id: Some(manifest.agent_id.clone()),
                adapter_key: terminal.adapter_key.clone(),
                provider: terminal.provider.clone(),
                account_profile: terminal.account_profile.clone(),
                model: terminal.model.clone(),
                variant: terminal.variant.clone(),
                // The previous structured endpoint is worker-local and points at the provider
                // server that was stopped with the old slice.
                structured_endpoint: None,
                provider_session_id: terminal.provider_session_id.clone(),
                native_tui: true,
                native_checkpoint_binding: None,
            };
            let response = self
                .launch_remote_native_provider_run(&request, &manifest.owner_user_id)
                .await?;
            validate_slice_agent_relaunch_response(&manifest.agent_id, terminal, response)?;
        }
        Ok(())
    }

    pub fn begin_slice_operation(
        &self,
        slice_ref: &str,
        operation: &'static str,
    ) -> Result<crate::slice::SliceOperationGuard, DaemonError> {
        self.owned
            .slice_store
            .try_begin_operation(slice_ref, operation)
    }

    /// For the operations that first call `finish_pending_slice_backup_restore`.
    pub fn begin_slice_operation_after_restore_recovery(
        &self,
        slice_ref: &str,
        operation: &'static str,
    ) -> Result<crate::slice::SliceOperationGuard, DaemonError> {
        self.owned
            .slice_store
            .try_begin_operation_after_restore_recovery(slice_ref, operation)
    }

    pub async fn ensure_slice_private_relay_home_connection(
        &self,
        slice_id: &str,
        relay_url: String,
        relay_token: String,
    ) -> Result<(), DaemonError> {
        self.owned
            .relay_peer_client
            .ensure_slice_private_relay_home_connection(
                Arc::clone(&self.app),
                &self.owned.config_projection,
                slice_id,
                relay_url,
                relay_token,
            )
            .await
    }

    pub async fn stop_slice_private_relay_home_connection(&self, slice_id: &str) {
        self.owned
            .relay_peer_client
            .stop_slice_private_relay_home_connection(slice_id)
            .await
    }

    pub fn record_slice_audit_event(
        &self,
        slice: &crate::slice::SliceRecord,
        action: &'static str,
        outcome: &'static str,
        provider: Option<&str>,
        message: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.owned.durable_state_store.append_event(
            "slice.audit",
            Some(slice.id.clone()),
            serde_json::json!({
                "slice_id": slice.id,
                "slice_name": slice.name,
                "action": action,
                "outcome": outcome,
                "result": outcome,
                "actor": "kernel",
                "client_type": "local_daemon",
                "provider": provider,
                "message": message,
                "redacted_error": if outcome == "failed" { message } else { None },
                "status": slice.status,
                "backend": slice.backend,
                "display_mode": slice.display_mode,
                "workspace_id": slice.workspace_id,
                "worktree_id": slice.worktree_id,
                "workspace_mount": slice.workspace_mount,
                "session_ids": slice.session_ids,
                "agent_ids": slice.agent_ids,
                "owner_kernel_id": slice.owner_kernel_id,
                "owner_machine_id": slice.owner_machine_id,
                "worker_kernel_ref": slice.worker_kernel_ref,
                "worker_kernel_id": slice.worker_kernel_id,
                "worker_machine_id": slice.worker_machine_id,
                "at_ms": crate::session::unix_epoch_ms(),
            }),
        )?;
        Ok(())
    }

    pub fn mark_slice_starting(
        &self,
        slice_ref: &str,
        relay_endpoint: crate::slice::SliceRelayEndpoint,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.update_slice_operation(
            slice_ref,
            "start",
            crate::slice::SliceOperationStatus::InProgress,
            None,
        )?;
        self.owned.slice_store.set_relay_endpoint(
            slice_ref,
            Some(relay_endpoint),
            crate::session::unix_epoch_ms(),
        )?;
        let slice = self.owned.slice_store.set_status(
            slice_ref,
            crate::slice::SliceStatus::Starting,
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_stopping(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.update_slice_operation(
            slice_ref,
            "stop",
            crate::slice::SliceOperationStatus::InProgress,
            None,
        )?;
        let slice = self.owned.slice_store.set_status(
            slice_ref,
            crate::slice::SliceStatus::Stopping,
            crate::session::unix_epoch_ms(),
        )?;
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        for session in self.owned.slice_store.environment_sessions() {
            if self
                .owned
                .slice_store
                .environment_slice(&session)
                .is_some_and(|bound| bound.id == slice.id)
            {
                // Slice replacement can leave the Room generation unchanged.
                // Retain logical identities before suspending target authority.
                let _ = self.room_environment_prepare_app_recovery(&session);
                self.app_control().views().suspend_for_cold_start(&session);
            }
        }
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_operation_failed(
        &self,
        slice_ref: &str,
        operation: &'static str,
        error: &DaemonError,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.owned.slice_store.set_status(
            slice_ref,
            crate::slice::SliceStatus::Unhealthy,
            crate::session::unix_epoch_ms(),
        )?;
        let slice = self.owned.slice_store.set_operation_diagnostics(
            slice_ref,
            operation,
            crate::slice::SliceOperationStatus::Failed,
            Some(&error.to_string()),
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_operation_rejected(
        &self,
        slice_ref: &str,
        operation: &'static str,
        error: &DaemonError,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.update_slice_operation(
            slice_ref,
            operation,
            crate::slice::SliceOperationStatus::Failed,
            Some(&error.to_string()),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_running(
        &self,
        slice_ref: &str,
        worker: Option<chariox_relay::protocol::RelayKernelPresence>,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.owned.slice_store.set_status(
            slice_ref,
            crate::slice::SliceStatus::Running,
            crate::session::unix_epoch_ms(),
        )?;
        if let Some(worker) = worker {
            self.owned.slice_store.set_worker_presence(
                slice_ref,
                Some(worker.kernel_id),
                Some(worker.machine_id),
                worker.available_providers,
                crate::session::unix_epoch_ms(),
            )?;
        }
        let slice = self.owned.slice_store.set_operation_diagnostics(
            slice_ref,
            "start",
            crate::slice::SliceOperationStatus::Completed,
            None,
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        self.retry_slice_observation_revocations(&slice.id);
        Ok(slice)
    }

    pub fn reconcile_authenticated_slice_worker_presence(
        &self,
        worker: &chariox_relay::protocol::RelayKernelPresence,
    ) -> Result<bool, DaemonError> {
        for slice in self
            .list_slices()
            .into_iter()
            .filter(|slice| slice.worker_kernel_id.as_deref() == Some(worker.kernel_id.as_str()))
        {
            self.retry_slice_observation_revocations(&slice.id);
        }
        let Some(slice) = self
            .owned
            .slice_store
            .reconcile_authenticated_worker_presence(
                &worker.kernel_id,
                &worker.machine_id,
                &worker.available_providers,
                crate::session::unix_epoch_ms(),
                |slice| self.append_slice_durable_event("slice.updated", slice),
            )?
        else {
            return Ok(false);
        };
        crate::logging::info_with_fields(
            "daemon.slice_reconcile",
            "repaired transient slice health from authenticated worker presence",
            serde_json::json!({
                "slice_id": slice.id,
                "slice_name": slice.name,
                "worker_kernel_id": worker.kernel_id,
                "worker_machine_id": worker.machine_id,
            }),
        );
        Ok(true)
    }

    pub fn claim_slice_starting_worker_identity(
        &self,
        slice_ref: &str,
        worker_kernel_id: &str,
        worker_machine_id: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.owned.slice_store.claim_starting_worker_identity(
            slice_ref,
            worker_kernel_id,
            worker_machine_id,
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_stopped(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.owned.slice_store.set_status(
            slice_ref,
            crate::slice::SliceStatus::Stopped,
            crate::session::unix_epoch_ms(),
        )?;
        let slice = self.owned.slice_store.set_operation_diagnostics(
            slice_ref,
            "stop",
            crate::slice::SliceOperationStatus::Completed,
            None,
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_delete_in_progress(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.update_slice_operation(
            slice_ref,
            "delete",
            crate::slice::SliceOperationStatus::InProgress,
            None,
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn mark_slice_delete_failed(
        &self,
        slice_ref: &str,
        error: &DaemonError,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.update_slice_operation(
            slice_ref,
            "delete",
            crate::slice::SliceOperationStatus::Failed,
            Some(&error.to_string()),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn set_slice_provider_auth(
        &self,
        slice_ref: &str,
        provider_auth: Vec<crate::slice_provider_auth::SliceProviderAuthSummary>,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.owned.slice_store.set_provider_auth(
            slice_ref,
            provider_auth,
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn delete_slice(&self, slice_ref: &str) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.owned.slice_store.delete(slice_ref)?;
        if let Some(session_id) = slice.environment_session_id.as_deref() {
            self.enqueue_room_browser_manifest_sync_for_session(session_id);
        }
        self.append_slice_durable_event("slice.deleted", &slice)?;
        if self
            .owned
            .room_secret_observations
            .remove_slice_revocations(&slice)
            .is_err()
        {
            tracing::warn!("MP-08/MP-10/MP-11: deleted slice obligation cleanup remains pending");
        }
        Ok(slice)
    }

    pub async fn cleanup_unused_agent_slice(&self, slice: &crate::slice::SliceRecord) {
        let result = match super::slice_execution_port::slice_execution_port() {
            Ok(port) => {
                port.delete_agent_slice_if_unused(
                    self,
                    &self.owned.config_projection,
                    Arc::clone(&self.owned.relay_peer_client),
                    slice,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            tracing::warn!(
                slice = %slice.id,
                error = %crate::secret_redaction::redact_secrets(&error.to_string()),
                "could not delete unused agent slice"
            );
        }
    }

    pub fn update_slice_operation(
        &self,
        slice_ref: &str,
        operation: &'static str,
        status: crate::slice::SliceOperationStatus,
        error: Option<&str>,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.owned.slice_store.set_operation_diagnostics(
            slice_ref,
            operation,
            status,
            error,
            crate::session::unix_epoch_ms(),
        )
    }

    pub fn slice_display_endpoint(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceDisplayEndpoint, DaemonError> {
        self.owned.slice_store.display_endpoint(slice_ref)
    }

    pub fn list_slice_audit_events(
        &self,
        slice_ref: &str,
        limit: Option<usize>,
    ) -> Result<Vec<crate::durable_state::DurableStateEvent>, DaemonError> {
        let slice = self.resolve_slice(slice_ref)?;
        let limit = limit.unwrap_or(50);
        self.owned
            .durable_state_store
            .load_subject_events_by_kind(&slice.id, "slice.audit", limit)
    }

    pub fn active_saved_state_for_slice(
        &self,
        slice_ref: &str,
    ) -> Result<Option<crate::slice::SliceSavedStateRecord>, DaemonError> {
        self.owned
            .slice_store
            .active_saved_state_for_slice(slice_ref)
    }

    pub fn resolve_slice_backup(
        &self,
        slice_ref: &str,
        backup_ref: &str,
    ) -> Result<crate::slice::SliceBackupRecord, DaemonError> {
        self.owned
            .slice_store
            .resolve_backup_for_slice(slice_ref, backup_ref)
    }

    pub fn list_slice_backups(&self, slice_id: &str) -> Vec<crate::slice::SliceBackupRecord> {
        self.owned
            .slice_store
            .list_backups()
            .into_iter()
            .filter(|backup| backup.source_slice_id == slice_id)
            .collect()
    }

    pub fn mark_slice_operation_completed_preserving_status(
        &self,
        slice_ref: &str,
        operation: &'static str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.update_slice_operation(
            slice_ref,
            operation,
            crate::slice::SliceOperationStatus::Completed,
            None,
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn save_slice_state_record(
        &self,
        slice_ref: &str,
        state: crate::slice::SliceSavedStateRecord,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self
            .owned
            .durable_state_store
            .with_projection_transition_lock(|| {
                self.owned.slice_store.upsert_saved_state_transactionally(
                    slice_ref,
                    state.clone(),
                    crate::session::unix_epoch_ms(),
                    |slice, state| {
                        self.owned
                            .durable_state_store
                            .append_event(
                                "slice.state.saved",
                                Some(state.id.clone()),
                                serde_json::json!({ "slice": slice, "state": state }),
                            )
                            .map(|_| ())
                    },
                )
            })?;
        self.owned.runtime_projection_changes.record_change();
        Ok(slice)
    }

    pub fn mark_slice_state_save_failed(
        &self,
        slice_ref: &str,
        error: &DaemonError,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice = self.owned.slice_store.mark_saved_state_failed(
            slice_ref,
            error,
            crate::session::unix_epoch_ms(),
        )?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        Ok(slice)
    }

    pub fn reset_slice_state_record(
        &self,
        slice_ref: &str,
    ) -> Result<
        (
            crate::slice::SliceRecord,
            Option<crate::slice::SliceSavedStateRecord>,
        ),
        DaemonError,
    > {
        let (slice, removed_state) = self
            .owned
            .slice_store
            .reset_saved_state(slice_ref, crate::session::unix_epoch_ms())?;
        self.append_slice_durable_event("slice.updated", &slice)?;
        if let Some(state) = &removed_state {
            self.owned.durable_state_store.append_event(
                "slice.state.deleted",
                Some(state.id.clone()),
                serde_json::json!({ "state": state }),
            )?;
        }
        Ok((slice, removed_state))
    }

    pub fn save_slice_backup_record(
        &self,
        backup: crate::slice::SliceBackupRecord,
    ) -> Result<crate::slice::SliceBackupRecord, DaemonError> {
        self.owned
            .durable_state_store
            .with_projection_transition_lock(|| {
                self.owned
                    .slice_store
                    .upsert_backup_transactionally(backup, |backup| {
                        self.owned
                            .durable_state_store
                            .append_event(
                                "slice.backup.created",
                                Some(backup.id.clone()),
                                serde_json::json!({ "backup": backup }),
                            )
                            .map(|_| ())
                    })
            })
    }

    pub fn begin_slice_backup_restore(
        &self,
        transaction: crate::slice::SliceBackupRestoreTransactionRecord,
    ) -> Result<crate::slice::SliceBackupRestoreTransactionRecord, DaemonError> {
        let slice = self.resolve_slice(&transaction.source_slice_id)?;
        let transaction = self
            .owned
            .durable_state_store
            .with_projection_transition_lock(|| {
                self.owned.slice_store.begin_backup_restore_transactionally(
                    transaction,
                    |transaction| {
                        self.owned
                            .durable_state_store
                            .append_event(
                                "slice.backup.restore.started",
                                Some(transaction.id.clone()),
                                serde_json::json!({
                                    "slice": &slice,
                                    "transaction": transaction,
                                }),
                            )
                            .map(|_| ())
                    },
                )
            })?;
        self.owned.runtime_projection_changes.record_change();
        Ok(transaction)
    }

    pub fn resolve_slice_backup_restore(
        &self,
        transaction: &crate::slice::SliceBackupRestoreTransactionRecord,
        state: crate::slice::SliceSavedStateRecord,
        resolution: crate::slice::SliceBackupRestoreResolution,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let event_kind = match resolution {
            crate::slice::SliceBackupRestoreResolution::Restored => {
                "slice.backup.restore.committed"
            }
            crate::slice::SliceBackupRestoreResolution::RolledBack => {
                "slice.backup.restore.rolled_back"
            }
        };
        let slice = self
            .owned
            .durable_state_store
            .with_projection_transition_lock(|| {
                self.owned
                    .slice_store
                    .resolve_backup_restore_transactionally(
                        &transaction.id,
                        &transaction.source_slice_id,
                        state,
                        crate::session::unix_epoch_ms(),
                        resolution,
                        (resolution == crate::slice::SliceBackupRestoreResolution::RolledBack)
                            .then(|| {
                                "backup restore rolled back after a failed attempt".to_string()
                            }),
                        |slice, state, acknowledgement| {
                            self.owned
                                .durable_state_store
                                .append_event(
                                    event_kind,
                                    Some(transaction.id.clone()),
                                    serde_json::json!({
                                        "transaction_id": &transaction.id,
                                        "slice": slice,
                                        "state": state,
                                        "acknowledgement": acknowledgement,
                                    }),
                                )
                                .map(|_| ())
                        },
                    )
            })?;
        self.owned.runtime_projection_changes.record_change();
        Ok(slice)
    }

    /// Rolls back an earlier restore of this slice that is still pending, as
    /// the kernel does when it starts. The error names why it still waits.
    pub fn finish_pending_slice_backup_restore(
        &self,
        slice_id: &str,
        options: &crate::slice::LocalDockerSliceOptions,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let Some(transaction) = self
            .owned
            .slice_store
            .list_pending_backup_restores()
            .into_iter()
            .find(|transaction| transaction.source_slice_id == slice_id)
        else {
            return Ok(());
        };
        let pending = crate::slice::roll_back_pending_backup_restore(
            &self.owned.slice_store,
            &self.owned.durable_state_store,
            options,
            &transaction,
        );
        self.owned.runtime_projection_changes.record_change();
        if let Some(message) = pending? {
            return Err(DaemonError::LocalTransport { operation, message });
        }
        if let Err(error) = self.reconcile_slice_backup_restore_acknowledgements(Some(slice_id)) {
            tracing::warn!(%error, "restore acknowledgement remains durably pending");
        }
        Ok(())
    }

    /// Retries owed managed broker acknowledgements for one slice or all.
    /// Returns the acknowledgements that remain owed.
    pub fn reconcile_slice_backup_restore_acknowledgements(
        &self,
        slice_id: Option<&str>,
    ) -> Result<Vec<crate::slice::SliceBackupRestoreAcknowledgementRecord>, DaemonError> {
        crate::slice::reconcile_local_docker_restore_acknowledgements(
            &self.owned.slice_store,
            slice_id,
            crate::slice::acknowledge_protected_home_restore,
            |acknowledgement| {
                self.owned
                    .durable_state_store
                    .with_projection_transition_lock(|| {
                        self.owned
                            .slice_store
                            .acknowledge_backup_restore_transactionally(
                                &acknowledgement.transaction_id,
                                |acknowledgement| {
                                    self.owned
                                        .durable_state_store
                                        .append_event(
                                            "slice.backup.restore.acknowledged",
                                            Some(acknowledgement.transaction_id.clone()),
                                            serde_json::json!({
                                                "transaction_id": &acknowledgement.transaction_id,
                                                "slice_id": &acknowledgement.source_slice_id,
                                            }),
                                        )
                                        .map(|_| ())
                                },
                            )
                    })?;
                self.owned.runtime_projection_changes.record_change();
                Ok(())
            },
            crate::slice::remove_local_docker_slice_backup_best_effort,
        )
    }

    pub fn append_slice_durable_event(
        &self,
        kind: &'static str,
        slice: &crate::slice::SliceRecord,
    ) -> Result<(), DaemonError> {
        self.owned.durable_state_store.append_event(
            kind,
            Some(slice.id.clone()),
            serde_json::json!({ "slice": slice }),
        )?;
        self.owned.runtime_projection_changes.record_change();
        Ok(())
    }
}

pub fn same_slice_relaunch_source_binding(
    current: &crate::agent::RemoteAgentBinding,
    captured: &crate::agent::RemoteAgentBinding,
) -> bool {
    current.worker_kernel_id == captured.worker_kernel_id
        && current.worker_machine_id == captured.worker_machine_id
        && current.execution_lease_id == captured.execution_lease_id
        && current.leased_agent_id == captured.leased_agent_id
        && current.relay_url == captured.relay_url
        && current.relay_token == captured.relay_token
        && current.relay_peer_protocol_version == captured.relay_peer_protocol_version
}

pub fn busy_slice_agents_message(operation: &'static str, agent_ids: &[String]) -> String {
    let action = if operation == "slice.state.save" {
        "save"
    } else {
        "start"
    };
    format!(
        "cannot {action} slice while agents are running; wait for them to finish or stop them: {}",
        agent_ids.join(",")
    )
}

pub fn validate_slice_agent_relaunch_response(
    agent_id: &str,
    terminal: &SliceAgentNativeTerminal,
    response: Option<crate::local::LocalDaemonResponse>,
) -> Result<(), DaemonError> {
    let provider_run = match response {
        Some(crate::local::LocalDaemonResponse::ProviderRunLaunched { provider_run }) => {
            provider_run
        }
        Some(_) => {
            return Err(DaemonError::LocalTransport {
                operation: "slice.agent.relaunch",
                message: format!(
                    "provider launch for slice agent `{}` returned no provider run",
                    agent_id
                ),
            });
        }
        None => {
            return Err(DaemonError::LocalTransport {
                operation: "slice.agent.relaunch",
                message: format!(
                    "provider launch returned no run for slice agent `{}`",
                    agent_id
                ),
            });
        }
    };
    if provider_run.agent_instance_id() != Some(agent_id) {
        return Err(DaemonError::LocalTransport {
            operation: "slice.agent.relaunch",
            message: format!(
                "provider launch for slice agent `{}` returned a run for a different agent",
                agent_id
            ),
        });
    }
    let Some(expected_provider_session_id) = terminal.provider_session_id.as_deref() else {
        return Ok(());
    };
    // Public projection already resolves the provider-native session ID.
    let actual_provider_session_id = provider_run.provider_session_id();
    if actual_provider_session_id != Some(expected_provider_session_id) {
        return Err(DaemonError::LocalTransport {
            operation: "slice.agent.relaunch",
            message: format!(
                "provider resume for slice agent `{}` expected session `{expected_provider_session_id}` but launch returned `{}`; refusing to accept a blank or different provider thread",
                agent_id,
                actual_provider_session_id.unwrap_or("none")
            ),
        });
    }
    Ok(())
}
