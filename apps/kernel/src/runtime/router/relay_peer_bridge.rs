use super::CommandRouter;
use crate::error::DaemonError;
use crate::runtime::native_interaction_bridge::forward_relay_native_interaction;
use crate::runtime::relay_peer_runtime_executor as relay_peer_runtime;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// RAII admission for an authenticated Mode A local-UI WebSocket keypair.
/// Keeps requests and event subscriptions admitted even when a self-hosted relay
/// requires paired terminal keys, and revokes the ephemeral admission on drop.
pub(crate) struct LocalUiTerminalAdmission {
    table: Arc<Mutex<HashMap<String, usize>>>,
    thumbprint: String,
}

impl Drop for LocalUiTerminalAdmission {
    fn drop(&mut self) {
        let mut table = self.table.lock().expect("local ui terminals poisoned");
        if let Some(count) = table.get_mut(&self.thumbprint) {
            if *count <= 1 {
                table.remove(&self.thumbprint);
            } else {
                *count -= 1;
            }
        }
    }
}

impl CommandRouter {
    pub(crate) async fn relay_agent_move(
        &self,
        request: crate::agent_move::peer::AgentMovePeerRequest,
        caller: Option<crate::app::LeaseCallerBinding>,
    ) -> Result<crate::agent_move::peer::AgentMovePeerResponse, DaemonError> {
        self.runtime_state
            .agent_move_peer_request(request, caller)
            .await
    }

    // MP-08/MP-09/MP-10/MP-11 A10: the bridge only wires the worker service.
    pub(crate) async fn relay_leased_watched_process(
        &self,
        leased: &str,
        action: crate::transport::relay_peer::LeasedWatchedProcessAction,
    ) -> Result<Option<crate::durable_state::agent_lifecycle::LeasedProcessReceipt>, DaemonError>
    {
        self.runtime_state
            .relay_leased_watched_process(leased, action)
            .await
    }

    pub(crate) fn relay_workflow_notification(
        &self,
        kernel: &str,
        owner: &str,
        request: crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        self.runtime_state
            .receive_workflow_notification_peer(kernel, owner, request)
    }
    pub(crate) async fn relay_peer_agent(
        &self,
        kernel: &str,
        owner: &str,
        request: crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        if let request @ crate::transport::relay_peer::RelayPeerRequest::SpawnRoomPeer { .. } =
            request
        {
            return self.spawn_room_peer(kernel, owner, request).await;
        }
        if let request @ crate::transport::relay_peer::RelayPeerRequest::DeleteRoomPeer { .. } =
            request
        {
            return self.delete_room_peer(kernel, owner, request).await;
        }
        if let request @ crate::transport::relay_peer::RelayPeerRequest::StartRoomWorkflow {
            ..
        } = request
        {
            return self.start_room_workflow(kernel, owner, request).await;
        }
        self.runtime_state
            .receive_peer_agent_request(kernel, owner, request)
            .await
    }
    pub(crate) fn relay_project_environment(
        &self,
        owner: &str,
        request: crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        use crate::transport::relay_peer::RelayPeerRequest;
        match request {
            RelayPeerRequest::RunProjectEnvironmentSetup { .. }
            | RelayPeerRequest::GetProjectEnvironmentOperation { .. }
            | RelayPeerRequest::CancelProjectEnvironmentOperation { .. } => self
                .runtime_state
                .receive_project_environment_setup_peer(owner, request),
            request => self
                .runtime_state
                .receive_project_environment_peer(owner, request),
        }
    }

    /// Row 405: the peer's bound relay identity (its kernel `sender`, or its Machine) belongs
    /// to this kernel's own Cloud owner, in the same realm; the same check as other
    /// same-owner peer requests.
    pub(crate) fn peer_is_owners_kernel(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        sender: &str,
    ) -> bool {
        !identity.subject.trim().is_empty()
            && (identity.subject_kind != chariox_relay::auth::RelaySubjectKind::Kernel
                || identity.subject == sender)
            && self
                .runtime_state
                .authenticated_owner_of(identity)
                .is_some()
    }

