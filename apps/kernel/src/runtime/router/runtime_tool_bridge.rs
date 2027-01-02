// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::CommandRouter;
use crate::error::DaemonError;

// MP-08 / MP-10 / MP-11: callers retain one pointer rather than every tool branch future.
type AuthenticatedRuntimeToolFuture<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError>,
            > + Send
            + 'a,
    >,
>;

impl CommandRouter {
    pub(crate) fn web_bot_auth_directory(
        &self,
        authority: &str,
    ) -> Result<(Vec<u8>, std::collections::BTreeMap<String, String>), DaemonError> {
        self.runtime_state.web_bot_auth_directory(authority)
    }
    pub(crate) fn with_forwarded_response_authority<R>(
        &self,
        operation: impl FnOnce() -> Result<R, DaemonError>,
    ) -> Result<R, DaemonError> {
        self.runtime_state
            .with_forwarded_binding_operation(operation)
    }

    pub(crate) async fn authorize_forwarded_peer_request(
        &self,
        request: &crate::transport::relay_peer::RelayPeerRequest,
    ) -> Result<Self, DaemonError> {
        let mut router = self.clone();
        router.runtime_state = self
            .runtime_state
            .prepare_forwarded_peer_request(request)
            .await?;
        Ok(router)
    }

    pub(crate) fn with_relay_peer_authority(
        &self,
        peer: crate::runtime::relay_peer_authority::RelayPeerAuthority,
    ) -> Self {
        let mut router = self.clone();
        router.runtime_state = router.runtime_state.with_relay_peer_authority(peer);
        router
    }

    /// Notification delivery cannot broaden token scope. A stream belongs to
    /// exactly one still-live run; normal tool authorization remains unchanged.
    pub(crate) fn runtime_mcp_catalog_run(
        &self,
        token: &str,
    ) -> Option<crate::provider::RuntimeProviderRun> {
        let runs = self
            .provider_run_projection
            .active_runs_by_runtime_mcp_auth_token(token);
        (runs.len() == 1).then(|| runs[0].clone())
    }

    pub(crate) fn runtime_mcp_catalog_changes(
        &self,
    ) -> crate::runtime::runtime_tool_catalog::RuntimeToolCatalogChanges {
        self.provider_run_projection.catalog_changes().clone()
    }

    pub(crate) fn runtime_tool_catalog_auth_tokens(&self) -> Vec<String> {
        self.runtime_state.runtime_tool_catalog_auth_tokens()
    }

    pub(crate) fn runtime_tool_catalog_changed_for_auth_token(&self, token: &str) {
        self.runtime_state
            .runtime_tool_catalog_changed_for_auth_token(token);
    }

    pub(crate) fn runtime_mcp_bind_address(&self) -> (String, crate::config::ListenPort) {
        let config = self.config_projection.snapshot();
        let port = config.runtime_mcp_listen_port();
        (config.runtime_mcp_host, port)
    }

    /// Every URL a provider is given reads the port the endpoint is bound to,
    /// not the one it preferred.
    pub(crate) async fn publish_runtime_mcp_port(&self, port: u16) {
        self.config_projection.set_runtime_mcp_port(port);
        self.runtime_state
            .with_app_side_effect(|app| app.set_runtime_mcp_port(port))
            .await;
    }

    pub(crate) async fn dispatch_authenticated_mcp_proxy_call(
        &self,
        auth_token: &str,
        name: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        self.runtime_state
            .dispatch_authenticated_mcp_proxy_call(
                &self.provider_run_projection,
                auth_token,
                name,
                payload,
            )
            .await
    }

