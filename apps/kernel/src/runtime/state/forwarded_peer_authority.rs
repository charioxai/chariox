//! Admission shared by every forwarded home tool, independent of tool name.
use super::*;

#[derive(Clone)]
pub(super) struct ForwardedPeerBinding {
    session_id: String,
    agent_id: String,
    binding: crate::agent::RemoteAgentBinding,
    prompt_id: Option<String>,
}

impl KernelRuntimeState {
    pub(crate) fn with_relay_peer_authority(
        &self,
        peer: crate::runtime::relay_peer_authority::RelayPeerAuthority,
    ) -> Self {
        let mut state = self.clone();
        state.relay_peer_authority = Some(peer);
        state
    }

    pub(crate) fn authorize_forwarded_worker(&self, worker_id: &str) -> Result<(), DaemonError> {
        self.relay_peer_authority
            .as_ref()
            .ok_or_else(|| DaemonError::RelayTransport {
                operation: "authorize forwarded peer",
                code: "unauthorized".into(),
                message: "forwarded call has no authenticated peer authority".into(),
                retryable: false,
            })?
            .authorize_worker(worker_id)
    }

    /// Row 405: the authenticated forwarding peer is a kernel of this kernel's own owner.
    pub(crate) fn forwarded_peer_is_owners_kernel(&self) -> bool {
        self.relay_peer_authority
            .as_ref()
            .is_some_and(|peer| peer.owners_kernel)
    }

    pub(crate) fn authorize_forwarded_workspace_context(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_forwarded_context_for_prompt_states(
            context,
            &[crate::session::PromptStatus::Running],
            false,
        )
    }

    /// The worker reports a delivery receipt while the home turn is still being
    /// dispatched: that receipt is what lets the dispatch settle, so the exact
    /// prompt is admitted in either state.
    pub(crate) fn authorize_forwarded_delivery_receipt_context(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_forwarded_context_for_prompt_states(
            context,
            &[
                crate::session::PromptStatus::Running,
                crate::session::PromptStatus::Dispatching,
            ],
            true,
        )
    }

    /// The tool-specific admission for a forwarded capability tool call.
    pub(crate) fn authorize_forwarded_capability_tool_context(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        tool_name: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        if tool_name == super::skills_dispatch::LEASED_SKILL_DELIVERY_ACK {
            self.authorize_forwarded_delivery_receipt_context(context)
        } else if tool_name == crate::skill::leased_composer::PREPARE_LEASED_SKILL_TURN {
            self.authorize_forwarded_native_composer_context(context)
        } else {
            self.authorize_forwarded_workspace_context(context)
        }
    }