    pub(crate) fn same_owner_peer_user_id(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
    ) -> Option<String> {
        self.runtime_state.same_owner_peer_user_id(identity)
    }

    pub(crate) fn machine_file_peer_user_id(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        sender: &str,
        requester_public_key: &str,
    ) -> Option<String> {
        self.runtime_state
            .machine_file_peer_user_id(identity, sender, requester_public_key)
    }

    pub(crate) fn environment_peer_user_id(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
    ) -> Option<String> {
        self.runtime_state.environment_peer_user_id(identity)
    }

    pub(crate) fn lease_worker_selected_home(
        &self,
    ) -> Option<crate::config::LeaseWorkerHomeCaller> {
        self.config_projection.snapshot().lease_worker_home_caller
    }
    pub(crate) fn kernel_runtime_role(&self) -> crate::config::KernelRuntimeRole {
        self.config_projection.snapshot().kernel_runtime_role
    }

    pub(crate) fn enrolled_lease_worker_home_caller(
        &self,
    ) -> Result<crate::config::LeaseWorkerHomeCaller, DaemonError> {
        crate::lease_worker_enrollment::enrolled_lease_worker_home_caller(
            &self.config_projection.snapshot(),
        )?
        .ok_or_else(|| DaemonError::KernelRuntimeRoleDenied {
            role: self.kernel_runtime_role().as_str(),
            operation: "managed_context.import",
        })
    }

    pub(crate) fn lease_worker_enrollment(&self) -> Option<(String, String)> {
        // A private relay asserts its own identities, never the Cloud enrollment.
        let config = self.config_projection.snapshot();
        crate::runtime::cloud_relay_control::active_cloud_profile(&config)
            .map(|profile| (profile.realm_id.clone(), profile.user_id.clone()))
    }

    pub(crate) async fn relay_authorize_execution_lease_caller(
        &self,
        lease_id: &str,
        caller: crate::app::LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        self.runtime_state
            .authorize_relay_execution_lease_caller(lease_id, caller)
            .await
    }

    pub(crate) async fn relay_authorize_leased_agent_caller(
        &self,
        leased_agent_id: &str,
        caller: crate::app::LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        self.runtime_state
            .authorize_relay_leased_agent_caller(leased_agent_id, caller)
            .await
    }

    pub(crate) async fn relay_leased_agent_file(
        &self,
        request: crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        self.runtime_state.serve_leased_agent_file(request).await
    }

    pub(crate) async fn relay_machine_files(
        &self,
        sender: &str,
        request: crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        if matches!(
            request,
            crate::transport::relay_peer::RelayPeerRequest::WatchMachineFiles { .. }
                | crate::transport::relay_peer::RelayPeerRequest::UnwatchMachineFiles { .. }
                | crate::transport::relay_peer::RelayPeerRequest::MachineFilesChanged { .. }
        ) {
            return self.runtime_state.serve_file_watch(sender, request).await;
        }
        if matches!(
            request,
            crate::transport::relay_peer::RelayPeerRequest::JoinFolderSyncPeer { .. }
                | crate::transport::relay_peer::RelayPeerRequest::GetFolderSyncManifest { .. }
                | crate::transport::relay_peer::RelayPeerRequest::FolderSyncNotify { .. }
        ) {
            return self
                .runtime_state
                .serve_folder_sync_peer(sender, request)
                .await;
        }
        self.runtime_state.serve_machine_files(request).await
    }