    #[inline(never)]
    pub(crate) fn dispatch_authenticated_runtime_tool_call<'a>(
        &'a self,
        auth_token: &'a str,
        tool_name: &'a str,
        arguments: serde_json::Value,
    ) -> AuthenticatedRuntimeToolFuture<'a> {
        Box::pin(async move {
            self.runtime_state
                .hold_tool_until_unlocked(auth_token, tool_name)
                .await?;
            // A tool that does not declare a `kernel` would run here while the agent believes it ran
            // there, so another kernel is only reached through the peer room commands.
            if arguments.get("kernel").is_some() {
                let normalized = |name: &str| {
                    name.strip_prefix("mcp__chariox__")
                        .unwrap_or(name)
                        .replace('.', "_")
                };
                let declared = self
                    .runtime_tool_specs_for_auth_token(auth_token)
                    .iter()
                    .any(|spec| {
                        normalized(&spec.name) == normalized(tool_name)
                            && spec.input_schema["properties"].get("kernel").is_some()
                    });
                if !declared {
                    return Err(crate::runtime::room_tool_admission::denied(
                        "this tool acts in your own room; reach an agent on another kernel with `agent message|steer|cancel|spawn --kernel`",
                    ));
                }
            }
            if crate::transport::runtime_tools::canonical_room_tool_name(tool_name).is_some()
                && !self.runtime_state.room_agent_tools_enabled()
            {
                return Err(crate::runtime::room_tool_admission::denied(
                    "room agent tools are disabled",
                ));
            }
            // A Claude run is silent while it waits on a runtime tool call, and a
            // person's decision (a permission prompt, a popup, an App binding
            // approval, also through Meta `run_command`) can take minutes: its turn
            // stall watchdog must not end the turn meanwhile.
            let _claude_waits = self
                .runtime_state
                .begin_claude_runtime_tool_waits(auth_token);
            if let Some(canonical) =
                crate::transport::runtime_tools::canonical_meta_tool_name(tool_name)
            {
                if let Some(run) = self.runtime_mcp_catalog_run(auth_token) {
                    if let Some(result) = self
                        .runtime_state
                        .try_dispatch_remote_meta_runtime_tool_call(
                            &run,
                            canonical,
                            arguments.clone(),
                        )
                        .await?
                    {
                        return Ok(result);
                    }
                }
            }
            if crate::transport::runtime_tools::canonical_credential_tool_name(tool_name)
                == Some(crate::transport::runtime_tools::REQUEST_POPUP_TOOL)
                && arguments.get("action").is_some()
            {
                self.runtime_state
                    .authorize_runtime_tool_for_guest_turn(auth_token, tool_name, &arguments)?;
                let run = self.runtime_mcp_catalog_run(auth_token).ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "runtime_tool_request_popup",
                        message: "an action card needs the asking agent's own running turn".into(),
                    }
                })?;
                return self.dispatch_action_card(run, arguments).await;
            }
            if crate::transport::runtime_tools::cloud_account::is_tool_name(tool_name) {
                self.runtime_state
                    .authorize_runtime_tool_for_guest_turn(auth_token, tool_name, &arguments)?;
                return self
                    .dispatch_cloud_account_tool(auth_token, arguments)
                    .await;
            }
            // Validate before leased forwarding. The home kernel still checks the live reach.
            let (tool_name, arguments) = match tool_name {
                crate::transport::runtime_tools::wifi::NAME
                | "chariox_device_wifi"
                | "mcp__chariox__chariox_device_wifi" => (
                    "chariox_kernel_request",
                    crate::transport::runtime_tools::wifi::request(arguments)?,
                ),
                _ => (tool_name, arguments),
            };
            if tool_name == "chariox_kernel_request" {
                // A10: a leased run passes its worker fence, then the home rechecks.
                if let Some(run) = self.runtime_mcp_catalog_run(auth_token) {
                    if let Some(result) = self
                        .runtime_state
                        .try_forward_leased_kernel_request(&run, arguments.clone())
                        .await?
                    {
                        return Ok(result);
                    }
                }
                // Row 405: the agent acts with the owner's authority, here or on another of the
                // owner's kernels; a /sudo window adds nothing for agents.
                let run = self.runtime_mcp_catalog_run(auth_token).ok_or_else(|| {
                    crate::runtime::kernel_access::error(
                        "kernel_request needs the agent's own running turn",
                    )
                })?;
                return self
                    .dispatch_owner_kernel_request(run.id(), arguments)
                    .await;
            }
            if crate::transport::runtime_tools::canonical_meta_tool_name(tool_name)
                == Some(crate::transport::runtime_tools::META_RUN_COMMAND_TOOL)
            {
                if let Err(error) = self
                    .runtime_state
                    .authorize_runtime_tool_for_guest_turn(auth_token, tool_name, &arguments)
                {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({
                            "ok": false,
                            "code": "owners_consent_required",
                            "error": error.to_string(),
                        }),
                    });
                }
                let mut router = self.clone();
                if let Some(run) = self.runtime_mcp_catalog_run(auth_token) {
                    router.runtime_state = self
                        .runtime_state
                        .with_room_provider_origin(run.agent_instance_id(), Some(run.id()));
                }
                return router
                    .dispatch_meta_run_command(auth_token, arguments)
                    .await;
            }
            if crate::transport::runtime_tools::canonical_agent_run_tool_name(tool_name).is_some() {
                // A leased agent's delegation belongs to its home room.
                if let Some(run) = self.runtime_mcp_catalog_run(auth_token) {
                    if let Some(result) = self
                        .runtime_state
                        .try_forward_leased_agents_run(&run, arguments.clone())
                        .await?
                    {
                        return Ok(result);
                    }
                }
                return self.dispatch_agents_run(auth_token, arguments).await;
            }
            self.runtime_state
                .with_job_router(self.clone())
                .dispatch_authenticated_runtime_tool_call(auth_token, tool_name, arguments)
                .await
        })
    }

    /// Row 405: an owner's agent runs a typed kernel request with the owner's authority, on
    /// this kernel or, through the gateway under its own live reach, on another kernel of the
    /// owner. Only payments and secrets are refused (`reach_need`).
    pub(super) async fn dispatch_owner_kernel_request(
        &self,
        run_id: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let reach = self.runtime_state.reach_caller_for_run(run_id)?;
        let mut request = parse_kernel_request(&arguments)?;
        let paging = super::kernel_request_paging::parse_kernel_paging(&arguments)?;
        super::kernel_request_paging::validate_and_apply_request_paging(&mut request, &paging)?;
        let target = parse_kernel_target(&arguments)?;
        let response = match target {
            Some(target) => {
                self.runtime_state
                    .wait_and_authorize_reach(&reach.id, &request, true)
                    .await?;
                let origin = reach.origin();
                let command_id = format!("{}:{}", reach.id, rand::random::<u64>());
                match target {
                    crate::local::KernelTarget::One(kernel) => {
                        crate::runtime::kernel_gateway::forward_audited(
                            self,
                            &origin,
                            &origin,
                            &command_id,
                            &kernel,
                            &request,
                        )
                        .await
                        .map_err(|failure| {
                            DaemonError::LocalTransport {
                                operation: "chariox_kernel_request",
                                message: failure.message(),
                            }
                        })?
                    }
                    crate::local::KernelTarget::Several(several) => self
                        .fan_out_as_owner_agent(&reach, &origin, &command_id, &several, &request)
                        .await
                        .map_err(|failure| DaemonError::LocalTransport {
                            operation: "chariox_kernel_request",
                            message: failure.message(),
                        })?,
                }
            }
            None => {
                self.dispatch_as_owner_agent(&reach, request.clone())
                    .await?
            }
        };
        let payload = super::kernel_request_paging::shape_kernel_request_response(
            &request, response, &paging,
        )?;
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }

    /// The request on every kernel the owner's agent named, this one included; each answer is
    /// its own entry and a kernel without the request is skipped, never an error.
    async fn fan_out_as_owner_agent(
        &self,
        reach: &crate::runtime::state::reach::ReachCaller,
        origin: &crate::runtime::kernel_gateway::Origin,
        command_id: &str,
        target: &crate::local::KernelSet,
        request: &crate::local::LocalDaemonRequest,
    ) -> Result<serde_json::Value, crate::runtime::kernel_gateway::GatewayError> {
        let results = self
            .fan_out_entries_as_owner_agent(reach, origin, command_id, target, request)
            .await?;
        Ok(
            serde_json::to_value(crate::local::LocalDaemonResponse::GatewayFanOut { results })
                .expect("fan-out answer serializes"),
        )
    }

    /// One entry per kernel of `target`, this kernel answering as the owner's agent `reach`.
    pub(super) async fn fan_out_entries_as_owner_agent(
        &self,
        reach: &crate::runtime::state::reach::ReachCaller,
        origin: &crate::runtime::kernel_gateway::Origin,
        command_id: &str,
        target: &crate::local::KernelSet,
        request: &crate::local::LocalDaemonRequest,
    ) -> Result<Vec<crate::local::GatewayFanOutEntry>, crate::runtime::kernel_gateway::GatewayError>
    {
        let here: crate::runtime::kernel_gateway::RunHere<'_> = Box::pin(async {
            self.dispatch_as_owner_agent(reach, request.clone())
                .await
                .map_err(|error| {
                    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
                    crate::runtime::kernel_gateway::GatewayError::Remote {
                        name: "this kernel".into(),
                        code: mapped.code,
                        message: mapped.message,
                        retryable: mapped.retryable,
                    }
                })
        });
        crate::runtime::kernel_gateway::FanOut {
            router: self,
            origin,
            follow_origin: origin,
            command_id,
            request,
        }
        .run(target, Some(here))
        .await
    }

    /// One request on this kernel as the owner's agent `reach`, with the owner's authority.
    pub(super) async fn dispatch_as_owner_agent(
        &self,
        reach: &crate::runtime::state::reach::ReachCaller,
        request: crate::local::LocalDaemonRequest,
    ) -> Result<serde_json::Value, DaemonError> {
        self.runtime_state
            .wait_and_authorize_reach(&reach.id, &request, false)
            .await?;
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            format!("{}:{}", reach.id, rand::random::<u64>()),
            None,
            None,
            &request,
        );
        self.runtime_state
            .act_as_owner_agent(reach, &mut command, &request);
        let response = Box::pin(self.dispatch(command, request)).await?;
        serde_json::to_value(response).map_err(|_| {
            crate::runtime::kernel_access::error("kernel response serialization failed")
        })
    }

    /// A forwarded kernel request from a worker of another account: one call under the live
    /// window of the leased agent's running home turn (the pre-row-405 path).
    async fn dispatch_sudo_request(
        &self,
        turn: crate::local::KernelSudoTurn,
        mut request: crate::local::LocalDaemonRequest,
        paging: super::kernel_request_paging::KernelRequestPaging,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        super::kernel_request_paging::validate_and_apply_request_paging(&mut request, &paging)?;
        self.runtime_state
            .authorize_sudo_request(&turn.entry_id, &request)?;
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            format!("{}:{}", turn.entry_id, rand::random::<u64>()),
            turn.prompt_id.clone(),
            Some(turn.entry_id.clone()),
            &request,
        );
        command.caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalIpc,
        )
        .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        command.provider_run_id = turn.provider_run_id.clone();
        command.caller.caller_id = turn.entry_id.clone();
        command.caller.user_id = Some(turn.owner_user_id.clone());
        if command.command_type.starts_with("agent.")
            || crate::runtime::workflow_actor::is_workflow_command(&request)
        {
            command.caller.metaagent_id = Some(turn.agent_id.clone());
        }
        let response = Box::pin(self.dispatch(command, request.clone())).await?;
        let raw_payload = serde_json::to_value(response).map_err(|_| {
            crate::runtime::kernel_access::error("kernel response serialization failed")
        })?;
        let payload = super::kernel_request_paging::shape_kernel_request_response(
            &request,
            raw_payload,
            &paging,
        )?;
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }

    pub(crate) fn runtime_tool_specs_for_auth_token(
        &self,
        auth_token: &str,
    ) -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
        self.runtime_state
            .runtime_tool_specs_for_current_grants(auth_token)
    }

    pub(crate) fn lean_loads(&self) -> &crate::transport::mcp_server::LeanLoads {
        &self.lean_loads
    }

    pub(crate) fn retain_sticky_conditional_tools(
        &self,
        running: &std::collections::BTreeSet<String>,
    ) {
        self.runtime_state.retain_sticky_conditional_tools(running);
    }

    pub(crate) fn runtime_mcp_provider_run(
        &self,
        auth_token: &str,
    ) -> Option<crate::provider::RuntimeProviderRun> {
        self.runtime_state.provider_run_for_auth_token(auth_token)
    }

    pub(crate) fn runtime_catalog_listing(
        &self,
        auth_token: &str,
    ) -> Vec<(String, String, serde_json::Value)> {
        self.runtime_state.runtime_catalog_listing(auth_token)
    }

    pub(crate) fn runtime_catalog_signature(
        &self,
        auth_token: &str,
    ) -> Vec<(String, String, serde_json::Value)> {
        self.runtime_state.runtime_catalog_signature(auth_token)
    }

    pub(crate) fn runtime_catalog_listing_with_granted(
        &self,
        auth_token: &str,
    ) -> (
        Vec<(String, String, serde_json::Value)>,
        std::collections::BTreeSet<String>,
    ) {
        self.runtime_state
            .runtime_catalog_listing_with_granted(auth_token)
    }

    pub(crate) async fn runtime_tool_specs_for_auth_token_async(
        &self,
        auth_token: String,
    ) -> Result<Vec<crate::transport::runtime_tools::RuntimeToolSpec>, DaemonError> {
        self.runtime_state
            .runtime_tool_specs_for_auth_token_async(auth_token)
            .await
    }

    pub(crate) async fn runtime_tool_catalog_for_auth_token_async(
        &self,
        auth_token: String,
    ) -> Result<
        (
            Vec<crate::transport::runtime_tools::RuntimeToolSpec>,
            std::collections::BTreeSet<String>,
        ),
        DaemonError,
    > {
        self.runtime_state
            .runtime_tool_catalog_for_auth_token_async(auth_token)
            .await
    }

    pub(crate) async fn dispatch_forwarded_workflow_runtime_tool_call<R>(
        &self,
        context: crate::execution_lease::RemoteWorkflowTurnContext,
        tool_name: String,
        arguments: serde_json::Value,
        release_response: impl FnOnce(
            crate::transport::runtime_tools::RuntimeToolResult,
        ) -> Result<R, DaemonError>,
    ) -> Result<R, DaemonError> {
        self.runtime_state
            .dispatch_forwarded_workflow_runtime_tool_call(
                context,
                tool_name,
                arguments,
                release_response,
            )
            .await
    }

    pub(crate) async fn dispatch_forwarded_workspace_live_sync_runtime_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        metadata: crate::transport::relay_peer::RemoteWorkspaceLiveSyncInvocationMetadata,
        tool_name: String,
        arguments: serde_json::Value,
        artifact_states: Vec<crate::transport::relay_peer::RemoteWorkspaceLiveSyncArtifactState>,
    ) -> Result<
        (
            crate::transport::runtime_tools::RuntimeToolResult,
            Vec<crate::transport::relay_peer::RemoteWorkspaceLiveSyncArtifactState>,
        ),
        DaemonError,
    > {
        self.runtime_state
            .dispatch_forwarded_workspace_live_sync_runtime_tool_call(
                context,
                metadata,
                tool_name,
                arguments,
                artifact_states,
            )
            .await
    }

    pub(crate) async fn finalize_forwarded_workspace_live_sync_runtime_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        metadata: crate::transport::relay_peer::RemoteWorkspaceLiveSyncInvocationMetadata,
        tool_name: String,
        arguments: serde_json::Value,
        initial_artifact_states: Vec<
            crate::transport::relay_peer::RemoteWorkspaceLiveSyncArtifactState,
        >,
        final_artifact_states: Vec<
            crate::transport::relay_peer::RemoteWorkspaceLiveSyncArtifactState,
        >,
    ) -> Result<(), DaemonError> {
        self.runtime_state
            .finalize_forwarded_workspace_live_sync_runtime_tool_call(
                context,
                metadata,
                tool_name,
                arguments,
                initial_artifact_states,
                final_artifact_states,
            )
            .await
    }

    pub(crate) async fn dispatch_forwarded_capability_runtime_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> Result<
        (
            crate::transport::runtime_tools::RuntimeToolResult,
            crate::extension::RemoteExtensionManifest,
        ),
        DaemonError,
    > {
        self.runtime_state.authorize_guest_tool_for_agent(
            &context.home_agent_id,
            &context.home_session_id,
            &tool_name,
            &arguments,
        )?;
        self.runtime_state
            .dispatch_forwarded_capability_runtime_tool_call(context, tool_name, arguments)
            .await
    }

    pub(super) async fn dispatch_forwarded_kernel_request(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        // Row 405: a leased agent acts as the owner like a local one, but only from a worker
        // kernel of the same authenticated owner. Another account's worker could forge the
        // call, so there it still needs the live /sudo window bound to this exact prompt.
        if !self.runtime_state.forwarded_peer_is_owners_kernel() {
            if arguments.get("kernel").is_some_and(|kernel| match kernel {
                serde_json::Value::Null => false,
                serde_json::Value::String(name) => !name.trim().is_empty(),
                _ => true,
            }) {
                return Err(crate::runtime::kernel_access::error(
                    "an agent on another account's worker reaches only its home kernel",
                ));
            }
            let turn = self.runtime_state.sudo_for_leased_context(context)?;
            let request = parse_kernel_request(&arguments)?;
            let paging = super::kernel_request_paging::parse_kernel_paging(&arguments)?;
            return self.dispatch_sudo_request(turn, request, paging).await;
        }
        let run = crate::provider::projected_leased_provider_run_id(
            &context.leased_agent_id,
            &context.worker_provider_run_id,
        );
        self.dispatch_owner_kernel_request(&run, arguments).await
    }

    pub(crate) async fn dispatch_forwarded_meta_runtime_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.runtime_state
            .authorize_forwarded_workspace_context(&context)?;
        if tool_name == "chariox_kernel_request" {
            return self
                .dispatch_forwarded_kernel_request(&context, arguments)
                .await;
        }
        self.runtime_state.authorize_guest_tool_for_agent(
            &context.home_agent_id,
            &context.home_session_id,
            &tool_name,
            &arguments,
        )?;
        if crate::transport::runtime_tools::canonical_meta_tool_name(&tool_name)
            == Some(crate::transport::runtime_tools::META_RUN_COMMAND_TOOL)
        {
            // A10: a leased caller's commands act with its lease-verified
            // origin, as a local provider turn's do, so delegated prompts
            // bind to the submitting task.
            let run = crate::provider::projected_leased_provider_run_id(
                &context.leased_agent_id,
                &context.worker_provider_run_id,
            );
            let mut router = self.clone();
            router.runtime_state = self
                .runtime_state
                .with_room_provider_origin(Some(&context.home_agent_id), Some(&run));
            return router
                .dispatch_forwarded_meta_run_command(context, arguments)
                .await;
        }
        if crate::transport::runtime_tools::canonical_agent_run_tool_name(&tool_name).is_some() {
            return self.dispatch_forwarded_agents_run(context, arguments).await;
        }
        self.runtime_state
            .dispatch_forwarded_meta_runtime_tool_call(context, tool_name, arguments)
            .await
    }

    pub(crate) async fn dispatch_forwarded_room_browser_runtime_tool_call(
        &self,
        from_worker_kernel_id: &str,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.runtime_state
            .dispatch_forwarded_room_browser_runtime_tool_call(from_worker_kernel_id, context, call)
            .await
    }

    pub(crate) async fn dispatch_forwarded_terminal_runtime_tool_call(
        &self,
        from_worker_kernel_id: &str,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        call: crate::transport::relay_peer::RemoteTerminalRuntimeToolCall,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.runtime_state
            .dispatch_forwarded_terminal_runtime_tool_call(from_worker_kernel_id, context, call)
            .await
    }

    pub(crate) async fn dispatch_forwarded_home_extension_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        metadata: crate::extension::RemoteExtensionInvocationMetadata,
        tool: crate::extension::RemoteExtensionTool,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.runtime_state
            .dispatch_forwarded_home_extension_tool_call(context, metadata, tool, arguments)
            .await
    }

    pub(crate) async fn dispatch_forwarded_home_mcp_proxy_call(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        metadata: crate::extension::RemoteExtensionInvocationMetadata,
        name: String,
        tool: crate::extension::RemoteExtensionTool,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        self.runtime_state
            .dispatch_forwarded_home_mcp_proxy_call(context, metadata, name, tool, payload)
            .await
    }

    pub(crate) async fn cancel_forwarded_home_extension_invocation(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        metadata: crate::extension::RemoteExtensionInvocationMetadata,
    ) -> Result<bool, DaemonError> {
        self.runtime_state
            .cancel_forwarded_home_extension_invocation(context, metadata)
            .await
    }

    pub(crate) async fn dispatch_forwarded_home_credential_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.runtime_state
            .dispatch_forwarded_home_credential_tool_call(context, tool_name, arguments)
            .await
    }

    pub(crate) async fn handle_forwarded_home_vault_capture(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        capture: crate::transport::relay_peer::HomeVaultCapture,
    ) -> Result<crate::runtime::state::HomeVaultCaptureAnswer, DaemonError> {
        self.runtime_state
            .handle_forwarded_home_vault_capture(context, capture)
            .await
    }

    pub(crate) async fn resolve_forwarded_home_credential_secret(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        credential_id: String,
        injection: crate::transport::relay_peer::RemoteCredentialSecretInjection,
    ) -> Result<(String, String), DaemonError> {
        self.runtime_state
            .resolve_forwarded_home_credential_secret(context, credential_id, injection)
            .await
    }
}

