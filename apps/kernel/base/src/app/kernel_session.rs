use std::collections::BTreeMap;
use std::path::Path;

use crate::agent::{AgentInstance, CreateAgentRequest};
use crate::app::DaemonApp;
use crate::attachment::{AttachRequest, RuntimeAttachment};
use crate::config::WorkflowCodeLimitsConfig;
use crate::error::DaemonError;
use crate::extension::{ExtensionGrant, ExtensionKind};
use crate::history::SessionHistoryEntry;
use crate::provider::{adapter_key_for_provider, AgentEndpointMode, ProviderRunState};
use crate::session::{
    CreateSessionRequest, RuntimeSession, SessionStateOwner, SessionStateReader, SessionStatus,
};
use crate::workflow_code::{
    compile_workflow_code_source_with_schema_import_root, WorkflowCodeAgentBinding,
    WorkflowCodeApplyReport, WorkflowCodeCompileAndApplyResult, WorkflowCodeDefinition,
    WorkflowCodeLanguage, WorkflowCodeValidationDiagnostic, WorkflowCodeValidationReport,
    WorkflowCodeValidationSeverity,
};

pub struct KernelSessionService<'a> {
    app: &'a mut DaemonApp,
    authorizer: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
}

mod workflow_code;

pub struct KernelSessionReadService<'a> {
    app: &'a DaemonApp,
}

impl<'a> KernelSessionReadService<'a> {
    pub fn new(app: &'a DaemonApp) -> Self {
        Self { app }
    }

    pub fn session_snapshot(&self, session_id: &str) -> Result<RuntimeSession, DaemonError> {
        let session = self.session_snapshot_without_projection_update(session_id)?;
        self.app.update_session_projection(session.clone());
        Ok(session)
    }

    pub fn session_snapshot_without_projection_update(
        &self,
        session_id: &str,
    ) -> Result<RuntimeSession, DaemonError> {
        let mut session =
            SessionStateReader::new(self.app.session_state_store()).get_session(session_id)?;
        let agents = self.app.agents().get_session_agents(session_id);
        session.set_agents(agents);
        self.app.project_session_runtime_view(&mut session);
        Ok(session)
    }

    pub fn ensure_attachment_in_session(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<RuntimeAttachment, DaemonError> {
        let attachment = self.app.attachments.get_attachment(attachment_id)?;
        if attachment.session_id() != session_id {
            return Err(DaemonError::AttachmentNotInSession {
                session_id: session_id.to_string(),
                attachment_id: attachment_id.to_string(),
            });
        }
        Ok(attachment)
    }

    pub fn session_history(
        &self,
        session_id: &str,
    ) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        let session =
            SessionStateReader::new(self.app.session_state_store()).get_session(session_id)?;
        self.app.load_session_history_entries(&session, None)
    }
}

impl<'a> KernelSessionService<'a> {
    pub fn new(app: &'a mut DaemonApp) -> Self {
        Self {
            app,
            authorizer: None,
        }
    }