    pub(crate) async fn relay_person_contacts(
        &self,
        sender: &str,
        request: crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError> {
        self.runtime_state
            .serve_contacts_peer(sender, request)
            .await
    }

    pub(crate) async fn relay_room_browser_controller(
        &self,
        kernel_id: &str,
        public_key: &str,
        session_id: &str,
        slice_id: &str,
        command: crate::transport::room_browser_controller::RoomBrowserControllerCommand,
    ) -> Result<crate::transport::room_browser_controller::RoomBrowserControllerResult, DaemonError>
    {
        self.runtime_state
            .execute_bound_room_browser_controller(
                kernel_id, public_key, session_id, slice_id, command,
            )
            .await
    }

    pub(crate) async fn relay_open_room_display(
        &self,
        kernel_id: &str,
        public_key: &str,
        session_id: &str,
        slice_id: &str,
        viewer_public_key: String,
    ) -> Result<crate::slice::SliceDisplayEndpoint, DaemonError> {
        self.runtime_state
            .execute_bound_room_display_open(
                kernel_id,
                public_key,
                session_id,
                slice_id,
                viewer_public_key,
            )
            .await
    }

    pub(crate) async fn relay_capture_room_screenshot(
        &self,
        kernel_id: &str,
        public_key: &str,
        session_id: &str,
        slice_id: &str,
    ) -> Result<crate::local::RoomEnvironmentScreenshotArtifact, DaemonError> {
        self.runtime_state
            .execute_bound_room_screenshot_capture(kernel_id, public_key, session_id, slice_id)
            .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keeps the existing session, worker and lease binding fields explicit without a second protocol representation."
    )]
    pub(crate) fn relay_read_room_screenshot_chunk(
        &self,
        kernel_id: &str,
        public_key: &str,
        session_id: &str,
        slice_id: &str,
        artifact_id: &str,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::local::RoomEnvironmentScreenshotChunk, DaemonError> {
        self.runtime_state.execute_bound_room_screenshot_chunk(
            kernel_id,
            public_key,
            session_id,
            slice_id,
            artifact_id,
            offset,
            max_bytes,
        )
    }

    pub(crate) async fn relay_observe_room_computer(
        &self,
        kernel_id: &str,
        public_key: &str,
        session_id: &str,
        slice_id: &str,
        call: crate::transport::relay_peer::RemoteRoomComputerObservationCall,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.runtime_state
            .execute_bound_room_computer_observation(
                kernel_id, public_key, session_id, slice_id, call,
            )
            .await
    }

    pub(crate) fn relay_daemon_id(&self) -> String {
        self.config_projection.snapshot().daemon_id
    }

    pub(crate) fn local_owner_user_id(&self) -> String {
        self.config_projection.local_owner_user_id()
    }

    /// The page this kernel serves has drawn the ringing screen of `card`, `ago_ms` before now.
    pub(crate) fn call_screen_drawn(&self, card: &str, ago_ms: u64) {
        self.runtime_state.call_screen_drawn(card, ago_ms);
    }

    pub(crate) fn admit_local_ui_terminal(&self, thumbprint: &str) -> LocalUiTerminalAdmission {
        let mut table = self
            .local_ui_terminals
            .lock()
            .expect("local ui terminals poisoned");
        *table.entry(thumbprint.to_owned()).or_insert(0) += 1;
        LocalUiTerminalAdmission {
            table: Arc::clone(&self.local_ui_terminals),
            thumbprint: thumbprint.to_owned(),
        }
    }

    /// Whether a page this kernel serves itself has a connection open with this key.
    pub(super) fn local_ui_terminal_is_open(&self, thumbprint: &str) -> bool {
        self.local_ui_terminals
            .lock()
            .expect("local ui terminals poisoned")
            .contains_key(thumbprint)
    }

    pub(crate) fn admit_self_host_terminal(
        &self,
        public_key: &str,
        client_id: Option<&str>,
    ) -> Result<Option<crate::config::PersistedClientPairing>, DaemonError> {
        let config = self.config_projection.snapshot();
        match crate::runtime::self_host_terminal_grants::admit(&config, public_key, client_id) {
            Ok(grant) => Ok(grant),
            Err(error) => {
                let thumbprint =
                    crate::runtime::terminal_pairings::public_key_thumbprint(public_key);
                let expected_id = format!("local-ui:{thumbprint}");
                let id_matches = client_id.is_none_or(|id| id == expected_id);
                let admitted_locally = id_matches && self.local_ui_terminal_is_open(&thumbprint);
                if admitted_locally && crate::runtime::self_host_terminal_grants::required(&config)
                {
                    Ok(Some(crate::config::PersistedClientPairing {
                        client_id: expected_id,
                        alias: Some("This device".to_owned()),
                        terminal_type: "web".to_owned(),
                        public_key_thumbprint: thumbprint,
                        paired_at_ms: 0,
                        revoked: false,
                        approved_by: None,
                    }))
                } else {
                    Err(error)
                }
            }
        }
    }
    /// Admission of an event stream (and of every event on it): a terminal that is paired
    /// here, and a gateway key the owner has not revoked. Revoking a gateway ends its
    /// streams as it ends its requests.
    pub(crate) fn admit_relay_stream(
        &self,
        public_key: &str,
        client_id: Option<&str>,
    ) -> Result<Option<crate::config::PersistedClientPairing>, DaemonError> {
        let grant = self.admit_self_host_terminal(public_key, client_id)?;
        if !self.kernel_gateway.admit_origin(public_key, None)? {
            return Err(DaemonError::GatewayKeyRevoked);
        }
        Ok(grant)
    }
    /// The user an admitted terminal acts as (see `self_host_terminal_grants::owner_user_id`).
    pub(crate) fn self_host_terminal_owner_user_id(&self) -> String {
        crate::runtime::self_host_terminal_grants::owner_user_id(&self.config_projection.snapshot())
    }
    pub(crate) fn self_host_terminal_pairing_required(&self) -> bool {
        crate::runtime::self_host_terminal_grants::required(&self.config_projection.snapshot())
    }

    pub(crate) fn relay_private_key(&self) -> String {
        self.config_projection.snapshot().relay_private_key
    }

    pub(crate) fn provider_account_generation(&self) -> u64 {
        self.runtime_state
            .provider_account_profile_registry()
            .generation()
    }

    pub(crate) fn machine_name(&self) -> Option<String> {
        self.runtime_state.machine_name()
    }

    pub(crate) fn relay_registration(&self) -> chariox_relay::protocol::DaemonRegistration {
        self.runtime_state.relay_registration()
    }

    pub(crate) async fn ensure_relay_subscription_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::ensure_relay_subscription_attachment(
            &self.runtime_state,
            &self.session_projection,
            session_id,
            attachment_id,
        )
        .await
    }