fn parse_kernel_request(
    arguments: &serde_json::Value,
) -> Result<crate::local::LocalDaemonRequest, DaemonError> {
    let mut request = arguments
        .get("request")
        .cloned()
        .ok_or_else(|| crate::runtime::kernel_access::error("kernel_request needs request"))?;
    // The tool may express no arguments as an empty object. Keep the daemon's unit shape.
    if let Some(args) = request.get_mut("ListRemoteMachines") {
        if args.as_object().is_some_and(|fields| fields.is_empty()) {
            *args = serde_json::Value::Null;
        }
    }
    serde_json::from_value(request).map_err(|error| {
        crate::runtime::kernel_access::error(format!(
            "invalid kernel request ({}): use externally tagged JSON in request, for example {{\"AliasSession\":{{\"session_id\":\"SESSION_ID\",\"alias\":\"new-name\"}}}}; do not use method/params or type fields",
            request_shape_problem(&error)
        ))
    })
}

/// What is wrong with the request's shape, so the agent can fix the call: the missing or mistyped
/// field, or for an unknown request name the requests whose names share a word with it (serde's
/// list of every request is too long to read).
fn request_shape_problem(error: &serde_json::Error) -> String {
    let problem = error.to_string();
    let Some((unknown, expected)) = problem.split_once(", expected one of ") else {
        return problem;
    };
    let words = |name: &str| -> Vec<String> {
        let mut words = Vec::new();
        for c in name.chars() {
            if c.is_uppercase() || words.is_empty() {
                words.push(String::new());
            }
            if let Some(word) = words.last_mut() {
                word.extend(c.to_lowercase());
            }
        }
        words
    };
    let asked = words(unknown.rsplit('`').nth(1).unwrap_or_default());
    // Most words in common first; on a tie, the one that starts with the same verb.
    let mut similar: Vec<(usize, bool, &str)> = expected
        .split(", ")
        .map(|name| name.trim_matches(|c: char| c == '`' || c == ' '))
        .filter_map(|name| {
            let named = words(name);
            let shared = named
                .iter()
                .filter(|word| word.len() > 2 && asked.contains(word))
                .count();
            (shared > 0).then(|| (shared, named.first() == asked.first(), name))
        })
        .collect();
    similar.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
    let similar: Vec<&str> = similar
        .into_iter()
        .take(12)
        .map(|(.., name)| name)
        .collect();
    if similar.is_empty() {
        unknown.to_owned()
    } else {
        format!(
            "{unknown}; requests with a similar name: {}",
            similar.join(", ")
        )
    }
}