    pub fn with_authorization(
        app: &'a mut DaemonApp,
        authorizer: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Self {
        Self {
            app,
            authorizer: Some(authorizer),
        }
    }

    fn authorize(&self) -> Result<(), DaemonError> {
        match self.authorizer {
            Some(authorize) => authorize(),
            None => Ok(()),
        }
    }

    pub fn create_session(
        &mut self,
        mut request: CreateSessionRequest,
    ) -> Result<(RuntimeSession, AgentInstance), DaemonError> {
        let mut defaults = request.agent_defaults.take().unwrap_or_default();
        defaults.provider = crate::account_profile::resolve_placeholder_provider(
            self.app.config(),
            &self.app.provider_account_profile_registry(),
            &request.owner_user_id,
            &defaults.provider,
        );
        request.agent_defaults = Some(defaults);
        let session =
            SessionStateOwner::new(self.app.session_state_store()).create_session(request)?;
        let defaults = session.agent_defaults();
        let mut agent_request = CreateAgentRequest::new(session.id(), &defaults.provider)
            .with_owner_user_id(session.owner_user_id().to_string())
            .with_worktree(session.worktree_id());
        if let Some(model) = defaults.model.as_deref() {
            agent_request = agent_request.with_model(model.to_string());
        }
        if let Some(effort) = defaults.effort.as_deref() {
            agent_request = agent_request.with_effort(effort.to_string());
        }
        if let Some(service_tier) = defaults.service_tier.as_deref() {
            agent_request = agent_request.with_service_tier(service_tier.to_string());
        }
        if let Some(account_profile) = defaults.account_profile.as_deref() {
            agent_request = agent_request.with_account_profile(account_profile.to_string());
        }
        if let Some(execution_mode) = defaults.execution_mode {
            agent_request = agent_request.with_execution_mode_override(execution_mode);
        }
        if let Some(permission_level) = defaults.permission_level {
            agent_request = agent_request.with_permission_level_override(permission_level);
        }
        let session_store = self.app.session_state_store();
        let mut sessions = session_store.write();
        let agent = self.app.agents.create_agent(agent_request, &mut sessions)?;
        drop(sessions);
        let session =
            SessionStateReader::new(self.app.session_state_store()).get_session(session.id())?;
        self.app.durable_state_store().append_event(
            "session.created",
            Some(session.id().to_string()),
            serde_json::json!({
                "session": &session,
                "default_agent": &agent,
            }),
        )?;

        crate::logging::info_with_fields(
            "daemon.session",
            "session created with default agent",
            serde_json::json!({
                "session_id": session.id(),
                "agent_id": agent.id(),
                "agent_ref": agent.agent_ref(),
            }),
        );

        self.app.update_session_projection(session.clone());

        Ok((session, agent))
    }

    pub fn attach(&mut self, request: AttachRequest) -> Result<RuntimeAttachment, DaemonError> {
        let session_id = request.session_id.clone();
        let client_id = request.client_id.clone();
        let capability_level = format!("{:?}", request.capability_level);
        let replaced_attachment_ids = self
            .app
            .attachments
            .list_client_attachments(&client_id)
            .into_iter()
            .map(|attachment| attachment.id().to_string())
            .collect::<Vec<_>>();
        for attachment_id in &replaced_attachment_ids {
            let _ = self.detach(attachment_id)?;
        }
        let session_store = self.app.session_state_store();
        let mut sessions = session_store.write();
        let reopens = sessions
            .get_session(&session_id)?
            .attach_creates_default_agent();
        let attachment = self.app.attachments.attach(&mut sessions, request)?;
        drop(sessions);

        if reopens && self.app.agents.get_session_agents(&session_id).is_empty() {
            // The session's own defaults, with a real provider for the
            // placeholder, as for a new session's first agent.
            let session = self.app.sessions().get_session(&session_id)?.clone();
            let defaults = session.agent_defaults();
            let provider = crate::account_profile::resolve_placeholder_provider(
                self.app.config(),
                &self.app.provider_account_profile_registry(),
                session.owner_user_id(),
                &defaults.provider,
            );
            let mut agent_request = CreateAgentRequest::new(&session_id, &provider)
                .with_owner_user_id(session.owner_user_id().to_string())
                .with_worktree(session.worktree_id().to_string());
            if let Some(model) = defaults.model.as_deref() {
                agent_request = agent_request.with_model(model.to_string());
            }
            if let Some(effort) = defaults.effort.as_deref() {
                agent_request = agent_request.with_effort(effort.to_string());
            }
            if let Some(service_tier) = defaults.service_tier.as_deref() {
                agent_request = agent_request.with_service_tier(service_tier.to_string());
            }
            if let Some(account_profile) = defaults.account_profile.as_deref() {
                agent_request = agent_request.with_account_profile(account_profile.to_string());
            }
            let session_store = self.app.session_state_store();
            let mut sessions = session_store.write();
            let _agent = self.app.agents.create_agent(agent_request, &mut sessions)?;
            drop(sessions);
            crate::logging::info_with_fields(
                "daemon.app",
                "created default agent for session",
                serde_json::json!({
                    "session_id": session_id,
                    "reason": "an ended session reopened with no agents",
                }),
            );
        }

        if let Err(error) = self.app.sync_focused_provider_run_if_idle(&session_id) {
            match error {
                DaemonError::ProviderRunNotFound { provider_run_id } => {
                    self.app
                        .sessions_mut()
                        .set_active_provider_run(&session_id, None)?;
                    crate::logging::warn_with_fields(
                        "daemon.session",
                        "cleared stale provider run while attaching session",
                        serde_json::json!({
                            "session_id": session_id,
                            "provider_run_id": provider_run_id,
                        }),
                    );
                }
                error => return Err(error),
            }
        }

        crate::logging::info_with_fields(
            "daemon.session",
            "attachment joined session",
            serde_json::json!({
                "session_id": session_id,
                "attachment_id": attachment.id(),
                "client_id": client_id,
                "capability_level": capability_level,
                "replaced_attachment_ids": replaced_attachment_ids,
            }),
        );
        Ok(attachment)
    }

    pub fn spawn_agent(
        &mut self,
        request: CreateAgentRequest,
    ) -> Result<AgentInstance, DaemonError> {
        match self.authorizer {
            Some(authorize) => self.spawn_agent_authorized(request, authorize),
            None => self.spawn_agent_authorized(request, &|| Ok(())),
        }
    }

    pub fn spawn_agent_authorized(
        &mut self,
        mut request: CreateAgentRequest,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<AgentInstance, DaemonError> {
        authorize()?;
        request.works_for_a_guest |= crate::boundary_helpers::is_started_for_a_guest(
            &request,
            &self.app.agents,
            &self.app.session_state_store(),
            &self.app.prompt_state_owner(),
            &self.app.attachments,
            &self.app.config_projection_store(),
        );
        if request
            .kernel_ref
            .as_deref()
            .is_none_or(|k| self.app.kernel_ref_is_local(k))
        {
            crate::runtime::agent_account_admission::resolve_spawn_account(
                self.app.config(),
                &self.app.provider_account_profile_registry(),
                &mut request,
            )?;
        }
        let obligation = self.register_spawn_obligation(&request)?;
        if let Some(kernel_ref) = request.kernel_ref.take() {
            if !self.app.kernel_ref_is_local(&kernel_ref) {
                // It waits for another machine, which this caller's app lock would then wait
                // for too: `KernelRuntimeState::spawn_agent` places it without the lock.
                let placed = if crate::is_test_harness() {
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        self.app.spawn_worker_agent(request, &kernel_ref, authorize)
                    }
                    #[cfg(not(any(test, feature = "test-support")))]
                    unreachable!()
                } else {
                    Err(DaemonError::InternalInvariant {
                        operation: "agent.spawn",
                        message: "an agent on another kernel is placed by the runtime".to_string(),
                    })
                };
                return self.finish_remote_spawn(obligation.as_deref(), &kernel_ref, placed);
            }
        }
        let session_store = self.app.session_state_store();
        let mut sessions = session_store.write();
        let created = self.app.agents.create_agent(request, &mut sessions);
        drop(sessions);
        let agent = match created {
            Ok(agent) => agent,
            Err(error) => {
                crate::runtime::room_dispatch_registration::receipt(
                    &self.app.durable_state_store(),
                    obligation.as_deref(),
                    false,
                    None,
                )?;
                return Err(error);
            }
        };
        self.record_spawned_agent(obligation.as_deref(), &agent)?;
        Ok(agent)
    }

    fn register_spawn_obligation(
        &self,
        request: &CreateAgentRequest,
    ) -> Result<Option<String>, DaemonError> {
        if self.app.config().room_agent_tools && !request.stall_recovery {
            request
                .parent_agent_id
                .as_ref()
                .map(crate::agent::AgentRef::agent_id)
                .map(|id| {
                    let actor = self.app.agents.get_agent(id)?;
                    if actor.session_id() != request.session_id {
                        return Err(crate::runtime::room_tool_admission::denied(
                            "spawn actor left the room",
                        ));
                    }
                    let run = self.app.providers.get_run_for_agent(actor.session_id(), id);
                    let session = self.app.sessions().get_session(actor.session_id())?;
                    crate::runtime::room_dispatch_registration::register(
                        &self.app.durable_state_store(),
                        &actor,
                        run.as_ref().map(|r| r.id()),
                        session.active_prompt_for_agent(id).map(|p| p.id()),
                        "delegate",
                        None,
                    )
                })
                .transpose()
        } else {
            Ok(None)
        }
    }

    /// Admits an agent for another kernel. The plan waits for that kernel, so it runs without
    /// the app lock; `finish_remote_spawn` settles the obligation with what came of it.
    pub fn begin_remote_spawn(
        &mut self,
        request: CreateAgentRequest,
        kernel_ref: &str,
    ) -> Result<(Option<String>, crate::app::RemoteAgentSpawnPlan), DaemonError> {
        let obligation = self.register_spawn_obligation(&request)?;
        match self.app.prepare_remote_agent_spawn(request, kernel_ref) {
            Ok(plan) => Ok((obligation, plan)),
            // Nothing has left this kernel yet.
            Err(error) => crate::runtime::room_dispatch_registration::reject_if_failed(
                &self.app.durable_state_store(),
                obligation.as_deref(),
                Err(error),
            ),
        }
    }

    pub fn finish_remote_spawn(
        &mut self,
        obligation: Option<&str>,
        kernel_ref: &str,
        placed: Result<AgentInstance, DaemonError>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = placed.map_err(|error| {
            settle_remote_spawn_failure(
                &self.app.durable_state_store(),
                obligation,
                kernel_ref,
                error,
            )
        })?;
        self.record_spawned_agent(obligation, &agent)?;
        Ok(agent)
    }

    /// The worker set the agent up, but this kernel did not take it: the Room has no agent and
    /// the caller releases the worker's copy, so nothing is left that could settle the obligation.
    pub fn refuse_placed_spawn(
        &self,
        obligation: Option<&str>,
        refusal: DaemonError,
    ) -> Result<AgentInstance, DaemonError> {
        crate::runtime::room_dispatch_registration::reject_if_failed(
            &self.app.durable_state_store(),
            obligation,
            Err(refusal),
        )
    }

    fn record_spawned_agent(
        &self,
        obligation: Option<&str>,
        agent: &AgentInstance,
    ) -> Result<(), DaemonError> {
        self.app
            .durable_state_store()
            .append_event(
                "agent.created",
                Some(agent.id().to_string()),
                serde_json::json!({
                    "agent": agent,
                }),
            )
            .map_err(|error| {
                crate::runtime::room_dispatch_registration::dispatch_error(
                    obligation,
                    Some(true),
                    Some(agent.id()),
                    error,
                )
            })?;
        let _ = KernelSessionReadService::new(self.app)
            .session_snapshot(agent.session_id())
            .map_err(|error| {
                crate::runtime::room_dispatch_registration::dispatch_error(
                    obligation,
                    Some(true),
                    Some(agent.id()),
                    error,
                )
            })?;
        crate::runtime::room_dispatch_registration::spawn_receipt(
            &self.app.durable_state_store(),
            obligation,
            agent,
        )
    }

    pub fn apply_workflow_code_definition(
        &mut self,
        session_id: &str,
        definition: &WorkflowCodeDefinition,
        limits: &WorkflowCodeLimitsConfig,
        created_by_user_id: String,
        controlled_by_metaagent_id: Option<String>,
    ) -> Result<WorkflowCodeApplyReport, DaemonError> {
        self.apply_workflow_code_definition_with_origin(
            session_id,
            definition,
            limits,
            created_by_user_id,
            controlled_by_metaagent_id,
            None,
        )
    }

    pub fn apply_workflow_code_definition_with_origin(
        &mut self,
        session_id: &str,
        definition: &WorkflowCodeDefinition,
        limits: &WorkflowCodeLimitsConfig,
        created_by_user_id: String,
        controlled_by_metaagent_id: Option<String>,
        for_a_guest: Option<bool>,
    ) -> Result<WorkflowCodeApplyReport, DaemonError> {
        self.apply_workflow_code_definition_with_rebindings_alias_base_and_registry_source(
            session_id,
            definition,
            limits,
            created_by_user_id,
            controlled_by_metaagent_id,
            &[],
            &[],
            None,
            None,
            for_a_guest,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Catalog workflow install passes alias base and catalog provenance together"
    )]
    pub fn apply_workflow_code_definition_for_registry(
        &mut self,
        session_id: &str,
        definition: &WorkflowCodeDefinition,
        limits: &WorkflowCodeLimitsConfig,
        created_by_user_id: String,
        controlled_by_metaagent_id: Option<String>,
        alias_base: &str,
        registry_source: crate::session::WorkflowRegistrySource,
    ) -> Result<WorkflowCodeApplyReport, DaemonError> {
        self.apply_workflow_code_definition_for_registry_with_origin(
            session_id,
            definition,
            limits,
            created_by_user_id,
            controlled_by_metaagent_id,
            alias_base,
            registry_source,
            None,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Catalog workflow install passes alias base, catalog provenance, and turn origin together"
    )]
    pub fn apply_workflow_code_definition_for_registry_with_origin(
        &mut self,
        session_id: &str,
        definition: &WorkflowCodeDefinition,
        limits: &WorkflowCodeLimitsConfig,
        created_by_user_id: String,
        controlled_by_metaagent_id: Option<String>,
        alias_base: &str,
        registry_source: crate::session::WorkflowRegistrySource,
        for_a_guest: Option<bool>,
    ) -> Result<WorkflowCodeApplyReport, DaemonError> {
        self.apply_workflow_code_definition_with_rebindings_alias_base_and_registry_source(
            session_id,
            definition,
            limits,
            created_by_user_id,
            controlled_by_metaagent_id,
            &[],
            &[],
            Some(alias_base),
            Some(registry_source),
            for_a_guest,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing apply_workflow_code_definition_with_rebindings operation signature and explicit context arguments"
    )]
    pub fn apply_workflow_code_definition_with_rebindings(
        &mut self,
        session_id: &str,
        definition: &WorkflowCodeDefinition,
        limits: &WorkflowCodeLimitsConfig,
        created_by_user_id: String,
        controlled_by_metaagent_id: Option<String>,
        provider_rebindings: &[crate::workflow_code::WorkflowCodeProviderRebinding],
        agent_rebindings: &[crate::workflow_code::WorkflowCodeAgentRebinding],
    ) -> Result<WorkflowCodeApplyReport, DaemonError> {
        self.apply_workflow_code_definition_with_rebindings_alias_base_and_registry_source(
            session_id,
            definition,
            limits,
            created_by_user_id,
            controlled_by_metaagent_id,
            provider_rebindings,
            agent_rebindings,
            None,
            None,
            None,
        )
    }
}

fn workflow_code_alias_can_allocate(
    session: &crate::session::RuntimeSession,
    requested_alias: Option<&str>,
) -> bool {
    let Some(alias) = requested_alias else {
        return true;
    };
    let trimmed_alias = alias.trim().to_lowercase();
    if trimmed_alias.is_empty() {
        return true;
    }
    (0..crate::workflow_code::WORKFLOW_CODE_ALIAS_ALLOCATION_ATTEMPTS).any(|attempt| {
        let candidate_alias = if attempt == 0 {
            trimmed_alias.clone()
        } else {
            format!("{trimmed_alias}-{}", attempt + 1)
        };
        !session
            .workflows()
            .iter()
            .any(|workflow| workflow.alias() == Some(candidate_alias.as_str()))
    })
}

fn push_workflow_code_target_validation_error(
    validation: &mut WorkflowCodeValidationReport,
    code: &'static str,
    message: impl Into<String>,
    handle: Option<String>,
) {
    validation.ok = false;
    validation
        .diagnostics
        .push(WorkflowCodeValidationDiagnostic {
            severity: WorkflowCodeValidationSeverity::Error,
            code: code.to_string(),
            message: message.into(),
            handle,
            source_span: None,
        });
}

fn workflow_code_validation_error_message(
    prefix: &'static str,
    validation: &WorkflowCodeValidationReport,
) -> String {
    let details = validation
        .diagnostics
        .iter()
        .map(|diagnostic| {
            let handle = diagnostic
                .handle
                .as_deref()
                .map(|handle| format!(" handle `{handle}`"))
                .unwrap_or_default();
            format!("{}{}: {}", diagnostic.code, handle, diagnostic.message)
        })
        .collect::<Vec<_>>()
        .join("; ");
    if details.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}: {details}")
    }
}

/// A remote spawn failed. When no kernel was chosen, or the relay or the worker answered with
/// a refusal, nothing was created over there, so the delegate obligation ends rejected and its
/// owner can go on. A failure without an answer may have created the agent: the obligation
/// stays open for inspection.
pub fn settle_remote_spawn_failure(
    store: &crate::durable_state::DurableKernelStateStore,
    obligation: Option<&str>,
    kernel_ref: &str,
    error: DaemonError,
) -> DaemonError {
    let nothing_created = matches!(error, DaemonError::NoRemoteKernelAvailable { .. })
        || crate::boundary_helpers::relay_refusal(&error)
        || error.is_answered_peer_refusal();
    if !nothing_created {
        return crate::runtime::room_dispatch_registration::dispatch_error(
            obligation,
            None,
            Some(kernel_ref),
            error,
        );
    }
    match crate::runtime::room_dispatch_registration::receipt(store, obligation, false, None) {
        Ok(()) => error,
        Err(receipt_error) => receipt_error,
    }
}