    pub(crate) async fn ensure_relay_subscription_attachment_for_user(
        &self,
        session_id: &str,
        attachment_id: &str,
        user_id: &str,
    ) -> Result<(), DaemonError> {
        self.ensure_relay_subscription_attachment(session_id, attachment_id)
            .await?;
        let owner_user_id = self
            .runtime_state
            .attachment_owner_user_id(attachment_id)
            .await?;
        if self
            .runtime_state
            .acts_for_owner(session_id, user_id, &owner_user_id)
        {
            return Ok(());
        }
        Err(DaemonError::SessionAccessDenied {
            session_id: session_id.to_string(),
            user_id: user_id.to_string(),
        })
    }

    pub(crate) async fn relay_watch_subscription_state(
        &self,
        session_id: &str,
        attachment_id: &str,
        should_check_snapshot: bool,
        previous_snapshot: Option<crate::runtime::projection::SessionSnapshotProjection>,
        last_workflow_design_sequence: u64,
    ) -> crate::runtime_transport::WatchResult {
        relay_peer_runtime::watch_relay_subscription_state(
            &self.runtime_state,
            session_id,
            attachment_id,
            should_check_snapshot,
            previous_snapshot,
            last_workflow_design_sequence,
        )
        .await
    }

    pub(crate) async fn relay_create_execution_lease(
        &self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        home_agent_metaagent: bool,
        owner_user_id: &str,
    ) -> Result<crate::execution_lease::ExecutionLease, DaemonError> {
        relay_peer_runtime::create_relay_execution_lease(
            &self.runtime_state,
            home_kernel_id,
            home_session_id,
            home_agent_id,
            home_agent_metaagent,
            owner_user_id,
        )
        .await
    }