/// `kernel` of `chariox_kernel_request`: absent or blank is this kernel; else one name, a list
/// of names or `"all"`.
fn parse_kernel_target(
    arguments: &serde_json::Value,
) -> Result<Option<crate::local::KernelTarget>, DaemonError> {
    let named = match arguments.get("kernel") {
        None | Some(serde_json::Value::Null) => return Ok(None),
        Some(serde_json::Value::String(name)) if name.trim().is_empty() => return Ok(None),
        Some(serde_json::Value::String(name)) => serde_json::Value::String(name.trim().to_owned()),
        Some(other) => other.clone(),
    };
    serde_json::from_value(named).map(Some).map_err(|error| {
        crate::runtime::kernel_access::error(format!(
            "invalid kernel: {error}. Name one kernel, a list of kernel names, or \"all\"."
        ))
    })
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::parse_kernel_request;

    #[test]
    fn row_2417_list_remote_machines_accepts_empty_arguments_and_rejects_fields() {
        for args in [serde_json::json!({}), serde_json::Value::Null] {
            let request = parse_kernel_request(&serde_json::json!({
                "request": {"ListRemoteMachines": args}
            }))
            .expect("list machines takes no arguments");
            assert_eq!(
                serde_json::to_value(request).unwrap(),
                serde_json::json!({"ListRemoteMachines":null})
            );
        }
        assert!(parse_kernel_request(&serde_json::json!({
            "request": {"ListRemoteMachines": {"typo":1}}
        }))
        .is_err());
    }

    #[test]
    fn a_misshapen_kernel_request_says_what_is_wrong_with_it() {
        let missing = parse_kernel_request(&serde_json::json!({
            "request": { "SubmitPrompt": { "session_id": "room", "prompt": "hi" } }
        }))
        .unwrap_err()
        .to_string();
        assert!(
            missing.contains("missing field `attachment_id`"),
            "{missing}"
        );

        let unknown = parse_kernel_request(&serde_json::json!({ "request": { "SendPrompt": {} } }))
            .unwrap_err()
            .to_string();
        assert!(
            unknown.contains("unknown variant `SendPrompt`"),
            "{unknown}"
        );
        assert!(!unknown.contains("expected one of"), "{unknown}");

        let near = parse_kernel_request(&serde_json::json!({ "request": { "EndRoom": {} } }))
            .unwrap_err()
            .to_string();
        assert!(
            near.contains("requests with a similar name: EndSession"),
            "{near}"
        );
    }
}
