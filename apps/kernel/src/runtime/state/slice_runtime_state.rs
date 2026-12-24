use super::*;

#[derive(Debug, Clone)]
pub(crate) struct SliceAgentRelaunchManifest {
    pub(crate) session_id: String,
    pub(crate) agent_id: String,
    pub(crate) owner_user_id: String,
    pub(crate) source_remote_execution: crate::agent::RemoteAgentBinding,
    pub(crate) execution_mode: crate::provider::AgentExecutionMode,
    pub(crate) permission_level: crate::provider::AgentPermissionLevel,
    pub(crate) existing_provider_run_id: Option<String>,
    /// Set only for an agent whose provider ran in a native terminal when the slice stopped.
    /// Every other agent's provider starts with its next prompt, the way its first one did: a
    /// relaunched native terminal that no client drives stops at Claude's workspace-trust
    /// question, and the first prompt typed into it answers "No, exit".
    pub(crate) native_terminal: Option<SliceAgentNativeTerminal>,
}

/// The provider selection a slice start relaunches in a native terminal.
#[derive(Debug, Clone)]
pub(crate) struct SliceAgentNativeTerminal {
    pub(crate) adapter_key: String,
    pub(crate) provider: String,
    pub(crate) account_profile: String,
    pub(crate) model: String,
    pub(crate) variant: Option<String>,
    pub(crate) provider_session_id: Option<String>,
}

impl KernelRuntimeState {
    pub(crate) fn list_slices(&self) -> Vec<crate::slice::SliceRecord> {
        self.owned.slice_store.list()
    }