    pub(crate) async fn relay_create_bound_execution_lease(
        &self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        home_agent_metaagent: bool,
        owner_user_id: &str,
        caller: crate::app::LeaseCallerBinding,
    ) -> Result<crate::execution_lease::ExecutionLease, DaemonError> {
        self.runtime_state
            .create_bound_relay_execution_lease(
                home_kernel_id,
                home_session_id,
                home_agent_id,
                home_agent_metaagent,
                owner_user_id,
                caller,
            )
            .await
    }

    pub(crate) async fn relay_destroy_execution_lease(
        &self,
        lease_id: &str,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::destroy_relay_execution_lease(&self.runtime_state, lease_id).await
    }

    // These transport adapters preserve the explicit relay request fields.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn relay_create_leased_agent(
        &self,
        lease_id: &str,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        service_tier_inherited: Option<bool>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    ) -> Result<crate::execution_lease::LeasedAgent, DaemonError> {
        relay_peer_runtime::create_relay_leased_agent(
            &self.runtime_state,
            lease_id,
            provider,
            account_profile,
            model,
            effort,
            service_tier,
            service_tier_inherited,
            execution_mode,
            permission_level,
            workspace_live_sync_mode,
            worktree_id,
            worktree_placement,
        )
        .await
    }

    pub(crate) async fn relay_destroy_leased_agent(
        &self,
        leased_agent_id: &str,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::destroy_relay_leased_agent(&self.runtime_state, leased_agent_id).await
    }

    pub(crate) async fn relay_update_leased_agent_config(
        &self,
        leased_agent_id: &str,
        execution_mode: crate::provider::AgentExecutionMode,
        permission_level: crate::provider::AgentPermissionLevel,
    ) -> Result<crate::execution_lease::LeasedAgent, DaemonError> {
        relay_peer_runtime::update_relay_leased_agent_config(
            &self.runtime_state,
            leased_agent_id,
            execution_mode,
            permission_level,
        )
        .await
    }

    pub(crate) async fn relay_update_leased_agent_profile(
        &self,
        leased_agent_id: &str,
        provider: String,
        account_profile: String,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<crate::execution_lease::LeasedAgent, DaemonError> {
        relay_peer_runtime::update_relay_leased_agent_profile(
            &self.runtime_state,
            leased_agent_id,
            provider,
            account_profile,
            model,
            effort,
            service_tier,
        )
        .await
    }

    pub(crate) async fn relay_update_leased_agent_meta_mode(
        &self,
        leased_agent_id: &str,
        active: bool,
    ) -> Result<crate::execution_lease::LeasedAgent, DaemonError> {
        relay_peer_runtime::update_relay_leased_agent_meta_mode(
            &self.runtime_state,
            leased_agent_id,
            active,
        )
        .await
    }

    pub(crate) async fn relay_update_leased_agent_remote_extension_manifest(
        &self,
        leased_agent_id: &str,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::update_relay_leased_agent_remote_extension_manifest(
            &self.runtime_state,
            leased_agent_id,
            remote_extension_manifest,
        )
        .await
    }

    pub(crate) async fn relay_set_leased_agent_deadline(
        &self,
        leased_agent_id: &str,
        deadline_ms: Option<u64>,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::set_relay_leased_agent_deadline(
            &self.runtime_state,
            leased_agent_id,
            deadline_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn relay_launch_leased_native_provider_run(
        &self,
        leased_agent_id: &str,
        adapter_key: &str,
        provider: &str,
        account_profile: &str,
        model: &str,
        variant: Option<String>,
        structured_endpoint: Option<String>,
        provider_session_id: Option<String>,
        required_mcps: Vec<crate::transport::relay_peer::RequiredRemoteMcp>,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        relay_peer_runtime::launch_relay_leased_native_provider_run(
            &self.runtime_state,
            leased_agent_id,
            adapter_key,
            provider,
            account_profile,
            model,
            variant,
            structured_endpoint,
            provider_session_id,
            required_mcps,
            remote_extension_manifest,
        )
        .await
    }

    pub(crate) async fn relay_send_leased_native_provider_input(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        attachment_id: &str,
        data_base64: &str,
    ) -> Result<usize, DaemonError> {
        relay_peer_runtime::send_relay_leased_native_provider_input(
            &self.runtime_state,
            leased_agent_id,
            provider_run_id,
            attachment_id,
            data_base64,
        )
        .await
    }

    pub(crate) async fn relay_room_terminal(
        &self,
        leased_agent_id: &str,
        actor: crate::room_terminal::TerminalActor,
        operation: crate::local::RoomTerminalOperation,
    ) -> Result<crate::local::RoomTerminalResult, DaemonError> {
        self.runtime_state
            .relay_room_terminal(leased_agent_id, actor, operation)
            .await
    }

    pub(crate) async fn relay_native_provider_server(
        &self,
        leased_agent_id: &str,
        operation: crate::local::NativeServerOperation,
    ) -> Result<crate::local::NativeServerResult, DaemonError> {
        self.runtime_state
            .relay_native_provider_server(leased_agent_id, operation)
            .await
    }

    pub(crate) async fn relay_agent_command(
        &self,
        leased_agent_id: &str,
        actor: crate::room_terminal::TerminalActor,
        operation: crate::local::RunCommandOperation,
    ) -> Result<crate::local::RunCommandResult, DaemonError> {
        self.runtime_state
            .relay_agent_command(leased_agent_id, actor, operation)
            .await
    }

    pub(crate) async fn relay_resize_leased_provider_terminal(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::resize_relay_leased_provider_terminal(
            &self.runtime_state,
            leased_agent_id,
            provider_run_id,
            cols,
            rows,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn relay_submit_leased_prompt(
        &self,
        leased_agent_id: &str,
        expected_profile: crate::transport::relay_peer::RelayAgentExecutionProfile,
        provider_resume_state: Option<crate::provider::ProviderResumeState>,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
        workflow_context: Option<crate::execution_lease::RemoteWorkflowTurnContext>,
        git_context: Option<crate::transport::relay_peer::RemoteGitTurnContext>,
        required_mcps: Vec<crate::transport::relay_peer::RequiredRemoteMcp>,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
        native_skill_selections: crate::transport::relay_peer::LeasedNativeSkills,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        relay_peer_runtime::submit_relay_leased_prompt(
            &self.runtime_state,
            leased_agent_id,
            expected_profile,
            provider_resume_state,
            prompt,
            hidden_system_context,
            attachments,
            workflow_context,
            git_context,
            required_mcps,
            remote_extension_manifest,
            native_skill_selections,
        )
        .await
    }

    pub(crate) async fn relay_query_leased_prompt_receipt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError> {
        relay_peer_runtime::query_relay_leased_prompt_receipt(
            &self.runtime_state,
            leased_agent_id,
            home_prompt_id,
        )
        .await
    }

    pub(crate) async fn relay_reconcile_leased_prompt_receipt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        execution_lease_id: &str,
    ) -> Result<crate::transport::relay_peer::LeasedPromptReceipt, DaemonError> {
        relay_peer_runtime::reconcile_relay_leased_prompt_receipt(
            &self.runtime_state,
            leased_agent_id,
            home_prompt_id,
            execution_lease_id,
        )
        .await
    }

    pub(crate) async fn relay_reconcile_leased_prompt_steer_receipt(
        &self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
        execution_lease_id: &str,
    ) -> Result<crate::transport::relay_peer::LeasedPromptReceipt, DaemonError> {
        relay_peer_runtime::reconcile_relay_leased_prompt_steer_receipt(
            &self.runtime_state,
            leased_agent_id,
            steer_id,
            target_home_prompt_id,
            worker_provider_run_id,
            execution_lease_id,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn relay_steer_leased_prompt(
        &self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
    ) -> Result<(String, bool), DaemonError> {
        relay_peer_runtime::steer_relay_leased_prompt(
            &self.runtime_state,
            leased_agent_id,
            steer_id,
            target_home_prompt_id,
            prompt,
            hidden_system_context,
            attachments,
        )
        .await
    }

    pub(crate) async fn relay_read_skill_native_inventory(
        &self,
        context: crate::transport::relay_peer::RemoteSkillSyncContext,
        catalog_revision: u64,
        refresh: bool,
        details_for: Option<crate::skill::v2::SkillSelection>,
    ) -> Result<
        (
            Option<crate::transport::relay_peer::LeasedSkillNativeInventory>,
            Option<crate::skill::v2::NativeSkillDetails>,
        ),
        DaemonError,
    > {
        self.runtime_state
            .read_leased_skill_native_inventory(context, catalog_revision, refresh, details_for)
            .await
    }

    pub(crate) async fn relay_ensure_remote_skill_packages(
        &self,
        context: crate::transport::relay_peer::RemoteSkillSyncContext,
        execution_lease_id: String,
        manifest: crate::skill::v2::SkillTransferManifest,
        packages: Vec<crate::skill::CharioxSkillPackage>,
        skill_names: Option<crate::skill::leased_names::LeasedSkillNames>,
    ) -> Result<Vec<crate::transport::relay_peer::RemoteSkillMaterialization>, DaemonError> {
        relay_peer_runtime::ensure_relay_remote_skill_packages(
            &self.runtime_state,
            context,
            execution_lease_id,
            manifest,
            packages,
            skill_names,
        )
        .await
    }

    pub(crate) async fn relay_ensure_remote_provider_account(
        &self,
        context: crate::transport::relay_peer::RemoteProviderAccountSyncContext,
        materialization: crate::account_profile::ProviderAccountMaterialization,
    ) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
        relay_peer_runtime::ensure_relay_remote_provider_account(
            &self.runtime_state,
            context,
            materialization,
        )
        .await
    }

    pub(crate) async fn relay_check_remote_mcp_availability(
        &self,
        context: crate::transport::relay_peer::RemoteMcpCheckContext,
        required_mcps: Vec<crate::transport::relay_peer::RequiredRemoteMcp>,
    ) -> Result<Vec<crate::transport::relay_peer::RemoteMcpAvailability>, DaemonError> {
        relay_peer_runtime::check_relay_remote_mcp_availability(
            &self.runtime_state,
            context,
            required_mcps,
        )
        .await
    }

    pub(crate) async fn relay_apply_workspace_live_sync_change(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncApplyContext,
        change: crate::git_observer::WorkspaceLiveSyncChange,
    ) -> Result<crate::git_observer::WorkspaceLiveSyncTargetResult, DaemonError> {
        Ok(self
            .runtime_state
            .apply_forwarded_workspace_live_sync_change(context, change))
    }

    pub(crate) async fn relay_complete_leased_prompt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        relay_peer_runtime::complete_relay_leased_prompt(
            &self.runtime_state,
            leased_agent_id,
            home_prompt_id,
            worker_provider_run_id,
        )
        .await
    }

    pub(crate) async fn relay_observe_leased_git_after(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<
        (
            Vec<crate::transport::relay_peer::RemoteGitObservation>,
            Option<crate::git_observer::WorkspaceLiveSyncChange>,
        ),
        DaemonError,
    > {
        relay_peer_runtime::observe_relay_leased_git_after(
            &self.runtime_state,
            leased_agent_id,
            provider_run_id,
            false,
        )
        .await
    }

    pub(crate) async fn relay_observe_leased_git_after_authorized(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<
        (
            Vec<crate::transport::relay_peer::RemoteGitObservation>,
            Option<crate::git_observer::WorkspaceLiveSyncChange>,
        ),
        DaemonError,
    > {
        relay_peer_runtime::observe_relay_leased_git_after(
            &self.runtime_state,
            leased_agent_id,
            provider_run_id,
            true,
        )
        .await
    }

    pub(crate) async fn relay_cancel_leased_prompt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<crate::session::PromptCancellation, DaemonError> {
        relay_peer_runtime::cancel_relay_leased_prompt(
            &self.runtime_state,
            leased_agent_id,
            home_prompt_id,
            worker_provider_run_id,
        )
        .await
    }

    pub(crate) async fn relay_leased_agent_provider_run_id(
        &self,
        leased_agent_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        relay_peer_runtime::relay_leased_agent_provider_run_id(&self.runtime_state, leased_agent_id)
            .await
    }

    pub(crate) async fn relay_leased_agent_provider_termination(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<crate::provider::ProviderRunTermination>, DaemonError> {
        relay_peer_runtime::relay_leased_agent_provider_termination(
            &self.runtime_state,
            leased_agent_id,
            provider_run_id,
        )
        .await
    }

    pub(crate) async fn relay_leased_prompt_owner_cancellations_delivered(
        &self,
        leased_agent_id: &str,
        backing_prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        relay_peer_runtime::relay_leased_prompt_owner_cancellations_delivered(
            &self.runtime_state,
            leased_agent_id,
            backing_prompt_id,
        )
        .await
    }

    pub(crate) async fn relay_provider_run_terminal_diagnostic(
        &self,
        provider_run_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        Ok(relay_peer_runtime::relay_provider_run_terminal_diagnostic(
            &self.provider_run_projection,
            provider_run_id,
        ))
    }

    pub(crate) async fn relay_try_pump_leased_runtime_projections(
        &self,
    ) -> Result<Option<Vec<(String, crate::transport::relay_peer::RelayPeerEvent)>>, DaemonError>
    {
        relay_peer_runtime::try_pump_relay_leased_runtime_projections(&self.runtime_state).await
    }

    pub(crate) async fn relay_drain_leased_runtime_projection_authorized(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        pump_output: bool,
        replay_settled_completion: bool,
        acknowledged_projection_sequence: u64,
    ) -> Result<Option<crate::app::DrainedLeasedProjection>, DaemonError> {
        relay_peer_runtime::drain_relay_leased_runtime_projection(
            &self.runtime_state,
            leased_agent_id,
            provider_run_id,
            pump_output,
            replay_settled_completion,
            true,
            acknowledged_projection_sequence,
        )
        .await
    }

    pub(crate) async fn relay_project_remote_runtime_projection(
        &self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
    ) -> Result<(), DaemonError> {
        relay_peer_runtime::project_relay_remote_runtime_projection(
            &self.runtime_state,
            authority,
            event,
        )
        .await
    }

    pub(crate) async fn relay_update_native_interaction(
        &self,
        worker_id: &str,
        context: crate::transport::relay_peer::RemoteNativeInteractionContext,
        interaction_id: String,
        login: Option<crate::session::RuntimeProviderLogin>,
    ) -> Result<(), DaemonError> {
        self.runtime_state
            .authorize_forwarded_interaction(worker_id, &context)?;
        if login
            .as_ref()
            .is_some_and(|login| login.kernel_id != worker_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "update provider login interaction",
                message: "login execution kernel mismatch".into(),
            });
        }
        self.runtime_state
            .update_forwarded_provider_login_interaction(
                &context.home_session_id,
                &context.home_agent_id,
                &interaction_id,
                login,
            )
    }

    pub(crate) async fn relay_forward_native_interaction(
        &self,
        worker_id: &str,
        context: crate::transport::relay_peer::RemoteNativeInteractionContext,
        interaction: crate::session::RuntimeInteraction,
    ) -> Result<crate::provider::ProviderNativeInteractionResolution, DaemonError> {
        self.runtime_state
            .authorize_forwarded_interaction(worker_id, &context)?;
        forward_relay_native_interaction(&self.runtime_state, context, interaction).await
    }
}