    pub(crate) fn authorize_forwarded_native_composer_context(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        if context.home_prompt_id.is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "authorize native composer skills",
                message: "native composer preparation cannot replace a dispatched home turn".into(),
            });
        }
        self.authorize_forwarded_context_for_prompt_states(context, &[], true)
    }

    fn authorize_forwarded_context_for_prompt_states(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        admitted_prompt_states: &[crate::session::PromptStatus],
        allow_unbound_run: bool,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_current_forwarded_binding()?;
        let agent = self.owned.agent_store.get_agent(&context.home_agent_id)?;
        let session = self
            .owned
            .session_store
            .get_session(&context.home_session_id)?;
        let remote = agent
            .remote_execution()
            .ok_or_else(|| DaemonError::RelayTransport {
                operation: "authorize forwarded context",
                code: "unauthorized".into(),
                message: "forwarded agent is not remote-backed".into(),
                retryable: false,
            })?;
        self.authorize_forwarded_worker(&remote.worker_kernel_id)?;
        super::worker_lease_trust::ensure_worker_machine_trusted(remote)?;
        let prompt_matches = context.home_prompt_id.as_deref().is_none_or(|expected| {
            self.owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent.id())
                .is_some_and(|prompt| {
                    prompt.id() == expected && admitted_prompt_states.contains(&prompt.status())
                })
        });
        // Home binds the worker run only when it settles the submit ACK, and a
        // completed turn clears it, so a receipt can arrive while it is unbound.
        // A live run home already projects for the agent pins the receipt to that
        // process; a native composer keeps its process across turns and reports
        // even without a home turn. Before home projects this turn's run, the exact
        // admitted home turn pins it (row 787). Ordinary tools get no exception.
        let unbound_run_matches = allow_unbound_run
            && remote.active_worker_provider_run_id.is_none()
            && match self
                .owned
                .provider_run_projection
                .get_for_agent(&context.home_session_id, agent.id())
                .filter(|run| run.state() == crate::provider::ProviderRunState::Running)
            {
                Some(run) => {
                    run.id()
                        == crate::provider::projected_leased_provider_run_id(
                            &context.leased_agent_id,
                            &context.worker_provider_run_id,
                        )
                        && (context.home_prompt_id.is_some()
                            || run.client_interface()
                                == crate::provider::ProviderClientInterface::NativeTui)
                }
                None => context.home_prompt_id.is_some(),
            };
        let run_matches = remote.active_worker_provider_run_id.as_deref()
            == Some(context.worker_provider_run_id.as_str())
            || unbound_run_matches;
        if agent.session_id() != context.home_session_id
            || self.owned.config_projection.snapshot().daemon_id != context.home_kernel_id
            || remote.worker_kernel_id != context.worker_kernel_id
            || remote.worker_machine_id != context.worker_machine_id
            || remote.leased_agent_id != context.leased_agent_id
            || !run_matches
            || !prompt_matches
        {
            return Err(DaemonError::LocalTransport {
                operation: "authorize forwarded context",
                message: "sender prompt or leased worker binding is no longer current".into(),
            });
        }
        Ok(agent)
    }

    pub(crate) fn authorize_current_forwarded_binding(&self) -> Result<(), DaemonError> {
        let Some(expected) = &self.forwarded_peer_binding else {
            return Ok(());
        };
        let agent = self.owned.agent_store.get_agent(&expected.agent_id)?;
        self.authorize_forwarded_worker(&expected.binding.worker_kernel_id)?;
        let session = self.owned.session_store.get_session(&expected.session_id)?;
        let current_prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &expected.agent_id)
            .map(|prompt| prompt.id().to_string());
        if agent.session_id() != expected.session_id
            || agent.remote_execution() != Some(&expected.binding)
            || current_prompt != expected.prompt_id
        {
            return Err(DaemonError::RelayTransport { operation: "revalidate forwarded peer", code: "unauthorized".into(), message: "forwarded worker, lease, provider run or prompt changed while awaiting approval".into(), retryable: false });
        }
        Ok(())
    }

    /// Runs `operation` for the admitted forwarded binding and releases its result only if the
    /// worker, lease, session and prompt were current both before and after it ran.
    ///
    /// No runtime store stays locked while `operation` runs. It can take as long as a connector
    /// adapter's own timeout, and a session store held that long stops every reader behind the
    /// first waiting writer (row 963). A revocation therefore does not wait for a running
    /// operation: it withholds the operation's result.
    pub(crate) fn with_forwarded_binding_operation<R>(
        &self,
        operation: impl FnOnce() -> Result<R, DaemonError>,
    ) -> Result<R, DaemonError> {
        let Some(expected) = &self.forwarded_peer_binding else {
            return operation();
        };
        self.ensure_forwarded_binding_usable(expected)?;
        let result = operation()?;
        self.ensure_forwarded_binding_usable(expected)?;
        Ok(result)
    }

    fn ensure_forwarded_binding_usable(
        &self,
        expected: &ForwardedPeerBinding,
    ) -> Result<(), DaemonError> {
        self.authorize_forwarded_worker(&expected.binding.worker_kernel_id)?;
        let session = self.owned.session_store.get_session(&expected.session_id)?;
        let agent = self.owned.agent_store.get_agent(&expected.agent_id)?;
        if agent.session_id() != expected.session_id
            || agent.remote_execution() != Some(&expected.binding)
        {
            return Err(DaemonError::RelayTransport {
                operation: "revalidate forwarded resource use",
                code: "unauthorized".into(),
                message: "forwarded worker or lease changed; its resource use is refused".into(),
                retryable: false,
            });
        }
        self.owned.prompt_state_owner.ensure_current_prompt(
            &session,
            &expected.agent_id,
            expected.prompt_id.as_deref(),
        )
    }

    pub(crate) async fn prepare_forwarded_peer_request(
        &self,
        request: &RelayPeerRequest,
    ) -> Result<Self, DaemonError> {
        self.with_app_side_effect(|_| {
            // Both admission and its retained binding witness share the mutation lock.
            self.authorize_forwarded_peer_request_locked(request)?;
            if matches!(request, RelayPeerRequest::ForwardCapabilityRuntimeTool { context, tool_name, .. }
                if context.home_prompt_id.is_none() && (tool_name == super::skills_dispatch::LEASED_SKILL_DELIVERY_ACK
                    || tool_name == crate::skill::leased_composer::PREPARE_LEASED_SKILL_TURN)) {
                // Native composer preparation and receipts have no home prompt to
                // pin. Their handlers recheck the exact authenticated lease/run;
                // a new native turn projection must not revoke that same process.
                let mut state = self.clone();
                state.forwarded_peer_binding = None;
                return Ok(state);
            }
            let resource = match request {
                RelayPeerRequest::ForwardWorkspaceLiveSyncRuntimeTool { context, .. }
                | RelayPeerRequest::FinalizeWorkspaceLiveSyncRuntimeTool { context, .. }
                | RelayPeerRequest::ForwardCapabilityRuntimeTool { context, .. }
                | RelayPeerRequest::ForwardMetaRuntimeTool { context, .. } => {
                    Some((&context.home_session_id, &context.home_agent_id))
                }
                RelayPeerRequest::InvokeHomeExtensionTool { context, .. }
                | RelayPeerRequest::InvokeHomeMcpProxy { context, .. }
                | RelayPeerRequest::CancelHomeExtensionInvocation { context, .. }
                | RelayPeerRequest::InvokeHomeCredentialTool { context, .. }
                | RelayPeerRequest::ResolveHomeCredentialSecret { context, .. }
                | RelayPeerRequest::CaptureForHomeVault { context, .. }
                | RelayPeerRequest::ForwardRoomBrowserRuntimeTool { context, .. }
                | RelayPeerRequest::CheckLeasedComputerGrant { context, .. }
                | RelayPeerRequest::ForwardTerminalRuntimeTool { context, .. } => {
                    Some((&context.home_session_id, &context.home_agent_id))
                }
                RelayPeerRequest::ForwardWorkflowRuntimeTool { context, .. } => {
                    Some((&context.home_session_id, &context.home_agent_id))
                }
                _ => None,
            };
            let mut state = self.clone();
            if let Some((session_id, agent_id)) = resource {
                let agent = self.owned.agent_store.get_agent(agent_id)?;
                let binding = agent.remote_execution().cloned().ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "retain forwarded peer binding",
                        message: "agent is not remote-backed".into(),
                    }
                })?;
                super::worker_lease_trust::ensure_worker_machine_trusted(&binding)?;
                let session = self.owned.session_store.get_session(session_id)?;
                state.forwarded_peer_binding = Some(ForwardedPeerBinding {
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                    binding,
                    prompt_id: self
                        .owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, agent_id)
                        .map(|prompt| prompt.id().to_string()),
                });
            }
            Ok(state)
        })
        .await
    }

    fn authorize_forwarded_peer_request_locked(
        &self,
        request: &RelayPeerRequest,
    ) -> Result<(), DaemonError> {
        // Binding mutation and admission use the same app mutation lane.
        match request {
            RelayPeerRequest::AgentMove { request } => {
                let identity = request.identity();
                let peer = self.relay_peer_authority.as_ref().ok_or_else(|| {
                    crate::agent_move::error("Move preparation has no authenticated peer")
                })?;
                if peer.kernel_id != identity.home_kernel_id
                    || crate::runtime::terminal_pairings::public_key_thumbprint(&peer.public_key)
                        != identity.home_key_thumbprint
                {
                    return Err(crate::agent_move::error(
                        "Move preparation does not match its authenticated home kernel",
                    ));
                }
                // Scoped owner/realm and lease admission have already run at the
                // encrypted peer boundary, including legacy shared-token leases.
                Ok(())
            }
            RelayPeerRequest::ForwardCapabilityRuntimeTool {
                context, tool_name, ..
            } => self
                .authorize_forwarded_capability_tool_context(context, tool_name)
                .map(|_| ()),
            RelayPeerRequest::ForwardWorkspaceLiveSyncRuntimeTool { context, .. }
            | RelayPeerRequest::FinalizeWorkspaceLiveSyncRuntimeTool { context, .. }
            | RelayPeerRequest::ForwardMetaRuntimeTool { context, .. } => self
                .authorize_forwarded_workspace_context(context)
                .map(|_| ()),
            RelayPeerRequest::InvokeHomeExtensionTool { context, .. }
            | RelayPeerRequest::InvokeHomeMcpProxy { context, .. }
            | RelayPeerRequest::CancelHomeExtensionInvocation { context, .. }
            | RelayPeerRequest::InvokeHomeCredentialTool { context, .. }
            | RelayPeerRequest::ResolveHomeCredentialSecret { context, .. }
            | RelayPeerRequest::CaptureForHomeVault { context, .. }
            | RelayPeerRequest::ForwardRoomBrowserRuntimeTool { context, .. }
            | RelayPeerRequest::CheckLeasedComputerGrant { context, .. }
            | RelayPeerRequest::ForwardTerminalRuntimeTool { context, .. } => {
                super::tool_dispatch::authorize_remote_home_context_for_peer(self, context)
                    .map(|_| ())
            }
            RelayPeerRequest::ForwardWorkflowRuntimeTool { context, .. } => {
                let agent = self.owned.agent_store.get_agent(&context.home_agent_id)?;
                let remote =
                    agent
                        .remote_execution()
                        .ok_or_else(|| DaemonError::LocalTransport {
                            operation: "authorize forwarded workflow",
                            message: "workflow agent is not remote-backed".into(),
                        })?;
                self.authorize_forwarded_worker(&remote.worker_kernel_id)?;
                if agent.session_id() != context.home_session_id
                    || self.owned.config_projection.snapshot().daemon_id != context.home_kernel_id
                    || remote.active_worker_provider_run_id.is_none()
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "authorize forwarded workflow",
                        message: "workflow binding is no longer current".into(),
                    });
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