    /// The provider auth found in the running Docker slices; callers that overlap share one pass.
    pub(crate) async fn inspect_running_slice_provider_auth(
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

    #[cfg(test)]
    pub(crate) async fn create_slice(
        &self,
        request: crate::local::CreateSliceRequest,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.create_slice_with_agent_lifetime(request, false).await
    }

    pub(crate) async fn create_slice_with_agent_lifetime(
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
    pub(crate) fn refuse_unhostable_slice_worker(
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

    pub(crate) fn resolve_slice(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        self.owned.slice_store.resolve(slice_ref)
    }

    pub(crate) async fn reconcile_slice_agent_attachments(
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

    pub(crate) fn slice_agent_relaunch_manifests(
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

    pub(crate) async fn park_slice_agent_provider_runs(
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

    pub(crate) async fn rebind_and_relaunch_slice_agents(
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

    pub(crate) fn begin_slice_operation(
        &self,
        slice_ref: &str,
        operation: &'static str,
    ) -> Result<crate::slice::SliceOperationGuard, DaemonError> {
        self.owned
            .slice_store
            .try_begin_operation(slice_ref, operation)
    }

    /// For the operations that first call `finish_pending_slice_backup_restore`.
    pub(crate) fn begin_slice_operation_after_restore_recovery(
        &self,
        slice_ref: &str,
        operation: &'static str,
    ) -> Result<crate::slice::SliceOperationGuard, DaemonError> {
        self.owned
            .slice_store
            .try_begin_operation_after_restore_recovery(slice_ref, operation)
    }

    pub(crate) async fn ensure_slice_private_relay_home_connection(
        &self,
        slice_id: &str,
        relay_url: String,
        relay_token: String,
    ) -> Result<(), DaemonError> {
        let mut relay_config = self.owned.config_projection.snapshot();
        relay_config.apply_remote_relay_override(relay_url.clone(), relay_token.clone());
        let home_kernel_id = relay_config.daemon_id.clone();
        let state = {
            let mut connectors = self.owned.slice_private_relay_connectors.lock().await;
            if let Some(existing) = connectors.get(slice_id) {
                if existing.relay_url == relay_url
                    && self
                        .slice_private_relay_home_is_visible(
                            &relay_config,
                            &home_kernel_id,
                            &relay_url,
                            &existing.state,
                        )
                        .await
                {
                    return Ok(());
                }
                let existing = connectors.remove(slice_id).expect("connector existed");
                let _ = existing.shutdown_tx.send(true);
            }

            let state = Arc::new(tokio::sync::RwLock::new(
                crate::transport::relay_client::RelayClientState::default(),
            ));
            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let app = Arc::clone(&self.app);
            let task_state = Arc::clone(&state);
            let task_slice_id = slice_id.to_string();
            let task_relay_url = relay_url.clone();
            let task_relay_token = relay_token;
            // This thread polls the complete encrypted relay request chain on a
            // current-thread runtime. The platform default stack is too small for
            // that chain in debug builds, so match the normal kernel runtime.
            let task = std::thread::Builder::new()
                .name("chariox-slice-private-relay-home".to_string())
                .stack_size(if cfg!(debug_assertions) {
                    crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE * 2
                } else {
                    crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE
                })
                .spawn(move || {
                    crate::logging::info_with_fields(
                        "daemon.slice_private_relay",
                        "home connector thread starting",
                        serde_json::json!({
                            "slice_id": task_slice_id.clone(),
                            "relay_url": task_relay_url.clone(),
                        }),
                    );
                    let runtime = match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(runtime) => runtime,
                        Err(error) => {
                            crate::logging::warn_with_fields(
                                "slice.private_relay",
                                "failed to start private relay runtime",
                                serde_json::json!({
                                    "error": error.to_string(),
                                }),
                            );
                            return;
                        }
                    };
                    runtime.block_on(
                        crate::transport::relay_client::run_daemon_relay_connector_with_static_relay(
                            app,
                            task_state,
                            shutdown_rx,
                            task_relay_url.clone(),
                            task_relay_token,
                        ),
                    );
                    crate::logging::info_with_fields(
                        "daemon.slice_private_relay",
                        "home connector thread exited",
                        serde_json::json!({
                            "slice_id": task_slice_id,
                            "relay_url": task_relay_url.clone(),
                        }),
                    );
                })
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "start slice private relay home connector",
                    message: error.to_string(),
                })?;
            connectors.insert(
                slice_id.to_string(),
                crate::transport::relay_client::SlicePrivateRelayConnector {
                    relay_url: relay_url.clone(),
                    state: Arc::clone(&state),
                    shutdown_tx,
                    task,
                },
            );
            state
        };

        for _ in 0..150 {
            if self
                .slice_private_relay_home_is_visible(
                    &relay_config,
                    &home_kernel_id,
                    &relay_url,
                    &state,
                )
                .await
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (state_connected, connector_task_finished) = {
            let state_connected = state.read().await.connected();
            let connectors = self.owned.slice_private_relay_connectors.lock().await;
            let connector_task_finished = connectors
                .get(slice_id)
                .map(|connector| connector.task.is_finished())
                .unwrap_or(true);
            (state_connected, connector_task_finished)
        };
        Err(DaemonError::LocalTransport {
            operation: "slice.private_relay.home_connect",
            message: format!(
                "home kernel did not attach to private relay `{relay_url}` (state_connected={state_connected}, connector_task_finished={connector_task_finished})"
            ),
        })
    }

    async fn slice_private_relay_home_is_visible(
        &self,
        relay_config: &crate::config::DaemonConfig,
        home_kernel_id: &str,
        relay_url: &str,
        state: &Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>,
    ) -> bool {
        if state.read().await.connected_relay_url().as_deref() != Some(relay_url) {
            return false;
        }
        crate::transport::relay_discovery::get_live_kernel(relay_config, home_kernel_id)
            .await
            .is_ok()
    }

    pub(crate) async fn stop_slice_private_relay_home_connection(&self, slice_id: &str) {
        let connector = {
            let mut connectors = self.owned.slice_private_relay_connectors.lock().await;
            connectors.remove(slice_id)
        };
        let Some(connector) = connector else {
            return;
        };
        let _ = connector.shutdown_tx.send(true);
        drop(connector.task);
    }

    pub(crate) fn record_slice_audit_event(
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

    pub(crate) fn mark_slice_starting(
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

    pub(crate) fn mark_slice_stopping(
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

    pub(crate) fn mark_slice_operation_failed(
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

    pub(crate) fn mark_slice_operation_rejected(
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

    pub(crate) fn mark_slice_running(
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

    pub(crate) fn reconcile_authenticated_slice_worker_presence(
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

    pub(crate) fn claim_slice_starting_worker_identity(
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

    pub(crate) fn mark_slice_stopped(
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

    pub(crate) fn mark_slice_delete_in_progress(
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

    pub(crate) fn mark_slice_delete_failed(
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

    pub(crate) fn set_slice_provider_auth(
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

    pub(crate) fn delete_slice(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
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

    pub(crate) async fn cleanup_unused_agent_slice(&self, slice: &crate::slice::SliceRecord) {
        if let Err(error) = crate::runtime::slice_command_executor::delete_agent_slice_if_unused(
            self,
            &self.owned.config_projection,
            Arc::clone(&self.owned.relay_state),
            slice,
        )
        .await
        {
            tracing::warn!(
                slice = %slice.id,
                error = %crate::secret_redaction::redact_secrets(&error.to_string()),
                "could not delete unused agent slice"
            );
        }
    }

    fn update_slice_operation(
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

    pub(crate) fn slice_display_endpoint(
        &self,
        slice_ref: &str,
    ) -> Result<crate::slice::SliceDisplayEndpoint, DaemonError> {
        self.owned.slice_store.display_endpoint(slice_ref)
    }

    pub(crate) fn list_slice_audit_events(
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

    pub(crate) fn active_saved_state_for_slice(
        &self,
        slice_ref: &str,
    ) -> Result<Option<crate::slice::SliceSavedStateRecord>, DaemonError> {
        self.owned
            .slice_store
            .active_saved_state_for_slice(slice_ref)
    }

    pub(crate) fn resolve_slice_backup(
        &self,
        slice_ref: &str,
        backup_ref: &str,
    ) -> Result<crate::slice::SliceBackupRecord, DaemonError> {
        self.owned
            .slice_store
            .resolve_backup_for_slice(slice_ref, backup_ref)
    }

    pub(crate) fn list_slice_backups(
        &self,
        slice_id: &str,
    ) -> Vec<crate::slice::SliceBackupRecord> {
        self.owned
            .slice_store
            .list_backups()
            .into_iter()
            .filter(|backup| backup.source_slice_id == slice_id)
            .collect()
    }

    pub(crate) fn mark_slice_operation_completed_preserving_status(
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

    pub(crate) fn save_slice_state_record(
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

    pub(crate) fn mark_slice_state_save_failed(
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

    pub(crate) fn reset_slice_state_record(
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

    pub(crate) fn save_slice_backup_record(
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

    pub(crate) fn begin_slice_backup_restore(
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

    pub(crate) fn resolve_slice_backup_restore(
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
    pub(crate) fn finish_pending_slice_backup_restore(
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
    pub(crate) fn reconcile_slice_backup_restore_acknowledgements(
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

    pub(super) fn append_slice_durable_event(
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

fn same_slice_relaunch_source_binding(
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

fn busy_slice_agents_message(operation: &'static str, agent_ids: &[String]) -> String {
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

fn validate_slice_agent_relaunch_response(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_busy_agent_error_matches_the_user_recovery_contract() {
        assert_eq!(
            busy_slice_agents_message(
                "slice.state.save",
                &["agent-1".to_string(), "agent-2".to_string()]
            ),
            "cannot save slice while agents are running; wait for them to finish or stop them: agent-1,agent-2"
        );
    }

    #[test]
    fn relaunch_binding_comparison_ignores_only_the_parked_provider_run() {
        let captured = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker-1".to_string(),
            worker_machine_id: "slice:slice-1".to_string(),
            execution_lease_id: "lease-1".to_string(),
            leased_agent_id: "leased-agent-1".to_string(),
            active_worker_provider_run_id: Some("run-before-save".to_string()),
            relay_url: Some("ws://127.0.0.1:4100".to_string()),
            relay_token: Some("test-token".to_string()),
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        let mut parked = captured.clone();
        parked.active_worker_provider_run_id = None;
        assert!(same_slice_relaunch_source_binding(&parked, &captured));

        let mut changed = parked;
        changed.execution_lease_id = "different-lease".to_string();
        assert!(!same_slice_relaunch_source_binding(&changed, &captured));
    }

    #[tokio::test]
    async fn relaunch_manifests_ignore_stale_legacy_agent_busy_state() {
        let (_app, runtime, slice, _session_id, agent_id) = slice_runtime().await;

        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_with_account_profile(
                &agent_id,
                "codex",
                Some("gpt-5.6-sol".to_string()),
                Some("low".to_string()),
                Some("work".to_string()),
                crate::provider::ProviderResumeState::from_codex_thread_id("thread-before-save"),
            )
            .expect("agent runtime profile should update");
        runtime
            .owned
            .agent_store
            .update_agent_config(
                &agent_id,
                Some(Some(crate::provider::AgentExecutionMode::Plan)),
                Some(Some(crate::provider::AgentPermissionLevel::Required)),
                None,
                None,
            )
            .expect("agent execution config should update");
        runtime
            .owned
            .agent_store
            .set_agent_processing(&agent_id, true)
            .expect("stale processing flag should be set");
        runtime
            .owned
            .agent_store
            .set_agent_state(&agent_id, crate::agent::AgentState::Working)
            .expect("stale working state should be set");

        let manifests = runtime
            .slice_agent_relaunch_manifests(&slice, "slice.start")
            .expect("stale legacy state should not block relaunch manifests");

        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].agent_id, agent_id);
        assert!(
            manifests[0].native_terminal.is_none(),
            "an agent with no provider run starts it with its next prompt"
        );
        assert_eq!(
            manifests[0].source_remote_execution.worker_machine_id,
            format!("slice:{}", slice.id)
        );
        assert_eq!(
            manifests[0].execution_mode,
            crate::provider::AgentExecutionMode::Plan
        );
        assert_eq!(
            manifests[0].permission_level,
            crate::provider::AgentPermissionLevel::Required
        );
    }

    #[tokio::test]
    async fn relaunch_manifests_block_when_prompt_owner_has_active_prompt() {
        let (app, runtime, slice, session_id, agent_id) = slice_runtime().await;
        let worker_provider_run_id = "busy-worker-provider-run";
        let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
            "leased-agent-1",
            worker_provider_run_id,
        );
        runtime
            .owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &agent_id,
                Some(worker_provider_run_id.to_string()),
            )
            .expect("busy worker provider run should bind to the slice agent");
        let request = crate::provider::LaunchProviderRequest::new(
            &session_id,
            "codex",
            "codex",
            "work",
            "gpt-5.6-sol",
        )
        .with_agent_id(&agent_id);
        let mut projected = crate::provider::RuntimeProviderRun::new(
            &projected_provider_run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "busy-projected-codex".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: Some(std::path::PathBuf::from("/workspace")),
                structured_endpoint: Some("http://worker.invalid".to_string()),
            },
        );
        projected.mark_running();
        runtime.owned.provider_run_projection.update(projected);
        runtime
            .owned
            .session_store
            .set_active_provider_run(&session_id, Some(projected_provider_run_id.clone()))
            .expect("busy projected provider should be active in the home session");
        sync_active_prompt(&app, &session_id, &agent_id).await;

        let error = runtime
            .slice_agent_relaunch_manifests(&slice, "slice.start")
            .expect_err("active prompt ownership should block relaunch manifests");

        match error {
            DaemonError::LocalTransport { operation, message } => {
                assert_eq!(operation, "slice.start");
                assert!(message.contains("cannot start slice while agents are running"));
                assert!(message.contains(&agent_id));
            }
            other => panic!("expected active prompt ownership error, got {other:?}"),
        }
        assert_eq!(
            runtime
                .owned
                .provider_run_projection
                .get(&projected_provider_run_id)
                .expect("busy provider projection should remain available")
                .state(),
            crate::provider::ProviderRunState::Running,
            "busy-save rejection must not stop the active provider"
        );
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should remain available")
                .active_provider_run_id(),
            Some(projected_provider_run_id.as_str()),
            "busy-save rejection must not clear the active provider pointer"
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .remote_execution()
                .expect("slice binding should remain available")
                .active_worker_provider_run_id
                .as_deref(),
            Some(worker_provider_run_id),
            "busy-save rejection must not clear the worker provider binding"
        );
        assert!(
            runtime
                .active_saved_state_for_slice(&slice.id)
                .expect("saved-state lookup should succeed")
                .is_none(),
            "busy-save rejection must not create partial saved state"
        );
    }

    #[test]
    fn resumed_slice_agent_launch_must_keep_the_captured_provider_session() {
        let terminal = SliceAgentNativeTerminal {
            adapter_key: "opencode".to_string(),
            provider: "opencode".to_string(),
            account_profile: "work".to_string(),
            model: "opencode/gpt-5.6-sol".to_string(),
            variant: None,
            provider_session_id: Some("session-before-save".to_string()),
        };

        let response = |provider_session_id: Option<&str>| {
            let request = crate::provider::LaunchProviderRequest::new(
                "session-1",
                &terminal.adapter_key,
                &terminal.provider,
                &terminal.account_profile,
                &terminal.model,
            )
            .with_agent_id("agent-1")
            .with_resume_state(match provider_session_id {
                Some(provider_session_id) => {
                    crate::provider::ProviderResumeState::from_opencode_session_id(
                        provider_session_id,
                    )
                }
                None => crate::provider::ProviderResumeState::default(),
            });
            let provider_run = crate::provider::RuntimeProviderRun::new(
                "provider-run-1",
                &request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "opencode-test".to_string(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: Default::default(),
                    pty_env_remove: Vec::new(),
                    working_directory: Some(std::path::PathBuf::from("/workspace")),
                    structured_endpoint: Some("http://worker.invalid".to_string()),
                },
            );
            crate::local::LocalDaemonResponse::ProviderRunLaunched {
                provider_run: provider_run.into(),
            }
        };

        assert!(validate_slice_agent_relaunch_response(
            "agent-1",
            &terminal,
            Some(response(Some("session-before-save")))
        )
        .is_ok());
        for result in [response(None), response(Some("different-session"))] {
            let error = validate_slice_agent_relaunch_response("agent-1", &terminal, Some(result))
                .expect_err("blank or changed provider session must not count as resumed");
            assert!(error
                .to_string()
                .contains("refusing to accept a blank or different provider thread"));
            assert!(error.to_string().contains("session-before-save"));
        }
        let error = validate_slice_agent_relaunch_response("agent-1", &terminal, None)
            .expect_err("missing provider launch response must not count as a relaunch");
        assert!(error
            .to_string()
            .contains("provider launch returned no run"));
    }

    #[tokio::test]
    async fn a_parked_native_terminal_relaunches_with_its_projected_provider_selection() {
        let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_with_account_profile(
                &agent_id,
                "codex",
                Some("gpt-5.6-sol".to_string()),
                Some("high".to_string()),
                Some("work".to_string()),
                crate::provider::ProviderResumeState::from_codex_thread_id("thread-projected"),
            )
            .expect("projected provider selection should persist on the agent");
        runtime
            .owned
            .agent_store
            .update_agent_config(
                &agent_id,
                Some(Some(crate::provider::AgentExecutionMode::Plan)),
                Some(Some(crate::provider::AgentPermissionLevel::Required)),
                None,
                None,
            )
            .expect("agent execution config should update");
        let worker_provider_run_id = "worker-provider-run";
        let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
            "leased-agent-1",
            worker_provider_run_id,
        );
        runtime
            .owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &agent_id,
                Some(worker_provider_run_id.to_string()),
            )
            .expect("worker provider run should bind to the slice agent");
        let request = crate::provider::LaunchProviderRequest::new(
            &session_id,
            "codex",
            "codex",
            "work",
            "gpt-5.6-sol",
        )
        .with_agent_id(&agent_id)
        .with_variant(Some("high".to_string()))
        .with_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
            "thread-projected",
        ))
        .with_execution_mode(crate::provider::AgentExecutionMode::Plan)
        .with_permission_level(crate::provider::AgentPermissionLevel::Required)
        .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
        let mut projected = crate::provider::RuntimeProviderRun::new(
            &projected_provider_run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "projected-codex".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: Some(std::path::PathBuf::from("/workspace")),
                structured_endpoint: Some("http://old-worker.invalid".to_string()),
            },
        );
        projected.mark_running();
        runtime.owned.provider_run_projection.update(projected);
        runtime
            .owned
            .session_store
            .set_active_provider_run(&session_id, Some(projected_provider_run_id.clone()))
            .expect("projected provider should be active in the home session");

        let manifests = runtime
            .slice_agent_relaunch_manifests(&slice, "slice.state.save")
            .expect("active projected provider should be captured");
        assert_eq!(manifests.len(), 1);
        let manifest = &manifests[0];
        let terminal = manifest
            .native_terminal
            .as_ref()
            .expect("a running native terminal relaunches with the restarted slice");
        assert_eq!(terminal.adapter_key, "codex");
        assert_eq!(terminal.provider, "codex");
        assert_eq!(terminal.account_profile, "work");
        assert_eq!(terminal.model, "gpt-5.6-sol");
        assert_eq!(terminal.variant.as_deref(), Some("high"));
        assert_eq!(
            terminal.provider_session_id.as_deref(),
            Some("thread-projected")
        );
        assert_eq!(
            manifest.existing_provider_run_id.as_deref(),
            Some(projected_provider_run_id.as_str())
        );
        assert_eq!(
            manifest.execution_mode,
            crate::provider::AgentExecutionMode::Plan
        );
        assert_eq!(
            manifest.permission_level,
            crate::provider::AgentPermissionLevel::Required
        );
        runtime
            .park_slice_agent_provider_runs(&manifests)
            .await
            .expect("projected provider should park for slice shutdown");
        assert_eq!(
            runtime
                .owned
                .provider_run_projection
                .get(&projected_provider_run_id)
                .expect("projected provider run should remain queryable")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should remain available")
                .active_provider_run_id(),
            None
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .remote_execution()
                .expect("slice binding should remain available")
                .active_worker_provider_run_id,
            None
        );
        let recaptured = runtime
            .slice_agent_relaunch_manifests(&slice, "slice.start")
            .expect("a parked slice agent should still rebind on start");

        assert_eq!(recaptured.len(), 1);
        assert_eq!(recaptured[0].agent_id, agent_id);
        assert!(
            recaptured[0].native_terminal.is_none(),
            "no provider runs once parked: the next prompt or native client starts it"
        );
    }

    #[tokio::test]
    async fn stopped_slice_reconciliation_uses_canonical_session_without_projection() {
        let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
        runtime
            .owned
            .agent_store
            .bind_remote_execution(
                &agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "previous-worker-kernel".to_string(),
                    worker_machine_id: "slice:previous-worker".to_string(),
                    execution_lease_id: "previous-lease".to_string(),
                    leased_agent_id: "previous-leased-agent".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("remote execution should bind");
        runtime.owned.session_projection.remove(&session_id);

        let reconciled = runtime
            .reconcile_slice_agent_attachments(&slice)
            .await
            .expect("stopped slice attachments should reconcile");

        assert_eq!(reconciled.agent_ids, vec![agent_id]);
    }

    #[tokio::test]
    async fn slice_reconciliation_restores_missing_canonical_remote_attachment() {
        let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
        runtime
            .owned
            .agent_store
            .bind_remote_execution(
                &agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: format!("slice:{}", slice.id),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("remote execution should bind");
        let detached = runtime
            .owned
            .slice_store
            .detach_agent(&slice.id, &agent_id, 3)
            .expect("attachment should detach for the regression setup");
        runtime.owned.session_projection.remove(&session_id);

        let reconciled = runtime
            .reconcile_slice_agent_attachments(&detached)
            .await
            .expect("missing canonical attachment should reconcile");

        assert_eq!(reconciled.session_ids, vec![session_id]);
        assert_eq!(reconciled.agent_ids, vec![agent_id]);
    }

    #[tokio::test]
    async fn slice_reconciliation_removes_stale_nonexistent_attachment() {
        let (_app, runtime, slice, session_id, agent_id) = slice_runtime().await;
        let with_stale_attachment = runtime
            .owned
            .slice_store
            .attach_agents(
                vec![crate::slice::SliceAgentAttachment {
                    slice_ref: slice.id.clone(),
                    session_id: "missing-session".to_string(),
                    agent_id: "missing-agent".to_string(),
                }],
                3,
            )
            .expect("stale fixture attachment should be recorded")
            .into_iter()
            .next()
            .expect("updated slice should be returned");
        assert!(with_stale_attachment
            .agent_ids
            .iter()
            .any(|id| id == "missing-agent"));

        let reconciled = runtime
            .reconcile_slice_agent_attachments(&with_stale_attachment)
            .await
            .expect("stale slice attachment should reconcile");

        assert_eq!(reconciled.session_ids, vec![session_id]);
        assert_eq!(reconciled.agent_ids, vec![agent_id]);
    }

    #[tokio::test]
    async fn empty_slice_development_has_a_broker_safe_workspace_and_preserves_edits() {
        use std::fs;
        use std::io::Write;
        use std::process::Stdio;

        const ISOLATED: &str = "CHARIOX_TEST_EMPTY_SLICE_ISOLATED";
        if std::env::var_os(ISOLATED).is_none() {
            // Managed provider children inherit a slice root that takes precedence over
            // config. Isolate this test without mutating the parallel test process.
            let result = crate::process_spawn::command(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "runtime::state::slice_runtime_state::tests::empty_slice_development_has_a_broker_safe_workspace_and_preserves_edits",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(ISOLATED, "1")
                .env_remove("CHARIOX_SLICE_ROOT")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "isolated regression failed:\n{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }

        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "chariox-empty-slice-regression-{}",
            rand::random::<u64>()
        )));
        fs::create_dir_all(&scratch.0).unwrap();
        let root = fs::canonicalize(&scratch.0).unwrap();
        let share = root.join("share");
        let source = root.join("home/state/managed-context-empty-workspaces/context/workspace");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&share).unwrap();
        fs::write(source.join("parent-only.txt"), "do not copy or modify").unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.user_config.slices.root = Some(share.join("slices").display().to_string());
        assert_eq!(config.slice_root(), share.join("slices"));
        config = config.with_session_history_root(root.join("history"));
        config.user_config.history.operational.path =
            Some(root.join("operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
        let runtime = owned_runtime_state(&app).await;
        let created = runtime
            .create_slice(crate::local::CreateSliceRequest {
                source_slice_ref: None,
                name: "empty-regression".into(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".into(),
                display_mode: crate::slice::SliceDisplayMode::Headed,
                display_backend: crate::slice::SliceDisplayBackend::Selkies,
                workspace_id: Some(source.display().to_string()),
                worktree_id: Some(source.display().to_string()),
                workspace_mount: Some(source.display().to_string()),
                development: Some(
                    crate::managed_context::package::ManagedContextDevelopmentSelection::Empty,
                ),
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                base: Some(crate::local::SliceCreateBase::Clean),
            })
            .await
            .unwrap();
        let materialized = runtime
            .materialize_slice_development_context(&created)
            .unwrap();
        let workspace = std::path::Path::new(materialized.workspace_mount.as_ref().unwrap());
        let owner = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            [vec![4], vec![1; 64]].concat(),
        );
        let request = serde_json::json!({
            "kind": "provisioner", "action": "provision", "files": [],
            "environment": {
                "CHARIOX_SLICE_NAME": format!("chariox-{}", created.id),
                "CHARIOX_SLICE_ID": created.id,
                "CHARIOX_SLICE_HOME_VOLUME": "chariox-slice-regression-home",
                "CHARIOX_SLICE_OWNER_PUBLIC_KEY": owner,
                "CHARIOX_SLICE_WORKSPACE": workspace,
            }
        });
        let mut broker = crate::process_spawn::command("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/slice-linux-docker/managed-docker-broker.mjs"
            ))
            .arg("--validate-request")
            .env("CHARIOX_SLICE_DOCKER_SHARE_ROOT", &share)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        broker
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let result = broker.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(workspace.starts_with(&share));
        assert!(!workspace.join("parent-only.txt").exists());
        fs::write(workspace.join("edited.txt"), "keep after restart").unwrap();
        let recovered = runtime
            .materialize_slice_development_context(&materialized)
            .unwrap();
        assert_eq!(recovered.workspace_mount, materialized.workspace_mount);
        assert_eq!(
            fs::read_to_string(workspace.join("edited.txt")).unwrap(),
            "keep after restart"
        );
        runtime
            .cleanup_slice_development_context(&recovered)
            .unwrap();
        assert!(!workspace.exists());
        assert_eq!(
            fs::read_to_string(source.join("parent-only.txt")).unwrap(),
            "do not copy or modify"
        );
    }

    pub(super) async fn slice_runtime() -> (
        Arc<Mutex<DaemonApp>>,
        KernelRuntimeState,
        crate::slice::SliceRecord,
        String,
        String,
    ) {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .expect("session should be created");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let slice = app
            .slices()
            .create(
                "owner-kernel-1",
                "owner-machine-1",
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "slice-1".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headless,
                    display_backend: Default::default(),
                    workspace_id: Some("workspace-1".to_string()),
                    worktree_id: Some("worktree-1".to_string()),
                    workspace_mount: None,
                    development: None,
                    worker_kernel_ref: Some("worker-kernel-1".to_string()),
                    display_url: None,
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 1,
                },
            )
            .expect("slice should be created");
        let slice = app
            .slices()
            .attach_agent(&slice.id, &session_id, &agent_id, 2)
            .expect("agent should attach to slice");
        app.agents_mut()
            .bind_remote_execution(
                &agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: format!("slice:{}", slice.id),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("slice agent should bind to its worker");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        (app, runtime, slice, session_id, agent_id)
    }

    async fn sync_active_prompt(app: &Arc<Mutex<DaemonApp>>, session_id: &str, agent_id: &str) {
        let prompt = crate::session::PromptQueueItem::new(
            "active-prompt",
            "attachment-1",
            agent_id,
            "active prompt",
            crate::session::PromptStatus::Running,
        );
        app.lock()
            .await
            .prompt_owner_sync_external_active_prompt(session_id, agent_id, Some(prompt))
            .expect("active prompt should sync");
    }

    #[tokio::test]
    async fn slice_development_defaults_to_the_projects_primary_workspace() {
        let root = std::env::temp_dir().join(format!(
            "chariox-slice-project-selection-{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let primary = root.join("primary");
        let supporting = root.join("supporting");
        for repository in [&primary, &supporting] {
            std::fs::create_dir_all(repository).unwrap();
            let status = crate::process_spawn::command("git")
                .args(["init", "-q"])
                .current_dir(repository)
                .status()
                .unwrap();
            assert!(status.success());
            // Source-project selection requires a registered, committed worktree.
            let status = crate::process_spawn::command("git")
                .args([
                    "-c",
                    "user.name=MP fixture",
                    "-c",
                    "user.email=fixture@example.test",
                    "commit",
                    "--allow-empty",
                    "-m",
                    "initial fixture",
                ])
                .current_dir(repository)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config = config.with_session_history_root(root.join("history"));
        config.user_config.history.operational.path =
            Some(root.join("operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
        let runtime = owned_runtime_state(&app).await;
        let primary = primary.display().to_string();
        let supporting = supporting.display().to_string();
        let mut project = crate::session::RuntimeProject::new(
            "project-1",
            crate::session::DEFAULT_LOCAL_USER_ID,
            &primary,
            "Imported",
            crate::session::RuntimeProjectKind::Named,
        );
        project.replace_workspace_ids(vec![primary.clone(), supporting.clone()]);
        runtime.owned.session_store.restore_projects(vec![project]);

        let (selection, workspace, worktree) = runtime
            .slice_development_selection_for_project("project-1", None, None)
            .expect("default to the primary Workspace");
        assert_eq!(
            (workspace.as_str(), worktree.as_str()),
            (primary.as_str(), primary.as_str())
        );
        let (_, repositories) = selection
            .single_source_project()
            .expect("source-project selection expected");
        assert_eq!(repositories.len(), 2);
        assert_eq!(
            repositories[0].worktree_id.as_deref(),
            Some(primary.as_str())
        );
        assert_eq!(repositories[1].workspace_id, supporting);
        assert_eq!(repositories[1].worktree_id, None);

        let (_, workspace, worktree) = runtime
            .slice_development_selection_for_project("project-1", Some(&supporting), None)
            .expect("a supporting Workspace can be primary for the slice");
        assert_eq!((workspace, worktree), (supporting.clone(), supporting));
        let source = runtime
            .slice_development_selection_for_project("project-1", Some("/source/kernel/repo"), None)
            .expect_err("a source-kernel path is not a Workspace here");
        assert!(source.to_string().contains("does not include Workspace"));
        std::fs::remove_dir_all(root).unwrap();
    }

    pub(super) async fn owned_runtime_state(app: &Arc<Mutex<DaemonApp>>) -> KernelRuntimeState {
        let (
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        ) = {
            let app_locked = app.lock().await;
            (
                app_locked.config_projection_store(),
                app_locked.session_state_store(),
                app_locked.agents().clone(),
                app_locked.attachments().clone(),
                app_locked.providers().clone(),
                app_locked.provider_process_tracking_store(),
                app_locked.slices(),
                app_locked.session_state_projection_store(),
                app_locked.provider_run_projection_store(),
                app_locked.operational_history_store(),
                app_locked.durable_state_store(),
                app_locked.prompt_state_owner(),
                app_locked.active_turn_store(),
                app_locked.prompt_activity_store(),
                app_locked.prompt_workspace_claim_store(),
                app_locked.structured_output_record_store(),
                app_locked.terminal_stream_store(),
                app_locked.workflow_design_event_store(),
                app_locked.metaagent_event_store(),
                app_locked.workspace_coordinator(),
            )
        };
        KernelRuntimeState::new_with_owned_state(
            Arc::clone(app),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }
}

#[cfg(test)]
#[path = "slice_runtime_state/attachment_identity_tests.rs"]
mod attachment_identity_tests;

#[cfg(test)]
#[path = "slice_runtime_state/relaunch_interface_tests.rs"]
mod relaunch_interface_tests;
